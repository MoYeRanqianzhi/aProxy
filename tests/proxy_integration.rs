//! 端到端集成测试：通过真实的 mock 上游 + 代理联调验证重试与流式暂存回放。
//!
//! 每个测试启动两个本地服务：
//! - mock 上游：按需返回 500 / 错误 JSON / SSE 成功载荷
//! - aProxy：指向该上游，监听随机端口
//!
//! 客户端直接请求 aProxy，断言重试与字节保真行为。

use axum::{
    Router,
    http::{HeaderMap, HeaderValue, StatusCode},
    routing::{any, get, post},
};
use bytes::Bytes;
use std::{
    io::Read,
    process::Stdio,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::Duration,
};

use aproxy::{config::Config, proxy::AppState};

mod common;
use common::CopiedExecutable;
use common::ReportExit as _;
use common::{ChildGuard, TestHome, format_echo_path, free_port};

// 本机环境常带 HTTP_PROXY/HTTPS_PROXY/ALL_PROXY（指向外部代理），会把指向
// 127.0.0.1 mock 的测试流量也送出去，造成随机假失败（实测约半数跑挂）。
// 两层隔离：测试客户端一律 no_proxy()；aproxy 内部 upstream 客户端读环境变量
// 构建（生产语义），靠 NO_PROXY 排除环回目标——须在任何 AppState::new 之前设置。
static ENV_GUARD: std::sync::Once = std::sync::Once::new();

fn isolate_env_proxy() {
    ENV_GUARD.call_once(|| {
        // SAFETY: 测试进程内仅此一处写环境变量；首次 proxy_config_for 调用早于
        // 绝大多数 reqwest 客户端构建。多线程并发读写 env 理论上 UB，但此处
        // 一次性写入且早于测试主体，实践中安全。
        unsafe {
            std::env::set_var("NO_PROXY", "127.0.0.1,localhost");
            std::env::set_var("no_proxy", "127.0.0.1,localhost");
        }
    });
}

fn local_client() -> reqwest::Client {
    isolate_env_proxy();
    reqwest::Client::builder().no_proxy().build().unwrap()
}

/// 一个响应的状态码、头与体已经取出来之后，核对它是 aproxy 自产的错误响应：状态码是
/// `status`，体是 JSON，带 `x-aproxy-request-id` 与 `x-aproxy-error` 两个头，头里的请求标识、
/// 码与体里的一致，`error.type` 是 `aproxy_` 加码。返回 `error.aproxy` 对象，供调用方继续
/// 核对 `details` 等。
fn check_aproxy_error(
    actual_status: u16,
    headers: &reqwest::header::HeaderMap,
    body: &str,
    status: u16,
    code: &str,
) -> serde_json::Value {
    assert_eq!(actual_status, status, "状态码，体: {body}");
    let content_type = headers
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or_default();
    assert_eq!(content_type, "application/json", "体: {body}");
    let json: serde_json::Value =
        serde_json::from_str(body).unwrap_or_else(|e| panic!("错误体应是 JSON（{e}）: {body}"));
    assert_eq!(json["type"], "error", "{body}");
    assert_eq!(json["error"]["type"], format!("aproxy_{code}"), "{body}");
    assert!(
        json["error"]["message"]
            .as_str()
            .is_some_and(|m| !m.is_empty()),
        "{body}"
    );
    assert!(
        json["error"].get("code").is_none(),
        "error.code 不放任何值: {body}"
    );
    let aproxy = json["error"]["aproxy"].clone();
    assert_eq!(aproxy["code"], code, "{body}");
    assert!(aproxy["attempts"].is_u64(), "{body}");
    assert!(aproxy["details"].is_object(), "{body}");
    let header = |name: &str| {
        headers
            .get(name)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_else(|| panic!("缺响应头 {name}"))
            .to_string()
    };
    assert_eq!(header("x-aproxy-error"), code);
    let request_id = header("x-aproxy-request-id");
    assert_eq!(aproxy["request_id"], request_id.as_str(), "{body}");
    // 请求标识：16 位十六进制的实例标识、连字符、序号（入站校验拒掉的请求带 x 前缀）
    let (instance, seq) = request_id.split_once('-').expect("请求标识里有连字符");
    assert!(
        instance.len() == 16 && instance.chars().all(|c| c.is_ascii_hexdigit()),
        "{request_id}"
    );
    assert!(
        seq.trim_start_matches('x').parse::<u64>().is_ok(),
        "{request_id}"
    );
    aproxy
}

/// 同 [`check_aproxy_error`]，直接吃一个响应。
async fn expect_aproxy_error(
    resp: reqwest::Response,
    status: u16,
    code: &str,
) -> serde_json::Value {
    let actual = resp.status().as_u16();
    let headers = resp.headers().clone();
    let body = resp.text().await.unwrap();
    check_aproxy_error(actual, &headers, &body, status, code)
}

async fn bind_random_router(router: Router) -> (String, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let url = format!("http://{}", addr);
    let handle = tokio::spawn(async move {
        axum::serve(listener, router).await.unwrap();
    });
    // 等待端口就绪
    tokio::time::sleep(Duration::from_millis(50)).await;
    (url, handle)
}

/// 实例记下的最近一次失败：`"<码>: <说明>"` 与发生时刻；从未失败为 None。
fn recorded_error(state: &aproxy::proxy::AppState) -> Option<(String, u64)> {
    state
        .stats
        .last_error()
        .map(|e| (format!("{}: {}", e.code, e.message), e.at))
}

fn proxy_config_for(upstream: &str) -> Config {
    isolate_env_proxy();
    Config {
        base_url: upstream.to_string(),
        listen_addr: "127.0.0.1:0".to_string(),
        ..Default::default()
    }
    .normalized()
}

/// 构建带受限重试路径模式（bounded_retry_paths）的代理配置，其余同 proxy_config_for
fn proxy_config_with_bounded_paths(upstream: &str, patterns: &[&str]) -> Config {
    let mut cfg = proxy_config_for(upstream);
    cfg.retry_rules = patterns
        .iter()
        .map(|s| aproxy::config::RetryRule {
            path: Some(s.to_string()),
            status: None,
            body: None,
            max_attempts: 3,
        })
        .collect();
    cfg
}

/// 按顺序给出一组上游响应，样本用完后返回成功，避免误把没有命中的规则跑成无限等待。
/// 走真实 TOML 解析与代理回放路径，返回客户端所见的原始头和字节。
async fn retry_body_case(
    rules: &str,
    target: &str,
    responses: Vec<axum::response::Response>,
) -> (usize, StatusCode, HeaderMap, Bytes) {
    let count = Arc::new(AtomicUsize::new(0));
    let calls = count.clone();
    let replies = Arc::new(Mutex::new(responses.into_iter()));
    let upstream = Router::new().route(
        "/v1/chat",
        any(move || {
            calls.fetch_add(1, Ordering::SeqCst);
            let reply = replies
                .lock()
                .unwrap()
                .next()
                .unwrap_or_else(|| "recovered".into_response());
            async move { reply }
        }),
    );
    let (url, server) = bind_random_router(upstream).await;
    let mut cfg = proxy_config_for(&url);
    let (file, diags) = aproxy::config::file::parse(rules, std::path::Path::new("config.toml"));
    assert!(diags.is_empty(), "{diags:?}");
    cfg.retry_rules = file.retry.rules.unwrap();
    let spool = tempfile::tempdir().unwrap();
    cfg.spool_dir_override = Some(spool.path().to_owned());
    let state = AppState::new(cfg);
    assert!(state.spool_dir.is_some());
    let (proxy, instance) = bind_random_router(aproxy::proxy::router(state)).await;
    let response = local_client()
        .get(format!("{proxy}{target}"))
        .timeout(Duration::from_secs(10))
        .send()
        .await
        .unwrap();
    let status = response.status();
    let headers = response.headers().clone();
    let body = response.bytes().await.unwrap();
    instance.abort();
    server.abort();
    (count.load(Ordering::SeqCst), status, headers, body)
}

#[tokio::test]
async fn retry_body_matches_each_failure_in_order_with_path_query_and_status() {
    let rules = r#"
        [[retry.rules]]
        path = '/v1/chat\?q=1'
        status = [503]
        body = 'busy|overloaded'
        max_attempts = 0
        [[retry.rules]]
        status = [400, 503]
        max_attempts = 1
    "#;
    for (target, status, expected) in [
        ("/v1/chat?q=1", StatusCode::SERVICE_UNAVAILABLE, 2),
        ("/v1/chat?q=2", StatusCode::SERVICE_UNAVAILABLE, 1),
        ("/v1/chat?q=1", StatusCode::BAD_REQUEST, 1),
    ] {
        let (count, actual, headers, body) = retry_body_case(
            rules,
            target,
            vec![
                (status, "temporarily overloaded").into_response(),
                (status, "permanent failure").into_response(),
            ],
        )
        .await;
        assert_eq!(count, expected, "{target} {status}");
        assert_eq!(actual, status);
        assert_eq!(headers["x-aproxy-error"], "retry_exhausted");
        assert_eq!(
            body,
            if expected == 1 {
                "temporarily overloaded"
            } else {
                "permanent failure"
            }
        );
    }
}

/// 第二次才命中：上限按整个请求的尝试序号计算，不为每条规则重新计数。
#[tokio::test]
async fn retry_body_caps_error_json_and_sse_but_not_success() {
    let rules = "[[retry.rules]]\nstatus=[200]\nbody='blocked'\nmax_attempts=2";
    for (mime, failure) in [
        ("application/json", r#"{"error":{"message":"blocked"}}"#),
        (
            "text/event-stream",
            "data: {\"type\":\"error\",\"error\":{\"message\":\"blocked\"}}\n\n",
        ),
    ] {
        let (count, status, headers, body) = retry_body_case(
            rules,
            "/v1/chat",
            vec![
                (StatusCode::BAD_GATEWAY, "busy").into_response(),
                ([("content-type", mime)], failure).into_response(),
            ],
        )
        .await;
        assert_eq!(count, 2);
        assert_eq!(status, 200);
        assert_eq!(headers["x-aproxy-error"], "retry_exhausted");
        assert_eq!(body, failure);
    }
    let (count, _, headers, body) =
        retry_body_case(rules, "/v1/chat", vec!["blocked".into_response()]).await;
    assert_eq!(count, 1);
    assert!(!headers.contains_key("x-aproxy-error"));
    assert_eq!(body, "blocked");
}

#[tokio::test]
async fn retry_body_matches_the_middle_of_a_disk_spool_and_replays_the_original() {
    // 标记既不在落盘扫描的头部快照，也不在 decide 的头尾预览里。
    let pad = "x".repeat(1024 * 1024);
    let original = Bytes::from(format!("{pad}中间的失败标记{pad}"));
    let (count, status, headers, body) = retry_body_case(
        "[[retry.rules]]\nbody='中间的失败标记'\nmax_attempts=1",
        "/v1/chat",
        vec![(StatusCode::BAD_REQUEST, original.clone()).into_response()],
    )
    .await;
    assert_eq!(count, 1);
    assert_eq!(status, 400);
    assert_eq!(headers["x-aproxy-error"], "retry_exhausted");
    assert_eq!(body, original);
}

#[tokio::test]
async fn retry_body_decodes_strictly_and_never_skips_an_uncertain_exemption() {
    use std::io::Write;
    let mut enc = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    enc.write_all(b"permanently blocked").unwrap();
    let compressed = Bytes::from(enc.finish().unwrap());
    let reply = |coding, bytes: Bytes| {
        (StatusCode::FORBIDDEN, [("content-encoding", coding)], bytes).into_response()
    };
    let (count, status, headers, body) = retry_body_case(
        "[[retry.rules]]\nbody='blocked$'\nmax_attempts=1",
        "/v1/chat",
        vec![reply("gzip", compressed.clone())],
    )
    .await;
    assert_eq!(count, 1);
    assert_eq!(status, 403);
    assert_eq!(headers["content-encoding"], "gzip");
    assert_eq!(body, compressed);

    let rules = "[[retry.rules]]\nbody='busy'\nmax_attempts=0\n[[retry.rules]]\nmax_attempts=1";
    for response in [
        reply("gzip", compressed.slice(..compressed.len() - 1)),
        reply("unknown", Bytes::from_static(b"blocked")),
        reply("identity", Bytes::from_static(b"blocked\xff")),
        reply("identity", Bytes::from(vec![b'x'; 8 * 1024 * 1024 + 1])),
    ] {
        let (count, status, headers, body) =
            retry_body_case(rules, "/v1/chat", vec![response]).await;
        assert_eq!(count, 2);
        assert_eq!(status, 200);
        assert!(!headers.contains_key("x-aproxy-error"));
        assert_eq!(body, "recovered");
    }
}

// ---------------------------------------------------------------------------
// 1. 5xx 重试后成功
// ---------------------------------------------------------------------------
#[tokio::test]
async fn retry_on_500_then_success() {
    let counter = Arc::new(AtomicUsize::new(0));
    let counter_clone = counter.clone();

    let upstream = Router::new().route(
        "/v1/chat",
        any(move |_req: axum::extract::Request| {
            let c = counter_clone.clone();
            async move {
                let n = c.fetch_add(1, Ordering::SeqCst);
                if n < 2 {
                    (StatusCode::INTERNAL_SERVER_ERROR, "upstream overloaded").into_response()
                } else {
                    (StatusCode::OK, axum::Json(serde_json::json!({"ok": true}))).into_response()
                }
            }
        }),
    );

    let (upstream_url, _h1) = bind_random_router(upstream).await;

    let proxy_state = AppState::new(proxy_config_for(&upstream_url));
    let proxy_router = aproxy::proxy::router(proxy_state);
    let (proxy_url, _h2) = bind_random_router(proxy_router).await;

    let client = local_client();
    let resp = client
        .post(format!("{}/v1/chat", proxy_url))
        .json(&serde_json::json!({"model": "test"}))
        .send()
        .await
        .unwrap();

    assert_eq!(resp.status(), 200);
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(body["ok"], true);
    // 上游被调用了 3 次（2 次 500 + 1 次成功）
    assert_eq!(counter.load(Ordering::SeqCst), 3);
}

// ---------------------------------------------------------------------------
// 2. 错误 JSON 内容（200 携带 error）触发重试
// ---------------------------------------------------------------------------
#[tokio::test]
async fn retry_on_error_body_then_success() {
    let counter = Arc::new(AtomicUsize::new(0));
    let c2 = counter.clone();

    let upstream = Router::new().route(
        "/v1/messages",
        any(move |_req: axum::extract::Request| {
            let c = c2.clone();
            async move {
                let n = c.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    (
                        StatusCode::OK,
                        axum::Json(
                            serde_json::json!({"type":"error","error":{"type":"overloaded"}}),
                        ),
                    )
                        .into_response()
                } else {
                    (
                        StatusCode::OK,
                        axum::Json(serde_json::json!({"content":"hello"})),
                    )
                        .into_response()
                }
            }
        }),
    );

    let (upstream_url, _h1) = bind_random_router(upstream).await;
    let proxy_state = AppState::new(proxy_config_for(&upstream_url));
    let (proxy_url, _h2) = bind_random_router(aproxy::proxy::router(proxy_state)).await;

    let client = local_client();
    let resp = client
        .post(format!("{}/v1/messages", proxy_url))
        .json(&serde_json::json!({"stream": false}))
        .send()
        .await
        .unwrap();

    assert_eq!(resp.status(), 200);
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(body["content"], "hello");
    assert_eq!(counter.load(Ordering::SeqCst), 2);
}

// ---------------------------------------------------------------------------
// 2a. 受限重试路径（bounded_retry_paths 配置项）：命中配置模式的请求，上游
// 「有响应的失败」达 3 次尝试后不再重试、透传最后一次上游响应。
//
// 动机：部分上游对特定端点确定性报错（如某些聚合/镜像服务未实现客户端依赖
// 的辅助端点），无限重试让客户端永远等不到终态；直连/不重试模式下错误秒回，
// 客户端自会处理。哪些路径受限完全由配置决定——测试用 /v1/messages/
// count_tokens 仅作示例端点。
// ---------------------------------------------------------------------------
#[tokio::test]
async fn bounded_retry_path_passes_through_after_cap() {
    let counter = Arc::new(AtomicUsize::new(0));
    let c2 = counter.clone();

    let upstream = Router::new().route(
        "/v1/messages/count_tokens",
        any(move |_req: axum::extract::Request| {
            let c = c2.clone();
            async move {
                c.fetch_add(1, Ordering::SeqCst);
                (
                    StatusCode::NOT_FOUND,
                    axum::Json(serde_json::json!({
                        "type": "error",
                        "error": {"type": "not_found_error", "message": "path not found"}
                    })),
                )
                    .into_response()
            }
        }),
    );

    let (upstream_url, _h1) = bind_random_router(upstream).await;
    // 双模式配置：顺带钉住「任一命中」语义（.any）——若回归成 .all/.first，
    // 命中第二个模式时本测试变红
    let proxy_state = AppState::new(proxy_config_with_bounded_paths(
        &upstream_url,
        &["/not-this-one", "/v1/messages/count_tokens"],
    ));
    let (proxy_url, _h2) = bind_random_router(aproxy::proxy::router(proxy_state)).await;

    let client = local_client();
    // 显式超时包裹：若封顶回归（标志漏传/模式未命中/构造丢正则），请求会
    // 无限重试——本测试应快速失败并给出可读断言，而非挂死到 CI 超时
    let resp = tokio::time::timeout(
        Duration::from_secs(10),
        client
            .post(format!("{proxy_url}/v1/messages/count_tokens"))
            .json(&serde_json::json!({"model": "test"}))
            .send(),
    )
    .await
    .expect("受限路径应在 10s 内封顶透传（而非无限重试）")
    .unwrap();

    // 上游的 404 原样透传，客户端拿到真实终态：状态码与体保真，只多两个头，说明这是 aproxy
    // 放弃重试之后的最终结果
    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    assert_eq!(resp.headers()["x-aproxy-error"], "retry_exhausted");
    let request_id = resp.headers()["x-aproxy-request-id"]
        .to_str()
        .unwrap()
        .to_string();
    assert!(request_id.ends_with("-1"), "实例的第一个请求: {request_id}");
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(body["error"]["type"], "not_found_error");
    // 首轮 + 2 次零延迟重试 = 恰好 BOUNDED_RETRY_MAX_ATTEMPTS 次，不多不少
    assert_eq!(counter.load(Ordering::SeqCst), 3);
}

#[tokio::test]
async fn bounded_retry_path_recovers_within_cap() {
    let counter = Arc::new(AtomicUsize::new(0));
    let c2 = counter.clone();

    let upstream = Router::new().route(
        "/v1/messages/count_tokens",
        any(move |_req: axum::extract::Request| {
            let c = c2.clone();
            async move {
                let n = c.fetch_add(1, Ordering::SeqCst);
                if n < 2 {
                    (StatusCode::NOT_FOUND, "not found").into_response()
                } else {
                    (
                        StatusCode::OK,
                        axum::Json(serde_json::json!({"input_tokens": 42})),
                    )
                        .into_response()
                }
            }
        }),
    );

    let (upstream_url, _h1) = bind_random_router(upstream).await;
    let proxy_state = AppState::new(proxy_config_with_bounded_paths(
        &upstream_url,
        &["/v1/messages/count_tokens"],
    ));
    let (proxy_url, _h2) = bind_random_router(aproxy::proxy::router(proxy_state)).await;

    let client = local_client();
    let resp = client
        .post(format!("{proxy_url}/v1/messages/count_tokens"))
        .json(&serde_json::json!({"model": "test"}))
        .send()
        .await
        .unwrap();

    // 瞬时故障仍能在上限窗口内自愈：第 3 次尝试成功
    assert_eq!(resp.status(), 200);
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(body["input_tokens"], 42);
    assert_eq!(counter.load(Ordering::SeqCst), 3);
}

#[tokio::test]
async fn bounded_retry_path_keepalive_channel_ends_with_error_event() {
    let counter = Arc::new(AtomicUsize::new(0));
    let c2 = counter.clone();

    let upstream = Router::new().route(
        "/v1/messages/count_tokens",
        any(move |_req: axum::extract::Request| {
            let c = c2.clone();
            async move {
                c.fetch_add(1, Ordering::SeqCst);
                // 每次 404 都慢 700ms：三次尝试跨过 1s 的保活间隔，响应头已由
                // tick 以骨架提交——这时才轮到终态 error 事件（尚未提交时达上限
                // 是原样透传真实 404，见 bounded_retry_path_passes_through_real_
                // failure_before_commit）
                tokio::time::sleep(Duration::from_millis(700)).await;
                (StatusCode::NOT_FOUND, "not found").into_response()
            }
        }),
    );

    let (upstream_url, _h1) = bind_random_router(upstream).await;
    let mut cfg = proxy_config_with_bounded_paths(&upstream_url, &["/v1/messages/count_tokens"]);
    cfg.retry_rules[0].body = Some("not found".into());
    cfg.keepalive_interval_secs = 1;
    let proxy_state = AppState::new(cfg);
    let (proxy_url, _h2) = bind_random_router(aproxy::proxy::router(proxy_state)).await;

    let client = local_client();
    let resp = client
        .post(format!("{proxy_url}/v1/messages/count_tokens"))
        .header("accept", "text/event-stream")
        .json(&serde_json::json!({"stream": true}))
        .send()
        .await
        .unwrap();

    // 骨架 200 SSE 已提交；受限路径达上限后流必须终止于终态 error 事件，
    // 而不是永远只剩心跳。显式超时包裹：若回归成无限重试，此测试应快速
    // 失败并给出可读断言，而非挂死到 CI 超时
    assert_eq!(resp.status(), 200);
    let text = tokio::time::timeout(Duration::from_secs(10), resp.text())
        .await
        .expect("SSE 流应在受限路径达上限后以 error 事件终止（10s 内）")
        .unwrap();
    assert!(text.contains(": keepalive"), "应有保活心跳: {text}");
    assert!(
        text.contains("event: error"),
        "应以终态 error 事件收场: {text}"
    );
    // 终态事件的 data 是与错误体相同的 JSON
    let data = text
        .lines()
        .skip_while(|line| *line != "event: error")
        .nth(1)
        .and_then(|line| line.strip_prefix("data: "))
        .unwrap_or_else(|| panic!("event: error 之后应是 data 行: {text}"));
    let event: serde_json::Value = serde_json::from_str(data).unwrap();
    assert_eq!(event["type"], "error");
    assert_eq!(event["error"]["type"], "aproxy_retry_exhausted");
    let aproxy = &event["error"]["aproxy"];
    assert_eq!(aproxy["code"], "retry_exhausted");
    assert_eq!(aproxy["attempts"], 3);
    assert_eq!(aproxy["upstream_status"], 404, "应携带上游状态码: {text}");
    assert_eq!(aproxy["details"]["by"], "rule:1");
    assert_eq!(aproxy["details"]["last_code"], "upstream_status");
    assert!(
        aproxy["request_id"]
            .as_str()
            .is_some_and(|id| id.ends_with("-1"))
    );
    assert_eq!(counter.load(Ordering::SeqCst), 3);
}

#[tokio::test]
async fn unbounded_path_keeps_retrying_past_bounded_cap() {
    let counter = Arc::new(AtomicUsize::new(0));
    let c2 = counter.clone();

    // 配置了受限重试路径、但本请求路径不命中模式：必须继续无限重试。
    // 这条对照保证封顶只作用于命中配置模式的请求，没有被错误地全局化
    // （否则违背「无限重试」使命）
    let upstream = Router::new().route(
        "/v1/messages",
        any(move |_req: axum::extract::Request| {
            let c = c2.clone();
            async move {
                c.fetch_add(1, Ordering::SeqCst);
                (StatusCode::NOT_FOUND, "not found").into_response()
            }
        }),
    );

    let (upstream_url, _h1) = bind_random_router(upstream).await;
    let mut cfg = proxy_config_with_bounded_paths(&upstream_url, &["/v1/messages/count_tokens"]);
    cfg.max_retry_backoff_secs = 0; // 零退避，让重试轮次快速推进
    let proxy_state = AppState::new(cfg);
    let (proxy_url, _h2) = bind_random_router(aproxy::proxy::router(proxy_state)).await;

    let client = local_client();
    let task = tokio::spawn(async move {
        client
            .post(format!("{proxy_url}/v1/messages"))
            .json(&serde_json::json!({"model": "test"}))
            .send()
            .await
    });

    // 轮询等待上游调用数越过受限上限（> 3 次），证明该路径不受封顶约束
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while counter.load(Ordering::SeqCst) <= 3 {
        assert!(
            std::time::Instant::now() < deadline,
            "非受限路径应在 10s 内重试超过 3 次（实际 {} 次）",
            counter.load(Ordering::SeqCst)
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    task.abort();
}

#[tokio::test]
async fn bounded_retry_path_network_errors_not_capped() {
    // 不变量守护：受限路径上只有「上游有响应的失败」才封顶，网络错误仍无限
    // 重试（真正的瞬时类，且没有响应可供回放）。指向一个无人监听的端口制造
    // 确定性连接拒绝；若封顶被误加到 NetworkError 分支，重试会停在
    // retries_total == 2（通道内 attempt 2、3），永远到不了 4
    isolate_env_proxy();
    let dead_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dead_addr = dead_listener.local_addr().unwrap();
    drop(dead_listener); // 拿到端口后立即释放，制造确定性的连接拒绝

    let mut cfg = proxy_config_with_bounded_paths(
        &format!("http://{dead_addr}"),
        &["/v1/messages/count_tokens"],
    );
    cfg.max_retry_backoff_secs = 0;
    let proxy_state = AppState::new(cfg);
    let stats = proxy_state.stats.clone();
    let (proxy_url, _h2) = bind_random_router(aproxy::proxy::router(proxy_state)).await;

    let client = local_client();
    let task = tokio::spawn(async move {
        client
            .post(format!("{proxy_url}/v1/messages/count_tokens"))
            .json(&serde_json::json!({"model": "test"}))
            .send()
            .await
    });

    // 重试轮次越过「响应封顶」对应的轮数：retries_total ≥ 4 即总尝试 ≥ 5
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while stats.retries_total.load(Ordering::SeqCst) < 4 {
        assert!(
            std::time::Instant::now() < deadline,
            "受限路径的网络错误应继续重试，不受响应封顶约束（retries_total={}）",
            stats.retries_total.load(Ordering::SeqCst)
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    task.abort();
}

#[tokio::test]
async fn bounded_retry_keepalive_channel_network_errors_not_capped() {
    // 不变量守护（保活通道侧）：受限路径上网络错误不触发终态 error 事件、
    // 不封顶。保活通道正是流式主场景——若重构把封顶误加到它的 NetworkError
    // 分支，客户端会在第 3 次失败后收到 event: error 并断流，与「无限重试、
    // 不中断」的使命相反（无保活通道侧由 bounded_retry_path_network_errors_
    // not_capped 钉住，两条通道是独立代码路径）。
    isolate_env_proxy();
    let dead_listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let dead_addr = dead_listener.local_addr().unwrap();
    drop(dead_listener); // 拿到端口后立即释放，制造确定性的连接失败

    let mut cfg = proxy_config_with_bounded_paths(
        &format!("http://{dead_addr}"),
        &["/v1/messages/count_tokens"],
    );
    cfg.max_retry_backoff_secs = 0;
    let proxy_state = AppState::new(cfg);
    let stats = proxy_state.stats.clone();
    let (proxy_url, _h2) = bind_random_router(aproxy::proxy::router(proxy_state)).await;

    let client = local_client();
    let task = tokio::spawn(async move {
        let resp = client
            .post(format!("{proxy_url}/v1/messages/count_tokens"))
            .header("accept", "text/event-stream")
            .json(&serde_json::json!({"stream": true}))
            .send()
            .await
            .unwrap();
        resp.text().await.unwrap_or_default()
    });

    // 轮询等待重试轮次越过封顶（retries_total ≥ 4），期间流必须仍然存活：
    // 若误发终态 error 事件，流终止、任务完成，下方断言立即变红
    let deadline = std::time::Instant::now() + Duration::from_secs(20);
    while stats.retries_total.load(Ordering::SeqCst) < 4 {
        assert!(
            !task.is_finished(),
            "保活通道在受限路径的网络错误上不应终止流（重试未越过封顶轮数就已结束 = 误发 error 事件）"
        );
        assert!(
            std::time::Instant::now() < deadline,
            "20s 内重试未越过封顶轮数（retries_total={}）：连接失败过慢或封顶被误加",
            stats.retries_total.load(Ordering::SeqCst)
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(
        !task.is_finished(),
        "越过封顶轮数后流仍应存活（网络错误不发 error 事件）"
    );
    task.abort();
}

#[tokio::test]
async fn bounded_retry_exact_match_requires_query_in_pattern() {
    // 匹配语义：查询串不省略——不带通配的精准模式不命中带查询串的请求，
    // 该请求照旧无限重试（要命中带查询串的变体须用通配模式，见下一条）
    let counter = Arc::new(AtomicUsize::new(0));
    let c2 = counter.clone();

    let upstream = Router::new().route(
        "/v1/messages/count_tokens",
        any(move |_req: axum::extract::Request| {
            let c = c2.clone();
            async move {
                c.fetch_add(1, Ordering::SeqCst);
                (StatusCode::NOT_FOUND, "not found").into_response()
            }
        }),
    );

    let (upstream_url, _h1) = bind_random_router(upstream).await;
    let mut cfg = proxy_config_with_bounded_paths(&upstream_url, &["/v1/messages/count_tokens"]);
    cfg.max_retry_backoff_secs = 0;
    let proxy_state = AppState::new(cfg);
    let (proxy_url, _h2) = bind_random_router(aproxy::proxy::router(proxy_state)).await;

    let client = local_client();
    let task = tokio::spawn(async move {
        client
            .post(format!("{proxy_url}/v1/messages/count_tokens?beta=true"))
            .json(&serde_json::json!({"model": "test"}))
            .send()
            .await
    });

    // 轮询等待上游调用数越过封顶（> 3 次）：带查询串的请求未命中精准模式
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while counter.load(Ordering::SeqCst) <= 3 {
        assert!(
            std::time::Instant::now() < deadline,
            "精准模式不应命中带查询串的请求（实际已重试 {} 次）",
            counter.load(Ordering::SeqCst)
        );
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    task.abort();
}

#[tokio::test]
async fn bounded_retry_wildcard_pattern_matches_query() {
    // 通配模式命中带查询串的请求：`\?.*` 覆盖任意查询串，达上限即透传
    let counter = Arc::new(AtomicUsize::new(0));
    let c2 = counter.clone();

    let upstream = Router::new().route(
        "/v1/messages/count_tokens",
        any(move |_req: axum::extract::Request| {
            let c = c2.clone();
            async move {
                c.fetch_add(1, Ordering::SeqCst);
                (StatusCode::NOT_FOUND, "not found").into_response()
            }
        }),
    );

    let (upstream_url, _h1) = bind_random_router(upstream).await;
    let proxy_state = AppState::new(proxy_config_with_bounded_paths(
        &upstream_url,
        &["/v1/messages/count_tokens\\?.*"],
    ));
    let (proxy_url, _h2) = bind_random_router(aproxy::proxy::router(proxy_state)).await;

    let client = local_client();
    let resp = client
        .post(format!("{proxy_url}/v1/messages/count_tokens?beta=true"))
        .json(&serde_json::json!({"model": "test"}))
        .send()
        .await
        .unwrap();

    assert_eq!(resp.status(), StatusCode::NOT_FOUND);
    assert_eq!(counter.load(Ordering::SeqCst), 3);
}

// ---------------------------------------------------------------------------
// 2b. 压缩/二进制错误体触发重试，且日志预览不产生乱码
//
// 回归：上游（如 Cloudflare）曾返回 zstd 压缩的错误页，错误预览被
// from_utf8_lossy 渲染成整片乱码污染日志。现要求：二进制体仍重试（压缩体
// 不是可判定为成功的响应），预览输出为 hex 摘要。
// ---------------------------------------------------------------------------
#[tokio::test]
async fn retry_on_binary_error_body_and_clean_log_preview() {
    let counter = Arc::new(AtomicUsize::new(0));
    let c2 = counter.clone();

    let upstream = Router::new().route(
        "/v1/messages",
        any(move |_req: axum::extract::Request| {
            let c = c2.clone();
            async move {
                let n = c.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    // zstd magic 开头的伪压缩错误体（Content-Type 模糊）
                    let mut body = vec![0x28u8, 0xb5, 0x2f, 0xfd];
                    body.extend((0..100u8).map(|i| i.wrapping_mul(37)));
                    (StatusCode::BAD_GATEWAY, body).into_response()
                } else {
                    (
                        StatusCode::OK,
                        axum::Json(serde_json::json!({"content":"hello"})),
                    )
                        .into_response()
                }
            }
        }),
    );

    let (upstream_url, _h1) = bind_random_router(upstream).await;
    let proxy_state = AppState::new(proxy_config_for(&upstream_url));
    let (proxy_url, _h2) = bind_random_router(aproxy::proxy::router(proxy_state)).await;

    let client = local_client();
    let resp = client
        .post(format!("{}/v1/messages", proxy_url))
        .json(&serde_json::json!({"stream": false}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(body["content"], "hello");
    // 2 次调用 = 1 次压缩错误 + 1 次成功（压缩体按可重试状态码重试）
    assert_eq!(counter.load(Ordering::SeqCst), 2);
}

// ---------------------------------------------------------------------------
// 3. 流式暂存后原样回放：字节一致（重试期间的 : keepalive 为 SSE 注释，测试中需过滤后再比对）
// ---------------------------------------------------------------------------
#[tokio::test]
async fn stream_spool_then_replay_preserves_bytes() {
    // 构造一段典型 SSE 载荷
    let sse_payload: String = (0..20)
        .map(|i| format!("data: {{\"id\":{i},\"text\":\"chunk-{i}\"}}\n\n"))
        .collect::<String>()
        + "data: [DONE]\n\n";

    let payload_clone = sse_payload.clone();
    let upstream = Router::new().route(
        "/v1/stream",
        any(move |_req: axum::extract::Request| {
            let p = payload_clone.clone();
            async move {
                let mut headers = HeaderMap::new();
                headers.insert(
                    axum::http::header::CONTENT_TYPE,
                    HeaderValue::from_static("text/event-stream"),
                );
                // 直接返回完整 body，代理侧会 spool 后分块回放
                (StatusCode::OK, headers, p).into_response()
            }
        }),
    );

    let (upstream_url, _h1) = bind_random_router(upstream).await;
    let proxy_state = AppState::new(proxy_config_for(&upstream_url));
    let (proxy_url, _h2) = bind_random_router(aproxy::proxy::router(proxy_state)).await;

    let client = local_client();
    let resp = client
        .get(format!("{}/v1/stream", proxy_url))
        .header("Accept", "text/event-stream")
        .send()
        .await
        .unwrap();

    assert_eq!(resp.status(), 200);
    assert!(
        resp.headers()
            .get(reqwest::header::CONTENT_TYPE)
            .unwrap()
            .to_str()
            .unwrap()
            .contains("text/event-stream")
    );

    let bytes = resp.bytes().await.unwrap();
    let text = String::from_utf8_lossy(&bytes);
    // 过滤 SSE 注释保活行（如 ": keepalive" / ": connected"），保证与上游字节语义一致
    let filtered: String = text
        .lines()
        .filter(|l| !l.starts_with(':'))
        .map(|l| format!("{l}\n"))
        .collect();
    // 重新以 SSE 空行语义比对：过滤后应还原为原始 data 行序列
    // 原始 payload 已是 data 行+空行，直接比对过滤后的 data 行拼接
    let expected_filtered: String = sse_payload
        .lines()
        .filter(|l| !l.starts_with(':'))
        .map(|l| format!("{l}\n"))
        .collect();
    assert_eq!(filtered, expected_filtered);
}

// ---------------------------------------------------------------------------
// 4. 流式内容中的错误 data 行触发重试
// ---------------------------------------------------------------------------
#[tokio::test]
async fn stream_error_data_triggers_retry() {
    let counter = Arc::new(AtomicUsize::new(0));
    let c2 = counter.clone();

    let bad_sse = "data: {\"type\":\"content_block_delta\",\"text\":\"hi\"}\n\ndata: {\"type\":\"error\",\"error\":{\"type\":\"overloaded\"}}\n\n";
    let good_sse =
        "data: {\"type\":\"content_block_delta\",\"text\":\"hello\"}\n\ndata: [DONE]\n\n";

    let upstream = Router::new().route(
        "/v1/stream",
        any(move |_req: axum::extract::Request| {
            let c = c2.clone();
            async move {
                let n = c.fetch_add(1, Ordering::SeqCst);
                let mut headers = HeaderMap::new();
                headers.insert(
                    axum::http::header::CONTENT_TYPE,
                    HeaderValue::from_static("text/event-stream"),
                );
                if n == 0 {
                    (StatusCode::OK, headers, bad_sse.to_string()).into_response()
                } else {
                    (StatusCode::OK, headers, good_sse.to_string()).into_response()
                }
            }
        }),
    );

    let (upstream_url, _h1) = bind_random_router(upstream).await;
    let proxy_state = AppState::new(proxy_config_for(&upstream_url));
    let (proxy_url, _h2) = bind_random_router(aproxy::proxy::router(proxy_state)).await;

    let client = local_client();
    let resp = client
        .get(format!("{}/v1/stream", proxy_url))
        .send()
        .await
        .unwrap();

    assert_eq!(resp.status(), 200);
    let body = resp.text().await.unwrap();
    assert_eq!(body, good_sse);
    assert_eq!(counter.load(Ordering::SeqCst), 2);
}

/// HTTP 成功不等于生成成功。第一次只在事件里报错；第二次正常结束，
/// 不得再重试，更不能把两次尝试的内容拼给客户端。
#[tokio::test]
async fn retry_failed_sse_events_in_memory_and_on_disk() {
    const GOOD: &str = "data: {\"type\":\"response.completed\",\"response\":{\"error\":null}}\n\n";
    let mut missed = Vec::new();
    for (name, event) in [
        ("bom", "\u{feff}data: {\"error\":\"busy\"}\n\n"),
        ("cr", ": ping\r\rdata: {\"type\":\"error\"}\r\r"),
        (
            "multi",
            "data: {\r\ndata: \"error\":\"busy\"\r\ndata: }\r\n\r\n",
        ),
        (
            "failed",
            "event: response.failed\ndata: {\"type\":\"response.failed\",\"response\":{\"status\":\"failed\",\"error\":{\"code\":\"server_error\"}}}\n\n",
        ),
    ] {
        for disk in [false, true] {
            let attempts = Arc::new(AtomicUsize::new(0));
            let count = attempts.clone();
            // 用注释把失败响应撑过落盘阈值，BOM 必须始终位于整个流开头。
            let mut first = event.to_owned();
            if disk {
                first.push_str(&": padding\n".repeat(110_000));
            }
            let first = Bytes::from(first);
            let upstream = Router::new().route(
                "/stream",
                any(move || {
                    let body = if count.fetch_add(1, Ordering::SeqCst) == 0 {
                        first.clone()
                    } else {
                        Bytes::from_static(GOOD.as_bytes())
                    };
                    async move { ([("content-type", "text/event-stream")], body) }
                }),
            );
            let (url, server) = bind_random_router(upstream).await;
            let spool = tempfile::tempdir().unwrap();
            let mut cfg = proxy_config_for(&url);
            cfg.spool_dir_override = Some(spool.path().to_owned());
            let (proxy, instance) =
                bind_random_router(aproxy::proxy::router(AppState::new(cfg))).await;
            let reply = local_client()
                .get(format!("{proxy}/stream"))
                .timeout(Duration::from_secs(10))
                .send()
                .await
                .unwrap();
            assert_eq!(reply.status(), 200);
            let bytes = reply.bytes().await.unwrap();
            let calls = attempts.load(Ordering::SeqCst);
            if calls != 2 || bytes != GOOD {
                missed.push((name, disk, calls, bytes.len()));
            }
            instance.abort();
            server.abort();
        }
    }
    assert!(
        missed.is_empty(),
        "事件、是否落盘、上游次数、收到字节：{missed:?}"
    );
}

// ---------------------------------------------------------------------------
// 5. 普通成功透传：状态与头完整透传
// ---------------------------------------------------------------------------
#[tokio::test]
async fn passthrough_success() {
    let upstream = Router::new().route(
        "/v1/ping",
        get(|| async {
            let mut headers = HeaderMap::new();
            headers.insert("x-custom", HeaderValue::from_static("abc"));
            (
                StatusCode::OK,
                headers,
                axum::Json(serde_json::json!({"pong":1})),
            )
                .into_response()
        }),
    );
    let (upstream_url, _h1) = bind_random_router(upstream).await;
    let proxy_state = AppState::new(proxy_config_for(&upstream_url));
    let (proxy_url, _h2) = bind_random_router(aproxy::proxy::router(proxy_state)).await;

    let client = local_client();
    let resp = client
        .get(format!("{}/v1/ping", proxy_url))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    assert_eq!(resp.headers().get("x-custom").unwrap(), "abc");
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(body["pong"], 1);
}

// ---------------------------------------------------------------------------
// 6. /health 已不再是代理侧健康检查，完整透传到上游
// ---------------------------------------------------------------------------
#[tokio::test]
async fn health_is_proxied() {
    let upstream = Router::new().fallback(any(|| async {
        (
            StatusCode::OK,
            axum::Json(serde_json::json!({"upstream": "health"})),
        )
            .into_response()
    }));
    let (upstream_url, _h1) = bind_random_router(upstream).await;
    let proxy_state = AppState::new(proxy_config_for(&upstream_url));
    let (proxy_url, _h2) = bind_random_router(aproxy::proxy::router(proxy_state)).await;

    let client = local_client();
    let resp = client
        .get(format!("{}/health", proxy_url))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(body["upstream"], "health");
}

// ---------------------------------------------------------------------------
// 7. 4xx 亦重试：原型阶段所有错误状态码均视为可重试（符合“易发生的报错都重试”）
//    上游先返回 429/401，再成功，验证 4xx 重试链路
// ---------------------------------------------------------------------------
#[tokio::test]
async fn retry_on_4xx_then_success() {
    let counter = Arc::new(AtomicUsize::new(0));
    let c2 = counter.clone();
    let upstream = Router::new().route(
        "/v1/auth",
        any(move |_req: axum::extract::Request| {
            let c = c2.clone();
            async move {
                let n = c.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    (StatusCode::TOO_MANY_REQUESTS, "rate limited").into_response()
                } else if n == 1 {
                    (
                        StatusCode::UNAUTHORIZED,
                        axum::Json(serde_json::json!({"error":"unauthorized"})),
                    )
                        .into_response()
                } else {
                    (StatusCode::OK, axum::Json(serde_json::json!({"ok": true}))).into_response()
                }
            }
        }),
    );
    let (upstream_url, _h1) = bind_random_router(upstream).await;
    let proxy_state = AppState::new(proxy_config_for(&upstream_url));
    let (proxy_url, _h2) = bind_random_router(aproxy::proxy::router(proxy_state)).await;

    let client = local_client();
    let resp = client
        .get(format!("{}/v1/auth", proxy_url))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(body["ok"], true);
    assert_eq!(counter.load(Ordering::SeqCst), 3);
}

use axum::response::IntoResponse;

// ---------------------------------------------------------------------------
// 8. 保活心跳：SSE 客户端在重试期间收到 : keepalive 注释
// ---------------------------------------------------------------------------
#[tokio::test]
async fn keepalive_during_retry() {
    let counter = Arc::new(AtomicUsize::new(0));
    let c2 = counter.clone();
    let upstream = Router::new().route(
        "/v1/slow",
        any(move |_req: axum::extract::Request| {
            let c = c2.clone();
            async move {
                let n = c.fetch_add(1, Ordering::SeqCst);
                if n < 1 {
                    // 失败本身慢过一个保活间隔（1s）：响应头在这次尝试期间由 tick
                    // 以骨架提交，重试才发生在已提交的响应里。（「需要重试」本身
                    // 不触发提交——失败后下一轮很快成功的请求走保真快速路径，见
                    // keepalive_quick_retry_success_keeps_real_upstream_head）
                    tokio::time::sleep(Duration::from_millis(1500)).await;
                    (StatusCode::INTERNAL_SERVER_ERROR, "overloaded").into_response()
                } else {
                    let mut headers = HeaderMap::new();
                    headers.insert(
                        axum::http::header::CONTENT_TYPE,
                        HeaderValue::from_static("text/event-stream"),
                    );
                    (
                        StatusCode::OK,
                        headers,
                        "data: {\"ok\":true}\n\ndata: [DONE]\n\n",
                    )
                        .into_response()
                }
            }
        }),
    );
    let (upstream_url, _h1) = bind_random_router(upstream).await;
    // 缩短保活间隔以加速测试
    let mut cfg = proxy_config_for(&upstream_url);
    cfg.keepalive_interval_secs = 1;
    let proxy_state = AppState::new(cfg);
    let (proxy_url, _h2) = bind_random_router(aproxy::proxy::router(proxy_state)).await;

    let client = local_client();
    let resp = client
        .get(format!("{}/v1/slow", proxy_url))
        .header("Accept", "text/event-stream")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body = resp.text().await.unwrap();
    // SSE 保活注释不应影响最终内容，且应出现在流中
    assert!(body.contains("data: {\"ok\":true}"));
    assert!(body.contains("data: [DONE]"));
    // 测试名称所声称的两个前提必须被验证：心跳确实发过、重试确实发生
    assert!(
        body.contains(": keepalive"),
        "重试期间应收到 : keepalive 心跳注释"
    );
    assert_eq!(
        counter.load(Ordering::SeqCst),
        2,
        "应恰好两次上游尝试（首次 500 + 重试成功）"
    );
}

#[tokio::test]
async fn keepalive_heartbeat_is_configurable() {
    // 心跳字节按 keepalive_heartbeat 原样写出（这里是一个完整的 ping 事件），
    // 默认注释不再出现；回放的上游事件紧跟在心跳之后、各自独立
    let upstream = Router::new().route(
        "/v1/slow",
        any(|| async {
            tokio::time::sleep(Duration::from_millis(1500)).await;
            let mut headers = HeaderMap::new();
            headers.insert(
                axum::http::header::CONTENT_TYPE,
                HeaderValue::from_static("text/event-stream"),
            );
            (StatusCode::OK, headers, "data: {\"ok\":true}\n\n").into_response()
        }),
    );
    let (upstream_url, _h1) = bind_random_router(upstream).await;
    let mut cfg = proxy_config_for(&upstream_url);
    cfg.keepalive_interval_secs = 1;
    cfg.keepalive_heartbeat = Some("event: ping\ndata: {}\n\n".to_string());
    let (proxy_url, _h2) = bind_random_router(aproxy::proxy::router(AppState::new(cfg))).await;

    let body = local_client()
        .get(format!("{}/v1/slow", proxy_url))
        .header("Accept", "text/event-stream")
        .send()
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert!(
        body.starts_with("event: ping\ndata: {}\n\n"),
        "提交骨架后的首个心跳应是配置的字节: {body:?}"
    );
    assert!(!body.contains(": keepalive"), "默认注释不应出现: {body:?}");
    assert!(
        body.ends_with("\n\ndata: {\"ok\":true}\n\n"),
        "上游事件应在心跳之后独立回放: {body:?}"
    );
}

// ---------------------------------------------------------------------------
// 9. 头覆盖：api_key 快捷 + override/extra
// ---------------------------------------------------------------------------
#[tokio::test]
async fn header_override_and_extra() {
    let upstream = Router::new().route(
        "/v1/echo",
        any(|req: axum::extract::Request| async move {
            let auth = req
                .headers()
                .get("authorization")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .to_string();
            let extra = req
                .headers()
                .get("x-extra")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .to_string();
            let ov = req
                .headers()
                .get("x-override")
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .to_string();
            axum::Json(serde_json::json!({"auth": auth, "extra": extra, "ov": ov})).into_response()
        }),
    );
    let (upstream_url, _h1) = bind_random_router(upstream).await;
    let mut cfg = proxy_config_for(&upstream_url);
    cfg.api_key = Some("sk-test123".to_string());
    cfg.extra_headers
        .insert("x-extra".to_string(), "from-config".to_string());
    cfg.override_headers
        .insert("x-override".to_string(), "forced".to_string());
    let proxy_state = AppState::new(cfg);
    let (proxy_url, _h2) = bind_random_router(aproxy::proxy::router(proxy_state)).await;

    let client = local_client();
    let resp = client
        .get(format!("{}/v1/echo", proxy_url))
        .header("x-override", "client-value")
        .header("x-extra", "client-extra")
        .send()
        .await
        .unwrap();
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(body["auth"], "Bearer sk-test123");
    // override 无条件覆盖
    assert_eq!(body["ov"], "forced");
    // extra 仅在缺失时追加，客户端已带则保留客户端值
    assert_eq!(body["extra"], "client-extra");

    // 第二次：客户端未带 x-extra，应由 config 补上
    let resp2 = client
        .get(format!("{}/v1/echo", proxy_url))
        .send()
        .await
        .unwrap();
    let body2: serde_json::Value = resp2.json().await.unwrap();
    assert_eq!(body2["extra"], "from-config");
}

// ---------------------------------------------------------------------------
// 10. 配置代理：上游请求经配置的 HTTP 代理转发，路径与查询串完整透传
// ---------------------------------------------------------------------------
#[tokio::test]
async fn proxy_config_routes_through_proxy() {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::net::{TcpListener, TcpStream};

    // 本地上游：回显所请求的路径与查询串
    let upstream = Router::new().fallback(any(|req: axum::extract::Request| async move {
        let path = req
            .uri()
            .path_and_query()
            .map(|pq| pq.as_str())
            .unwrap_or("/")
            .to_string();
        axum::Json(serde_json::json!({"ok": true, "path": path})).into_response()
    }));
    let (upstream_url, _h1) = bind_random_router(upstream).await;
    let upstream_host = upstream_url.trim_start_matches("http://").to_string();

    // 微型 HTTP 代理：接收“绝对 URI”形式的代理请求（GET http://host:port/path HTTP/1.1），
    // 剥离绝对 URL 为 path+query 后转发给目标并回传响应；记录被命中的次数
    let proxy_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy_addr = proxy_listener.local_addr().unwrap();
    let proxy_hits = Arc::new(AtomicUsize::new(0));

    let ph = proxy_hits.clone();
    let uh = upstream_host.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = proxy_listener.accept().await else {
                break;
            };
            let ph = ph.clone();
            let uh = uh.clone();
            tokio::spawn(async move {
                let mut line = String::new();
                let mut reader = BufReader::new(&mut stream);
                if reader.read_line(&mut line).await.unwrap_or(0) == 0 {
                    return;
                }
                let parts: Vec<&str> = line.split_whitespace().collect();
                if parts.len() < 2 {
                    return;
                }
                let absolute_url = parts[1].to_string();
                // 读头直到空行，仅验证代理确实收到了请求
                loop {
                    let mut header = String::new();
                    if reader.read_line(&mut header).await.unwrap_or(0) == 0 {
                        return;
                    }
                    if header == "\r\n" || header == "\n" {
                        break;
                    }
                }
                drop(reader);

                ph.fetch_add(1, Ordering::SeqCst);

                let Ok(url) = url::Url::parse(&absolute_url) else {
                    return;
                };
                let path = url.path().to_string();
                let query = url.query().map(|q| format!("?{q}")).unwrap_or_default();
                let req_head = format!(
                    "GET {path}{query} HTTP/1.1\r\nHost: {uh}\r\nConnection: close\r\n\r\n"
                );

                let Ok(mut up) = TcpStream::connect(&uh).await else {
                    return;
                };
                if up.write_all(req_head.as_bytes()).await.is_err() {
                    return;
                }
                // 双向转发：上游响应回给客户端
                let (mut up_r, mut up_w) = up.split();
                let (mut cli_r, mut cli_w) = stream.split();
                let _ = tokio::io::copy(&mut up_r, &mut cli_w).await;
                let _ = tokio::io::copy(&mut cli_r, &mut up_w).await;
            });
        }
    });

    // aProxy 配置走该代理（显式代理会关闭系统/环境变量代理）
    let mut cfg = proxy_config_for(&upstream_url);
    cfg.proxy = Some(format!("http://{proxy_addr}"));
    let proxy_state = AppState::new(cfg);
    let (aproxy_url, _h3) = bind_random_router(aproxy::proxy::router(proxy_state)).await;

    // 测试客户端直连 aProxy，避免被环境变量代理干扰
    let client = local_client();
    let resp = client
        .get(format!("{aproxy_url}/v1/deep/path?q=1"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(body["ok"], true);
    // 路径与查询串经代理后完整透传
    assert_eq!(body["path"], "/v1/deep/path?q=1");
    // 请求确实经过了配置的代理
    assert_eq!(proxy_hits.load(Ordering::SeqCst), 1);
}

// ---------------------------------------------------------------------------
// 11. 重试时原样重放请求体：上游两次尝试读到的请求体字节完全一致
// ---------------------------------------------------------------------------
#[tokio::test]
async fn request_body_replayed_on_retry() {
    // 记录每次上游尝试实际读到的请求体
    let body_log = Arc::new(Mutex::new(Vec::<Bytes>::new()));
    let counter = Arc::new(AtomicUsize::new(0));

    let bl = body_log.clone();
    let c = counter.clone();
    let upstream = Router::new().route(
        "/v1/echo",
        post(move |req: axum::extract::Request| {
            let bl = bl.clone();
            let c = c.clone();
            async move {
                let n = c.fetch_add(1, Ordering::SeqCst);
                // 读取完整请求体并记录，验证重试时是否原样重放
                let bytes = axum::body::to_bytes(req.into_body(), 10 * 1024 * 1024)
                    .await
                    .unwrap();
                bl.lock().unwrap().push(bytes);
                // 首次返回 500 触发重试，第二次成功
                if n == 0 {
                    (StatusCode::INTERNAL_SERVER_ERROR, "upstream overloaded").into_response()
                } else {
                    (StatusCode::OK, "ok").into_response()
                }
            }
        }),
    );

    let (upstream_url, _h1) = bind_random_router(upstream).await;
    let proxy_state = AppState::new(proxy_config_for(&upstream_url));
    let (proxy_url, _h2) = bind_random_router(aproxy::proxy::router(proxy_state)).await;

    // 客户端直连 aProxy，避免被环境变量代理干扰
    let client = local_client();
    let payload = serde_json::json!({"model": "test", "prompt": "你好，世界"});
    let resp = client
        .post(format!("{proxy_url}/v1/echo"))
        .json(&payload)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    // 恰好两次上游尝试（首次 500 + 第二次成功）
    assert_eq!(counter.load(Ordering::SeqCst), 2);
    let log = body_log.lock().unwrap();
    assert_eq!(log.len(), 2);
    // 两次尝试收到的请求体字节完全一致（重试原样重放）
    assert_eq!(log[0], log[1]);
    // 且等于客户端实际发送的 JSON 字节
    let expected = serde_json::to_vec(&payload).unwrap();
    assert_eq!(log[0].as_ref(), expected.as_slice());
}

// ---------------------------------------------------------------------------
// 12. 配置的代理用户名/密码：reqwest 向代理发送 Proxy-Authorization: Basic ...
// ---------------------------------------------------------------------------
#[tokio::test]
async fn proxy_basic_auth_sent() {
    use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};
    use tokio::net::{TcpListener, TcpStream};

    // 本地上游：返回成功即可
    let upstream = Router::new().fallback(any(|| async {
        (StatusCode::OK, axum::Json(serde_json::json!({"ok": true}))).into_response()
    }));
    let (upstream_url, _h1) = bind_random_router(upstream).await;
    let upstream_host = upstream_url.trim_start_matches("http://").to_string();

    // 微型 HTTP 代理：参考 proxy_config_routes_through_proxy 的写法，额外在
    // 读请求头循环中捕获 Proxy-Authorization 行的值到共享变量
    let proxy_listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let proxy_addr = proxy_listener.local_addr().unwrap();
    let captured_auth = Arc::new(Mutex::new(None::<String>));

    let ca = captured_auth.clone();
    let uh = upstream_host.clone();
    tokio::spawn(async move {
        loop {
            let Ok((mut stream, _)) = proxy_listener.accept().await else {
                break;
            };
            let ca = ca.clone();
            let uh = uh.clone();
            tokio::spawn(async move {
                let mut line = String::new();
                let mut reader = BufReader::new(&mut stream);
                if reader.read_line(&mut line).await.unwrap_or(0) == 0 {
                    return;
                }
                let parts: Vec<&str> = line.split_whitespace().collect();
                if parts.len() < 2 {
                    return;
                }
                let absolute_url = parts[1].to_string();
                // 读头直到空行，大小写不敏感捕获 Proxy-Authorization 的值
                loop {
                    let mut header = String::new();
                    if reader.read_line(&mut header).await.unwrap_or(0) == 0 {
                        return;
                    }
                    if header == "\r\n" || header == "\n" {
                        break;
                    }
                    // 仅对头名做大小写不敏感比较，值原样保留（base64 区分大小写）
                    if let Some(idx) = header.find(':')
                        && header[..idx]
                            .trim()
                            .eq_ignore_ascii_case("proxy-authorization")
                    {
                        *ca.lock().unwrap() = Some(header[idx + 1..].trim().to_string());
                    }
                }
                drop(reader);

                let Ok(url) = url::Url::parse(&absolute_url) else {
                    return;
                };
                let path = url.path().to_string();
                let query = url.query().map(|q| format!("?{q}")).unwrap_or_default();
                let req_head = format!(
                    "GET {path}{query} HTTP/1.1\r\nHost: {uh}\r\nConnection: close\r\n\r\n"
                );

                let Ok(mut up) = TcpStream::connect(&uh).await else {
                    return;
                };
                if up.write_all(req_head.as_bytes()).await.is_err() {
                    return;
                }
                // 双向转发：上游响应回给客户端
                let (mut up_r, mut up_w) = up.split();
                let (mut cli_r, mut cli_w) = stream.split();
                let _ = tokio::io::copy(&mut up_r, &mut cli_w).await;
                let _ = tokio::io::copy(&mut cli_r, &mut up_w).await;
            });
        }
    });

    // aProxy 配置走该代理，并单独配置代理用户名/密码
    let mut cfg = proxy_config_for(&upstream_url);
    cfg.proxy = Some(format!("http://{proxy_addr}"));
    cfg.proxy_username = Some("alice".to_string());
    cfg.proxy_password = Some("secret".to_string());
    let proxy_state = AppState::new(cfg);
    let (aproxy_url, _h3) = bind_random_router(aproxy::proxy::router(proxy_state)).await;

    // 测试客户端直连 aProxy，避免被环境变量代理干扰
    let client = local_client();
    let resp = client
        .get(format!("{aproxy_url}/v1/ping"))
        .send()
        .await
        .unwrap();

    // 请求成功透传（上游返回 200）
    assert_eq!(resp.status(), 200);
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(body["ok"], true);

    // 代理确实收到了 Proxy-Authorization: Basic base64(alice:secret)
    // base64 值 "YWxpY2U6c2VjcmV0" 已用 PowerShell 验证
    let captured = captured_auth.lock().unwrap();
    assert_eq!(captured.as_deref(), Some("Basic YWxpY2U6c2VjcmV0"));
}

// ---------------------------------------------------------------------------
// 15. 客户端断开 → 后台任务立即中止：上游计数停滞（计费保护）
//
// keepalive 通道下上游持续 429，客户端读到首个心跳后主动断开。
// 断开后后台任务必须退出：不再发起新的上游请求，in-flight 的请求也被 select 竞速丢弃。
//
// 观测窗口必须覆盖完整退避周期（attempt4 起 5s、10s…）：断开通常发生在
// 5s 退避间隙内，过短的窗口即使删除断开保护计数也自然停滞，测试失去区分度。
// 用请求时间戳断言「断开时刻（+余量）之后没有任何新请求」。
// ---------------------------------------------------------------------------
#[tokio::test]
async fn client_disconnect_stops_upstream_requests() {
    let counter = Arc::new(AtomicUsize::new(0));
    let stamps: Arc<Mutex<Vec<std::time::Instant>>> = Arc::new(Mutex::new(Vec::new()));
    let c2 = counter.clone();
    let s2 = stamps.clone();
    let upstream = Router::new().route(
        "/v1/slow",
        any(move |_req: axum::extract::Request| {
            let c = c2.clone();
            let s = s2.clone();
            async move {
                c.fetch_add(1, Ordering::SeqCst);
                s.lock().unwrap().push(std::time::Instant::now());
                // 永远 429：迫使代理进入无限重试
                (StatusCode::TOO_MANY_REQUESTS, "rate limited").into_response()
            }
        }),
    );
    let (upstream_url, _h1) = bind_random_router(upstream).await;
    let mut cfg = proxy_config_for(&upstream_url);
    cfg.keepalive_interval_secs = 1;
    let proxy_state = AppState::new(cfg);
    let (proxy_url, _h2) = bind_random_router(aproxy::proxy::router(proxy_state)).await;

    let client = local_client();
    let resp = client
        .get(format!("{}/v1/slow", proxy_url))
        .header("Accept", "text/event-stream")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200, "keepalive 骨架应立即返回 200");

    // 读到首个 ": keepalive" 心跳（证明后台任务在跑）后立即断开
    use futures_util::StreamExt;
    let mut stream = resp.bytes_stream();
    let mut buf: Vec<u8> = Vec::new();
    while let Some(chunk) = stream.next().await {
        buf.extend_from_slice(&chunk.unwrap());
        if String::from_utf8_lossy(&buf).contains(": keepalive") {
            break;
        }
    }
    assert!(!buf.is_empty(), "断开前应已收到心跳字节");
    drop(stream); // bytes_stream 借用 resp，先 drop 流再随作用域 drop resp → 连接断开

    // 断开后的首次重试窗口：select 竞速应拦下 in-flight 与后续尝试
    let c_at_disconnect = counter.load(Ordering::SeqCst);
    let disconnected_at = std::time::Instant::now();
    // 覆盖断开后的两个退避周期（5s + 10s）：若保护失效，5s 退避结束后的
    // attempt4 必然产生新请求并落入窗口
    tokio::time::sleep(Duration::from_secs(17)).await;
    // 1.5s 为调度余量；保护失效场景的新请求出现在断开 +5s 处，远超余量
    let leaks = stamps
        .lock()
        .unwrap()
        .iter()
        .filter(|&&t| t >= disconnected_at + Duration::from_millis(1500))
        .count();
    assert_eq!(
        leaks, 0,
        "断开后不得发起新的上游请求（计费保护），断开时计数={c_at_disconnect}"
    );
}

// ---------------------------------------------------------------------------
// 16. 超过 max_body_mb 的请求体 → 413（显式设小上限；默认 128 MB 太大，
//     真发 128MiB+1 的测试体既慢又会触发上游/客户端的其他上限）
// ---------------------------------------------------------------------------
#[tokio::test]
async fn oversized_request_returns_413() {
    let upstream = Router::new().route("/v1/x", any(|| async { "ok" }));
    let (upstream_url, _h1) = bind_random_router(upstream).await;
    let mut cfg = proxy_config_for(&upstream_url);
    cfg.max_body_mb = Some(1); // 1 MiB 上限
    let proxy_state = AppState::new(cfg);
    let (proxy_url, _h2) = bind_random_router(aproxy::proxy::router(proxy_state)).await;

    // 远大于上限：客户端在代理判定超限时还在上传。代理若不先读完剩余请求体就回
    // 413 并关连接，客户端收到的是连接复位，读不到 413（修复前 Windows 上必现）
    let big = vec![b'a'; 32 * 1024 * 1024];
    let client = local_client();
    let resp = client
        .post(format!("{proxy_url}/v1/x"))
        .body(big)
        .send()
        .await
        .unwrap();
    let aproxy = expect_aproxy_error(resp, 413, "request_too_large").await;
    assert_eq!(aproxy["details"]["limit_bytes"], 1024 * 1024);
    assert_eq!(aproxy["attempts"], 0, "没有发往上游");
}

// ---------------------------------------------------------------------------
// 16a. 超限后「读完再拒」有上限：客户端声明 32 MiB、发了 2 MiB 就停住（连接不关）
//      ——代理不能一直等剩下的请求体，空闲上限一到照常回 413
// ---------------------------------------------------------------------------
#[tokio::test]
async fn oversized_request_from_a_stalled_client_still_gets_413() {
    use tokio::io::{AsyncReadExt as _, AsyncWriteExt as _};
    let upstream = Router::new().route("/v1/x", any(|| async { "ok" }));
    let (upstream_url, _h1) = bind_random_router(upstream).await;
    let mut cfg = proxy_config_for(&upstream_url);
    cfg.max_body_mb = Some(1);
    let (proxy_url, _h2) = bind_random_router(aproxy::proxy::router(AppState::new(cfg))).await;

    let addr = proxy_url.trim_start_matches("http://").to_string();
    let mut sock = tokio::net::TcpStream::connect(&addr).await.unwrap();
    let head = format!(
        "POST /v1/x HTTP/1.1\r\nhost: {addr}\r\ncontent-length: {}\r\n\r\n",
        32 * 1024 * 1024
    );
    sock.write_all(head.as_bytes()).await.unwrap();
    sock.write_all(&vec![b'a'; 2 * 1024 * 1024]).await.unwrap();
    sock.flush().await.unwrap();

    let started = std::time::Instant::now();
    let mut buf = [0u8; 64];
    let n = tokio::time::timeout(Duration::from_secs(8), sock.read(&mut buf))
        .await
        .expect("停住的客户端也应在读完上限到了之后收到响应")
        .unwrap();
    let text = String::from_utf8_lossy(&buf[..n]).to_string();
    assert!(text.starts_with("HTTP/1.1 413"), "实际响应: {text:?}");
    assert!(
        started.elapsed() < Duration::from_secs(6),
        "应在空闲上限（2 秒）附近回应，实际等了 {:?}",
        started.elapsed()
    );
}

// ---------------------------------------------------------------------------
// 16b. 大请求体走磁盘缓存（disk_cache 默认开）：> 1 MiB 驻留阈值的请求体
//      溢写临时文件，上游收到的字节必须与发送完全一致（重试重放路径同样
//      从文件流式读取），且请求结束后临时文件被清理
// ---------------------------------------------------------------------------
#[tokio::test]
async fn large_request_body_spools_to_disk_and_replays() {
    use tempfile::TempDir;

    let received = Arc::new(Mutex::new(Vec::<u8>::new()));
    let received_clone = received.clone();
    let upstream = Router::new().route(
        "/v1/upload",
        any(move |req: axum::extract::Request| {
            let received = received_clone.clone();
            async move {
                let bytes = axum::body::to_bytes(req.into_body(), 8 * 1024 * 1024)
                    .await
                    .unwrap();
                received.lock().unwrap().extend_from_slice(&bytes);
                (StatusCode::OK, "stored").into_response()
            }
        }),
    );
    let (upstream_url, _h1) = bind_random_router(upstream).await;

    // spool 目录注入 tempdir：断言临时文件生命周期（请求结束后目录应为空）
    let spool_dir = TempDir::new().unwrap();
    let mut cfg = proxy_config_for(&upstream_url);
    cfg.spool_dir_override = Some(spool_dir.path().to_path_buf());
    let proxy_state = AppState::new(cfg);
    let (proxy_url, _h2) = bind_random_router(aproxy::proxy::router(proxy_state)).await;

    // 2 MiB：超过 1 MiB 驻留阈值，必然溢写磁盘
    let big: Vec<u8> = (0..2 * 1024 * 1024).map(|i| (i % 251) as u8).collect();
    let client = local_client();
    let resp = client
        .post(format!("{proxy_url}/v1/upload"))
        .body(big.clone())
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    assert_eq!(
        received.lock().unwrap().as_slice(),
        &big,
        "上游收到的字节必须与发送一致"
    );
    // 请求结束（RequestBody Drop）后临时文件应已清理
    let leftover: Vec<_> = std::fs::read_dir(spool_dir.path())
        .unwrap()
        .filter_map(Result::ok)
        .collect();
    assert!(
        leftover.is_empty(),
        "请求结束后 spool 目录不应残留临时文件: {:?}",
        leftover.iter().map(|e| e.path()).collect::<Vec<_>>()
    );
}

// ---------------------------------------------------------------------------
// 16c. 大响应走磁盘缓存：> 1 MiB 的响应 spool 溢写，客户端收到的字节必须
//      与上游完全一致（回放从临时文件流式读出），结束后无残留
// ---------------------------------------------------------------------------
#[tokio::test]
async fn large_response_spools_to_disk_and_replays() {
    use tempfile::TempDir;

    // 3 MiB 伪随机（避免可压缩）SSE 载荷
    let payload: Vec<u8> = (0..3 * 1024 * 1024).map(|i| (i % 251) as u8).collect();
    let payload_clone = payload.clone();
    let upstream = Router::new().route(
        "/v1/large",
        any(move || {
            let payload = payload_clone.clone();
            async move { (StatusCode::OK, payload).into_response() }
        }),
    );
    let (upstream_url, _h1) = bind_random_router(upstream).await;

    let spool_dir = TempDir::new().unwrap();
    let mut cfg = proxy_config_for(&upstream_url);
    cfg.spool_dir_override = Some(spool_dir.path().to_path_buf());
    let proxy_state = AppState::new(cfg);
    let (proxy_url, _h2) = bind_random_router(aproxy::proxy::router(proxy_state)).await;

    let client = local_client();
    let resp = client
        .get(format!("{proxy_url}/v1/large"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body = resp.bytes().await.unwrap();
    assert_eq!(
        body.as_ref(),
        &payload[..],
        "磁盘回放字节必须与上游完全一致"
    );
    // 回放完成（流 EOF 删除）后 spool 目录应为空
    let leftover: Vec<_> = std::fs::read_dir(spool_dir.path())
        .unwrap()
        .filter_map(Result::ok)
        .collect();
    assert!(
        leftover.is_empty(),
        "回放结束后 spool 目录不应残留临时文件: {:?}",
        leftover.iter().map(|e| e.path()).collect::<Vec<_>>()
    );
}

// ---------------------------------------------------------------------------
// 16d. 磁盘模式下大响应流尾错误仍触发重试（StreamErrorScanner 增量扫描：
//      流尾 error 事件必须命中——与 is_stream_error_body 的测试锚定对齐）
// ---------------------------------------------------------------------------
#[tokio::test]
async fn disk_spool_stream_trailing_error_retries() {
    use tempfile::TempDir;

    let counter = Arc::new(AtomicUsize::new(0));
    let counter_clone = counter.clone();
    // 响应 > 1 MiB（必然溢写磁盘），错误事件在流尾
    let padding = "x".repeat(1024 * 1024 + 42);
    let sse =
        format!("data: {{\"type\":\"content\"}}\n\n{padding}\ndata: {{\"error\":\"boom\"}}\n");
    let sse_clone = sse.clone();
    let upstream = Router::new().route(
        "/v1/sse",
        any(move || {
            let c = counter_clone.clone();
            let sse = sse_clone.clone();
            async move {
                let n = c.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    (StatusCode::OK, sse).into_response()
                } else {
                    (StatusCode::OK, "fixed").into_response()
                }
            }
        }),
    );
    let (upstream_url, _h1) = bind_random_router(upstream).await;

    let spool_dir = TempDir::new().unwrap();
    let mut cfg = proxy_config_for(&upstream_url);
    cfg.spool_dir_override = Some(spool_dir.path().to_path_buf());
    let proxy_state = AppState::new(cfg);
    let (proxy_url, _h2) = bind_random_router(aproxy::proxy::router(proxy_state)).await;

    let client = local_client();
    let resp = client
        .get(format!("{proxy_url}/v1/sse"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    assert_eq!(resp.text().await.unwrap(), "fixed");
    assert_eq!(counter.load(Ordering::SeqCst), 2, "流尾错误应恰好重试一次");
}

// ---------------------------------------------------------------------------
// 17. 8 KiB 块边界：恰好 2×8KiB 的 body 回放字节完全一致
// ---------------------------------------------------------------------------

// ---------------------------------------------------------------------------
// 17. 8 KiB 块边界：恰好 2×8KiB 的 body 回放字节完全一致
// ---------------------------------------------------------------------------
#[tokio::test]
async fn chunk_boundary_body_replayed_byte_exact() {
    // 16384 = 8 KiB × 2：恰好跨回放分块边界，验证多块循环与字节保真
    let payload = vec![b'x'; 16 * 1024];
    let upstream = Router::new().route(
        "/v1/big",
        any(move || {
            let payload = payload.clone();
            async move { (StatusCode::OK, payload).into_response() }
        }),
    );
    let (upstream_url, _h1) = bind_random_router(upstream).await;
    let proxy_state = AppState::new(proxy_config_for(&upstream_url));
    let (proxy_url, _h2) = bind_random_router(aproxy::proxy::router(proxy_state)).await;

    let client = local_client();
    let resp = client
        .get(format!("{proxy_url}/v1/big"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body = resp.bytes().await.unwrap();
    assert_eq!(body.len(), 16 * 1024, "回放 body 长度必须与上游一致");
    assert!(
        body.iter().all(|&b| b == b'x'),
        "回放 body 内容必须与上游一致"
    );
}

// ---------------------------------------------------------------------------
// 18. api_key 同时覆盖 Authorization 与 x-api-key
// ---------------------------------------------------------------------------
#[tokio::test]
async fn api_key_overrides_both_auth_headers() {
    let captured: Arc<Mutex<Option<(String, String)>>> = Arc::new(Mutex::new(None));
    let cap = captured.clone();
    let upstream = Router::new().route(
        "/v1/echo",
        any(move |req: axum::extract::Request| {
            let cap = cap.clone();
            async move {
                let auth = req
                    .headers()
                    .get("authorization")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("")
                    .to_string();
                let xkey = req
                    .headers()
                    .get("x-api-key")
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("")
                    .to_string();
                *cap.lock().unwrap() = Some((auth, xkey));
                "ok".into_response()
            }
        }),
    );
    let (upstream_url, _h1) = bind_random_router(upstream).await;

    let mut cfg = proxy_config_for(&upstream_url);
    cfg.api_key = Some("sk-proxy-key".to_string());
    let proxy_state = AppState::new(cfg.normalized());
    let (proxy_url, _h2) = bind_random_router(aproxy::proxy::router(proxy_state)).await;

    let client = local_client();
    client
        .post(format!("{proxy_url}/v1/echo"))
        .header("x-api-key", "sk-client-original")
        .send()
        .await
        .unwrap();

    let (auth, xkey) = captured.lock().unwrap().clone().expect("上游应收到请求");
    assert_eq!(auth, "Bearer sk-proxy-key", "authorization 应为配置 key");
    assert_eq!(
        xkey, "sk-proxy-key",
        "x-api-key 应被配置 key 覆盖，不得泄漏客户端原值"
    );
}

// ---------------------------------------------------------------------------
// 19. 多值 Set-Cookie 头透传（append 而非坍缩）
// ---------------------------------------------------------------------------
#[tokio::test]
async fn multi_value_set_cookie_headers_pass_through() {
    let upstream = Router::new().route(
        "/v1/cookies",
        any(|| async {
            let mut headers = HeaderMap::new();
            headers.append(
                axum::http::header::SET_COOKIE,
                HeaderValue::from_static("a=1"),
            );
            headers.append(
                axum::http::header::SET_COOKIE,
                HeaderValue::from_static("b=2"),
            );
            (StatusCode::OK, headers, "ok").into_response()
        }),
    );
    let (upstream_url, _h1) = bind_random_router(upstream).await;
    let proxy_state = AppState::new(proxy_config_for(&upstream_url));
    let (proxy_url, _h2) = bind_random_router(aproxy::proxy::router(proxy_state)).await;

    let client = local_client();
    let resp = client
        .get(format!("{proxy_url}/v1/cookies"))
        .send()
        .await
        .unwrap();
    let cookies: Vec<_> = resp
        .headers()
        .get_all("set-cookie")
        .iter()
        .map(|v| v.to_str().unwrap().to_string())
        .collect();
    assert_eq!(cookies.len(), 2, "两个 Set-Cookie 都应透传，不得坍缩");
    assert!(cookies.contains(&"a=1".to_string()) && cookies.contains(&"b=2".to_string()));
}

// ---------------------------------------------------------------------------
// 20. 流式中断可重试：上游发出部分 SSE 后断开连接，代理 spool 失败必须重试
//     （原始 TCP 上游，axum 无法模拟「响应中途掐断」）
// ---------------------------------------------------------------------------
#[tokio::test]
async fn interrupted_stream_is_retried() {
    use tokio::io::AsyncWriteExt;

    let counter = Arc::new(AtomicUsize::new(0));
    let c2 = counter.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                return;
            };
            // 先读完请求再响应：不读就关闭，接收缓冲里留着未读的请求，Windows 会以 RST 而不是
            // FIN 关闭连接，RST 连同对端还没读的响应一起丢掉——客户端只看到「发送请求失败」，
            // 测到的就不再是「流中途中断」（tokio 1.54 让 accept 出来的套接字一开始就可写之后，
            // mock 的写与关闭抢在客户端发完请求之前，必现）
            if !read_http_request(&mut sock).await {
                continue;
            }
            let n = c2.fetch_add(1, Ordering::SeqCst);
            if n == 0 {
                // 首次：chunked 响应写出部分数据后不发终止块直接断开
                // （connection-close framing 下 FIN 即合法结束，必须用 chunked 半截才构成"中断"）
                let partial = b"data: {\"partial\":true}\n\n";
                let mut head = format!(
                    "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ntransfer-encoding: chunked\r\n\r\n{:x}\r\n",
                    partial.len()
                )
                .into_bytes();
                head.extend_from_slice(partial);
                head.extend_from_slice(b"\r\n");
                let _ = sock.write_all(&head).await;
                let _ = sock.flush().await;
                drop(sock);
            } else {
                // 第二次：完整成功响应（chunked + 终止块）
                let body = b"data: {\"ok\":true}\n\ndata: [DONE]\n\n";
                let mut resp = String::from(
                    "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ntransfer-encoding: chunked\r\n\r\n",
                );
                resp.push_str(&format!("{:x}\r\n", body.len()));
                // 将 body 转义为单帧写入
                let mut frame = resp.into_bytes();
                frame.extend_from_slice(body);
                frame.extend_from_slice(b"\r\n0\r\n\r\n");
                let _ = sock.write_all(&frame).await;
                let _ = sock.flush().await;
                let _ = sock.shutdown().await;
            }
        }
    });

    let proxy_state = AppState::new(proxy_config_for(&format!("http://{addr}")));
    let (proxy_url, _h2) = bind_random_router(aproxy::proxy::router(proxy_state)).await;

    let client = local_client();
    let resp = client
        .post(format!("{proxy_url}/v1/messages"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body = resp.text().await.unwrap();
    assert!(
        body.contains("data: {\"ok\":true}"),
        "中断后应回放第二次成功的完整 body，得到: {body}"
    );
    assert!(
        !body.contains("\"partial\""),
        "首次中断的部分流不得泄漏给客户端"
    );
    assert_eq!(
        counter.load(Ordering::SeqCst),
        2,
        "spool 中断后应恰好重试一次"
    );
}

// ---------------------------------------------------------------------------
// 21. parity：首轮成功时 keepalive 开与关的回放完全一致（保真快速路径锁定）
// ---------------------------------------------------------------------------
#[tokio::test]
async fn keepalive_first_attempt_success_matches_non_keepalive() {
    let upstream = Router::new().route(
        "/v1/sse",
        any(|| async {
            let mut headers = HeaderMap::new();
            headers.insert(
                axum::http::header::CONTENT_TYPE,
                HeaderValue::from_static("text/event-stream"),
            );
            (
                StatusCode::OK,
                headers,
                "data: {\"ok\":true}\n\ndata: [DONE]\n\n",
            )
                .into_response()
        }),
    );
    let (upstream_url, _h1) = bind_random_router(upstream).await;

    // keepalive 开（默认间隔）与关（0 = 禁用）两个实例
    let on_state = AppState::new(proxy_config_for(&upstream_url));
    let (on_url, _p1) = bind_random_router(aproxy::proxy::router(on_state)).await;
    let mut cfg_off = proxy_config_for(&upstream_url);
    cfg_off.keepalive_interval_secs = 0;
    let off_state = AppState::new(cfg_off);
    let (off_url, _p2) = bind_random_router(aproxy::proxy::router(off_state)).await;

    let client = local_client();
    let r1 = client
        .post(format!("{on_url}/v1/sse"))
        .header("Accept", "text/event-stream")
        .send()
        .await
        .unwrap();
    let r2 = client
        .post(format!("{off_url}/v1/sse"))
        .header("Accept", "text/event-stream")
        .send()
        .await
        .unwrap();

    assert_eq!(r1.status(), r2.status(), "status 必须一致");
    let ct1 = r1
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let ct2 = r2
        .headers()
        .get("content-type")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("")
        .to_string();
    let b1 = r1.bytes().await.unwrap();
    let b2 = r2.bytes().await.unwrap();
    assert_eq!(b1, b2, "keepalive 开与关的回放 body 必须字节一致");
    assert_eq!(ct1, ct2, "content-type 必须一致");
    assert!(ct1.contains("text/event-stream"), "上游 SSE 头应原样透传");
}

// ---------------------------------------------------------------------------
// 21b. 保活通道：触发条件（keepalive_trigger）+ 首轮提交 + 在途心跳
//
// 真实 Claude Code 的流式主请求是 Accept: application/json + 请求体
// "stream": true——默认 keepalive_trigger = any 必须让它进保活通道；提交点
// 三态（未提交 → 上游真实头 / 骨架头）与「心跳全程覆盖」在这一组钉住。
// ---------------------------------------------------------------------------

/// 保活心跳的原文（SSE 注释）
const KEEPALIVE: &str = ": keepalive\n\n";

/// 一段 Anthropic 式 SSE 成功载荷
const SSE_PAYLOAD: &str = "event: message_start\ndata: {\"type\":\"message_start\"}\n\n\
event: content_block_delta\ndata: {\"type\":\"content_block_delta\",\"delta\":{\"type\":\"text_delta\",\"text\":\"hello\"}}\n\n\
event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n";

/// Claude Code 式请求体：顶层 stream:true（与 Accept: application/json 搭配）
fn cc_stream_body() -> serde_json::Value {
    serde_json::json!({
        "model": "m",
        "max_tokens": 16,
        "messages": [{"role": "user", "content": "hi"}],
        "stream": true
    })
}

/// 上游 SSE 成功响应（带一个只有「透传了上游真实头」才会出现的标记头）
fn sse_upstream_response(body: &'static str) -> axum::response::Response {
    axum::response::Response::builder()
        .status(StatusCode::OK)
        .header("content-type", "text/event-stream")
        .header("x-upstream-marker", "real-head")
        .body(axum::body::Body::from(body))
        .unwrap()
}

/// 上游 SSE 慢流：响应头与 `first` 立即发出，`delay` 后再发 `second` 并结束
fn slow_sse_upstream_response(
    first: &'static str,
    delay: Duration,
    second: &'static str,
) -> axum::response::Response {
    let stream = futures_util::stream::unfold(0u8, move |step| async move {
        match step {
            0 => Some((
                Ok::<Bytes, std::io::Error>(Bytes::from_static(first.as_bytes())),
                1,
            )),
            1 => {
                tokio::time::sleep(delay).await;
                Some((Ok(Bytes::from_static(second.as_bytes())), 2))
            }
            _ => None,
        }
    });
    axum::response::Response::builder()
        .status(StatusCode::OK)
        .header("content-type", "text/event-stream")
        .header("x-upstream-marker", "real-head")
        .body(axum::body::Body::from_stream(stream))
        .unwrap()
}

/// 剥掉响应体开头的保活心跳，返回（心跳个数, 其余字节）。心跳只可能出现在
/// 成功回放之前——回放开始后不再有 tick，所以「其余」必须与上游字节逐字相等
fn split_leading_keepalives(body: &str) -> (usize, &str) {
    let mut rest = body;
    let mut n = 0;
    while let Some(r) = rest.strip_prefix(KEEPALIVE) {
        rest = r;
        n += 1;
    }
    (n, rest)
}

/// 逐块读完响应体，记录每块相对 `t0` 的到达时刻
async fn collect_timed(resp: reqwest::Response, t0: std::time::Instant) -> Vec<(Duration, Bytes)> {
    use futures_util::StreamExt;
    let mut out = Vec::new();
    let mut stream = resp.bytes_stream();
    while let Some(chunk) = stream.next().await {
        out.push((t0.elapsed(), chunk.unwrap()));
    }
    out
}

fn header_str(resp: &reqwest::Response, name: &str) -> Option<String> {
    resp.headers()
        .get(name)
        .and_then(|v| v.to_str().ok())
        .map(str::to_string)
}

/// 原始 TCP mock 用：读完一个 HTTP/1.1 请求（头 + content-length 声明的体）。
/// 带着未读数据关闭套接字会发 RST，可能让对端丢掉已收到的响应字节。
/// 返回 false = 对端在请求读完前关闭
async fn read_http_request(sock: &mut tokio::net::TcpStream) -> bool {
    use tokio::io::AsyncReadExt;
    let mut buf = Vec::new();
    let mut tmp = [0u8; 8192];
    let header_end = loop {
        let n = sock.read(&mut tmp).await.unwrap_or(0);
        if n == 0 {
            return false;
        }
        buf.extend_from_slice(&tmp[..n]);
        if let Some(pos) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break pos + 4;
        }
    };
    let head = String::from_utf8_lossy(&buf[..header_end]).to_ascii_lowercase();
    let len = head
        .lines()
        .find_map(|l| l.strip_prefix("content-length:"))
        .and_then(|v| v.trim().parse::<usize>().ok())
        .unwrap_or(0);
    while buf.len() < header_end + len {
        let n = sock.read(&mut tmp).await.unwrap_or(0);
        if n == 0 {
            return false;
        }
        buf.extend_from_slice(&tmp[..n]);
    }
    true
}

// (1) Accept: application/json + stream:true，上游连续失败到进入退避（前 4 次
//     零延迟、第 5 次在 5s 退避之后）：约一个保活间隔时提交 200 SSE 骨架头，
//     退避期间心跳间隔有上界，最终收到成功那一次的完整原样字节；保活适用的
//     请求要求上游以 identity 编码回应（往压缩流里插心跳会坏）
#[tokio::test]
async fn keepalive_body_stream_request_commits_and_retries_in_same_response() {
    let counter = Arc::new(AtomicUsize::new(0));
    let encodings = Arc::new(Mutex::new(Vec::<String>::new()));
    let (c2, e2) = (counter.clone(), encodings.clone());
    let upstream = Router::new().route(
        "/v1/messages",
        any(move |req: axum::extract::Request| {
            let (c, e) = (c2.clone(), e2.clone());
            async move {
                e.lock().unwrap().push(
                    req.headers()
                        .get("accept-encoding")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("")
                        .to_string(),
                );
                if c.fetch_add(1, Ordering::SeqCst) < 4 {
                    (StatusCode::from_u16(529).unwrap(), "overloaded").into_response()
                } else {
                    sse_upstream_response(SSE_PAYLOAD)
                }
            }
        }),
    );
    let (upstream_url, _h1) = bind_random_router(upstream).await;
    let mut cfg = proxy_config_for(&upstream_url);
    cfg.keepalive_interval_secs = 1;
    let (proxy_url, _h2) = bind_random_router(aproxy::proxy::router(AppState::new(cfg))).await;

    let t0 = std::time::Instant::now();
    let resp = local_client()
        .post(format!("{proxy_url}/v1/messages"))
        .header("accept", "application/json")
        .header("accept-encoding", "gzip, deflate, br, zstd")
        .json(&cc_stream_body())
        .send()
        .await
        .unwrap();
    let head_at = t0.elapsed();
    assert_eq!(resp.status(), 200);
    // 「需要重试」本身不提交，提交由保活节拍推动：首字节 ≈ 一个间隔
    assert!(
        head_at >= Duration::from_millis(900) && head_at < Duration::from_millis(2000),
        "骨架头应在约一个保活间隔（1s）时提交，实际 {head_at:?}"
    );
    assert_eq!(
        header_str(&resp, "content-type").as_deref(),
        Some("text/event-stream")
    );
    // 退避（5s）期间心跳不断档：相邻字节间隔 ≤ 间隔 + 容差（退避若改成不经
    // 心跳节拍的裸 sleep，这里会出现约 5s 的空窗）
    let chunks = collect_timed(resp, t0).await;
    let mut prev = head_at;
    let mut max_gap = Duration::ZERO;
    for (t, _) in &chunks {
        max_gap = max_gap.max(*t - prev);
        prev = *t;
    }
    assert!(
        max_gap <= Duration::from_millis(2000),
        "退避期间相邻字节间隔不得超过 2s（keepalive=1s），实际最大 {max_gap:?}"
    );
    let body: Vec<u8> = chunks.iter().flat_map(|(_, c)| c.to_vec()).collect();
    let body = String::from_utf8(body).unwrap();
    let (beats, rest) = split_leading_keepalives(&body);
    assert!(beats >= 4, "约 5s 的退避应有多个心跳: {body:?}");
    assert_eq!(rest, SSE_PAYLOAD, "心跳之后必须是成功那一次的原样字节");
    assert_eq!(counter.load(Ordering::SeqCst), 5, "四次 529 + 一次成功");
    assert!(
        encodings.lock().unwrap().iter().all(|e| e == "identity"),
        "保活适用的请求应要求上游 identity 编码: {:?}",
        encodings.lock().unwrap()
    );
}

// (2) 上游迟迟不回响应头（排队）：一个保活间隔内提交骨架头，心跳持续，最终
//     成功回放；骨架头不含上游真实头
#[tokio::test]
async fn keepalive_commits_skeleton_when_upstream_head_is_slow() {
    let upstream = Router::new().route(
        "/v1/messages",
        any(|| async {
            tokio::time::sleep(Duration::from_millis(2500)).await;
            sse_upstream_response(SSE_PAYLOAD)
        }),
    );
    let (upstream_url, _h1) = bind_random_router(upstream).await;
    let mut cfg = proxy_config_for(&upstream_url);
    cfg.keepalive_interval_secs = 1;
    let (proxy_url, _h2) = bind_random_router(aproxy::proxy::router(AppState::new(cfg))).await;

    let t0 = std::time::Instant::now();
    let resp = local_client()
        .post(format!("{proxy_url}/v1/messages"))
        .header("accept", "application/json")
        .json(&cc_stream_body())
        .send()
        .await
        .unwrap();
    let head_at = t0.elapsed();
    assert_eq!(resp.status(), 200);
    assert!(
        head_at >= Duration::from_millis(900) && head_at < Duration::from_millis(2000),
        "骨架头应在约一个保活间隔（1s）时提交，早于上游的 2.5s，实际 {head_at:?}"
    );
    assert_eq!(
        header_str(&resp, "content-type").as_deref(),
        Some("text/event-stream")
    );
    assert_eq!(
        header_str(&resp, "x-upstream-marker"),
        None,
        "骨架头不可能带上游真实头"
    );
    let body = resp.text().await.unwrap();
    let (beats, rest) = split_leading_keepalives(&body);
    assert!(beats >= 2, "等待上游期间心跳应持续（≥2 个）: {body:?}");
    assert_eq!(rest, SSE_PAYLOAD);
}

// (3) 上游 2xx + SSE 头立即到达、流本身很慢：客户端立即拿到上游真实头（自定义
//     头透传、content-length 不透传），缓冲期间心跳持续，流完整后才回放
#[tokio::test]
async fn keepalive_forwards_upstream_sse_head_immediately() {
    const FIRST: &str = "event: message_start\ndata: {\"type\":\"message_start\"}\n\n";
    const SECOND: &str = "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n";
    let upstream = Router::new().route(
        "/v1/messages",
        any(|| async { slow_sse_upstream_response(FIRST, Duration::from_millis(2500), SECOND) }),
    );
    let (upstream_url, _h1) = bind_random_router(upstream).await;
    let mut cfg = proxy_config_for(&upstream_url);
    cfg.keepalive_interval_secs = 1;
    let (proxy_url, _h2) = bind_random_router(aproxy::proxy::router(AppState::new(cfg))).await;

    let t0 = std::time::Instant::now();
    let resp = local_client()
        .post(format!("{proxy_url}/v1/messages"))
        .header("accept", "application/json")
        .json(&cc_stream_body())
        .send()
        .await
        .unwrap();
    let head_at = t0.elapsed();
    assert_eq!(resp.status(), 200);
    assert!(
        head_at < Duration::from_millis(800),
        "上游 SSE 头一到就应提交（早于首个保活 tick），实际 {head_at:?}"
    );
    assert_eq!(
        header_str(&resp, "x-upstream-marker").as_deref(),
        Some("real-head"),
        "应透传上游真实响应头"
    );
    assert_eq!(
        header_str(&resp, "content-type").as_deref(),
        Some("text/event-stream")
    );
    assert_eq!(
        header_str(&resp, "content-length"),
        None,
        "提交的头不得带 content-length（之后要插心跳）"
    );

    let chunks = collect_timed(resp, t0).await;
    let body: Vec<u8> = chunks.iter().flat_map(|(_, c)| c.to_vec()).collect();
    let body = String::from_utf8(body).unwrap();
    let (beats, rest) = split_leading_keepalives(&body);
    assert!(beats >= 2, "缓冲上游流期间心跳应持续（≥2 个）: {body:?}");
    assert_eq!(rest, format!("{FIRST}{SECOND}"), "完整回放上游字节");
    let first_data_at = chunks
        .iter()
        .find(|(_, c)| !String::from_utf8_lossy(c).starts_with(':'))
        .map(|(t, _)| *t)
        .expect("应有数据块");
    assert!(
        first_data_at >= Duration::from_millis(2400),
        "上游流完整缓冲、校验后才回放（首个数据块不得早于上游结束），实际 {first_data_at:?}"
    );
}

// (4) 已提交（上游真实头）后上游流中途断开：在同一个响应里重试，客户端最终
//     拿到的是成功那一次的完整字节，失败那次的半截数据绝不泄漏
#[tokio::test]
async fn keepalive_stream_interrupted_after_commit_retries_in_same_response() {
    use tokio::io::AsyncWriteExt;

    let counter = Arc::new(AtomicUsize::new(0));
    let c2 = counter.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                return;
            };
            let n = c2.fetch_add(1, Ordering::SeqCst);
            tokio::spawn(async move {
                if !read_http_request(&mut sock).await {
                    return;
                }
                if n == 0 {
                    // 首次：真实 SSE 头 + 半截 chunked 数据，停 1.5s（期间代理
                    // 应已提交真实头并发心跳）后不发终止块直接断开 = 流中断
                    let partial = b"data: {\"partial\":true}\n\n";
                    let mut head = format!(
                        "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nx-attempt: 1\r\ntransfer-encoding: chunked\r\n\r\n{:x}\r\n",
                        partial.len()
                    )
                    .into_bytes();
                    head.extend_from_slice(partial);
                    head.extend_from_slice(b"\r\n");
                    let _ = sock.write_all(&head).await;
                    let _ = sock.flush().await;
                    tokio::time::sleep(Duration::from_millis(1500)).await;
                    drop(sock);
                } else {
                    let body = SSE_PAYLOAD.as_bytes();
                    let mut resp = format!(
                        "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\nx-attempt: 2\r\ntransfer-encoding: chunked\r\n\r\n{:x}\r\n",
                        body.len()
                    )
                    .into_bytes();
                    resp.extend_from_slice(body);
                    resp.extend_from_slice(b"\r\n0\r\n\r\n");
                    let _ = sock.write_all(&resp).await;
                    let _ = sock.flush().await;
                    let _ = sock.shutdown().await;
                }
            });
        }
    });

    let mut cfg = proxy_config_for(&format!("http://{addr}"));
    cfg.keepalive_interval_secs = 1;
    let (proxy_url, _h2) = bind_random_router(aproxy::proxy::router(AppState::new(cfg))).await;

    let resp = local_client()
        .post(format!("{proxy_url}/v1/messages"))
        .header("accept", "application/json")
        .json(&cc_stream_body())
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    assert_eq!(
        header_str(&resp, "x-attempt").as_deref(),
        Some("1"),
        "提交的是首轮的上游真实头（之后状态行与头不可再改）"
    );
    let body = tokio::time::timeout(Duration::from_secs(20), resp.text())
        .await
        .expect("20s 内应完成同一响应内的重试")
        .unwrap();
    assert!(
        !body.contains("partial"),
        "中断那次的半截数据不得泄漏: {body:?}"
    );
    let (beats, rest) = split_leading_keepalives(&body);
    assert!(beats >= 1, "首轮缓冲期间应有心跳: {body:?}");
    assert_eq!(rest, SSE_PAYLOAD, "回放成功那一次的完整字节");
    assert_eq!(counter.load(Ordering::SeqCst), 2, "中断后恰好重试一次");
}

// (5) 在途心跳有上界（proxy-core-02）：上游请求进行中——等响应头 3s、缓冲
//     慢流 2s——相邻心跳间隔不超过 2 个保活间隔（keepalive=1s → ≤ 2s）
#[tokio::test]
async fn keepalive_heartbeat_gaps_are_bounded_while_upstream_in_flight() {
    const FIRST: &str = "data: {\"n\":1}\n\n";
    const SECOND: &str = "data: {\"n\":2}\n\n";
    let counter = Arc::new(AtomicUsize::new(0));
    let c2 = counter.clone();
    let upstream = Router::new().route(
        "/v1/messages",
        any(move || {
            let c = c2.clone();
            async move {
                if c.fetch_add(1, Ordering::SeqCst) == 0 {
                    // 首轮失败 → 提交骨架；第二轮（零延迟）全程在途 5s
                    return (StatusCode::INTERNAL_SERVER_ERROR, "boom").into_response();
                }
                tokio::time::sleep(Duration::from_millis(3000)).await;
                slow_sse_upstream_response(FIRST, Duration::from_millis(2000), SECOND)
            }
        }),
    );
    let (upstream_url, _h1) = bind_random_router(upstream).await;
    let mut cfg = proxy_config_for(&upstream_url);
    cfg.keepalive_interval_secs = 1;
    let (proxy_url, _h2) = bind_random_router(aproxy::proxy::router(AppState::new(cfg))).await;

    let t0 = std::time::Instant::now();
    let resp = local_client()
        .post(format!("{proxy_url}/v1/messages"))
        .header("accept", "application/json")
        .json(&cc_stream_body())
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let head_at = t0.elapsed();
    let chunks = collect_timed(resp, t0).await;
    let total = chunks.last().map(|(t, _)| *t).unwrap();
    assert!(
        total >= Duration::from_millis(4800),
        "第二轮在途约 5s，实际 {total:?}"
    );
    let mut prev = head_at;
    let mut max_gap = Duration::ZERO;
    for (t, _) in &chunks {
        max_gap = max_gap.max(*t - prev);
        prev = *t;
    }
    assert!(
        max_gap <= Duration::from_millis(2000),
        "上游在途期间相邻字节间隔不得超过 2s（keepalive=1s），实际最大 {max_gap:?}；块时刻: {:?}",
        chunks
            .iter()
            .map(|(t, c)| (*t, c.len()))
            .collect::<Vec<_>>()
    );
    let body: Vec<u8> = chunks.iter().flat_map(|(_, c)| c.to_vec()).collect();
    let body = String::from_utf8(body).unwrap();
    let (beats, rest) = split_leading_keepalives(&body);
    assert!(beats >= 4, "约 5s 在途应有多个心跳: {body:?}");
    assert_eq!(rest, format!("{FIRST}{SECOND}"));
}

// (6) 不适用保活的普通 JSON 请求（stream:false）行为不变：重试后一次性回放
//     上游真实 status/头/体，不插任何心跳，也不改写 accept-encoding
#[tokio::test]
async fn plain_json_request_keeps_buffered_retry_path() {
    const JSON: &str = r#"{"id":"msg_1","type":"message","content":[]}"#;
    let counter = Arc::new(AtomicUsize::new(0));
    let encodings = Arc::new(Mutex::new(Vec::<String>::new()));
    let (c2, e2) = (counter.clone(), encodings.clone());
    let upstream = Router::new().route(
        "/v1/messages",
        any(move |req: axum::extract::Request| {
            let (c, e) = (c2.clone(), e2.clone());
            async move {
                e.lock().unwrap().push(
                    req.headers()
                        .get("accept-encoding")
                        .and_then(|v| v.to_str().ok())
                        .unwrap_or("")
                        .to_string(),
                );
                if c.fetch_add(1, Ordering::SeqCst) == 0 {
                    (StatusCode::INTERNAL_SERVER_ERROR, "boom").into_response()
                } else {
                    axum::response::Response::builder()
                        .status(StatusCode::OK)
                        .header("content-type", "application/json")
                        .header("x-upstream-marker", "real-head")
                        .body(axum::body::Body::from(JSON))
                        .unwrap()
                }
            }
        }),
    );
    let (upstream_url, _h1) = bind_random_router(upstream).await;
    let mut cfg = proxy_config_for(&upstream_url);
    cfg.keepalive_interval_secs = 1;
    let (proxy_url, _h2) = bind_random_router(aproxy::proxy::router(AppState::new(cfg))).await;

    let resp = local_client()
        .post(format!("{proxy_url}/v1/messages"))
        .header("accept", "application/json")
        .header("accept-encoding", "gzip")
        .json(&serde_json::json!({"model": "m", "stream": false}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    assert_eq!(
        header_str(&resp, "x-upstream-marker").as_deref(),
        Some("real-head")
    );
    assert_eq!(
        header_str(&resp, "content-type").as_deref(),
        Some("application/json")
    );
    assert_eq!(resp.text().await.unwrap(), JSON, "原样回放，无心跳");
    assert_eq!(counter.load(Ordering::SeqCst), 2);
    assert!(
        encodings.lock().unwrap().iter().all(|e| e == "gzip"),
        "不适用保活的请求不改写 accept-encoding: {:?}",
        encodings.lock().unwrap()
    );
}

// (6b) 保活适用的请求在提交前就成功（上游无视 stream:true、很快回 JSON）：
//      走保真快速路径——上游真实 status/头/体，无心跳
#[tokio::test]
async fn keepalive_applicable_quick_success_keeps_fast_path() {
    const JSON: &str = r#"{"id":"msg_1","type":"message"}"#;
    let upstream = Router::new().route(
        "/v1/messages",
        any(|| async {
            axum::response::Response::builder()
                .status(StatusCode::CREATED)
                .header("content-type", "application/json")
                .header("x-upstream-marker", "real-head")
                .body(axum::body::Body::from(JSON))
                .unwrap()
        }),
    );
    let (upstream_url, _h1) = bind_random_router(upstream).await;
    let mut cfg = proxy_config_for(&upstream_url);
    cfg.keepalive_interval_secs = 1;
    let (proxy_url, _h2) = bind_random_router(aproxy::proxy::router(AppState::new(cfg))).await;

    let resp = local_client()
        .post(format!("{proxy_url}/v1/messages"))
        .header("accept", "application/json")
        .json(&cc_stream_body())
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::CREATED, "上游真实 status");
    assert_eq!(
        header_str(&resp, "x-upstream-marker").as_deref(),
        Some("real-head")
    );
    assert_eq!(
        header_str(&resp, "content-type").as_deref(),
        Some("application/json")
    );
    assert_eq!(resp.text().await.unwrap(), JSON);
}

// (7) keepalive_trigger 各取值：accept 恢复旧行为（只认 Accept 头——Claude Code
//     式请求不再保活，等上游完整响应后原样回放）；body_stream 只认请求体（Accept
//     SSE 但请求体没有 stream:true 不保活）。上游每次都慢 1.5s 才回头：保活适用
//     的请求在约 1s 时收到骨架头与心跳，不适用的请求原样收到上游真实头与字节
#[tokio::test]
async fn keepalive_trigger_values_select_requests() {
    let upstream = Router::new().route(
        "/v1/messages",
        any(|| async {
            tokio::time::sleep(Duration::from_millis(1500)).await;
            sse_upstream_response(SSE_PAYLOAD)
        }),
    );
    let (upstream_url, _h1) = bind_random_router(upstream).await;
    let proxy_with_trigger = |trigger: &str| {
        let mut cfg = proxy_config_for(&upstream_url);
        cfg.keepalive_interval_secs = 1;
        cfg.keepalive_trigger = Some(trigger.to_string());
        assert!(cfg.validate().is_ok());
        aproxy::proxy::router(AppState::new(cfg))
    };
    let (accept_url, _p1) = bind_random_router(proxy_with_trigger("accept")).await;
    let (body_url, _p2) = bind_random_router(proxy_with_trigger("body_stream")).await;
    let client = local_client();

    // accept：Claude Code 式请求（Accept json + stream:true）不保活 → 旧行为
    let resp = client
        .post(format!("{accept_url}/v1/messages"))
        .header("accept", "application/json")
        .json(&cc_stream_body())
        .send()
        .await
        .unwrap();
    assert_eq!(
        header_str(&resp, "x-upstream-marker").as_deref(),
        Some("real-head"),
        "trigger=accept 下应回放成功那次的上游真实头"
    );
    assert_eq!(resp.text().await.unwrap(), SSE_PAYLOAD, "无心跳");

    // accept：Accept SSE 仍保活
    let resp = client
        .post(format!("{accept_url}/v1/messages"))
        .header("accept", "text/event-stream")
        .json(&serde_json::json!({"model": "m"}))
        .send()
        .await
        .unwrap();
    let body = resp.text().await.unwrap();
    let (beats, rest) = split_leading_keepalives(&body);
    assert!(
        beats >= 1 && rest == SSE_PAYLOAD,
        "Accept SSE 应保活: {body:?}"
    );

    // body_stream：Accept SSE 但请求体无 stream:true → 不保活
    let resp = client
        .post(format!("{body_url}/v1/messages"))
        .header("accept", "text/event-stream")
        .json(&serde_json::json!({"model": "m"}))
        .send()
        .await
        .unwrap();
    assert_eq!(
        resp.text().await.unwrap(),
        SSE_PAYLOAD,
        "trigger=body_stream 不看 Accept"
    );

    // body_stream：stream:true 保活
    let resp = client
        .post(format!("{body_url}/v1/messages"))
        .header("accept", "application/json")
        .json(&cc_stream_body())
        .send()
        .await
        .unwrap();
    let body = resp.text().await.unwrap();
    let (beats, rest) = split_leading_keepalives(&body);
    assert!(
        beats >= 1 && rest == SSE_PAYLOAD,
        "stream:true 应保活: {body:?}"
    );
}

// (9) 受限重试路径在保活通道里、响应头尚未提交时达上限：与不保活路径一致，原样
//     回放最后一次失败的真实 status/头/体（客户端拿到真实 404 自行处理）。已提交
//     后才达上限的终态 SSE error 事件由 bounded_retry_path_keepalive_channel_
//     ends_with_error_event 钉住；网络错误不封顶由 bounded_retry_keepalive_
//     channel_network_errors_not_capped 钉住
#[tokio::test]
async fn bounded_retry_path_passes_through_real_failure_before_commit() {
    let counter = Arc::new(AtomicUsize::new(0));
    let c2 = counter.clone();
    let upstream = Router::new().route(
        "/v1/messages/count_tokens",
        any(move || {
            let c = c2.clone();
            async move {
                c.fetch_add(1, Ordering::SeqCst);
                axum::response::Response::builder()
                    .status(StatusCode::NOT_FOUND)
                    .header("content-type", "text/html")
                    .header("x-upstream-marker", "real-head")
                    .body(axum::body::Body::from("<h1>not found</h1>"))
                    .unwrap()
            }
        }),
    );
    let (upstream_url, _h1) = bind_random_router(upstream).await;
    let mut cfg = proxy_config_with_bounded_paths(&upstream_url, &["/v1/messages/count_tokens"]);
    cfg.keepalive_interval_secs = 1;
    let (proxy_url, _h2) = bind_random_router(aproxy::proxy::router(AppState::new(cfg))).await;

    let resp = tokio::time::timeout(
        Duration::from_secs(10),
        local_client()
            .post(format!("{proxy_url}/v1/messages/count_tokens"))
            .header("accept", "application/json")
            .json(&cc_stream_body())
            .send(),
    )
    .await
    .expect("受限路径三次零延迟失败后应很快拿到终态（10s 内）")
    .unwrap();
    assert_eq!(
        resp.status(),
        StatusCode::NOT_FOUND,
        "原样透传真实失败状态码"
    );
    assert_eq!(
        header_str(&resp, "x-upstream-marker").as_deref(),
        Some("real-head"),
        "原样透传上游真实头"
    );
    assert_eq!(resp.text().await.unwrap(), "<h1>not found</h1>");
    assert_eq!(counter.load(Ordering::SeqCst), 3);
}

/// 原始 TCP mock：读完请求后只回 SSE 响应头（chunked，不发任何数据块），然后
/// 一直读套接字直到对端关闭——把关闭时刻经 `closed` 报出。用于观测代理是否在
/// 客户端断开后中止了上游请求。`send_head = false` 时连响应头都不回。
async fn hanging_upstream(
    send_head: bool,
) -> (
    String,
    Arc<AtomicUsize>,
    tokio::sync::mpsc::UnboundedReceiver<std::time::Instant>,
) {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let connections = Arc::new(AtomicUsize::new(0));
    let conns = connections.clone();
    let (closed_tx, closed_rx) = tokio::sync::mpsc::unbounded_channel();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                return;
            };
            conns.fetch_add(1, Ordering::SeqCst);
            let closed_tx = closed_tx.clone();
            tokio::spawn(async move {
                if !read_http_request(&mut sock).await {
                    let _ = closed_tx.send(std::time::Instant::now());
                    return;
                }
                if send_head {
                    let _ = sock
                        .write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ntransfer-encoding: chunked\r\n\r\n")
                        .await;
                    let _ = sock.flush().await;
                }
                let mut buf = [0u8; 1024];
                loop {
                    match sock.read(&mut buf).await {
                        Ok(0) | Err(_) => break,
                        Ok(_) => {}
                    }
                }
                let _ = closed_tx.send(std::time::Instant::now());
            });
        }
    });
    (format!("http://{addr}"), connections, closed_rx)
}

// (10) 已提交后客户端断开：上游请求被立即中止（mock 观测到连接关闭），且不再
//      发起新请求（计费保护）
#[tokio::test]
async fn client_disconnect_after_commit_aborts_upstream_request() {
    use futures_util::StreamExt;
    let (upstream_url, connections, mut closed_rx) = hanging_upstream(true).await;
    let mut cfg = proxy_config_for(&upstream_url);
    cfg.keepalive_interval_secs = 1;
    let (proxy_url, _h2) = bind_random_router(aproxy::proxy::router(AppState::new(cfg))).await;

    let resp = local_client()
        .post(format!("{proxy_url}/v1/messages"))
        .header("accept", "application/json")
        .json(&cc_stream_body())
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200, "上游 SSE 头已提交");
    let mut stream = resp.bytes_stream();
    let first = tokio::time::timeout(Duration::from_secs(3), stream.next())
        .await
        .expect("应在一个保活间隔左右收到心跳")
        .unwrap()
        .unwrap();
    assert!(String::from_utf8_lossy(&first).contains(": keepalive"));
    drop(stream); // 断开
    let dropped_at = std::time::Instant::now();

    let closed_at = tokio::time::timeout(Duration::from_secs(5), closed_rx.recv())
        .await
        .expect("客户端断开后 5s 内上游连接应被关闭（计费保护）")
        .unwrap();
    assert!(
        closed_at.duration_since(dropped_at) < Duration::from_secs(3),
        "上游连接应在断开后很快关闭"
    );
    tokio::time::sleep(Duration::from_millis(1500)).await;
    assert_eq!(
        connections.load(Ordering::SeqCst),
        1,
        "断开后不得再发起新的上游请求"
    );
}

// (10b) 提交前（上游连响应头都没回、还没到保活间隔）客户端断开：同样立即中止
//       上游请求——handler future 被 drop，后台任务经 oneshot 关闭感知
#[tokio::test]
async fn client_disconnect_before_commit_aborts_upstream_request() {
    let (upstream_url, connections, mut closed_rx) = hanging_upstream(false).await;
    let mut cfg = proxy_config_for(&upstream_url);
    cfg.keepalive_interval_secs = 30; // 测试窗口内绝不提交
    let (proxy_url, _h2) = bind_random_router(aproxy::proxy::router(AppState::new(cfg))).await;

    let fut = local_client()
        .post(format!("{proxy_url}/v1/messages"))
        .header("accept", "application/json")
        .json(&cc_stream_body())
        .send();
    let res = tokio::time::timeout(Duration::from_millis(800), fut).await;
    assert!(res.is_err(), "提交前客户端不应收到任何响应");
    let dropped_at = std::time::Instant::now();

    let closed_at = tokio::time::timeout(Duration::from_secs(5), closed_rx.recv())
        .await
        .expect("客户端提交前断开，5s 内上游连接应被关闭（计费保护）")
        .unwrap();
    assert!(closed_at.duration_since(dropped_at) < Duration::from_secs(3));
    assert_eq!(connections.load(Ordering::SeqCst), 1);
}

// (11) 磁盘 spool 的大请求体（>1 MiB，stream 键排在大字段之后）也能识别顶层
//      stream:true；只在嵌套层出现的 stream:true 不算
#[tokio::test]
async fn keepalive_trigger_detects_stream_flag_in_disk_spooled_body() {
    use tempfile::TempDir;

    let sizes = Arc::new(Mutex::new(Vec::<usize>::new()));
    let s2 = sizes.clone();
    let upstream = Router::new().route(
        "/v1/messages",
        any(move |req: axum::extract::Request| {
            let s = s2.clone();
            async move {
                let bytes = axum::body::to_bytes(req.into_body(), 8 * 1024 * 1024)
                    .await
                    .unwrap();
                s.lock().unwrap().push(bytes.len());
                // 慢于一个保活间隔才回头：保活适用的请求届时已收到骨架头与心跳
                tokio::time::sleep(Duration::from_millis(1500)).await;
                sse_upstream_response(SSE_PAYLOAD)
            }
        }),
    );
    let (upstream_url, _h1) = bind_random_router(upstream).await;
    let spool_dir = TempDir::new().unwrap();
    let mut cfg = proxy_config_for(&upstream_url);
    cfg.keepalive_interval_secs = 1;
    cfg.spool_dir_override = Some(spool_dir.path().to_path_buf());
    let (proxy_url, _h2) = bind_random_router(aproxy::proxy::router(AppState::new(cfg))).await;
    let client = local_client();

    let big = "x".repeat(1536 * 1024);
    // 顶层 stream:true 排在 1.5 MiB 的字段之后：必须扫完整个（落盘的）请求体
    let top = serde_json::to_vec(&serde_json::json!({
        "model": "m",
        "messages": [{"role": "user", "content": big}],
        "stream": true
    }))
    .unwrap();
    // 只有嵌套层的 stream:true（顶层是 false）
    let nested = serde_json::to_vec(&serde_json::json!({
        "model": "m",
        "messages": [{"role": "user", "content": big, "stream": true}],
        "stream": false
    }))
    .unwrap();
    assert!(top.len() > 1024 * 1024 && nested.len() > 1024 * 1024);

    let resp = client
        .post(format!("{proxy_url}/v1/messages"))
        .header("accept", "application/json")
        .header("content-type", "application/json")
        .body(top.clone())
        .send()
        .await
        .unwrap();
    let body = resp.text().await.unwrap();
    let (beats, rest) = split_leading_keepalives(&body);
    assert!(
        beats >= 1 && rest == SSE_PAYLOAD,
        "落盘大请求体的顶层 stream:true 应触发保活: {:?}",
        &body[..body.len().min(200)]
    );

    let resp = client
        .post(format!("{proxy_url}/v1/messages"))
        .header("accept", "application/json")
        .header("content-type", "application/json")
        .body(nested.clone())
        .send()
        .await
        .unwrap();
    assert_eq!(
        resp.text().await.unwrap(),
        SSE_PAYLOAD,
        "嵌套层的 stream:true 不算（顶层是 false）"
    );

    assert_eq!(
        *sizes.lock().unwrap(),
        vec![top.len(), nested.len()],
        "上游收到完整请求体"
    );
    let leftover: Vec<_> = std::fs::read_dir(spool_dir.path())
        .unwrap()
        .filter_map(Result::ok)
        .collect();
    assert!(leftover.is_empty(), "请求结束后不应残留临时文件");
}

// (8) 配置了 response_transform：不提交上游真实头（format 可能改写 status/头），
//     只在一个保活间隔后提交骨架头；成功后回放转换后的 body。需要 format-echo
//     example（只跑本文件时先 `cargo build --example format-echo`，见 common::format_echo_path）
#[tokio::test]
async fn keepalive_with_response_transform_commits_skeleton_not_upstream_head() {
    const FIRST: &str = "event: message_start\ndata: {\"type\":\"message_start\"}\n\n";
    const SECOND: &str = "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n";
    let upstream = Router::new().route(
        "/v1/messages",
        any(|| async { slow_sse_upstream_response(FIRST, Duration::from_millis(2500), SECOND) }),
    );
    let (upstream_url, _h1) = bind_random_router(upstream).await;
    let mut cfg = proxy_config_for(&upstream_url);
    cfg.keepalive_interval_secs = 1;
    let (file, diags) = aproxy::config::file::parse(
        "[[format]]\ncommand='f'\nstages=['response']\nargs=['upper']\ntimeout_secs=10",
        std::path::Path::new("test.toml"),
    );
    assert!(diags.is_empty());
    cfg.formats = file.format.unwrap();
    cfg.formats[0].command = format_echo_path().display().to_string();
    let (proxy_url, _h2) = bind_random_router(aproxy::proxy::router(AppState::new(cfg))).await;

    let t0 = std::time::Instant::now();
    let resp = local_client()
        .post(format!("{proxy_url}/v1/messages"))
        .header("accept", "application/json")
        .json(&cc_stream_body())
        .send()
        .await
        .unwrap();
    let head_at = t0.elapsed();
    assert_eq!(resp.status(), 200);
    assert!(
        head_at >= Duration::from_millis(900) && head_at < Duration::from_millis(2000),
        "配置 response_transform 时上游头到了也不提交，约一个保活间隔后提交骨架，实际 {head_at:?}"
    );
    assert_eq!(
        header_str(&resp, "x-upstream-marker"),
        None,
        "不得透传上游真实头"
    );
    assert_eq!(
        header_str(&resp, "content-type").as_deref(),
        Some("text/event-stream")
    );
    let body = resp.text().await.unwrap();
    let (beats, rest) = split_leading_keepalives(&body);
    assert!(beats >= 1, "{body:?}");
    assert_eq!(
        rest,
        format!("{FIRST}{SECOND}").to_uppercase(),
        "回放转换后的 body"
    );
}

/// 客户端在上游大响应正落盘 spool 时断开的场景：上游回 SSE 头后吐 2 MiB（超过
/// 1 MiB 驻留阈值 → 溢写磁盘）然后挂住不结束。确认临时文件已出现后断开客户端，
/// 返回断开后 5s 内 spool 目录是否清空
async fn spool_dir_cleared_after_disconnect_mid_spool(stream_flag: bool) -> Result<(), String> {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                return;
            };
            tokio::spawn(async move {
                if !read_http_request(&mut sock).await {
                    return;
                }
                let _ = sock
                    .write_all(b"HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ntransfer-encoding: chunked\r\n\r\n")
                    .await;
                let line = format!("data: {}\n\n", "z".repeat(1000));
                let mut sent = 0usize;
                while sent < 2 * 1024 * 1024 {
                    let chunk = format!("{:x}\r\n{}\r\n", line.len(), line);
                    if sock.write_all(chunk.as_bytes()).await.is_err() {
                        return;
                    }
                    sent += line.len();
                }
                let _ = sock.flush().await;
                let mut buf = [0u8; 1024];
                while let Ok(n) = sock.read(&mut buf).await {
                    if n == 0 {
                        break;
                    }
                }
            });
        }
    });
    let spool_dir = tempfile::TempDir::new().unwrap();
    let mut cfg = proxy_config_for(&format!("http://{addr}"));
    cfg.keepalive_interval_secs = 1;
    cfg.spool_dir_override = Some(spool_dir.path().to_path_buf());
    let (proxy_url, _h2) = bind_random_router(aproxy::proxy::router(AppState::new(cfg))).await;
    let body = if stream_flag {
        cc_stream_body()
    } else {
        serde_json::json!({"model": "m", "stream": false})
    };
    let fut = local_client()
        .post(format!("{proxy_url}/v1/messages"))
        .header("accept", "application/json")
        .json(&body)
        .send();
    // 后台持有请求（与可能已到的响应）：abort 即断开客户端连接
    let client_task = tokio::spawn(async move {
        let resp = fut.await;
        tokio::time::sleep(Duration::from_secs(60)).await;
        drop(resp);
    });
    let count = || std::fs::read_dir(spool_dir.path()).unwrap().count();
    let deadline = std::time::Instant::now() + Duration::from_secs(10);
    while count() == 0 {
        if std::time::Instant::now() > deadline {
            return Err("前提不成立：10s 内上游的 2 MiB 没有溢写磁盘".to_string());
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    client_task.abort();
    let deadline = std::time::Instant::now() + Duration::from_secs(5);
    while count() > 0 {
        if std::time::Instant::now() > deadline {
            let left: Vec<_> = std::fs::read_dir(spool_dir.path())
                .unwrap()
                .filter_map(Result::ok)
                .map(|e| e.file_name())
                .collect();
            return Err(format!("客户端断开 5s 后半截 spool 文件仍残留: {left:?}"));
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    Ok(())
}

// 上游响应正落盘 spool 时客户端断开：半截 .spooltmp 当场删除，不留到下次启动。
// 保活通道（stream:true，已提交上游真实头）与不保活的缓冲路径都要覆盖——两者
// 都是「在途 forward_once future 被 drop」，缓冲区的 Drop 必须清理磁盘文件
#[tokio::test]
async fn spool_file_removed_when_client_disconnects_mid_spool() {
    spool_dir_cleared_after_disconnect_mid_spool(true)
        .await
        .unwrap_or_else(|e| panic!("保活通道: {e}"));
    spool_dir_cleared_after_disconnect_mid_spool(false)
        .await
        .unwrap_or_else(|e| panic!("非保活路径: {e}"));
}

/// 上游：响应头立即发出，体在 `delay` 后一次发完——「2xx 头先到、体慢」的形态
fn delayed_body_response(
    status: StatusCode,
    content_type: &'static str,
    delay: Duration,
    body: &'static str,
) -> axum::response::Response {
    let stream = futures_util::stream::once(async move {
        tokio::time::sleep(delay).await;
        Ok::<Bytes, std::io::Error>(Bytes::from_static(body.as_bytes()))
    });
    axum::response::Response::builder()
        .status(status)
        .header("content-type", content_type)
        .body(axum::body::Body::from_stream(stream))
        .unwrap()
}

// stream:true 的非 SSE 流（Ollama 原生 /api/chat：application/x-ndjson）在默认
// keepalive_trigger = any 下：上游 2xx 头已到、体要生成超过一个保活间隔——不得
// 提交 SSE 骨架（content-type 被改写、正文混入 `: keepalive` 行会让逐行 JSON
// 解析失败），这次尝试成功就原样直通
#[tokio::test]
async fn keepalive_ndjson_stream_true_passes_through_unaltered() {
    const FIRST: &str = "{\"message\":{\"content\":\"he\"},\"done\":false}\n";
    const SECOND: &str = "{\"message\":{\"content\":\"llo\"},\"done\":true}\n";
    let upstream = Router::new().route(
        "/api/chat",
        any(|| async {
            let stream = futures_util::stream::unfold(0u8, |step| async move {
                match step {
                    0 => Some((
                        Ok::<Bytes, std::io::Error>(Bytes::from_static(FIRST.as_bytes())),
                        1,
                    )),
                    1 => {
                        tokio::time::sleep(Duration::from_millis(2500)).await;
                        Some((Ok(Bytes::from_static(SECOND.as_bytes())), 2))
                    }
                    _ => None,
                }
            });
            axum::response::Response::builder()
                .status(StatusCode::OK)
                .header("content-type", "application/x-ndjson")
                .body(axum::body::Body::from_stream(stream))
                .unwrap()
        }),
    );
    let (upstream_url, _h1) = bind_random_router(upstream).await;
    let mut cfg = proxy_config_for(&upstream_url);
    cfg.keepalive_interval_secs = 1;
    let (proxy_url, _h2) = bind_random_router(aproxy::proxy::router(AppState::new(cfg))).await;

    let resp = local_client()
        .post(format!("{proxy_url}/api/chat"))
        .header("accept", "application/json")
        .json(&serde_json::json!({"model": "llama3", "messages": [], "stream": true}))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    assert_eq!(
        header_str(&resp, "content-type").as_deref(),
        Some("application/x-ndjson"),
        "非 SSE 的流不得被改写成 text/event-stream"
    );
    let body = resp.text().await.unwrap();
    assert_eq!(body, format!("{FIRST}{SECOND}"), "正文原样，不得混入心跳");
    assert!(
        body.lines()
            .all(|l| serde_json::from_str::<serde_json::Value>(l).is_ok()),
        "每一行都必须是合法 JSON: {body:?}"
    );
}

/// 心跳节拍已过，但已收到 200 JSON 头，决定是否还要重试之前不能抢先改成 SSE。
#[tokio::test]
async fn retry_body_preserves_paused_json_headers_when_the_rule_stops() {
    const FAILURE: &str = r#"{"error":{"message":"not supported"}}"#;
    let upstream = Router::new().route(
        "/v1/messages",
        any(|| async {
            delayed_body_response(
                StatusCode::OK,
                "application/json",
                Duration::from_millis(1500),
                FAILURE,
            )
        }),
    );
    let (url, _server) = bind_random_router(upstream).await;
    let mut cfg = proxy_config_for(&url);
    cfg.keepalive_interval_secs = 1;
    cfg.retry_rules.push(aproxy::config::RetryRule {
        path: None,
        status: Some(vec![200]),
        body: Some("not supported".into()),
        max_attempts: 1,
    });
    let (proxy, _instance) = bind_random_router(aproxy::proxy::router(AppState::new(cfg))).await;
    let resp = local_client()
        .post(format!("{proxy}/v1/messages"))
        .json(&cc_stream_body())
        .timeout(Duration::from_secs(10))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    assert_eq!(resp.headers()["content-type"], "application/json");
    assert_eq!(resp.headers()["x-aproxy-error"], "retry_exhausted");
    assert_eq!(resp.text().await.unwrap(), FAILURE);
}

// 暂停只限那一次尝试：stream:true 请求遇到「200 + error JSON」（Claude Code 的
// 真实场景），每次的 2xx 头都先到、错误体 1.5s 后才到。第 1 次尝试期间暂停、
// 跳过了 1s 时的骨架提交；它一判定需要重试，就必须立刻补提交骨架、之后照常
// 心跳——暂停若延续下去，客户端要到很晚甚至最终成功都收不到保活字节
#[tokio::test]
async fn keepalive_pause_for_non_sse_ends_with_the_attempt() {
    const ERROR_JSON: &str =
        r#"{"type":"error","error":{"type":"overloaded_error","message":"Overloaded"}}"#;
    let counter = Arc::new(AtomicUsize::new(0));
    let c2 = counter.clone();
    let upstream = Router::new().route(
        "/v1/messages",
        any(move || {
            let c = c2.clone();
            async move {
                if c.fetch_add(1, Ordering::SeqCst) < 2 {
                    delayed_body_response(
                        StatusCode::OK,
                        "application/json",
                        Duration::from_millis(1500),
                        ERROR_JSON,
                    )
                } else {
                    sse_upstream_response(SSE_PAYLOAD)
                }
            }
        }),
    );
    let (upstream_url, _h1) = bind_random_router(upstream).await;
    let mut cfg = proxy_config_for(&upstream_url);
    cfg.keepalive_interval_secs = 1;
    let (proxy_url, _h2) = bind_random_router(aproxy::proxy::router(AppState::new(cfg))).await;

    let t0 = std::time::Instant::now();
    let resp = local_client()
        .post(format!("{proxy_url}/v1/messages"))
        .header("accept", "application/json")
        .json(&cc_stream_body())
        .send()
        .await
        .unwrap();
    let head_at = t0.elapsed();
    assert_eq!(resp.status(), 200);
    assert!(
        head_at >= Duration::from_millis(1300) && head_at < Duration::from_millis(2500),
        "第 1 次尝试（1.5s）一结束就应补提交骨架头，实际 {head_at:?}"
    );
    assert_eq!(
        header_str(&resp, "content-type").as_deref(),
        Some("text/event-stream"),
        "重试期间应已提交骨架头"
    );
    let body = resp.text().await.unwrap();
    let (beats, rest) = split_leading_keepalives(&body);
    assert!(beats >= 2, "重试期间心跳应持续: {body:?}");
    assert_eq!(rest, SSE_PAYLOAD, "最终回放成功那一次的字节");
    assert_eq!(
        counter.load(Ordering::SeqCst),
        3,
        "两次 200+error JSON + 一次成功"
    );
}

// 「需要重试」本身不提交：失败后的零延迟重试很快成功时，客户端拿到的是上游
// 真实的 status/头/体（无骨架、无心跳）
#[tokio::test]
async fn keepalive_quick_retry_success_keeps_real_upstream_head() {
    let counter = Arc::new(AtomicUsize::new(0));
    let c2 = counter.clone();
    let upstream = Router::new().route(
        "/v1/messages",
        any(move || {
            let c = c2.clone();
            async move {
                if c.fetch_add(1, Ordering::SeqCst) < 2 {
                    (StatusCode::from_u16(529).unwrap(), "overloaded").into_response()
                } else {
                    sse_upstream_response(SSE_PAYLOAD)
                }
            }
        }),
    );
    let (upstream_url, _h1) = bind_random_router(upstream).await;
    let mut cfg = proxy_config_for(&upstream_url);
    cfg.keepalive_interval_secs = 1;
    let (proxy_url, _h2) = bind_random_router(aproxy::proxy::router(AppState::new(cfg))).await;

    let resp = local_client()
        .post(format!("{proxy_url}/v1/messages"))
        .header("accept", "application/json")
        .json(&cc_stream_body())
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    assert_eq!(
        header_str(&resp, "x-upstream-marker").as_deref(),
        Some("real-head"),
        "重试后很快成功应回放上游真实头"
    );
    assert_eq!(resp.text().await.unwrap(), SSE_PAYLOAD, "原样字节，无心跳");
    assert_eq!(counter.load(Ordering::SeqCst), 3, "两次 529 + 一次成功");
}

// 上游无视 accept-encoding: identity 仍以 gzip 回 2xx SSE、且头慢于一个保活间隔
// （骨架头已提交，不含 content-encoding）：回放前必须完整解码，客户端拿到的是
// 明文 SSE；压缩体损坏/截断时不能回放半截，以终态 SSE error 事件收场
#[tokio::test]
async fn keepalive_committed_replay_decodes_compression_ignoring_identity() {
    use std::io::Write;
    let mut enc = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    enc.write_all(SSE_PAYLOAD.as_bytes()).unwrap();
    let gz = Bytes::from(enc.finish().unwrap());
    let truncated = gz.slice(..gz.len() / 2);
    let gz_response = |body: Bytes| async move {
        tokio::time::sleep(Duration::from_millis(1500)).await;
        axum::response::Response::builder()
            .status(StatusCode::OK)
            .header("content-type", "text/event-stream")
            .header("content-encoding", "gzip")
            .body(axum::body::Body::from(body))
            .unwrap()
    };
    let upstream = Router::new()
        .route("/v1/ok", any(move || gz_response(gz.clone())))
        .route("/v1/bad", any(move || gz_response(truncated.clone())));
    let (upstream_url, _h1) = bind_random_router(upstream).await;
    let mut cfg = proxy_config_for(&upstream_url);
    cfg.keepalive_interval_secs = 1;
    let (proxy_url, _h2) = bind_random_router(aproxy::proxy::router(AppState::new(cfg))).await;
    let client = local_client();
    let send = |path: &str| {
        client
            .post(format!("{proxy_url}{path}"))
            .header("accept", "application/json")
            .header("accept-encoding", "gzip, deflate, br, zstd")
            .json(&cc_stream_body())
            .send()
    };

    let resp = send("/v1/ok").await.unwrap();
    assert_eq!(resp.status(), 200);
    assert_eq!(
        header_str(&resp, "content-encoding"),
        None,
        "已提交的是骨架头，不声明压缩"
    );
    let bytes = resp.bytes().await.unwrap();
    let body = String::from_utf8(bytes.to_vec()).expect("回放体应是解码后的明文");
    let (beats, rest) = split_leading_keepalives(&body);
    assert!(beats >= 1, "{body:?}");
    assert_eq!(rest, SSE_PAYLOAD, "回放的是完整解码后的上游 SSE");

    let resp = send("/v1/bad").await.unwrap();
    let body = tokio::time::timeout(Duration::from_secs(10), resp.text())
        .await
        .expect("解码失败应以终态事件结束（10s 内）")
        .unwrap();
    let (beats, rest) = split_leading_keepalives(&body);
    assert!(beats >= 1, "{body:?}");
    assert!(
        rest.starts_with("event: error\n") && rest.contains("\"code\":\"decode_failed\""),
        "截断的压缩体不得回放半截，应以终态 error 事件收场: {body:?}"
    );
}

// 已提交后客户端断开、保活间隔很长（30s）：中止上游不能等到下一次心跳写失败，
// 必须靠断开信号立即生效（< 1s）
#[tokio::test]
async fn client_disconnect_after_commit_aborts_upstream_promptly_with_long_interval() {
    let (upstream_url, connections, mut closed_rx) = hanging_upstream(true).await;
    let mut cfg = proxy_config_for(&upstream_url);
    cfg.keepalive_interval_secs = 30;
    let (proxy_url, _h2) = bind_random_router(aproxy::proxy::router(AppState::new(cfg))).await;

    let resp = local_client()
        .post(format!("{proxy_url}/v1/messages"))
        .header("accept", "application/json")
        .json(&cc_stream_body())
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200, "上游 SSE 头已先行提交");
    tokio::time::sleep(Duration::from_millis(300)).await;
    drop(resp);
    let dropped_at = std::time::Instant::now();

    let closed_at = tokio::time::timeout(Duration::from_secs(5), closed_rx.recv())
        .await
        .expect("客户端断开后上游连接应很快关闭（不等 30s 的下一次心跳）")
        .unwrap();
    assert!(
        closed_at.duration_since(dropped_at) < Duration::from_secs(1),
        "断开到中止上游应 < 1s，实际 {:?}",
        closed_at.duration_since(dropped_at)
    );
    assert_eq!(connections.load(Ordering::SeqCst), 1);
}

// 尚未提交时，每一轮尝试都可以先行提交上游真实头：首次 529（很快）→ 第 2 次
// 回 2xx SSE 头、体很慢——第 2 次尝试的真实头一到就提交，缓冲期间照常心跳
#[tokio::test]
async fn keepalive_forwards_upstream_sse_head_of_a_retry_attempt() {
    const FIRST: &str = "event: message_start\ndata: {\"type\":\"message_start\"}\n\n";
    const SECOND: &str = "event: message_stop\ndata: {\"type\":\"message_stop\"}\n\n";
    let counter = Arc::new(AtomicUsize::new(0));
    let c2 = counter.clone();
    let upstream = Router::new().route(
        "/v1/messages",
        any(move || {
            let c = c2.clone();
            async move {
                if c.fetch_add(1, Ordering::SeqCst) == 0 {
                    (StatusCode::from_u16(529).unwrap(), "overloaded").into_response()
                } else {
                    slow_sse_upstream_response(FIRST, Duration::from_millis(2500), SECOND)
                }
            }
        }),
    );
    let (upstream_url, _h1) = bind_random_router(upstream).await;
    let mut cfg = proxy_config_for(&upstream_url);
    cfg.keepalive_interval_secs = 1;
    let (proxy_url, _h2) = bind_random_router(aproxy::proxy::router(AppState::new(cfg))).await;

    let t0 = std::time::Instant::now();
    let resp = local_client()
        .post(format!("{proxy_url}/v1/messages"))
        .header("accept", "application/json")
        .json(&cc_stream_body())
        .send()
        .await
        .unwrap();
    let head_at = t0.elapsed();
    assert!(
        head_at < Duration::from_millis(800),
        "第 2 次尝试的上游 SSE 头一到就应提交（早于首个保活 tick），实际 {head_at:?}"
    );
    assert_eq!(
        header_str(&resp, "x-upstream-marker").as_deref(),
        Some("real-head"),
        "提交的是重试那次的上游真实头"
    );
    let body = resp.text().await.unwrap();
    let (beats, rest) = split_leading_keepalives(&body);
    assert!(beats >= 2, "缓冲期间心跳应持续: {body:?}");
    assert_eq!(rest, format!("{FIRST}{SECOND}"));
    assert_eq!(counter.load(Ordering::SeqCst), 2);
}

// ---------------------------------------------------------------------------
// 22. 仅转发模式：门控分块 mock（下面 22a/22b 两条对照测试共用）
//
// 「首字节是否真·增量转发」需要一个能**停在半途等外部放行**的上游：吐第一块
// 之后挂起，测试确认收到首块才放行，再吐第二块。默认模式必须 spool 完整响应
// 才回放，故放行前一个字节都拿不到；仅转发模式边收边发，放行前就该拿到首块。
// 两条测试跑同一个 mock，互为对照——单独一条无法证明断言有鉴别力。
// ---------------------------------------------------------------------------

/// 门控分块 mock：任何匹配 `path` 的请求都在响应里先吐 `first`，随后**停等**
/// 调用方通过返回的 oneshot 放行，再吐 `second` 并正常结束。
///
/// 返回 `(router, release)`：`release.send(())` 即放行。
fn gated_chunk_router(
    path: &'static str,
    first: &'static [u8],
    second: &'static [u8],
) -> (Router, tokio::sync::oneshot::Sender<()>) {
    let (release, rx) = tokio::sync::oneshot::channel::<()>();
    // oneshot::Receiver 不是 Clone：门控状态放进 Arc<Mutex<Option<..>>>，
    // 首个请求 take() 出来 await（只放行一次）。
    let gate: Arc<tokio::sync::Mutex<Option<tokio::sync::oneshot::Receiver<()>>>> =
        Arc::new(tokio::sync::Mutex::new(Some(rx)));

    let router = Router::new().route(
        path,
        any(move |_req: axum::extract::Request| {
            let gate = gate.clone();
            async move {
                // unfold 的流是一次性的，故每次请求都在 handler 内新建
                let stream = futures_util::stream::unfold(0u8, move |step| {
                    let gate = gate.clone();
                    async move {
                        match step {
                            0 => Some((Ok::<Bytes, std::io::Error>(Bytes::from_static(first)), 1)),
                            1 => {
                                let rx = gate.lock().await.take();
                                if let Some(rx) = rx {
                                    let _ = rx.await;
                                }
                                Some((Ok(Bytes::from_static(second)), 2))
                            }
                            _ => None,
                        }
                    }
                });
                axum::response::Response::builder()
                    .status(StatusCode::OK)
                    .header("content-type", "text/event-stream")
                    .body(axum::body::Body::from_stream(stream))
                    .unwrap()
            }
        }),
    );
    (router, release)
}

// ---------------------------------------------------------------------------
// 22a. 仅转发模式：真·增量流——上游放行之前客户端就应拿到首块
// ---------------------------------------------------------------------------
#[tokio::test]
async fn forward_only_streams_incrementally() {
    use futures_util::StreamExt;

    let (upstream, release) =
        gated_chunk_router("/v1/messages", b"data: chunk-A\n\n", b"data: chunk-B\n\n");
    let (upstream_url, _h1) = bind_random_router(upstream).await;

    let mut cfg = proxy_config_for(&upstream_url);
    cfg.forward_only = Some(true);
    let proxy_state = AppState::new(cfg);
    let (proxy_url, _h2) = bind_random_router(aproxy::proxy::router(proxy_state)).await;

    let client = local_client();
    let resp = client
        .post(format!("{proxy_url}/v1/messages"))
        .body("ping")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200, "上游 200 应原样透传");

    let mut stream = resp.bytes_stream();
    // 关键断言：**放行之前**就必须收到首块。上游此刻还挂在第 1 步的 await 上，
    // 能拿到 chunk-A 只可能来自「边收边发」。
    let first = tokio::time::timeout(Duration::from_secs(3), stream.next()).await;
    let first = first.unwrap_or_else(|e| {
        panic!("仅转发模式应在上游放行前就转发首块，但 3 秒内未收到任何字节: {e}")
    });
    let first = first
        .expect("响应流不应在首块前结束")
        .expect("首块不应是错误");
    assert_eq!(
        first.as_ref(),
        b"data: chunk-A\n\n",
        "首块字节必须原样到达客户端"
    );

    // 放行后应拿到第二块并正常收尾
    release.send(()).unwrap();
    let mut rest = Vec::new();
    while let Some(chunk) = stream.next().await {
        rest.extend_from_slice(&chunk.expect("第二块不应是错误"));
    }
    assert_eq!(
        rest.as_slice(),
        b"data: chunk-B\n\n",
        "放行后应收到第二块并正常收尾"
    );
}

// ---------------------------------------------------------------------------
// 22b. 负向对照：同款 mock 走**默认（非仅转发）模式**——必须 spool 完整响应
//      才回放，3 秒内拿不到任何字节。没有这一条，22a 的断言无法证明有鉴别力
//      （可能只是「恰好为真」）。
// ---------------------------------------------------------------------------
#[tokio::test]
async fn default_mode_buffers_whole_response_before_first_byte() {
    use futures_util::StreamExt;

    let (upstream, release) =
        gated_chunk_router("/v1/messages", b"data: chunk-A\n\n", b"data: chunk-B\n\n");
    let (upstream_url, _h1) = bind_random_router(upstream).await;

    // 显式关掉仅转发（也是内置默认），确保走的是缓冲 + spool 回放路径
    let mut cfg = proxy_config_for(&upstream_url);
    cfg.forward_only = Some(false);
    let proxy_state = AppState::new(cfg);
    let (proxy_url, _h2) = bind_random_router(aproxy::proxy::router(proxy_state)).await;

    let client = local_client();
    // 默认模式下连响应头都要等 spool 完成才发（build_replay_response 在读完
    // 整个上游响应之后才调用），故 send() 本身就该超时——两者一并用超时包住
    let fut = client
        .post(format!("{proxy_url}/v1/messages"))
        .body("ping")
        .send();
    let got = tokio::time::timeout(Duration::from_secs(3), async move {
        let resp = fut.await.unwrap();
        resp.bytes_stream().next().await
    })
    .await;
    assert!(
        got.is_err(),
        "默认模式必须 spool 完整响应才回放，3 秒内不得有任何字节（含响应头）到达客户端；\
         实际拿到: {got:?}"
    );

    // 放行让上游收尾，避免遗留挂起的任务
    release.send(()).unwrap();
}

// ---------------------------------------------------------------------------
// 22c. 仅转发模式：上游 5xx + 错误 JSON 一律不重试，原样透传给客户端
//      （默认模式会对这种响应重试——见测试 1/2）
// ---------------------------------------------------------------------------
#[tokio::test]
async fn forward_only_does_not_retry_on_error_status() {
    const ERROR_BODY: &str =
        r#"{"type":"error","error":{"type":"overloaded_error","message":"busy"}}"#;

    let counter = Arc::new(AtomicUsize::new(0));
    let c2 = counter.clone();
    let upstream = Router::new().route(
        "/v1/messages",
        any(move || {
            let c = c2.clone();
            async move {
                c.fetch_add(1, Ordering::SeqCst);
                (
                    StatusCode::INTERNAL_SERVER_ERROR,
                    [("content-type", "application/json")],
                    ERROR_BODY,
                )
                    .into_response()
            }
        }),
    );
    let (upstream_url, _h1) = bind_random_router(upstream).await;

    let mut cfg = proxy_config_for(&upstream_url);
    cfg.forward_only = Some(true);
    let proxy_state = AppState::new(cfg);
    let (proxy_url, _h2) = bind_random_router(aproxy::proxy::router(proxy_state)).await;

    let client = local_client();
    let resp = client
        .post(format!("{proxy_url}/v1/messages"))
        .body("{}")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 500, "上游 500 应原样透传");
    let body = resp.bytes().await.unwrap();
    assert_eq!(
        body.as_ref(),
        ERROR_BODY.as_bytes(),
        "错误体必须原样到达客户端——既不被拦截判定，也不被重试替换"
    );
    assert_eq!(
        counter.load(Ordering::SeqCst),
        1,
        "仅转发模式不得重试：上游应被调用恰好 1 次"
    );
}

// ---------------------------------------------------------------------------
// 22d. 仅转发模式：api_key / override_headers 照常生效，路径与查询串透传
//      （本模式的用户场景本体：本地改写鉴权头 + 真流式）
// ---------------------------------------------------------------------------
#[tokio::test]
async fn forward_only_applies_header_overrides() {
    let upstream = Router::new().route(
        "/v1/echo",
        any(|req: axum::extract::Request| async move {
            let pick = |name: &str| {
                req.headers()
                    .get(name)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("")
                    .to_string()
            };
            let uri = req.uri().to_string();
            axum::Json(serde_json::json!({
                "uri": uri,
                "auth": pick("authorization"),
                "ov": pick("x-override"),
            }))
            .into_response()
        }),
    );
    let (upstream_url, _h1) = bind_random_router(upstream).await;

    let mut cfg = proxy_config_for(&upstream_url);
    cfg.forward_only = Some(true);
    cfg.api_key = Some("sk-forward".to_string());
    cfg.override_headers
        .insert("x-override".to_string(), "forced".to_string());
    let proxy_state = AppState::new(cfg);
    let (proxy_url, _h2) = bind_random_router(aproxy::proxy::router(proxy_state)).await;

    let client = local_client();
    let resp = client
        .get(format!("{proxy_url}/v1/echo?a=1&b=two"))
        .header("x-override", "client-value")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let body: serde_json::Value = resp.json().await.unwrap();
    assert_eq!(
        body["auth"], "Bearer sk-forward",
        "api_key 应转为 Bearer authorization 到达上游"
    );
    assert_eq!(
        body["ov"], "forced",
        "override_headers 应无条件覆盖客户端值"
    );
    assert_eq!(
        body["uri"], "/v1/echo?a=1&b=two",
        "路径与查询串必须照常透传（仅转发模式只在请求体与响应体上改变行为）"
    );
}

#[tokio::test]
async fn forward_only_returns_502_when_upstream_body_never_starts() {
    use tokio::io::AsyncWriteExt as _;

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let upstream = tokio::spawn(async move {
        let (mut sock, _) = listener.accept().await.unwrap();
        assert!(read_http_request(&mut sock).await);
        // 上游正常发出响应头，随后在发送实体前丢失连接。
        sock.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 1\r\n\r\n")
            .await
            .unwrap();
        sock.shutdown().await.unwrap();
        // 只关闭写端，仍排空读端，免得未读的上传分帧令 Windows 丢掉上面的响应。
        let _ = tokio::io::copy(&mut sock, &mut tokio::io::sink()).await;
    });
    let mut config = proxy_config_for(&format!("http://{addr}"));
    config.forward_only = Some(true);
    let state = AppState::new(config);
    let (url, _proxy) = bind_random_router(aproxy::proxy::router(state.clone())).await;
    let response = local_client().get(url).send().await.unwrap();
    let aproxy = expect_aproxy_error(response, 502, "upstream_failed").await;
    assert_eq!(aproxy["details"]["last_code"], "upstream_body_interrupted");
    assert_eq!(state.stats.retries_total.load(Ordering::Relaxed), 0);
    assert!(
        recorded_error(&state)
            .unwrap()
            .0
            .starts_with("upstream_failed:")
    );
    upstream.await.unwrap();
}

// ---------------------------------------------------------------------------
// 22e. 仅转发模式：上游响应流中断 → 直接截断（不注入上游未发出的字节）、
//      不重试、不挂起。裸 TCP 上游：axum 无法模拟「响应中途掐断」。
// ---------------------------------------------------------------------------
#[tokio::test]
async fn forward_only_truncates_on_upstream_abort() {
    use futures_util::StreamExt;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let conns = Arc::new(AtomicUsize::new(0));
    let c2 = conns.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let Ok((mut sock, _)) = listener.accept().await else {
                return;
            };
            c2.fetch_add(1, Ordering::SeqCst);

            // 先把请求读干净再回。裸 TCP 上游不会自动消费请求体，若接收缓冲
            // 仍有未读字节，close 时会对端 RST，把刚写出的响应字节一起丢掉。
            let mut buf = [0u8; 4096];
            loop {
                match tokio::time::timeout(Duration::from_millis(150), sock.read(&mut buf)).await {
                    Ok(Ok(0)) | Ok(Err(_)) | Err(_) => break,
                    Ok(Ok(_)) => continue,
                }
            }

            // 写出一个**完整** chunk 帧后不发终止块直接断开：chunked framing 下
            // FIN 提前到达即「上游响应流中断」
            let partial = b"data: {\"partial\":true}\n\n";
            let mut head = format!(
                "HTTP/1.1 200 OK\r\ncontent-type: text/event-stream\r\ntransfer-encoding: chunked\r\n\r\n{:x}\r\n",
                partial.len()
            )
            .into_bytes();
            head.extend_from_slice(partial);
            head.extend_from_slice(b"\r\n");
            let _ = sock.write_all(&head).await;
            let _ = sock.flush().await;
            drop(sock);
        }
    });

    let mut cfg = proxy_config_for(&format!("http://{addr}"));
    cfg.forward_only = Some(true);
    let proxy_state = AppState::new(cfg);
    let (proxy_url, _h2) = bind_random_router(aproxy::proxy::router(proxy_state)).await;

    let client = local_client();
    let resp = client
        .post(format!("{proxy_url}/v1/messages"))
        .body("{}")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200, "上游已发出响应头，状态码应原样透传");

    let mut stream = resp.bytes_stream();
    let mut got = Vec::new();
    let outcome = tokio::time::timeout(Duration::from_secs(5), async {
        while let Some(chunk) = stream.next().await {
            match chunk {
                Ok(c) => got.extend_from_slice(&c),
                Err(_) => return "err",
            }
        }
        "eof"
    })
    .await;
    let outcome = outcome
        .unwrap_or_else(|e| panic!("上游中途断开后响应流必须立刻结束，不得在 5 秒内挂起: {e}"));
    assert_eq!(
        outcome, "err",
        "半截 chunked 帧应表现为响应流错误（截断），而不是静默 EOF"
    );
    assert_eq!(
        got.as_slice(),
        b"data: {\"partial\":true}\n\n",
        "上游已发出的字节必须原样转发；截断处不得注入任何上游未发出的字节"
    );
    assert_eq!(
        conns.load(Ordering::SeqCst),
        1,
        "仅转发模式不得重试：上游应被连接恰好 1 次"
    );
}

// ---------------------------------------------------------------------------
// 22f. 仅转发模式：全程不 spool。> 1 MiB 请求体 + > 1 MiB 响应往返期间与结束
//      后各做一次目录快照，spool 目录必须始终为空（默认模式这两侧都会溢写磁盘）。
// ---------------------------------------------------------------------------
#[tokio::test]
async fn forward_only_never_spools() {
    use futures_util::StreamExt;
    use tempfile::TempDir;

    // 24 × 64 KiB = 1.5 MiB，必然越过 1 MiB 内存驻留阈值
    const CHUNKS: usize = 24;
    const CHUNK: usize = 64 * 1024;

    let upstream = Router::new().route(
        "/v1/upload",
        any(|req: axum::extract::Request| async move {
            // 请求体（1.5 MiB）必须整份读掉，否则上游侧背压会把发送卡住
            let _ = axum::body::to_bytes(req.into_body(), 16 * 1024 * 1024)
                .await
                .expect("上游应能读完整请求体");
            // 分块 + 小延迟，保证客户端读第一块时响应确实还在途（而非已被
            // 上游一次性塞进缓冲区），「流式读取途中」的快照才有意义
            let stream = futures_util::stream::unfold(0usize, |i| async move {
                if i >= CHUNKS {
                    return None;
                }
                tokio::time::sleep(Duration::from_millis(15)).await;
                Some((
                    Ok::<Bytes, std::io::Error>(Bytes::from(vec![(i % 251) as u8; CHUNK])),
                    i + 1,
                ))
            });
            axum::body::Body::from_stream(stream)
        }),
    );
    let (upstream_url, _h1) = bind_random_router(upstream).await;

    let spool_dir = TempDir::new().unwrap();
    let mut cfg = proxy_config_for(&upstream_url);
    cfg.forward_only = Some(true);
    cfg.spool_dir_override = Some(spool_dir.path().to_path_buf());
    let proxy_state = AppState::new(cfg);
    let (proxy_url, _h2) = bind_random_router(aproxy::proxy::router(proxy_state)).await;

    let assert_spool_empty = |tag: &str| {
        let entries: Vec<_> = std::fs::read_dir(spool_dir.path())
            .unwrap()
            .filter_map(Result::ok)
            .map(|e| e.path())
            .collect();
        assert!(
            entries.is_empty(),
            "{tag}：仅转发模式不得产生任何 spool 临时文件，实际: {entries:?}"
        );
    };

    let big: Vec<u8> = (0..3 * 512 * 1024).map(|i| (i % 251) as u8).collect(); // 1.5 MiB
    let client = local_client();
    let resp = client
        .post(format!("{proxy_url}/v1/upload"))
        .body(big)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    let mut stream = resp.bytes_stream();
    let mut total = 0usize;
    let mut mid_checked = false;
    while let Some(chunk) = stream.next().await {
        total += chunk.expect("响应流不应出错").len();
        if !mid_checked {
            mid_checked = true;
            assert!(
                total < CHUNKS * CHUNK,
                "首块之后响应应仍在流式中（实际已收完 {total} 字节），否则「途中」快照无意义"
            );
            assert_spool_empty("流式读取途中");
        }
    }
    assert_eq!(total, CHUNKS * CHUNK, "响应字节总数应与上游发出的完全一致");
    assert_spool_empty("响应结束后");
}

// ---------------------------------------------------------------------------
// 22g. 仅转发模式：8 MiB 请求体/响应体字节保真，且远低于默认 128 MiB 上限的
//      大流量不得误触 413（流式计数上限只在真正越界时才触发）
// ---------------------------------------------------------------------------
#[tokio::test]
async fn forward_only_large_body_streams_through() {
    const SIZE: usize = 8 * 1024 * 1024; // 8 MiB

    let received = Arc::new(Mutex::new(Vec::<u8>::new()));
    let received_clone = received.clone();
    let resp_payload: Vec<u8> = (0..SIZE).map(|i| (i % 253) as u8).collect();
    let resp_clone = resp_payload.clone();
    let upstream = Router::new().route(
        "/v1/upload",
        any(move |req: axum::extract::Request| {
            let received = received_clone.clone();
            let resp_payload = resp_clone.clone();
            async move {
                let bytes = axum::body::to_bytes(req.into_body(), 32 * 1024 * 1024)
                    .await
                    .expect("上游应能读完整 8 MiB 请求体");
                received.lock().unwrap().extend_from_slice(&bytes);
                axum::body::Body::from(resp_payload)
            }
        }),
    );
    let (upstream_url, _h1) = bind_random_router(upstream).await;

    let mut cfg = proxy_config_for(&upstream_url);
    cfg.forward_only = Some(true);
    let proxy_state = AppState::new(cfg);
    let (proxy_url, _h2) = bind_random_router(aproxy::proxy::router(proxy_state)).await;

    let big: Vec<u8> = (0..SIZE).map(|i| (i % 251) as u8).collect();
    let client = local_client();
    let resp = client
        .post(format!("{proxy_url}/v1/upload"))
        .body(big.clone())
        .send()
        .await
        .unwrap();
    assert_eq!(
        resp.status(),
        200,
        "8 MiB 远低于默认 128 MiB 上限，不得误触 413"
    );
    let got = resp.bytes().await.unwrap();
    assert_eq!(got.len(), SIZE, "响应字节数应保真（期望 {SIZE}）");
    assert_eq!(
        got.as_ref(),
        resp_payload.as_slice(),
        "响应字节必须与上游发出的完全一致"
    );
    let upstream_saw = received.lock().unwrap().clone();
    assert_eq!(
        upstream_saw.len(),
        SIZE,
        "上游收到的请求体字节数应保真（期望 {SIZE}）"
    );
    assert_eq!(
        upstream_saw.as_slice(),
        big.as_slice(),
        "上游收到的请求体必须与客户端发送的完全一致"
    );
}

// ---------------------------------------------------------------------------
// 22h. 仅转发模式：max_body_mb 仍强制——流式途中计数越界即 413
// ---------------------------------------------------------------------------
#[tokio::test]
async fn forward_only_enforces_max_body_mb() {
    let upstream = Router::new().route(
        "/v1/upload",
        any(|req: axum::extract::Request| async move {
            // 上游必须**读完整个请求体**才回响应：这样请求体适配器一旦产出
            // Err（超限），上游永不给出响应，reqwest::send() 必然以错误收场，
            // 413 的判定就是确定性的，而非与「上游抢答」赛跑
            match axum::body::to_bytes(req.into_body(), 64 * 1024 * 1024).await {
                Ok(_) => (StatusCode::OK, "stored").into_response(),
                Err(_) => (StatusCode::BAD_REQUEST, "incomplete body").into_response(),
            }
        }),
    );
    let (upstream_url, _h1) = bind_random_router(upstream).await;

    let mut cfg = proxy_config_for(&upstream_url);
    cfg.forward_only = Some(true);
    cfg.max_body_mb = Some(1); // 1 MiB 上限
    let proxy_state = AppState::new(cfg);
    let (proxy_url, _h2) = bind_random_router(aproxy::proxy::router(proxy_state)).await;

    // 远大于上限，理由同 oversized_request_returns_413：客户端得在上传途中照样
    // 读到 413，而不是连接复位
    let big = vec![b'a'; 32 * 1024 * 1024];
    let client = local_client();
    let resp = client
        .post(format!("{proxy_url}/v1/upload"))
        .body(big)
        .send()
        .await
        .unwrap();
    // 与缓冲路径是同一个终态
    let aproxy = expect_aproxy_error(resp, 413, "request_too_large").await;
    assert_eq!(aproxy["details"]["limit_bytes"], 1024 * 1024);
}

// ---------------------------------------------------------------------------
// 22i. 仅转发模式：上游不可达 → 502 + 不重试 + 失败进入观测
//
// 规格原文是「上游请求失败 → 502 + note_upstream_failure + 不重试」，此前零覆盖。
//
// 鉴别力（实现退化成什么样会红）：
// - 若 forward_only 分支被移出 proxy_handler（落回常规缓冲路径），常规模式对
//   不可达上游是**无限重试**，下面的 10 秒超时直接红；
// - 若去掉 note_upstream_failure 调用，last_error 保持 None → 红；
// - 若 retries_total 被计入（把首轮当重试、或误入重试循环），计数断言红；
// - 状态码改成 500/504 或去掉原因文案 → 状态码/正文断言红。
//
// 观测经**进程内同一个 Arc**（AppState::stats）读取：这正是热路径写入的那一份。
// 「serve_forever 是否把它共享进 IPC」属于接线问题，由进程级测试 31/32 覆盖，
// 此处不重复（那条才是接线缺陷的盲区）。
// ---------------------------------------------------------------------------
#[tokio::test]
async fn forward_only_unreachable_upstream_returns_502() {
    let (_reservation, dead_addr) = common::refused_address();

    let mut cfg = proxy_config_for(&format!("http://{dead_addr}"));
    cfg.forward_only = Some(true);
    let state = AppState::new(cfg);
    // 路由拿走一份 AppState，这里留一份读观测：两者共享同一组 Arc
    let probe = state.clone();
    let (proxy_url, _h2) = bind_random_router(aproxy::proxy::router(state)).await;

    let client = local_client();
    let resp = tokio::time::timeout(
        Duration::from_secs(10),
        client
            .post(format!("{proxy_url}/v1/messages"))
            .body("{}")
            .send(),
    )
    .await
    .expect("仅转发模式的上游失败必须立刻终结；10 秒内没有响应说明落进了常规模式的重试循环")
    .unwrap();

    let headers = resp.headers().clone();
    let body = resp.text().await.unwrap();
    let aproxy = check_aproxy_error(502, &headers, &body, 502, "upstream_failed");
    assert_eq!(aproxy["attempts"], 1, "恰好尝试一次");
    assert_eq!(aproxy["details"]["last_code"], "upstream_connect_failed");
    assert!(
        body.contains("not retried"),
        "502 正文应指明这个请求不重试（否则排障会指望它重试），实际: {body}"
    );

    assert_eq!(
        probe.stats.requests_total.load(Ordering::Relaxed),
        1,
        "应恰好计 1 次客户端请求"
    );
    assert_eq!(
        probe.stats.retries_total.load(Ordering::Relaxed),
        0,
        "仅转发模式不得重试：重试计数必须为 0（常规模式对不可达上游会无限重试）"
    );
    let last_error = recorded_error(&probe);
    let msg = last_error.map(|(m, _)| m).unwrap_or_default();
    assert!(
        msg.starts_with("upstream_failed: "),
        "失败必须记入观测（status 的「最近错误」），实际: {msg:?}"
    );
}

// ---------------------------------------------------------------------------
// 22i-2. 仅转发模式：网络失败在上游侧只有**一次**尝试（监听器直接计数）
//
// 22i 指向的端口无人监听，「尝试了几次」在那一侧不可观测——那条测试能证明
// 「没有落进无限重试循环」（10 秒超时是硬约束），但不能证明「恰好一次」。
// 这里换成**接受连接后立刻关闭、不回任何字节**的计数监听器：每次尝试必然
// 建立一条连接，于是连接数就是尝试数。
//
// 鉴别力：若 forward_only_proxy 被接回重试循环（哪怕只重试一次），计数变 2 → 红；
// 若错误分支被改成「失败当成功回放」，502 断言红。
// ---------------------------------------------------------------------------
#[tokio::test]
async fn forward_only_makes_exactly_one_upstream_attempt_on_network_failure() {
    let attempts = Arc::new(AtomicUsize::new(0));
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let counter = attempts.clone();
    // 接受即关闭：不给状态行、不给响应体，对代理就是 send() 失败
    let acceptor = tokio::spawn(async move {
        loop {
            match listener.accept().await {
                Ok((sock, _)) => {
                    counter.fetch_add(1, Ordering::SeqCst);
                    drop(sock);
                }
                // 监听器出错即收工，避免测试结束后任务空转
                Err(_) => return,
            }
        }
    });

    let mut cfg = proxy_config_for(&format!("http://{addr}"));
    cfg.forward_only = Some(true);
    let state = AppState::new(cfg);
    let (proxy_url, _h2) = bind_random_router(aproxy::proxy::router(state)).await;

    let client = local_client();
    let resp = tokio::time::timeout(
        Duration::from_secs(10),
        client.get(format!("{proxy_url}/v1/attempts")).send(),
    )
    .await
    .expect("上游连接被立即关闭时必须立刻终结；10 秒内没有响应说明进了重试循环")
    .unwrap();
    // 上游接受了连接、没回响应头就关闭：连接建立之后断开，已收 0 字节
    let aproxy = expect_aproxy_error(resp, 502, "upstream_failed").await;
    assert_eq!(aproxy["details"]["last_code"], "upstream_body_interrupted");
    assert_eq!(
        attempts.load(Ordering::SeqCst),
        1,
        "网络失败在上游侧必须只尝试一次（仅转发模式不重试）"
    );

    acceptor.abort();
}

// ---------------------------------------------------------------------------
// 22j. 仅转发模式：上游定长响应经代理后**仍带 content-length**（不退化为 chunked）
//
// 规格「保留 content-length」此前只有 helper 单测（is_hop_response_header 的
// 直接调用），没有端到端断言——调用点写错（比如传错 upstream_has_te）照样能过。
//
// 鉴别力：断言落在**响应头**上。若调用点退回 is_hop_header（无条件剥 CL）或
// upstream_has_te 传成 true，CL 被剥掉，下游只能按 chunked 分帧（from_stream
// 的 body 无精确长度），客户端拿到的响应头里就没有 content-length → 红。
// 只断言 body 字节的写法抓不到这个退化。
// ---------------------------------------------------------------------------
#[tokio::test]
async fn forward_only_preserves_content_length_on_fixed_length_response() {
    /// 定长响应体：axum 对 &'static str 自动写入 content-length
    const BODY: &str = r#"{"ok":true,"model":"test","n":1234567890}"#;

    let upstream = Router::new().route("/v1/fixed", any(|| async { (StatusCode::OK, BODY) }));
    let (upstream_url, _h1) = bind_random_router(upstream).await;

    let mut cfg = proxy_config_for(&upstream_url);
    cfg.forward_only = Some(true);
    let proxy_state = AppState::new(cfg);
    let (proxy_url, _h2) = bind_random_router(aproxy::proxy::router(proxy_state)).await;

    let client = local_client();
    let resp = client
        .get(format!("{proxy_url}/v1/fixed"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    let cl = resp
        .headers()
        .get(axum::http::header::CONTENT_LENGTH)
        .map(|v| v.to_str().unwrap().to_string());
    assert_eq!(
        cl.as_deref(),
        Some(BODY.len().to_string().as_str()),
        "上游定长响应的 content-length 必须原样保留（字节未经变换，长度仍精确）；\
         实际响应头: {:?}",
        resp.headers()
    );
    assert!(
        resp.headers()
            .get(axum::http::header::TRANSFER_ENCODING)
            .is_none(),
        "保留 content-length 后不应退化为 chunked 分帧，实际响应头: {:?}",
        resp.headers()
    );
    assert_eq!(resp.text().await.unwrap(), BODY, "响应体应原样透传");
}

// ---------------------------------------------------------------------------
// 22k. 仅转发模式：响应流式期间刷新活动时间戳
//
// 回归锚点（刚修的行为）：本模式下小时级长流是常态，若响应流路径不刷新
// last_activity_ms，一个正在传输的实例会被 stop idle / status --idle 判为
// 闲置并强退——恰在传输中途被掐断，正砸在本模式的存在理由上。
//
// 构造成确定性的（不依赖真实时钟竞态）：门控上游在两次 chunk 之间挂起，客户端
// 收到首块后把活动时间戳**显式拨回远古**（模拟上游长时间无输出、idle 已越线），
// 此时上游仍被门控，唯一可能刷新它的就是「放行后的那个 chunk 被转发」。
//
// 鉴别力：若响应流 map 里的 store 被删（或只在请求入口刷新一次），时间戳会
// 停在 1 → 红。
// ---------------------------------------------------------------------------
#[tokio::test]
async fn forward_only_refreshes_activity_while_response_streams() {
    use futures_util::StreamExt;

    let (upstream, release) =
        gated_chunk_router("/v1/messages", b"data: chunk-A\n\n", b"data: chunk-B\n\n");
    let (upstream_url, _h1) = bind_random_router(upstream).await;

    let mut cfg = proxy_config_for(&upstream_url);
    cfg.forward_only = Some(true);
    let state = AppState::new(cfg);
    let probe = state.clone();
    let (proxy_url, _h2) = bind_random_router(aproxy::proxy::router(state)).await;

    let client = local_client();
    let resp = client
        .post(format!("{proxy_url}/v1/messages"))
        .body("ping")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    let mut stream = resp.bytes_stream();
    let first = stream.next().await.unwrap().unwrap();
    assert_eq!(first.as_ref(), b"data: chunk-A\n\n");
    // 响应头早已交给客户端，但响应体还在往外写：这个请求仍然算在途
    assert_eq!(probe.stats.in_flight.load(Ordering::Relaxed), 1);

    // 拨回远古：此后到 chunk-B 到达之前，上游被门控挂住，不可能有任何刷新
    // （请求入口那次 store 早已发生，重试轮也不存在——本模式无重试）
    probe.last_activity_ms.store(1, Ordering::Relaxed);

    release.send(()).unwrap();
    let second = stream.next().await.unwrap().unwrap();
    assert_eq!(second.as_ref(), b"data: chunk-B\n\n");

    let activity = probe.last_activity_ms.load(Ordering::Relaxed);
    assert!(
        activity > 1,
        "转发 chunk 时必须刷新活动时间戳，否则长流实例会被 stop idle 误杀；实际仍为 {activity}"
    );

    // 响应体交付完（或客户端丢掉了它）之后不再算在途
    drop(stream);
    let mut in_flight = 1;
    for _ in 0..50 {
        in_flight = probe.stats.in_flight.load(Ordering::Relaxed);
        if in_flight == 0 {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    assert_eq!(in_flight, 0, "响应体结束后在途数应回到 0");
}

// ---------------------------------------------------------------------------
// 22l. 仅转发模式：客户端上传途中断开 → 400，且**不**记入「上游请求失败」
//
// 回归锚点（刚修的行为）：reqwest 的 send() 失败有两种来源——上游真的失败，
// 或请求体适配器产出 Err 令其主动中止（超限 / 客户端上传中断）。此前两类混为
// 一谈，客户端自己断开会把排障矛头指向根本没收到完整请求体的上游。
//
// 构造：裸 TCP 客户端声明一个远大于实发字节数的 Content-Length，发一部分就
// 半关写端（FIN 但保留读端），于是代理侧的请求体流以 Err 收场；上游则必须
// **读完整个请求体**才回响应（否则它抢答，send() 会先拿到 200）。
//
// 鉴别力：若 client_gone 标记缺失（或判定顺序错、标记未置位），send() 的错误
// 会落进通用分支，记下「上游请求失败: …」并回 502 → last_error 断言与状态码
// 断言都会红。
// ---------------------------------------------------------------------------
#[tokio::test]
async fn forward_only_client_upload_abort_is_not_an_upstream_failure() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    // 上游读完整个请求体才回响应：读失败（客户端中断导致 reqwest 中止）时回 400，
    // 绝不会先于 reqwest 的错误抢答一个成功响应
    let upstream = Router::new().route(
        "/v1/upload",
        any(|req: axum::extract::Request| async move {
            match axum::body::to_bytes(req.into_body(), 64 * 1024 * 1024).await {
                Ok(b) => (StatusCode::OK, format!("stored {}", b.len())).into_response(),
                Err(_) => (StatusCode::BAD_REQUEST, "incomplete body").into_response(),
            }
        }),
    );
    let (upstream_url, _h1) = bind_random_router(upstream).await;

    let mut cfg = proxy_config_for(&upstream_url);
    cfg.forward_only = Some(true);
    let state = AppState::new(cfg);
    let probe = state.clone();
    let (proxy_url, _h2) = bind_random_router(aproxy::proxy::router(state)).await;

    // 裸 TCP：声明 64 KiB 却只发 1 KiB 就半关写端
    let addr = proxy_url.trim_start_matches("http://").to_string();
    let mut sock = tokio::net::TcpStream::connect(&addr).await.unwrap();
    let head = format!(
        "POST /v1/upload HTTP/1.1\r\nhost: {addr}\r\ncontent-length: {}\r\n\r\n",
        64 * 1024
    );
    sock.write_all(head.as_bytes()).await.unwrap();
    sock.write_all(&vec![b'x'; 1024]).await.unwrap();
    sock.flush().await.unwrap();
    // 半关：发 FIN 但保留读端，好让代理侧的 400 能回到我们手里
    sock.shutdown().await.unwrap();

    // 读回响应（半关后仍可读）。代理可能只回状态行与正文，不保证本机 socket
    // 何时收到 EOF，故读到「读满一段」或超时即止
    let mut raw = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(5), sock.read_to_end(&mut raw)).await;
    let text = String::from_utf8_lossy(&raw).to_string();
    assert!(
        text.starts_with("HTTP/1.1 400"),
        "客户端上传途中断开应与缓冲路径同一归因（400），实际响应: {text:?}"
    );
    assert!(
        text.contains("x-aproxy-error: client_body_aborted")
            && text.contains("\"code\":\"client_body_aborted\""),
        "400 应指明是客户端断开，而非上游失败，实际: {text:?}"
    );

    // 归因锚点：客户端自己断开**不得**污染「最近错误」——否则 status 会把矛头
    // 指向根本没收到完整请求体的上游
    let last_error = recorded_error(&probe);
    assert!(
        last_error.is_none(),
        "客户端主动断开不是上游失败，不得记入 last_error，实际: {last_error:?}"
    );
    assert_eq!(
        probe.stats.requests_total.load(Ordering::Relaxed),
        1,
        "应恰好计 1 次客户端请求"
    );
}

// ---------------------------------------------------------------------------
// 33. 入站来源校验（allowed_hosts / allowed_origins）
//
// 威胁：DNS 重绑定让恶意网页以「同源」身份调用本代理（Host = 攻击者域名），
// 或网页直接对 127.0.0.1 发跨站请求（带 Origin）。被拒请求必须在本地 403：
// **上游零请求**（没转发、没注入 api_key、没进重试循环）——断言一律落在 mock
// 上游的计数上，而不是只看状态码。
// ---------------------------------------------------------------------------

/// 计数型 mock 上游：任何路径恒 200，记录收到的请求数
async fn counting_upstream() -> (String, Arc<AtomicUsize>, tokio::task::JoinHandle<()>) {
    let hits = Arc::new(AtomicUsize::new(0));
    let h = hits.clone();
    let router = Router::new().fallback(any(move || {
        let h = h.clone();
        async move {
            h.fetch_add(1, Ordering::SeqCst);
            (StatusCode::OK, "{\"ok\":true}")
        }
    }));
    let (url, handle) = bind_random_router(router).await;
    (url, hits, handle)
}

#[tokio::test]
async fn inbound_forged_host_is_rejected_locally_without_forwarding() {
    // 常规与仅转发两条路径都覆盖：校验必须先于 forward_only 分支
    for forward_only in [false, true] {
        let (upstream_url, hits, _h1) = counting_upstream().await;
        let mut cfg = proxy_config_for(&upstream_url);
        cfg.api_key = Some("sk-SECRET-INJECTED".to_string());
        cfg.forward_only = Some(forward_only);
        let state = AppState::new(cfg);
        let probe = state.clone();
        let (proxy_url, _h2) = bind_random_router(aproxy::proxy::router(state)).await;

        let client = local_client();
        for host in [
            "evil.example.com",
            "evil.example.com:12345",
            "127.0.0.1.evil.example",
        ] {
            let resp = client
                .post(format!("{proxy_url}/v1/messages?key=QSECRET"))
                .header("host", host)
                .header("content-type", "text/plain")
                .body("{\"model\":\"x\"}")
                .send()
                .await
                .unwrap();
            let headers = resp.headers().clone();
            let status = resp.status().as_u16();
            let body = resp.text().await.unwrap();
            let aproxy = check_aproxy_error(status, &headers, &body, 403, "inbound_host_rejected");
            // details.host 是请求里的 Host 原样
            assert_eq!(
                aproxy["details"]["host"], host,
                "forward_only={forward_only}"
            );
            assert_eq!(aproxy["attempts"], 0, "未转发上游");
            assert!(
                aproxy["request_id"]
                    .as_str()
                    .is_some_and(|id| id.contains("-x")),
                "被拒的请求不计入请求数，标识用单独的序号: {body}"
            );
            assert!(
                body.contains("allowed_hosts"),
                "403 文案须点名配置项，实际: {body}"
            );
        }
        assert_eq!(
            hits.load(Ordering::SeqCst),
            0,
            "被拒请求绝不能到达上游（forward_only={forward_only}）"
        );
        // 被拒请求不是代理流量：不计数、不记最近错误（不进入任何转发/重试路径）
        assert_eq!(probe.stats.requests_total.load(Ordering::Relaxed), 0);
        assert!(probe.stats.last_error().is_none());
    }
}

#[tokio::test]
async fn inbound_request_with_origin_is_rejected_by_default() {
    let (upstream_url, hits, _h1) = counting_upstream().await;
    let mut cfg = proxy_config_for(&upstream_url);
    cfg.api_key = Some("sk-SECRET-INJECTED".to_string());
    let (proxy_url, _h2) = bind_random_router(aproxy::proxy::router(AppState::new(cfg))).await;
    let client = local_client();

    // no-cors 式简单 POST（浏览器也会带 Origin）与 CORS 预检（OPTIONS）都要拒：
    // 预检若被转发，上游的 4xx 会让它进入无限重试
    let resp = client
        .post(format!("{proxy_url}/v1/messages"))
        .header("origin", "https://evil.example")
        .header("content-type", "text/plain")
        .body("{}")
        .send()
        .await
        .unwrap();
    let headers = resp.headers().clone();
    let body = resp.text().await.unwrap();
    let aproxy = check_aproxy_error(403, &headers, &body, 403, "inbound_origin_rejected");
    assert_eq!(
        aproxy["details"]["origin"], "https://evil.example",
        "details 回显被拒的 Origin，方便照抄进配置"
    );
    assert!(
        body.contains("allowed_origins"),
        "403 文案须点名配置项: {body}"
    );

    let resp = client
        .request(reqwest::Method::OPTIONS, format!("{proxy_url}/v1/messages"))
        .header("origin", "https://evil.example")
        .header("access-control-request-method", "POST")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 403, "CORS 预检同样本地拒绝");

    // 即便是本机页面（localhost 源）也默认不放行——任何浏览器上下文都需显式配置
    let resp = client
        .post(format!("{proxy_url}/v1/messages"))
        .header("origin", "http://localhost:5173")
        .body("{}")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 403);
    assert_eq!(hits.load(Ordering::SeqCst), 0, "被拒请求绝不能到达上游");
}

#[tokio::test]
async fn inbound_loopback_hosts_are_allowed_by_default() {
    // CLI agent 的真实形态：Host 为 127.0.0.1 / localhost / [::1]（带任意端口），
    // 无 Origin——默认策略对它们必须零影响
    let (upstream_url, hits, _h1) = counting_upstream().await;
    let (proxy_url, _h2) = bind_random_router(aproxy::proxy::router(AppState::new(
        proxy_config_for(&upstream_url),
    )))
    .await;
    let client = local_client();
    let port = proxy_url.rsplit(':').next().unwrap().to_string();
    // 第一个用 reqwest 自带的 Host（127.0.0.1:端口），其余显式改写
    let hosts = [
        None,
        Some(format!("localhost:{port}")),
        Some("LocalHost".to_string()),
        Some(format!("[::1]:{port}")),
        Some("127.0.0.1".to_string()),
    ];
    for host in &hosts {
        let mut req = client.get(format!("{proxy_url}/v1/models"));
        if let Some(h) = host {
            req = req.header("host", h);
        }
        let resp = req.send().await.unwrap();
        assert_eq!(resp.status(), 200, "回环 Host {host:?} 必须放行");
    }
    assert_eq!(hits.load(Ordering::SeqCst), hosts.len());
}

#[tokio::test]
async fn inbound_request_without_host_header_is_allowed() {
    // 无 Host 头（也无 authority）的请求放行：浏览器的明文 HTTP 请求必带 Host，
    // 这类请求只可能来自本机自己拼报文的程序，与 DNS 重绑定无关
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    let (upstream_url, hits, _h1) = counting_upstream().await;
    let (proxy_url, _h2) = bind_random_router(aproxy::proxy::router(AppState::new(
        proxy_config_for(&upstream_url),
    )))
    .await;
    let addr = proxy_url.trim_start_matches("http://").to_string();
    let mut sock = tokio::net::TcpStream::connect(&addr).await.unwrap();
    sock.write_all(b"GET /v1/nohost HTTP/1.1\r\nconnection: close\r\n\r\n")
        .await
        .unwrap();
    let mut raw = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(5), sock.read_to_end(&mut raw)).await;
    let text = String::from_utf8_lossy(&raw).to_string();
    assert!(
        text.starts_with("HTTP/1.1 200"),
        "无 Host 请求应放行: {text:?}"
    );
    assert_eq!(hits.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn inbound_allowlist_entries_extend_defaults() {
    let (upstream_url, hits, _h1) = counting_upstream().await;
    let mut cfg = proxy_config_for(&upstream_url);
    // 条目写法容错：Host 条目带端口、Origin 条目带末尾斜杠，比较时均忽略；
    // 大小写不敏感
    cfg.allowed_hosts = Some(vec!["MyProxy.Local:999".to_string()]);
    cfg.allowed_origins = Some(vec!["http://localhost:5173/".to_string()]);
    let (proxy_url, _h2) = bind_random_router(aproxy::proxy::router(AppState::new(cfg))).await;
    let client = local_client();

    let ok = client
        .get(format!("{proxy_url}/v1/models"))
        .header("host", "myproxy.local:12345")
        .header("origin", "http://LOCALHOST:5173")
        .send()
        .await
        .unwrap();
    assert_eq!(ok.status(), 200, "白名单内的 Host + Origin 应放行");
    // 显式列表是在内置回环名单之上追加，不是替换
    let ok = client
        .get(format!("{proxy_url}/v1/models"))
        .send()
        .await
        .unwrap();
    assert_eq!(
        ok.status(),
        200,
        "配置了 allowed_hosts 后 127.0.0.1 仍应放行"
    );

    let denied = client
        .get(format!("{proxy_url}/v1/models"))
        .header("origin", "http://localhost:3000")
        .send()
        .await
        .unwrap();
    assert_eq!(denied.status(), 403, "端口不同的 Origin 不在白名单内");
    let denied = client
        .get(format!("{proxy_url}/v1/models"))
        .header("host", "other.local")
        .send()
        .await
        .unwrap();
    assert_eq!(denied.status(), 403, "未列出的 Host 仍被拒");
    assert_eq!(hits.load(Ordering::SeqCst), 2);
}

#[tokio::test]
async fn inbound_wildcards_disable_checks() {
    // 显式关闭校验的写法：["*"]
    let (upstream_url, hits, _h1) = counting_upstream().await;
    let mut cfg = proxy_config_for(&upstream_url);
    cfg.allowed_hosts = Some(vec!["*".to_string()]);
    cfg.allowed_origins = Some(vec!["*".to_string()]);
    let (proxy_url, _h2) = bind_random_router(aproxy::proxy::router(AppState::new(cfg))).await;
    let resp = local_client()
        .get(format!("{proxy_url}/v1/models"))
        .header("host", "evil.example.com")
        .header("origin", "https://evil.example")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200, "[\"*\"] 应关闭对应校验");
    assert_eq!(hits.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn inbound_non_loopback_listen_skips_host_check_but_not_origin() {
    // 监听非回环地址（配置层面；测试实际仍绑 127.0.0.1，免得在测试机上开放
    // 局域网端口）：默认不做 Host 校验——局域网/容器客户端的 Host 各式各样；
    // Origin 校验与监听地址无关，照常生效
    let (upstream_url, hits, _h1) = counting_upstream().await;
    let mut cfg = proxy_config_for(&upstream_url);
    cfg.listen_addr = "0.0.0.0:0".to_string();
    let (proxy_url, _h2) =
        bind_random_router(aproxy::proxy::router(AppState::new(cfg.clone()))).await;
    let client = local_client();
    let resp = client
        .get(format!("{proxy_url}/v1/models"))
        .header("host", "host.docker.internal:12345")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200, "非回环监听默认不校验 Host");
    let resp = client
        .get(format!("{proxy_url}/v1/models"))
        .header("origin", "https://evil.example")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 403, "Origin 校验不随监听地址关闭");
    assert_eq!(hits.load(Ordering::SeqCst), 1);

    // 非回环监听 + 显式 allowed_hosts：Host 校验随之开启（回环名单 + 列表）
    cfg.allowed_hosts = Some(vec!["lan.example".to_string()]);
    let (proxy_url, _h3) = bind_random_router(aproxy::proxy::router(AppState::new(cfg))).await;
    let resp = client
        .get(format!("{proxy_url}/v1/models"))
        .header("host", "lan.example:12345")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    let resp = client
        .get(format!("{proxy_url}/v1/models"))
        .header("host", "evil.example.com")
        .send()
        .await
        .unwrap();
    assert_eq!(
        resp.status(),
        403,
        "显式列表开启 Host 校验后，未列出的 Host 被拒"
    );
    assert_eq!(hits.load(Ordering::SeqCst), 2);
}

// ---------------------------------------------------------------------------
// 34. 凭据脱敏：日志 / 最近错误 / 502 正文中不出现 base_url 的 userinfo 与
// 客户端查询串的值
//
// 日志断言走**真实 tracing 输出**：本测试在当前线程装一个捕获型 subscriber
// （#[tokio::test] 是单线程运行时，mock 上游、代理 handler 与 reqwest 连接任务
// 都在本线程上执行，事件全部落进捕获缓冲）。每组断言都同时要求「出现了
// 脱敏后的形态」——否则「日志根本没打这一行」也会让「不含秘密」恒真。
// ---------------------------------------------------------------------------

/// 捕获型日志写入器：所有事件追加到共享缓冲
#[derive(Clone, Default)]
struct CapturedLogs(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for CapturedLogs {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

impl CapturedLogs {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.0.lock().unwrap()).to_string()
    }
}

/// 不可达的上游地址：绑定随机端口后立即释放，之后无人监听（连接被拒）
async fn dead_port_url() -> String {
    let l = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = l.local_addr().unwrap();
    drop(l);
    format!("http://{addr}")
}

#[tokio::test]
async fn credentials_masked_in_logs_last_error_and_502() {
    let logs = CapturedLogs::default();
    let sink = logs.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(move || sink.clone())
        .with_ansi(false)
        .with_max_level(tracing::Level::INFO)
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);
    // 再保活一个空 Dispatch，让全进程已注册的 Dispatch 数 ≥ 2。tracing-core 在只
    // 注册过一个 Dispatch 时走快速路径（0.1.36 callsite.rs 的 has_just_one /
    // Rebuilder::JustOne）：某个 callsite 首次被命中时，只询问「命中它的那个线程」
    // 的默认 subscriber。并行测试的其他线程上默认的是全局 NoSubscriber，于是
    // Interest::never 被写进全局缓存，本线程之后来自同一 callsite 的事件全部被
    // 丢弃。整个测试二进制并行跑时（Windows 上稳定复现）本测试因此捕获到空日志；
    // 单独跑时本线程先命中各 callsite，问题不出现。已注册数 ≥ 2 后，callsite 注册
    // 改为询问全部已注册的 Dispatch（含本测试的捕获 subscriber）。
    let _second_dispatch = tracing::Dispatch::new(tracing::subscriber::NoSubscriber::default());

    let with_userinfo = |url: &str| url.replacen("http://", "http://alice:BASEPASS123@", 1);
    let client = local_client();

    // (1) 常规路径成功请求：「代理请求」日志的 path/target 字段
    let (upstream_url, _hits, _h1) = counting_upstream().await;
    let state = AppState::new(proxy_config_for(&with_userinfo(&upstream_url)));
    let (proxy_url, _h2) = bind_random_router(aproxy::proxy::router(state)).await;
    let resp = client
        .get(format!("{proxy_url}/v1/x?key=QUERYSECRET1&beta=true"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);

    // (2) 常规路径网络错误：上游不可达 → NetworkError 文本进日志与最近错误。
    // 请求会无限重试，所以放进后台任务、轮询到首轮失败被记录即中止（Windows 上
    // 连一个无人监听的本机端口要约 2 秒才被拒，不能用固定的短超时去等）
    let dead = dead_port_url().await;
    let state = AppState::new(proxy_config_for(&with_userinfo(&dead)));
    let probe = state.clone();
    let (proxy_url, _h3) = bind_random_router(aproxy::proxy::router(state)).await;
    let retrying = tokio::spawn({
        let client = client.clone();
        let url = format!("{proxy_url}/v1/y?key=QUERYSECRET2");
        async move {
            let _ = client.get(url).send().await;
        }
    });
    let mut recorded = None;
    for _ in 0..100 {
        recorded = recorded_error(&probe);
        if recorded.is_some() {
            break;
        }
        tokio::time::sleep(Duration::from_millis(100)).await;
    }
    retrying.abort();
    let last_error = recorded.expect("10 秒内应记录首轮网络错误").0;
    assert!(
        last_error.starts_with("upstream_connect_failed: ") && last_error.contains("key=***"),
        "最近错误应保留脱敏后的 URL 形态: {last_error}"
    );
    assert!(
        !last_error.contains("QUERYSECRET2"),
        "最近错误泄露查询串值: {last_error}"
    );

    // (3) 仅转发路径上游不可达：502 正文、最近错误、warn 日志
    let mut cfg = proxy_config_for(&with_userinfo(&dead));
    cfg.forward_only = Some(true);
    let state = AppState::new(cfg);
    let probe = state.clone();
    let (proxy_url, _h4) = bind_random_router(aproxy::proxy::router(state)).await;
    let resp = client
        .get(format!("{proxy_url}/v1/z?key=QUERYSECRET3"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 502);
    let body = resp.text().await.unwrap();
    assert!(body.contains("key=***"), "502 正文应带脱敏 URL: {body}");
    assert!(
        !body.contains("QUERYSECRET3"),
        "502 正文泄露查询串值: {body}"
    );
    let last_error = recorded_error(&probe).unwrap().0;
    assert!(!last_error.contains("QUERYSECRET3"), "{last_error}");

    let text = logs.text();
    for secret in [
        "BASEPASS123",
        "QUERYSECRET1",
        "QUERYSECRET2",
        "QUERYSECRET3",
    ] {
        assert!(!text.contains(secret), "日志泄露 {secret}:\n{text}");
    }
    assert!(
        text.contains("Proxy request")
            && text.contains("key=***")
            && text.contains("***@127.0.0.1"),
        "日志应以脱敏形态记录请求（path 与 target）:\n{text}"
    );
    assert!(
        text.contains("Proxy request (forward only)"),
        "仅转发路径的请求日志缺失:\n{text}"
    );
}

// ---------------------------------------------------------------------------
// 21. CLI 进程级：--config 显式配置文件（多开不同配置的进程）
//
// 每个进程一份配置：启动时加载指定文件，config 子命令读写同一文件。
// ---------------------------------------------------------------------------
use std::process::Command;

#[test]
fn cli_config_flag_rejects_missing_file_on_start() {
    let home = TestHome::new();
    let missing = home.path().join("nope.toml");
    let out = home
        .cmd()
        .args(["start", "--json"])
        .arg("--config")
        .arg(&missing)
        .output()
        .report_exit()
        .unwrap();
    assert!(
        !out.status.success(),
        "显式指定的配置文件不存在时启动必须失败（而非静默回退默认配置）"
    );
    let result = common::output_document(&out);
    assert_eq!(result["error"]["code"], "target_not_found");
    assert_eq!(
        std::path::Path::new(result["error"]["details"]["target"].as_str().unwrap()),
        missing
    );
}

#[test]
fn cli_config_flag_scopes_config_subcommand() {
    let home = TestHome::new();
    let cfg_file = home.path().join("instance.toml");

    // 多开工作流：为新实例创建独立配置，写入 --config 指定的文件
    for (key, value) in [
        ("base_url", "https://multi-instance.example.com"),
        ("keepalive.interval_secs", "30"),
    ] {
        let out = home
            .cmd()
            .arg("config")
            .arg("--config")
            .arg(&cfg_file)
            .args(["set", key, value])
            .output()
            .report_exit()
            .unwrap();
        assert!(
            out.status.success(),
            "config set 应成功，stderr: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    let saved = std::fs::read_to_string(&cfg_file).unwrap();
    assert!(
        saved.contains("multi-instance.example.com"),
        "配置应写入 --config 指定的文件，实际: {saved}"
    );
    assert!(
        saved.contains("[keepalive]\ninterval_secs = 30"),
        "其他字段应一并保存，实际: {saved}"
    );

    // show 读取的也是同一份文件；--config 写在子命令前后都可以
    let out = home
        .cmd()
        .args(["config", "show", "--config"])
        .arg(&cfg_file)
        .output()
        .report_exit()
        .unwrap();
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("multi-instance.example.com"),
        "show 应展示 --config 文件的内容，实际: {stdout}"
    );
}

#[test]
fn stale_default_config_blocks_only_commands_that_read_it() {
    // settings.json 的 default_config 指向已删除的文件：要读配置的命令（这里用
    // config show，不用启动以免拉起守护）照旧报错；status 与报错信息里推荐的
    // `settings unset default_config` 不得被拦住——曾经所有不带 --config 的命令都在
    // 分发前退出 1，连修复命令本身都跑不了
    let home = TestHome::new();
    let gone = home
        .path()
        .join("gone.toml")
        .display()
        .to_string()
        .replace('\\', "/");
    let settings_path = home.path().join("settings.json");
    std::fs::write(&settings_path, format!(r#"{{"default_config": "{gone}"}}"#)).unwrap();
    let run = |args: &[&str]| home.cmd().args(args).output().report_exit().unwrap();

    let show = run(&["config", "show"]);
    assert_eq!(show.status.code(), Some(4), "要读配置的命令应报错");
    let stderr = String::from_utf8_lossy(&show.stderr);
    assert!(
        stderr.contains("Default configuration file in settings.json does not exist")
            && stderr.contains("settings unset default_config"),
        "{stderr}"
    );

    let status = run(&["status"]);
    assert!(
        status.status.success(),
        "status 不读配置文件，不应被失效的 default_config 拦住: {}",
        String::from_utf8_lossy(&status.stderr)
    );

    let clear = run(&["settings", "unset", "default_config"]);
    assert!(
        clear.status.success(),
        "报错信息推荐的修复命令必须能执行: {}",
        String::from_utf8_lossy(&clear.stderr)
    );
    let saved = std::fs::read_to_string(&settings_path).unwrap();
    assert!(
        !saved.contains("gone.toml"),
        "default_config 应已清除: {saved}"
    );
}

#[test]
fn corrupt_settings_json_is_never_overwritten() {
    // settings.json 读不懂时，写回型命令若按「回退成默认」的内容保存，文件里原有的别名会被
    // 整体冲掉。必须拒绝修改、原样保留文件——包括用来修它的 settings 命令：语法错误只能手工修
    let home = TestHome::new();
    let settings_path = home.path().join("settings.json");
    let corrupt = r#"{"aliases": {"keep": "/keep.toml"}"#;
    std::fs::write(&settings_path, corrupt).unwrap();
    let cfg = home.path().join("x.toml");
    std::fs::write(&cfg, "base_url = \"https://x.example.com\"\n").unwrap();

    for args in [
        vec!["alias", "add", "x", cfg.to_str().unwrap()],
        vec!["settings", "unset", "default_config"],
        vec!["settings", "set", "language", "en"],
        vec!["settings", "unset", "aliases.keep"],
    ] {
        let out = home.cmd().args(&args).output().report_exit().unwrap();
        assert_eq!(out.status.code(), Some(3), "{args:?} 应拒绝修改");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains("settings.json") && stderr.contains("[config_syntax]"),
            "{args:?}: {stderr}"
        );
        assert_eq!(
            std::fs::read_to_string(&settings_path).unwrap(),
            corrupt,
            "{args:?} 不得改写损坏的 settings.json"
        );
    }
}

#[test]
fn hung_instance_is_reported_and_only_force_stops_it() {
    // 挂死实例的形态：注册表记录的进程（pid + 创建时间核验得上）还在，控制
    // 通道却无人应答。用测试自己 spawn 的哑进程冒充，端口上不开 IPC 端点。
    // 曾经：status 一次 ping 失败就删掉记录（实例从此在 aproxy 视野里消失，
    // --force 也找不到它），stop 对它报「没有运行中的实例」且退出码含糊
    let home = TestHome::new();
    let port = free_port();

    #[cfg(windows)]
    let dummy = Command::new("ping")
        .args(["-n", "120", "127.0.0.1"])
        .stdout(std::process::Stdio::null())
        .spawn();
    #[cfg(unix)]
    let dummy = Command::new("sleep").arg("120").spawn();
    let mut dummy = ChildGuard(dummy.expect("拉起哑进程失败"));
    let pid = dummy.0.id();
    let start = aproxy_ipc::ledger::start_marker(pid).expect("读不到哑进程的启动标记");
    let run_dir = home.path().join("run");
    let info = aproxy::daemon::InstanceRecord {
        launch_reason: "unknown".into(),
        launch_note: String::new(),
        pid,
        start,
        instance_id: "19ac3f2e8b5d1a2b".into(),
        version: "0.0.0-test".into(),
        listen_addr: format!("127.0.0.1:{port}"),
        config_path: Some(home.path().join("c.toml").display().to_string()),
        base_url: "https://api.example.com".into(),
        started_at: 1_700_000_000_000,
        log_path: None,
        foreground: false,
    };
    aproxy::daemon::write_instance_file_in(&run_dir, &info).unwrap();
    let record = aproxy::daemon::instance_file_path_in(&run_dir, &port.to_string());
    let run = |args: &[&str]| home.cmd().args(args).output().report_exit().unwrap();
    let port_s = port.to_string();

    let status = run(&["status"]);
    let stdout = String::from_utf8_lossy(&status.stdout);
    assert!(
        stdout.contains("Unresponsive") && stdout.contains(&port_s),
        "{stdout}"
    );
    assert!(record.exists(), "status 不得删掉进程仍在的记录");

    let graceful = run(&["stop", &port_s]);
    assert_eq!(
        graceful.status.code(),
        Some(1),
        "优雅停止走不通必须以 1 退出"
    );
    assert!(
        String::from_utf8_lossy(&graceful.stderr).contains("--force"),
        "{}",
        String::from_utf8_lossy(&graceful.stderr)
    );
    assert!(
        dummy.0.try_wait().report_exit().unwrap().is_none(),
        "无 --force 不得终止进程"
    );

    let forced = run(&["stop", &port_s, "--force"]);
    assert!(
        forced.status.success(),
        "--force 应核验身份后终止: {}{}",
        String::from_utf8_lossy(&forced.stdout),
        String::from_utf8_lossy(&forced.stderr)
    );
    let mut exited = false;
    for _ in 0..50 {
        if dummy.0.try_wait().report_exit().unwrap().is_some() {
            exited = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(exited, "--force 后进程应已退出");
    assert!(!record.exists(), "强制终止后注册记录应被清理");
}

#[test]
fn stop_from_another_home_does_not_reach_this_instance() {
    // 控制端点属于 run 目录：另一个 home 里的 `aproxy stop <同端口>` 必须找不到
    // 本 home 的实例——对那个 home 而言端口上没有实例，结局是 already_stopped、以 0
    // 退出——实例照常服务。曾经 Windows 的管道名只含端口、
    // 全机共享——用隔离 home 做实验时 `stop 12345` 会停掉用户正在用的实例。
    // 守护同时在 0.1.0 的旧管道名上应答（升级兼容），这里一并确认那条路没有
    // 把跨 home 的口子重新打开
    let home_a = TestHome::new();
    let home_b = TestHome::new();
    let port = free_port();
    let port_s = port.to_string();
    let cfg_file = home_a.path().join("a.toml");
    std::fs::write(
        &cfg_file,
        format!("base_url = \"https://home-a.example.com\"\nlisten_addr = \"127.0.0.1:{port}\"\n"),
    )
    .unwrap();
    let run_in =
        |home: &TestHome, args: &[&str]| home.cmd().args(args).output().report_exit().unwrap();

    let started = run_in(&home_a, &["start", "--config", cfg_file.to_str().unwrap()]);
    assert!(
        started.status.success(),
        "start 应成功: {}",
        String::from_utf8_lossy(&started.stderr)
    );
    home_a.stop_on_drop(port);

    let status_b = run_in(&home_b, &["status"]);
    assert!(
        !String::from_utf8_lossy(&status_b.stdout).contains(&port_s),
        "另一个 home 的 status 不应列出本实例: {}",
        String::from_utf8_lossy(&status_b.stdout)
    );
    let stop_b = run_in(&home_b, &["stop", &port_s, "--json"]);
    assert_eq!(
        stop_b.status.code(),
        Some(0),
        "另一个 home 里找不到该端口的实例，是 already_stopped: {}{}",
        String::from_utf8_lossy(&stop_b.stdout),
        String::from_utf8_lossy(&stop_b.stderr)
    );
    let doc: serde_json::Value = serde_json::from_slice(&stop_b.stdout).unwrap();
    assert_eq!(doc["results"][0]["outcome"], "already_stopped", "{doc}");
    assert!(
        wait_daemon_ready_in(&home_a.path().join("run"), port),
        "另一个 home 的 stop 不得停掉本实例"
    );
    // 另一个 home 在同端口启动：看不到 A 的实例，只能撞上端口占用而失败
    let cfg_b = home_b.path().join("b.toml");
    std::fs::write(
        &cfg_b,
        format!("base_url = \"https://home-b.example.com\"\nlisten_addr = \"127.0.0.1:{port}\"\n"),
    )
    .unwrap();
    let start_b = run_in(
        &home_b,
        &["start", "--json", "--config", cfg_b.to_str().unwrap()],
    );
    assert_eq!(
        start_b.status.code(),
        Some(1),
        "同端口已被另一个 home 的实例占用，启动应失败: {}{}",
        String::from_utf8_lossy(&start_b.stdout),
        String::from_utf8_lossy(&start_b.stderr)
    );
    let failure = common::output_document(&start_b);
    assert_eq!(failure["error"]["code"], "port_in_use");

    let stop_a = run_in(&home_a, &["stop", &port_s]);
    assert!(
        stop_a.status.success(),
        "本 home 的 stop 应停掉实例: {}",
        String::from_utf8_lossy(&stop_a.stderr)
    );
}

#[test]
fn daemon_without_its_control_endpoint_exits_without_registering() {
    // 前者占住同一 home、同一端口的控制端点。后来者能在另一个地址绑定 TCP，
    // 却不能覆盖前者的注册与恢复记录，也不能在没有控制通道时继续运行。
    let home = TestHome::new();
    let run_dir = home.path().join("run");
    let cfg = |name: &str, addr: &str| {
        let path = home.path().join(name);
        std::fs::write(
            &path,
            format!("base_url = \"https://local.example.com\"\nlisten_addr = \"{addr}\"\n"),
        )
        .unwrap();
        path
    };
    let cfg_a = cfg("a.toml", "127.0.0.1:0");
    let out = home
        .cmd()
        .args(["start", "--json", "--config"])
        .arg(cfg_a)
        .output()
        .report_exit()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let started = common::output_document(&out);
    let port = home.track_started_port(&started);
    let pid_a = u32::try_from(started["pid"].as_u64().unwrap()).unwrap();
    // macOS 的 lo0 默认没有 127.0.0.2，用同一端口的 IPv6 回环地址，不修改网卡配置。
    let second = if cfg!(target_os = "macos") {
        "[::1]"
    } else {
        "127.0.0.2"
    };
    let cfg_b = cfg("b.toml", &format!("{second}:{port}"));

    let mut late = ChildGuard(
        home.serve_cmd(&cfg_b)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .unwrap(),
    );
    let mut exit = None;
    for _ in 0..100 {
        if let Some(status) = late.0.try_wait().report_exit().unwrap() {
            exit = Some(status);
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let exit = exit.expect("建不成控制端点的守护应当退出，而不是继续运行");
    assert!(!exit.success());
    let startup =
        std::fs::read_to_string(home.path().join("logs").join("startup.log")).unwrap_or_default();
    assert!(
        startup.contains("Cannot create control channel"),
        "startup.log: {startup}"
    );
    let record = aproxy::daemon::read_instance_file_in(&run_dir, &port.to_string())
        .expect("前者的注册记录应还在");
    assert_eq!(record.pid, pid_a, "后来者不得覆盖前者的注册记录");
    let restore =
        std::fs::read_to_string(aproxy::spec::restore_path_in(&run_dir, &port.to_string()))
            .unwrap();
    assert!(
        restore.contains("a.toml"),
        "后来者不得覆盖前者的恢复记录: {restore}"
    );
    assert!(wait_daemon_ready_in(&run_dir, port), "前者应照常应答");
}

#[test]
fn cli_config_show_rejects_missing_explicit_file() {
    // 与写操作对照：show 与 get 对「显式 --config 指向的不存在文件」必须报错（退出码 4）
    // ——此时展示的只是内置默认值（抬头却是用户给的路径），静默回退是纯粹的排障误导
    // （实测：打错路径看到的是默认配置而非报错）。写操作不在此限（上一测试固化的
    // 「--config 新路径 + set = 创建新配置」）。
    let home = TestHome::new();
    let missing = home.path().join("nope.toml");
    for args in [
        &["show"][..],
        &["show", "--effective"],
        &["get", "base_url"],
    ] {
        let out = home
            .cmd()
            .arg("config")
            .arg("--config")
            .arg(&missing)
            .args(args)
            .arg("--json")
            .output()
            .report_exit()
            .unwrap();
        assert_eq!(
            out.status.code(),
            Some(4),
            "{args:?} 对不存在的显式 --config 必须报错（而非静默展示默认值）"
        );
        let failure = common::output_document(&out);
        assert_eq!(failure["error"]["code"], "target_not_found");
        assert_eq!(
            std::path::Path::new(failure["error"]["details"]["target"].as_str().unwrap()),
            missing
        );
    }
}

// ---------------------------------------------------------------------------
// 22-24 守护进程测试公共设施
//
// 每个守护测试一个隔离的 home（common::TestHome：注册表、日志、控制端点都在其中，看护者
// 已关），守护经它拉起，测试结束时它按端口 stop 登记过的实例（断言失败的 unwind 路径同样
// 执行）。端口向系统要（common::free_port），分配时空闲、同一测试程序内互不重复。
//
// 两者缺一不可：守护测试曾硬编码 59001/59002 并对这些端口无条件执行真实的 `aproxy stop`
// ——stop 按端口定位、不区分实例身份，开发者若恰好把日常实例跑在这两个端口，cargo test
// 会静默关掉它（生产代理中断且无任何提示）。如今 stop 只寻址得到本测试 home 的实例，
// 端口也不会是别人正在用的。
// ---------------------------------------------------------------------------

/// 在 `home` 里直接以 `--daemon-child` 拉起守护（不经 start 父进程），返回 pid。
/// 不用 `aproxy::daemon::spawn_detached`：它继承测试进程的环境，没法给单个
/// 子进程注入 APROXY_HOME。分离启动那条路径由经 `aproxy start` 的测试覆盖。
fn spawn_daemon_in(home: &TestHome, cfg: &std::path::Path) -> u32 {
    home.serve_cmd(cfg)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .expect("spawn 守护子进程失败")
        .id()
}

/// 等待守护就绪：TCP 可连只能证明「端口上有监听者」——可能是恰好占用端口的
/// 其他程序，或并行测试的另一实例，此前的 ready 判定会让这类占用者造成
/// 误导性假失败。须再经 IPC ping 确认是自家守护（端点名含端口，只有我们的
/// --daemon-child 子进程会创建它）才算就绪。
///
/// `run_dir` 必须是**守护实际使用的** run 目录（隔离测试传 `<home>/run`）：
/// unix 的 IPC 端点是 `<run_dir>/<端口>.sock`，测试进程自身没有设置
/// APROXY_HOME（只注入给子进程），无参的 `ipc_ping` 会去测试进程默认主目录
/// 的 run/ 下找 socket，对隔离 home 里的守护永远 ping 不到（ubuntu CI 上
/// restore 测试因此恒红）。Windows 的管道名同样带 run 目录标识，两个平台
/// 一致。
fn wait_daemon_ready_in(run_dir: &std::path::Path, port: u16) -> bool {
    let port_str = port.to_string();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .expect("创建测试 tokio runtime 失败");
    for _ in 0..100 {
        if std::net::TcpStream::connect(("127.0.0.1", port)).is_ok()
            && rt
                .block_on(aproxy::daemon::ipc_ping_in(run_dir, &port_str))
                .is_ok()
        {
            return true;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    false
}

/// 进程存活探测：Windows 用 tasklist 按 PID 过滤；无匹配时输出为纯文字
/// 提示（不含数字），以「输出中出现该 pid」作为存活判据。
#[cfg(windows)]
fn process_alive(pid: u32) -> bool {
    let out = Command::new("tasklist")
        .args(["/FI", &format!("PID eq {pid}")])
        .output()
        .report_exit()
        .expect("tasklist 执行失败");
    String::from_utf8_lossy(&out.stdout).contains(&pid.to_string())
}

// ps -p 对 zombie（defunct）进程也返回成功——守护已退出但尚未被收割时
// 会被误判为存活；须读取进程态排除 Z 状态。进程不存在时 ps 以非零退出
// 且 stdout 为空，须先校验退出码，否则会被误判为存活。
#[cfg(unix)]
fn process_alive(pid: u32) -> bool {
    Command::new("ps")
        .args(["-p", &pid.to_string(), "-o", "stat="])
        .output()
        .report_exit()
        .ok()
        .filter(|o| o.status.success())
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .map(|stat| !stat.trim_start().starts_with('Z'))
        .unwrap_or(false)
}

// ---------------------------------------------------------------------------
// 22. 守护进程生命周期：守护子进程承载服务 → status 列出 → stop 优雅停止
//
// 控制通道走 IPC（命名管道），代理端口完全用于透传，此处一并验证互不干扰。
// 注意：直接以 --daemon-child 拉起守护，不在测试进程树里再嵌套一层 start
// 父进程（该路径由测试 24 覆盖）。
// ---------------------------------------------------------------------------
#[test]
fn daemon_lifecycle_start_status_stop() {
    let port = free_port();
    let home = TestHome::new();
    let run_dir = home.path().join("run");
    let cfg_file = home.path().join("daemon.toml");
    std::fs::write(
        &cfg_file,
        format!(
            "base_url = \"https://daemon-test.example.com\"\nlisten_addr = \"127.0.0.1:{port}\"\n"
        ),
    )
    .unwrap();
    let run = |args: &[&str]| home.cmd().args(args).output().report_exit().unwrap();
    home.stop_on_drop(port);

    let pid = spawn_daemon_in(&home, &cfg_file);

    // 就绪 = TCP 可连且 IPC ping 确认是自家守护（最多 10 秒）
    assert!(
        wait_daemon_ready_in(&run_dir, port),
        "守护子进程未就绪 (pid {pid})"
    );

    // 身份判定：守护登记的启动标记必须与现算的一致（看门狗收养/选举/
    // 处决关卡与 stop --force 的全部前置；pid + 启动标记，与二进制名无关）
    #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
    {
        let rec = aproxy::daemon::read_instance_file_in(&run_dir, &port.to_string())
            .expect("守护应已写注册表");
        assert_eq!(
            aproxy::process::record_identity(pid, &rec.start),
            aproxy::process::RecordIdentity::Alive,
            "守护 (pid {pid}) 应通过进程身份判定（登记的启动标记 {}）",
            rec.start
        );
    }

    // status 列出该实例（信息来自实例注册表，存活以 IPC 探测为准）
    let out = run(&["status"]);
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains(&port.to_string()),
        "status 应列出实例: {stdout}"
    );
    assert!(
        stdout.contains("daemon-test.example.com"),
        "status 应展示上游: {stdout}"
    );

    // stop 指定端口：经 IPC 优雅停止并确认退出
    let out = run(&["stop", &port.to_string(), "--json"]);
    assert!(out.status.success());
    let result = common::output_document(&out);
    assert_eq!(result["results"][0]["outcome"], "stopped");

    // status 不再列出本实例
    let out = run(&["status"]);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        !stdout.contains(&port.to_string()),
        "stop 后 status 不应再列出 {port}: {stdout}"
    );
}

// ---------------------------------------------------------------------------
// 23. 同端口重复守护：第二个守护 bind 失败即退出，原实例不受影响
// ---------------------------------------------------------------------------
#[test]
fn daemon_second_instance_on_same_port_exits() {
    let port = free_port();
    let home = TestHome::new();
    let run_dir = home.path().join("run");
    let cfg_file = home.path().join("twice.toml");
    std::fs::write(
        &cfg_file,
        format!(
            "base_url = \"https://twice-test.example.com\"\nlisten_addr = \"127.0.0.1:{port}\"\n"
        ),
    )
    .unwrap();
    home.stop_on_drop(port);

    // 第一个守护：正常承载服务
    let pid1 = spawn_daemon_in(&home, &cfg_file);
    assert!(
        wait_daemon_ready_in(&run_dir, port),
        "第一个守护未就绪 (pid {pid1})"
    );

    // 第二个守护：同端口 bind 失败 → 快速退出（不挂、不影响原实例）
    let pid2 = spawn_daemon_in(&home, &cfg_file);

    // 必须真正验证「第二个守护退出」：轮询 pid2 进程消失（最多 15 秒），
    // 不能只靠固定 sleep——回归成「第二实例滞留」时测试必须失败
    let mut exited = false;
    for _ in 0..150 {
        if !process_alive(pid2) {
            exited = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(exited, "第二个守护 (pid {pid2}) 应在 bind 失败后退出");

    // 原实例仍在服务（IPC ping 可达 + status 仍列出）
    assert!(
        wait_daemon_ready_in(&run_dir, port),
        "原实例应仍在运行 (pid {pid1})"
    );
    let out = home.cmd().arg("status").output().report_exit().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains(&port.to_string()),
        "原实例应仍在运行: {stdout}"
    );
}

// ---------------------------------------------------------------------------
// 24. 回归：start 父进程经 Command::output() 运行必须正常返回
//
// spawn_detached 曾用 std::process::Command 启动守护子进程，Windows 上其
// CreateProcessW 固定 bInheritHandles=TRUE，调用方 Command::output() 的
// stdout/stderr 管道写端句柄会被常驻守护继承，EOF 永不到来——以捕获输出的
// 方式运行 `aproxy start`（agent 脚本/CI 的典型调用形态）会永久挂死。
// 修复后（手写 CreateProcessW，bInheritHandles=FALSE）此调用必须正常返回：
// 本测试若挂死即说明修复回归。
// ---------------------------------------------------------------------------
#[test]
fn start_parent_command_output_returns() {
    let port = free_port();
    let home = TestHome::new();
    let cfg_file = home.path().join("start.toml");
    std::fs::write(
        &cfg_file,
        format!(
            "base_url = \"https://start-parent-test.example.com\"\nlisten_addr = \"127.0.0.1:{port}\"\n"
        ),
    )
    .unwrap();
    home.stop_on_drop(port);

    // 无子命令 = 后台启动：真实 start 父进程做预检、spawn 分离守护、
    // 等待 IPC 就绪后打印结果并退出——捕获输出的调用必须能等到这个退出
    let out = home
        .cmd()
        .arg("start")
        .arg("--json")
        .arg("--config")
        .arg(&cfg_file)
        .output()
        .report_exit()
        .expect("start 父进程执行失败");
    assert!(
        out.status.success(),
        "start 应成功，stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let result = common::output_document(&out);
    assert_eq!(result["outcome"], "started");
    assert_eq!(result["port"], port);
}

// ---------------------------------------------------------------------------
// 25. `aproxy logs [PORT]`：连接实例实时输出守护日志，实例停止后自动退出
// ---------------------------------------------------------------------------
#[test]
fn logs_follows_daemon_and_exits_on_stop() {
    let port = free_port();
    let home = TestHome::new();
    let cfg_file = home.path().join("logs.toml");
    std::fs::write(
        &cfg_file,
        format!(
            "base_url = \"https://logs-test.example.com\"\nlisten_addr = \"127.0.0.1:{port}\"\n"
        ),
    )
    .unwrap();
    home.stop_on_drop(port);

    let pid = spawn_daemon_in(&home, &cfg_file);
    assert!(
        wait_daemon_ready_in(&home.path().join("run"), port),
        "守护子进程未就绪 (pid {pid})"
    );

    // 连接 logs（stdout 管道捕获；logs 进程为单层 spawn，无句柄继承问题）
    let mut child = home
        .cmd()
        .args(["logs", "-f", &port.to_string()])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn aproxy logs 失败");
    let collected = Arc::new(Mutex::new(String::new()));
    // 日志行在 stdout，说明性的文字（连上了哪个实例、实例已停止）在 stderr：两路都收进同一份
    let collect = |mut pipe: Box<dyn Read + Send>| {
        let collected = collected.clone();
        std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            loop {
                match pipe.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => collected
                        .lock()
                        .unwrap()
                        .push_str(&String::from_utf8_lossy(&buf[..n])),
                }
            }
        })
    };
    let reader = collect(Box::new(child.stdout.take().expect("logs stdout 管道")));
    let notes = collect(Box::new(child.stderr.take().expect("logs stderr 管道")));

    // 首屏应包含守护的启动日志行（tracing 写入日志文件，logs 回读输出）
    let mut saw_startup = false;
    for _ in 0..100 {
        if collected.lock().unwrap().contains("Starting aProxy") {
            saw_startup = true;
            break;
        }
        if child.try_wait().report_exit().ok().flatten().is_some() {
            break; // logs 进程提前退出：断言时以已收集内容为准
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(
        saw_startup,
        "logs 首屏应输出启动日志行，实际: {}",
        collected.lock().unwrap()
    );

    // stop 实例 → logs 感知实例死亡后自动退出（IPC 探活），不挂死
    let _ = home
        .cmd()
        .args(["stop", &port.to_string()])
        .output()
        .report_exit();
    let mut exited = false;
    for _ in 0..150 {
        if child.try_wait().report_exit().ok().flatten().is_some() {
            exited = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    if !exited {
        // 兜底清理（断言仍会失败，但不能泄漏挂死的 logs 进程）
        let _ = child.kill();
        let _ = child.wait().report_exit();
    }
    assert!(exited, "实例停止后 aproxy logs 应自动退出");
    let _ = reader.join();
    let _ = notes.join();
    let out = collected.lock().unwrap();
    assert!(
        out.contains("The instance stopped. Log following has ended."),
        "logs 退出前应说明原因，实际: {out}"
    );
}

// ---------------------------------------------------------------------------
// 26. `aproxy logs` 多实例时必须指定端口；不支持 all
// ---------------------------------------------------------------------------
#[test]
fn logs_requires_port_when_multiple_instances() {
    let port_a = free_port();
    let port_b = free_port();
    let home = TestHome::new();
    let run_dir = home.path().join("run");
    let run = |args: &[&str]| home.cmd().args(args).output().report_exit().unwrap();
    let start_daemon = |port: u16, name: &str| {
        let cfg_file = home.path().join(name);
        std::fs::write(
            &cfg_file,
            format!(
                "base_url = \"https://{name}.example.com\"\nlisten_addr = \"127.0.0.1:{port}\"\n"
            ),
        )
        .unwrap();
        spawn_daemon_in(&home, &cfg_file)
    };
    home.stop_on_drop(port_a);
    home.stop_on_drop(port_b);
    let pid_a = start_daemon(port_a, "logs-multi-a.toml");
    let pid_b = start_daemon(port_b, "logs-multi-b.toml");
    assert!(
        wait_daemon_ready_in(&run_dir, port_a),
        "守护 a 未就绪 (pid {pid_a})"
    );
    assert!(
        wait_daemon_ready_in(&run_dir, port_b),
        "守护 b 未就绪 (pid {pid_b})"
    );

    // 无参：报错列出两个端口
    let out = run(&["logs"]);
    assert_eq!(
        out.status.code(),
        Some(2),
        "多实例时无参 logs 是 target_ambiguous"
    );
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(text.contains("Specify a port"), "实际: {text}");
    assert!(text.contains(&port_a.to_string()), "应列出端口 a: {text}");
    assert!(text.contains(&port_b.to_string()), "应列出端口 b: {text}");

    // all：明确拒绝（一次只能连接一个）
    let out = run(&["logs", "all"]);
    assert_eq!(out.status.code(), Some(2), "logs all 是用法错误");
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(text.contains("does not support all"), "实际: {text}");
}

// ---------------------------------------------------------------------------
// 27. `aproxy logs <空端口>`：实例不存在时报错退出
// ---------------------------------------------------------------------------
#[test]
fn logs_reports_missing_instance() {
    let port = free_port(); // 从未在该端口启动守护
    let home = TestHome::new();
    let out = home
        .cmd()
        .args(["logs", &port.to_string()])
        .output()
        .report_exit()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(4),
        "无实例、无记录时 logs 是 target_not_running"
    );
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("No running aProxy instance"),
        "实际: {stderr}"
    );
}

// ---------------------------------------------------------------------------
// 28. `aproxy restore`：崩溃实例一键复活、幂等跳过、优雅停止后不再恢复
//
// restore 记录（run/<端口>.restore）语义：守护 bind 成功写入、优雅退出删除、
// 崩溃/系统重启保留。此处以 taskkill /F 模拟崩溃（目标仅为本测试拉起的守护）。
// **隔离**：APROXY_HOME 注入 start 父进程、守护隔代继承（port_zero 测试同款
// 模式）——run/ 记录全落 tempdir，与生产看门狗/用户实例的操作零竞争
// （全量并行下曾因共享全局 run 目录被生产看门狗的重拉流程稳定打断）。
// ---------------------------------------------------------------------------
#[test]
fn restore_recovers_crashed_daemon_and_is_idempotent() {
    let port = free_port();
    let home = TestHome::new();
    let cfg_file = home.path().join("restore.toml");
    std::fs::write(
        &cfg_file,
        format!(
            "base_url = \"https://restore-test.example.com\"\nlisten_addr = \"127.0.0.1:{port}\"\n"
        ),
    )
    .unwrap();
    let port_str = port.to_string();
    // 本测试守护的 run 目录：IPC 寻址（unix 的 UDS 在其中）与注册表/恢复记录
    // 都以它为准——测试进程自身没有 APROXY_HOME，任何无参 IPC 调用都会落到
    // 测试进程的默认主目录，而不是这里
    let run_dir = home.path().join("run");
    // 不做前置清理：上次失败运行残留的守护属于那次的 tempdir home，控制端点
    // 按 run 目录划分命名空间，本次的 home 寻址不到它（也就不会误停别人的
    // 实例）；它仍占着的端口不会被 free_port 分出来
    let restore_path = aproxy::spec::restore_path_in(&run_dir, &port.to_string());

    // 隔离启动：start 父进程注入 APROXY_HOME，守护隔代继承（port_zero 同款）。
    // start 自带就绪轮询，成功返回即守护已在注册表/恢复记录落盘。
    let out = home
        .cmd()
        .args(["start", "--config"])
        .arg(&cfg_file)
        .output()
        .report_exit()
        .unwrap();
    assert!(
        out.status.success(),
        "start 应成功: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    // pid 从注册表读（.pid 与 .restore 同键——注册表键 = port_of(listen_addr)
    // 即纯端口号——且 .pid 先于 .restore 落盘）
    let pid_path = run_dir.join(format!("{port}.instance.json"));
    let pid: u32 = serde_json::from_str::<aproxy::daemon::InstanceRecord>(
        &std::fs::read_to_string(&pid_path).unwrap(),
    )
    .unwrap()
    .pid;
    assert!(restore_path.exists(), "守护启动后应写入恢复记录");
    // 失败路径兜底：任何断言 panic 时按隔离 home 停掉守护（tempdir 被删后
    // 无 guard 的守护会带着已删目录的句柄残留成孤儿）
    home.stop_on_drop(port);

    // 模拟崩溃：强杀守护进程（不经过 IPC 优雅退出），恢复记录应残留。
    // 隔离 home 内无看门狗收养（tempdir 的 run 目录没有在任的看护者），
    // 强杀窗口期的记录状态完全由测试掌控。
    kill_pid(pid);
    let mut gone = false;
    for _ in 0..50 {
        if !process_alive(pid) {
            gone = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(gone, "测试守护 (pid {pid}) 应已被强杀");
    assert!(restore_path.exists(), "崩溃后恢复记录应保留");

    // restore：一键拉起崩溃实例
    let out = home
        .cmd()
        .args(["restore", "--json"])
        .output()
        .report_exit()
        .unwrap();
    assert!(out.status.success(), "restore 应成功");
    let result = common::output_document(&out);
    assert_eq!(result["results"][0]["outcome"], "restored");
    assert_eq!(result["results"][0]["port"], port);
    // 就绪等待必须按隔离 home 的 run 目录寻址（unix 的 UDS 在其中），见
    // wait_daemon_ready_in 的说明
    assert!(wait_daemon_ready_in(&run_dir, port), "恢复后的实例应就绪");

    // 幂等：再次 restore 时已在运行 → 跳过而非报错/重复启动（隔离目录内
    // 只有本测试实例，断言确定性成立）
    let out = home
        .cmd()
        .args(["restore", "--json"])
        .output()
        .report_exit()
        .unwrap();
    assert!(out.status.success());
    let result = common::output_document(&out);
    assert_eq!(result["results"][0]["outcome"], "already_running");
    assert_eq!(result["results"][0]["port"], port);

    // 优雅停止：恢复记录被删除，此后 restore 不再恢复本端口
    let out = home
        .cmd()
        .args(["stop", &port_str])
        .output()
        .report_exit()
        .unwrap();
    assert!(out.status.success(), "stop 恢复实例应成功");
    assert!(!restore_path.exists(), "优雅停止后恢复记录应被删除");
    let out = home
        .cmd()
        .args(["restore", "--json"])
        .output()
        .report_exit()
        .unwrap();
    assert!(out.status.success(), "restore 应静默成功（空目录）");
    let result = common::output_document(&out);
    assert_eq!(result["results"], serde_json::json!([]));
}

/// 端口 0（系统分配端口）的恢复记录必须按**实际端口**命名（与 .pid 同键）。
/// 曾按配置地址命名写出 `0.restore`：优雅退出按实际端口清理删不到它——
/// 记录永久残留，`aproxy restore` 会把用户已 stop 的实例复活到另一个随机
/// 端口（2026-09-22 大审查实测实锤：残留 → restore 复活 → 新实例再写
/// 0.restore 的循环）。隔离：APROXY_HOME 注入 start 父进程，守护隔代继承
/// （spawn_detached 走环境继承链），run/logs 全部落在 tempdir。
#[test]
fn port_zero_restore_record_uses_actual_port() {
    let home = TestHome::new();
    let cfg_file = home.path().join("p0.toml");
    std::fs::write(
        &cfg_file,
        "base_url = \"https://p0-test.example.com\"\nlisten_addr = \"127.0.0.1:0\"\n",
    )
    .unwrap();
    // 端口 0 时 start 父进程跳过就绪等待（实际端口未知），直接返回
    let out = home
        .cmd()
        .args(["start", "--config"])
        .arg(&cfg_file)
        .output()
        .report_exit()
        .unwrap();
    assert!(
        out.status.success(),
        "start 应成功: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    // 实际端口从注册表发现；期望状态记录与注册表同键（实际端口）且先后落盘
    //（先实例记录、后期望状态记录），轮询到期望状态记录出现即同时证明两者就位
    let run_dir = home.path().join("run");
    let mut info = None;
    for _ in 0..100 {
        if let Ok(entries) = std::fs::read_dir(&run_dir) {
            let record = entries
                .flatten()
                .find(|e| e.file_name().to_string_lossy().ends_with(".restore.json"));
            if let Some(record) = record {
                let name = record.file_name().to_string_lossy().into_owned();
                let pid_path = run_dir.join(format!(
                    "{}.instance.json",
                    name.trim_end_matches(".restore.json")
                ));
                info = Some((
                    serde_json::from_str::<aproxy::daemon::InstanceRecord>(
                        &std::fs::read_to_string(&pid_path).unwrap(),
                    )
                    .unwrap(),
                    record.path(),
                ));
                break;
            }
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let (info, restore_path) = info.expect("端口 0 实例的恢复记录未出现");
    let port = aproxy::daemon::port_of(&info.listen_addr).to_string();
    assert_ne!(port, "0", "实际端口应为系统分配值");
    assert_eq!(
        restore_path.file_name().unwrap().to_string_lossy(),
        format!("{port}.restore.json"),
        "恢复记录必须按实际端口 {port} 命名"
    );
    assert!(
        !run_dir.join("0.restore.json").exists(),
        "不得按配置端口写出 0.restore.json"
    );
    // 规格里钉着实际端口：之后按这份记录恢复，回到的是同一个端口
    let entry = aproxy::spec::read_restore_in(&run_dir, &port)
        .unwrap()
        .expect("期望状态记录应读得懂");
    assert_eq!(entry.spec.pinned_port, port.parse().ok());
    // 台账条目里登记的也是实际端口（强制安装据它核对实例有没有被拉回来）
    let in_ledger = aproxy_ipc::ledger::read_all_in(home.path())
        .into_iter()
        .find(|found| found.entry.pid == info.pid)
        .expect("实例应在台账里");
    assert_eq!(in_ledger.entry.port, port.parse().ok());

    home.stop_on_drop(port.parse().unwrap());

    // 优雅停止后记录必须消失——「残留 + 复活」缺陷的回归断言
    let out = home
        .cmd()
        .args(["stop", &port])
        .output()
        .report_exit()
        .unwrap();
    assert!(
        out.status.success(),
        "stop 应成功: status {} (code {:?}) daemon pid {} port {} stdout {:?} stderr {:?}",
        out.status,
        out.status.code(),
        info.pid,
        port,
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!restore_path.exists(), "优雅停止后恢复记录应被删除");
}

// ---------------------------------------------------------------------------
// 29. 配置别名：alias add → start <别名> → stop <别名> 端到端
//
// 隔离：别名表存于 settings.json（进程级全局配置），APROXY_HOME 注入
// tempdir 后写入隔离目录——不再触碰真实 ~/.aproxy/settings.json
// （历史版本无重定向注入点，曾用真实 settings.json + pid 派生唯一别名妥协）。
// ---------------------------------------------------------------------------
#[test]
fn alias_start_and_stop_roundtrip() {
    let port = free_port();
    let alias = format!("alias-test-{}", std::process::id());
    // 看护者由 TestHome 关掉：本测试不涉及看护者行为，关掉不影响断言
    let home = TestHome::new();
    let cfg_file = home.path().join("aliased.toml");
    std::fs::write(
        &cfg_file,
        format!(
            "base_url = \"https://alias-test.example.com\"\nlisten_addr = \"127.0.0.1:{port}\"\n"
        ),
    )
    .unwrap();
    home.stop_on_drop(port);

    // add 别名（指向临时配置）
    let out = home
        .cmd()
        .args(["alias", "add", &alias])
        .arg(&cfg_file)
        .output()
        .report_exit()
        .unwrap();
    assert!(
        out.status.success(),
        "alias add 应成功: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    // list 包含该别名
    let out = home
        .cmd()
        .args(["alias", "list"])
        .output()
        .report_exit()
        .unwrap();
    assert!(out.status.success());
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains(&alias),
        "alias list 应包含 {alias}: {stdout}"
    );

    // start <别名>：后台启动别名指向的配置
    let out = home
        .cmd()
        .args(["start", &alias, "--json"])
        .output()
        .report_exit()
        .unwrap();
    assert!(
        out.status.success(),
        "start 别名应成功: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let result = common::output_document(&out);
    assert_eq!(result["outcome"], "started");
    // 就绪：隔离 home 的 IPC 寻址（unix UDS 在 home/run/ 下）
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let mut ready = false;
    for _ in 0..100 {
        if std::net::TcpStream::connect(("127.0.0.1", port)).is_ok()
            && ipc_ping_in_dir(&rt, port, home.path()).is_ok()
        {
            ready = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(ready, "别名启动的守护应就绪 (端口 {port})");

    // 别名启动的实例 config_path 应指向别名配置（status 可见）
    let out = home.cmd().arg("status").output().report_exit().unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(
        stdout.contains("alias-test.example.com"),
        "status 应展示别名配置的上游: {stdout}"
    );

    // stop <别名>：按 config_path 匹配并停止
    let out = home
        .cmd()
        .args(["stop", &alias, "--json"])
        .output()
        .report_exit()
        .unwrap();
    assert!(
        out.status.success(),
        "stop 别名应成功: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let result = common::output_document(&out);
    assert_eq!(result["results"][0]["outcome"], "stopped");

    // 已停止后再 stop 别名：说明「未在运行」，stop 要的状态已经达成，以 0 退出
    let out = home
        .cmd()
        .args(["stop", &alias, "--json"])
        .output()
        .report_exit()
        .unwrap();
    assert_eq!(
        out.status.code(),
        Some(0),
        "别名配置未运行时 stop 是 already_stopped"
    );
    let result = common::output_document(&out);
    assert_eq!(result["results"][0]["outcome"], "already_stopped");

    // 清理别名（无论如何执行，不留测试残留——隔离 home 内本就随 tempdir 删除）
    let _ = home
        .cmd()
        .args(["alias", "remove", &alias])
        .output()
        .report_exit();
}

// ---------------------------------------------------------------------------
// 30. 别名错误路径：start/stop 未知别名明确报错；保留字校验
// ---------------------------------------------------------------------------
#[test]
fn alias_errors_on_unknown_names() {
    let unknown = format!("no-such-alias-{}", std::process::id());
    // 隔离：别名读写不触碰真实 settings.json
    let home = TestHome::new();

    // start 未知别名：报错并列出管理方式
    let out = home
        .cmd()
        .args(["start", &unknown, "--json"])
        .output()
        .report_exit()
        .unwrap();
    assert!(!out.status.success(), "start 未知别名应失败");
    let result = common::output_document(&out);
    assert_eq!(result["error"]["code"], "target_not_found");
    assert_eq!(result["error"]["details"]["target"], unknown);

    // stop 未知别名：报错
    let out = home
        .cmd()
        .args(["stop", &unknown, "--json"])
        .output()
        .report_exit()
        .unwrap();
    assert!(!out.status.success(), "stop 未知别名应失败");
    let result = common::output_document(&out);
    assert_eq!(result["error"]["code"], "target_not_found");
    assert_eq!(result["error"]["details"]["target"], unknown);

    // add 保留字：all / 纯数字被拒绝
    for bad in ["all", "12345"] {
        let out = home
            .cmd()
            .args(["alias", "add", bad])
            .arg("x.toml")
            .output()
            .report_exit()
            .unwrap();
        assert!(!out.status.success(), "别名 {bad} 应被拒绝");
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        assert!(text.contains("Invalid alias"), "实际: {text}");
    }

    // add 不存在的配置路径：报错
    let out = home
        .cmd()
        .args(["alias", "add", &format!("bad-{}", std::process::id())])
        .arg("Z:/no/such/file.toml")
        .output()
        .report_exit()
        .unwrap();
    assert!(!out.status.success(), "add 不存在的路径应失败");
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        text.contains("Configuration file not found"),
        "实际: {text}"
    );

    // remove 不存在的别名：报错
    let out = home
        .cmd()
        .args(["alias", "remove", &unknown])
        .output()
        .report_exit()
        .unwrap();
    assert!(!out.status.success(), "remove 不存在的别名应失败");
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(text.contains("does not exist"), "实际: {text}");
}

// ---------------------------------------------------------------------------
// 29b. 路径参数里的 `~` 按 C1 的用户目录展开（USERPROFILE / HOME 非空就用它），与 home 的
// 默认位置同一来源。Windows 上系统记录的用户目录（FOLDERID_Profile）不看 USERPROFILE：
// 这里把 USERPROFILE 指到别处，`~` 若改问系统，展开结果就不在这个目录下
// ---------------------------------------------------------------------------
#[test]
fn tilde_expands_to_the_c1_user_dir() {
    let home = TestHome::new();
    let user = tempfile::tempdir().unwrap();
    let out = home
        .cmd()
        .args(["alias", "add", "tilde", "~/no-such-config.toml"])
        .env(aproxy_ipc::home::USER_DIR_ENV, user.path())
        .output()
        .report_exit()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(!out.status.success(), "{stderr}");
    let expected = user.path().join("no-such-config.toml");
    assert!(
        stderr.contains(&format!(
            "Configuration file not found: {}",
            expected.display()
        )),
        "实际: {stderr}"
    );
}

// ---------------------------------------------------------------------------
// 30a. `aproxy logs <别名>`：别名按配置文件定位运行实例（与 stop 同语义，
// 端口变了别名依然有效）；未知别名明确报错；实例未运行报「未在运行」
// ---------------------------------------------------------------------------
#[test]
fn logs_via_alias_connects_and_follows() {
    let port = free_port();
    let alias = format!("alias-logs-{}", std::process::id());
    // 看护者由 TestHome 关掉（理由见 TestHome 的文档）
    let home = TestHome::new();
    let cfg_file = home.path().join("logs-aliased.toml");
    std::fs::write(
        &cfg_file,
        format!(
            "base_url = \"https://logs-alias-test.example.com\"\nlisten_addr = \"127.0.0.1:{port}\"\n"
        ),
    )
    .unwrap();
    home.stop_on_drop(port);

    // 未知别名：明确报错（不依赖任何运行实例即应失败）
    let out = home
        .cmd()
        .args(["logs", &format!("no-such-logs-{}", std::process::id())])
        .output()
        .report_exit()
        .unwrap();
    assert!(!out.status.success(), "logs 未知别名应失败");
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(text.contains("Unknown alias or port"), "实际: {text}");

    // add 别名 → start <别名> → IPC 就绪
    let out = home
        .cmd()
        .args(["alias", "add", &alias])
        .arg(&cfg_file)
        .output()
        .report_exit()
        .unwrap();
    assert!(
        out.status.success(),
        "alias add 应成功: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let out = home
        .cmd()
        .args(["start", &alias])
        .output()
        .report_exit()
        .unwrap();
    assert!(
        out.status.success(),
        "start 别名应成功: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    // 就绪：隔离 home 的 IPC 寻址（unix UDS 在 home/run/ 下）
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let mut ready = false;
    for _ in 0..100 {
        if std::net::TcpStream::connect(("127.0.0.1", port)).is_ok()
            && ipc_ping_in_dir(&rt, port, home.path()).is_ok()
        {
            ready = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(ready, "别名启动的守护应就绪 (端口 {port})");

    // logs <别名>：经配置文件匹配到运行实例，首屏输出连接信息与启动日志
    let mut child = home
        .cmd()
        .args(["logs", "-f", &alias])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn aproxy logs 失败");
    let collected = Arc::new(Mutex::new(String::new()));
    // 日志行在 stdout，说明性的文字（连上了哪个实例、实例已停止）在 stderr：两路都收进同一份
    let collect = |mut pipe: Box<dyn Read + Send>| {
        let collected = collected.clone();
        std::thread::spawn(move || {
            let mut buf = [0u8; 4096];
            loop {
                match pipe.read(&mut buf) {
                    Ok(0) | Err(_) => break,
                    Ok(n) => collected
                        .lock()
                        .unwrap()
                        .push_str(&String::from_utf8_lossy(&buf[..n])),
                }
            }
        })
    };
    let reader = collect(Box::new(child.stdout.take().expect("logs stdout 管道")));
    let notes = collect(Box::new(child.stderr.take().expect("logs stderr 管道")));
    let mut saw_startup = false;
    for _ in 0..100 {
        let hit = {
            let c = collected.lock().unwrap();
            c.contains("Following pid") && c.contains("Starting aProxy")
        };
        if hit {
            saw_startup = true;
            break;
        }
        if child.try_wait().report_exit().ok().flatten().is_some() {
            break; // logs 进程提前退出：断言时以已收集内容为准
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(
        saw_startup,
        "logs 别名应连接实例并输出启动日志，实际: {}",
        collected.lock().unwrap()
    );

    // stop <别名> → logs 感知实例死亡后自动退出（IPC 探活），不挂死
    let out = home
        .cmd()
        .args(["stop", &alias])
        .output()
        .report_exit()
        .unwrap();
    assert!(
        out.status.success(),
        "stop 别名应成功: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let mut exited = false;
    for _ in 0..150 {
        if child.try_wait().report_exit().ok().flatten().is_some() {
            exited = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    if !exited {
        // 兜底清理（断言仍会失败，但不能泄漏挂死的 logs 进程）
        let _ = child.kill();
        let _ = child.wait().report_exit();
    }
    assert!(exited, "实例停止后 aproxy logs 应自动退出");
    let _ = reader.join();
    let _ = notes.join();
    let out = collected.lock().unwrap();
    assert!(
        out.contains("The instance stopped. Log following has ended."),
        "logs 退出前应说明原因，实际: {out}"
    );

    // 已停止后再 logs 别名：按配置匹配不到运行实例，报「未在运行」
    let out = home
        .cmd()
        .args(["logs", &alias])
        .output()
        .report_exit()
        .unwrap();
    assert!(!out.status.success(), "别名配置未运行时 logs 应失败");
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(text.contains("has no running instance"), "实际: {text}");

    // 清理别名（隔离 home 内本就随 tempdir 删除，此处对齐既有别名测试的收尾）
    let _ = home
        .cmd()
        .args(["alias", "remove", &alias])
        .output()
        .report_exit();
}

// ---------------------------------------------------------------------------
// 17. 看门狗（G2）：全局单看护进程的重拉/放行/补种端到端
//
// 隔离：APROXY_HOME 指向 TestHome 的临时目录（守护/看护子进程经 spawn_detached
// 继承环境），APROXY_WATCHDOG_SCAN_SECS=1 让看护者秒级扫描。测试端口向系统要，
// 绝不触碰生产实例；结束清理看护者记录与残留守护。TestHome 默认关着看护者的开关，
// 这里的测试先把它打开（看护者每个周期都读它，关着就退出），再自己拉起看护者。
// ---------------------------------------------------------------------------
#[test]
fn watchdog_respawns_killed_daemon() {
    let port = free_port();
    let home = TestHome::new();
    home.enable_watchdog();
    let cfg_file = home.path().join("wd.toml");
    std::fs::write(
        &cfg_file,
        format!("base_url = \"https://wd-test.example.com\"\nlisten_addr = \"127.0.0.1:{port}\"\n"),
    )
    .unwrap();
    home.stop_on_drop(port);
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();

    // 带隔离环境启动守护：必须经 TestHome 逐子进程注入（spawn_detached 继承的是
    // 测试进程环境）——守护与看护者都要看到同一个 tempdir 注册表
    let mut daemon_child = home
        .serve_cmd(&cfg_file)
        .env("APROXY_WATCHDOG_SCAN_SECS", "1")
        .spawn()
        .expect("spawn 守护失败");
    let orig_pid = daemon_child.id();
    // 隔离主目录版的就绪等待：TCP 可连 + 隔离 socket 的 IPC ping 可达
    let mut ready = false;
    for _ in 0..100 {
        if std::net::TcpStream::connect(("127.0.0.1", port)).is_ok()
            && ipc_ping_in_dir(&rt, port, home.path()).is_ok()
        {
            ready = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(ready, "守护未就绪");

    // 启动看护进程（同一隔离 run 目录）
    let mut wd_child = home
        .watchdog_cmd()
        .env("APROXY_WATCHDOG_SCAN_SECS", "1")
        .spawn()
        .expect("spawn 看护者失败");
    // 等看护者收养（扫描周期 1s，给 3s）
    std::thread::sleep(Duration::from_secs(3));

    // 强杀守护（模拟崩溃——.restore 残留 = 异常死亡信号）。守护是本测试的直接子进程：
    // 经句柄结束并立即回收，unix 上不回收它就一直是僵尸
    let _ = daemon_child.kill();
    let _ = daemon_child.wait().report_exit();
    let new_ready = {
        let mut ok = false;
        for _ in 0..150 {
            // 看护者 scan 1s + 退避 0（首次）+ spawn + 就绪，30s 足够
            if ipc_ping_in_dir(&rt, port, home.path()).is_ok() {
                ok = true;
                break;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        ok
    };
    assert!(new_ready, "看护者未在预期时间内重拉守护");

    // 确认是新进程（旧 pid 已死，新 pid 就绪）
    let live = ipc_ping_in_dir(&rt, port, home.path()).unwrap();
    assert_ne!(live.instance.pid, orig_pid, "应是被重拉的新进程");
    // 看护者仍在运行（收养新实例继续看护）
    assert!(
        wd_child.try_wait().report_exit().unwrap().is_none(),
        "看护者不应退出"
    );

    // 清理：优雅 stop（.restore 删除）→ 看护者不得复活它；随后闲置自灭前
    // 先杀看护者防泄漏。stop 须带同一 APROXY_HOME（unix 的 UDS socket 在其中）
    let _ = home
        .cmd()
        .args(["stop", &port.to_string()])
        .output()
        .report_exit();
    std::thread::sleep(Duration::from_secs(3));
    assert!(
        ipc_ping_in_dir(&rt, port, home.path()).is_err(),
        "优雅停止后看护者不得复活实例"
    );
    let _ = wd_child.kill();
    let _ = std::fs::remove_file(home.path().join("run").join("watchdog.json"));
}

/// 最后一次 IPC 结果随超时返回，区分启动中、端点不可达与已经可以看护的实例。
fn wait_watchdog_serving(
    rt: &tokio::runtime::Runtime,
    port: u16,
    home: &std::path::Path,
    timeout: Duration,
) -> Result<aproxy::daemon::InstanceStatus, String> {
    let deadline = std::time::Instant::now() + timeout;
    loop {
        let last = match ipc_ping_in_dir(rt, port, home) {
            Ok(info) if info.state == aproxy::daemon::InstanceState::Serving => return Ok(info),
            Ok(info) => format!("pid={}, state={:?}", info.instance.pid, info.state),
            Err(error) => error.to_string(),
        };
        if std::time::Instant::now() >= deadline {
            return Err(last);
        }
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// 已绑定 IPC 但握手未结束时，响应 ping 不等于已写恢复记录，也不是看护者收养的起点。
#[test]
fn watchdog_readiness_does_not_accept_a_starting_ping() {
    let home = TestHome::new();
    let port = free_port();
    home.stop_on_drop(port);
    let cfg = home.path().join("gated.toml");
    let gate = home.path().join("release");
    let observed = home.path().join("observed");
    let quote = |p: &std::path::Path| serde_json::to_string(p.to_str().unwrap()).unwrap();
    std::fs::write(&cfg, format!("base_url='http://127.0.0.1:{port}'\nlisten_addr='127.0.0.1:{port}'\n[[format]]\ncommand={}\nstages=['request']\nargs=['gate-hello',{}]\nenv={{ECHO_OBSERVE={}}}\n",quote(&format_echo_path()),quote(&gate),quote(&observed))).unwrap();
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let _daemon = ChildGuard(
        home.serve_cmd_with(common::start_clock_path(), &cfg)
            .spawn_ready()
            .unwrap(),
    );
    let end = std::time::Instant::now() + Duration::from_secs(5);
    while !observed.is_file() {
        assert!(std::time::Instant::now() < end, "未观察到握手");
        std::thread::sleep(Duration::from_millis(10));
    }
    let observed_state = ipc_ping_in_dir(&rt, port, home.path()).unwrap().state;
    let early = wait_watchdog_serving(&rt, port, home.path(), Duration::from_millis(100));
    std::fs::write(&gate, b"ready").unwrap();
    let ready = wait_watchdog_serving(&rt, port, home.path(), Duration::from_secs(5));
    std::fs::write(home.path().join("resume-clock"), b"").unwrap();
    assert_eq!(observed_state, aproxy::daemon::InstanceState::Starting);
    assert!(
        early.is_err(),
        "watchdog readiness accepted a starting ping"
    );
    assert_eq!(ready.unwrap().state, aproxy::daemon::InstanceState::Serving);
    assert!(aproxy::spec::restore_path_in(&home.path().join("run"), &port.to_string()).is_file());
    assert!(
        home.cmd()
            .args(["stop", &port.to_string()])
            .output()
            .report_exit()
            .unwrap()
            .status
            .success()
    );
}

#[test]
fn watchdog_respawns_on_death_event_and_force_stop_stays_stopped() {
    // 扫描周期拉到 60s：崩溃实例若在几秒内回来，只能是死亡事件即时唤醒了
    // 主循环（此前要等下一个扫描 tick，默认最长 30s 断流）。即时唤醒随之
    // 带来的竞态一并验证：`stop --force` 杀掉实例后，看护者几乎同时处理
    // 死亡事件，此时 .restore 必须已经摘掉，否则刚强停的实例会被拉回来
    let port = free_port();
    let home = TestHome::new();
    home.enable_watchdog();
    let cfg_file = home.path().join("wd-fast.toml");
    std::fs::write(
        &cfg_file,
        format!("base_url = \"https://wd-fast.example.com\"\nlisten_addr = \"127.0.0.1:{port}\"\n"),
    )
    .unwrap();
    home.stop_on_drop(port);
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    // 临时文件而非无人读的管道：即使日志很多，也不能阻塞正在诊断的子进程。
    let daemon_err = home.path().join("daemon.stderr");
    let watchdog_err = home.path().join("watchdog.stderr");
    let watchdog_out = home.path().join("watchdog.stdout");
    let mut daemon_child = home
        .serve_cmd(&cfg_file)
        .stderr(std::fs::File::create(&daemon_err).unwrap())
        .env("APROXY_WATCHDOG_SCAN_SECS", "60")
        .spawn()
        .expect("spawn 守护失败");
    let orig_pid = daemon_child.id();
    let wait_ping = |secs| wait_watchdog_serving(&rt, port, home.path(), Duration::from_secs(secs));
    let evidence = || {
        // 被拉起的替代进程不继承测试的 stderr，它的启动错误记在这个 home 的 startup.log。
        [
            &daemon_err,
            &watchdog_err,
            &watchdog_out,
            &home.path().join("logs/startup.log"),
            &home.path().join("logs/watchdog.log"),
        ]
        .iter()
        .map(|p| {
            format!(
                "{}: {}",
                p.file_name().unwrap().to_string_lossy(),
                std::fs::read_to_string(p).unwrap_or_else(|e| e.to_string())
            )
        })
        .collect::<Vec<_>>()
        .join("\n")
    };
    wait_ping(10).unwrap_or_else(|last| panic!("守护未就绪；last ping: {last:?}\n{}", evidence()));

    // 看护者启动时先做一次收养扫描（不等扫描周期），之后才进入 60s 的循环
    let mut wd_child = ChildGuard(
        home.watchdog_cmd()
            .stderr(std::fs::File::create(&watchdog_err).unwrap())
            .stdout(std::fs::File::create(&watchdog_out).unwrap())
            .env("RUST_LOG", "info")
            .env("APROXY_WATCHDOG_SCAN_SECS", "60")
            .spawn()
            .expect("spawn 看护者失败"),
    );
    // 首轮扫描须已为这个实例打开死亡句柄。双进程各有自己的调度时机，睡足两秒不证明已收养。
    let adopted = std::time::Instant::now() + Duration::from_secs(10);
    while !std::fs::read_to_string(&watchdog_out)
        .unwrap_or_default()
        .contains("Watchdog adopted instance")
    {
        assert!(
            std::time::Instant::now() < adopted,
            "看护者尚未收养实例\n{}",
            evidence()
        );
        std::thread::sleep(Duration::from_millis(20));
    }

    // 模拟崩溃。守护是本测试的直接子进程：unix 上不 wait 就是僵尸，看护者
    // 的死亡等待要到收割后才触发——kill 后立即 wait
    let _ = daemon_child.kill();
    let _ = daemon_child.wait().report_exit();
    let respawned = wait_ping(15).unwrap_or_else(|last| {
        panic!(
            "看护者应在扫描周期之前（死亡事件到达即）重拉守护；last ping: {last:?}\n{}",
            evidence()
        )
    });
    assert_ne!(respawned.instance.pid, orig_pid, "应是被重拉的新进程");

    // 强停被重拉的实例：看护者即刻收到死亡事件，必须读到「无恢复记录」
    let out = home
        .cmd()
        .args(["stop", &port.to_string(), "--force"])
        .output()
        .report_exit()
        .unwrap();
    assert!(
        out.status.success(),
        "stop --force 应成功: {}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    std::thread::sleep(Duration::from_secs(5));
    assert!(
        ipc_ping_in_dir(&rt, port, home.path()).is_err(),
        "stop --force 之后看护者不得把实例拉回来"
    );
    assert!(
        !home
            .path()
            .join("run")
            .join(format!("{port}.restore.json"))
            .exists(),
        "强停后不应留下恢复记录"
    );
    assert!(
        wd_child.0.try_wait().report_exit().unwrap().is_none(),
        "看护者不应退出"
    );
    drop(wd_child);
    let _ = std::fs::remove_file(home.path().join("run").join("watchdog.json"));
}

// ---------------------------------------------------------------------------
// 身份判定对「二进制被原地替换」的容忍（unix swap 升级场景）：运行中的守护
// 的 exe 链接会被内核附加「 (deleted)」后缀；身份按 pid + 登记的进程创建
// 时间判定，与二进制路径/名称无关，升级动作不得让在运行实例被判为异己
// （否则收养/选举/处决关卡全体失效）
// ---------------------------------------------------------------------------
#[test]
#[cfg(unix)]
fn identity_check_tolerates_swapped_binary() {
    use std::os::unix::fs::PermissionsExt;

    let port = free_port();
    let home = TestHome::new();
    // 守护用副本二进制运行（不碰真实 target 二进制——并行测试共用它）
    let bin = home.path().join("aproxy");
    std::fs::copy(env!("CARGO_BIN_EXE_aproxy"), &bin).unwrap();
    std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    let cfg_file = home.path().join("swap.toml");
    std::fs::write(
        &cfg_file,
        format!(
            "base_url = \"https://swap-test.example.com\"\nlisten_addr = \"127.0.0.1:{port}\"\n"
        ),
    )
    .unwrap();
    let home_dir = home.path();
    home.stop_on_drop(port);
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();

    let mut daemon_child = home
        .serve_cmd_with(&bin, &cfg_file)
        .spawn_ready()
        .expect("spawn 副本守护失败");
    let pid = daemon_child.id();
    let mut ready = false;
    for _ in 0..100 {
        if std::net::TcpStream::connect(("127.0.0.1", port)).is_ok()
            && ipc_ping_in_dir(&rt, port, home_dir).is_ok()
        {
            ready = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(ready, "副本守护未就绪");
    let identity_alive = || {
        let rec = aproxy::daemon::read_instance_file_in(&home_dir.join("run"), &port.to_string())
            .expect("守护应已写注册表");
        aproxy::process::record_identity(pid, &rec.start) == aproxy::process::RecordIdentity::Alive
    };
    assert!(identity_alive(), "替换前守护应通过身份判定");

    // 原地替换（swap 升级的真实形态）：新文件 rename 原子覆盖原路径 →
    // 旧 inode 失名，内核把运行中进程的 exe 链接标为「... (deleted)」。
    // （把运行中二进制 rename 走开的场景 exe 跟随新路径名，同样不影响
    // 以创建时间为锚的身份判定）
    let new_bin = home.path().join("aproxy.new");
    std::fs::copy(env!("CARGO_BIN_EXE_aproxy"), &new_bin).unwrap();
    std::fs::rename(&new_bin, &bin).unwrap();
    assert!(
        identity_alive(),
        "二进制被覆盖替换后，运行中守护仍应通过身份判定（创建时间不随文件替换改变）"
    );

    // 守护仍在正常服务（IPC 可达）——身份判定未误杀正常实例
    assert!(
        ipc_ping_in_dir(&rt, port, home_dir).is_ok(),
        "替换后守护应继续可 ping"
    );
    // 经 IPC 优雅停掉守护（不等 TestHome 析构：下一步要等它退出）；守护是本测试
    // 直接 spawn 的子进程，退出后必须 wait 回收，否则在 unix 上留下僵尸
    // （clippy::zombie_processes 即为此）
    let _ = home
        .cmd()
        .args(["stop", &port.to_string()])
        .output()
        .report_exit();
    let _ = daemon_child.wait().report_exit();
}

#[test]
fn watchdog_lease_prevents_duplicate_watchdogs() {
    // 并发 spawn 两个看护者（同一隔离主目录）：看护者记录的原子接管保证只有一个
    // 在任——后启动者应自行退出（选举唯一性）
    let home = TestHome::new();
    home.enable_watchdog();
    let watchdog = || {
        home.watchdog_cmd()
            .env("APROXY_WATCHDOG_SCAN_SECS", "1")
            .spawn()
            .unwrap()
    };
    let mut c1 = watchdog();
    // 等 c1 写下看护者记录
    std::thread::sleep(Duration::from_secs(2));
    let mut c2 = watchdog();
    std::thread::sleep(Duration::from_secs(3));
    assert!(
        c1.try_wait().report_exit().unwrap().is_none(),
        "先任看护者应持续在任"
    );
    assert!(
        c2.try_wait().report_exit().unwrap().is_some(),
        "后任看护者应因看护者记录已被占而退出"
    );
    let _ = c1.kill();
    let _ = std::fs::remove_file(home.path().join("run").join("watchdog.json"));
}

/// 对运行在隔离主目录里的守护做 IPC ping：端点属于 run 目录（unix 的 socket
/// 在 home/run/ 下，Windows 的管道名带 run 目录标识），测试进程自身没有设置
/// APROXY_HOME，无参的 ipc_ping 会去默认主目录找，须显式给目录。
fn ipc_ping_in_dir(
    rt: &tokio::runtime::Runtime,
    port: u16,
    home_dir: &std::path::Path,
) -> Result<aproxy::daemon::InstanceStatus, aproxy::daemon::IpcError> {
    rt.block_on(aproxy::daemon::ipc_ping_in(
        &home_dir.join("run"),
        &port.to_string(),
    ))
}

/// 强杀进程（模拟崩溃）：Windows taskkill /F；unix SIGKILL
#[cfg(windows)]
fn kill_pid(pid: u32) {
    let _ = Command::new("taskkill")
        .args(["/PID", &pid.to_string(), "/F"])
        .output()
        .report_exit();
}

#[cfg(unix)]
fn kill_pid(pid: u32) {
    let _ = Command::new("kill")
        .args(["-9", &pid.to_string()])
        .output()
        .report_exit();
}

// ---------------------------------------------------------------------------
// 31. IPC 观测计数：status 的「请求 / 重试 / 最近错误」必须反映真实流量
//
// 回归锚点（2026-09-14 端到端实测发现）：serve_forever 曾在此**另建一份**
// IpcStats、只把活动时间戳共享进来，而请求热路径累加的是 AppState 里另一份——
// 于是「请求 / 重试 / 最近错误」三项对任何实例恒为 0。活动时间戳恰好正常
// （它确实是共享的），反而掩盖了缺陷，直到端到端实测才暴露。
//
// 断言刻意走 **IPC ping 的真实响应**而非进程内的同一个 Arc——后者无论如何
// 都自洽，正是这类接线缺陷的盲区。
//
// 隔离：TestHome——APROXY_HOME 指向临时目录，并在其中**关掉 watchdog**（看护
// 进程带着构建产物的镜像存活到闲置自灭，会锁住后续 cargo 构建，见 TestHome 的
// 文档）；守护经它拉起，NO_PROXY 也由它注入。
// ---------------------------------------------------------------------------
#[test]
fn ipc_stats_reflect_real_traffic() {
    let port = free_port();
    let home = TestHome::new();

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();

    // mock 上游：**只对第一个请求**回 500，其后恒 200。刻意的——若上游恒 200
    // 走首轮成功快速路径，`retries_total == 0` 这条断言无论实现好坏都成立
    // （恒真、无法证伪）：0 既可能是「没重试」，也可能是「重试计数根本没接线」。
    // 让第一个请求必然产生一次重试，该断言才有鉴别力。
    let seen = Arc::new(AtomicUsize::new(0));
    let seen_clone = seen.clone();
    let (upstream, _handle) =
        rt.block_on(bind_random_router(Router::new().fallback(any(move || {
            let seen = seen_clone.clone();
            async move {
                let n = seen.fetch_add(1, Ordering::SeqCst);
                if n == 0 {
                    (
                        StatusCode::INTERNAL_SERVER_ERROR,
                        "{\"type\":\"error\",\"error\":{\"type\":\"overloaded\"}}",
                    )
                } else {
                    (StatusCode::OK, "{\"ok\":true}")
                }
            }
        }))));

    let cfg_file = home.path().join("observe.toml");
    std::fs::write(
        &cfg_file,
        format!("base_url = \"{upstream}\"\nlisten_addr = \"127.0.0.1:{port}\"\n"),
    )
    .unwrap();
    home.stop_on_drop(port);

    let out = home
        .cmd()
        .arg("start")
        .arg("--config")
        .arg(&cfg_file)
        .output()
        .report_exit()
        .unwrap();
    assert!(
        out.status.success(),
        "start 应成功，stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );

    // 就绪判定按**隔离 home 里的端点**寻址：unix 的 UDS 在 home/run/ 下，
    // 用默认主目录的 ipc_ping 会找错位置
    let run_dir = home.path().join("run");
    let port_str = port.to_string();
    let mut ready = false;
    for _ in 0..100 {
        if rt
            .block_on(aproxy::daemon::ipc_ping_in(&run_dir, &port_str))
            .is_ok()
        {
            ready = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(ready, "守护未在 10 秒内就绪");

    let client = local_client();
    let url = format!("http://127.0.0.1:{port}/v1/observe");
    for i in 0..3 {
        let resp = rt.block_on(client.get(&url).send()).unwrap();
        assert_eq!(
            resp.status(),
            200,
            "第 {i} 个请求应 200（首个经一次重试后成功）"
        );
        rt.block_on(resp.bytes()).unwrap();
    }

    let info = rt
        .block_on(aproxy::daemon::ipc_ping_in(&run_dir, &port_str))
        .expect("实例应可 ping");
    assert_eq!(
        info.activity.requests_total, 3,
        "IPC 应报告 3 次请求（回归：曾因统计源不共享而恒为 0）"
    );
    // 鉴别力：3 个请求里第 1 个上游先回 500，必然重试一次后成功。若重试计数
    // 未接线（恒 0）或漏计，这里就是红的——恒 200 的场景抓不到这一点
    assert!(
        info.activity.retries_total >= 1,
        "首个请求上游回 500，必然产生至少一次重试；IPC 报告的重试数为 {}",
        info.activity.retries_total
    );
    // 那个请求经过重试才成功：算救回一个；失败的尝试按码计数、进了当前的时间桶
    assert_eq!(info.activity.rescued_total, 1, "{:?}", info.activity);
    assert_eq!(info.activity.by_code.get("upstream_status"), Some(&1));
    assert_eq!(info.activity.buckets.requests.iter().sum::<u64>(), 3);
    assert_eq!(info.activity.buckets.retries.iter().sum::<u64>(), 1);
    assert_eq!(info.activity.buckets.failures.iter().sum::<u64>(), 1);
    // 三个请求都已交付完
    assert_eq!((info.activity.in_flight, info.activity.retrying), (0, 0));
    // 重试本身是成功收尾的，但「最近错误」保留覆盖式的最后一次失败记录——
    // 这一半此前完全没断言（接线曾恒为 None）
    let last_error = info
        .activity
        .last_error
        .clone()
        .expect("重试前的 500 应被记为最近错误（覆盖式保留）");
    assert!(
        last_error.message.contains("500"),
        "重试前的 500 应被记为最近错误（覆盖式保留），实际: {last_error:?}"
    );
    assert!(
        last_error.at > 0,
        "最近错误应带发生时刻，实际: {last_error:?}"
    );
}

// ---------------------------------------------------------------------------
// 32. IPC 请求计数：**仅转发模式**实例的分支点必须在计数之后
//
// proxy_handler 里 forward_only 分支位于 requests_total.fetch_add **之后**，
// 本模式的请求计数与常规模式完全一致（也就是说 status 的请求数对本模式不是
// 恒 0）。分支点一旦被挪到 requests_total.fetch_add **之前**（例如把仅转发
// 判定提到覆写/计数之前），这里就是红的。
//
// 与 31 同款：断言走 **IPC ping 的真实响应**而非进程内 Arc，隔离 home + 关
// watchdog 的理由见 31 的说明。
// ---------------------------------------------------------------------------
#[test]
fn ipc_stats_reflect_forward_only_traffic() {
    const REQUESTS: u64 = 4;

    let home = TestHome::new();

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();

    // 句柄留着：下半场要主动掐掉 mock 上游，把「上游请求失败」这条路径也拉到
    // 进程级 IPC 断言里。
    // 上游每个响应都带 connection: close：否则 reqwest 会把连接放回池子，掐掉
    // 监听后第 5 个请求仍可能复用那条（已被 accept、仍由 axum 连接任务持有）的
    // 长连接成功拿到 200，测试会随机红。close 让每次请求都新建连接，掐掉监听即
    // 必然不可达。（该头是 hop-by-hop，代理不会透传给客户端。）
    let (upstream, upstream_handle) =
        rt.block_on(bind_random_router(Router::new().fallback(any(|| async {
            (StatusCode::OK, [("connection", "close")], "{\"ok\":true}")
        }))));

    let cfg_file = home.path().join("forward-observe.toml");
    std::fs::write(
        &cfg_file,
        format!(
            "base_url = \"{upstream}\"\nlisten_addr = \"127.0.0.1:0\"\ndelivery = \"forward\"\n"
        ),
    )
    .unwrap();

    let out = home
        .cmd()
        .args(["start", "--json", "--config"])
        .arg(&cfg_file)
        .output()
        .report_exit()
        .unwrap();
    assert!(
        out.status.success(),
        "start 应成功，stdout: {}, stderr: {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    let port = home.track_started_port(&common::output_document(&out));

    let run_dir = home.path().join("run");
    let port_str = port.to_string();
    let mut ready = false;
    for _ in 0..100 {
        if rt
            .block_on(aproxy::daemon::ipc_ping_in(&run_dir, &port_str))
            .is_ok()
        {
            ready = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(ready, "守护未在 10 秒内就绪");

    let client = local_client();
    let url = format!("http://127.0.0.1:{port}/v1/observe");
    for i in 0..REQUESTS {
        let resp = rt.block_on(client.get(&url).send()).unwrap();
        assert_eq!(resp.status(), 200, "第 {i} 个请求应 200");
        rt.block_on(resp.bytes()).unwrap();
    }

    let info = rt
        .block_on(aproxy::daemon::ipc_ping_in(&run_dir, &port_str))
        .expect("实例应可 ping");
    assert_eq!(
        info.activity.requests_total, REQUESTS,
        "仅转发模式的请求计数必须与常规模式一致（回归：分支点若移到计数之前，这里恒为 0）"
    );
    // 这里刻意**不**断言 retries_total == 0：上游恒 200，连常规模式都不会重试，
    // 该断言无论实现好坏都成立（恒真，证明不了「仅转发不重试」的任何事）。
    // 重试计数的**接线**由 31 覆盖（那里首个请求上游必回 500）；无论落到哪个
    // 分支都不重试这一行为由 22c（上游 500）与 22i（上游不可达）覆盖。

    // ---- 下半场：掐掉上游，验证「上游请求失败」的**进程级**观测链路 ----
    //
    // 22i 已在进程内 Arc 上断言过 note_upstream_failure 被调用；这里补的是它与
    // IPC 的**接线**——热路径写进 AppState.stats 的最近错误，能否经 ipc_ping
    // 真的读到（历史上 234d520 修的正是「观测统计源与热路径不同一」这一类断链）。
    //
    // 鉴别力：若 note_upstream_failure 被删、或 stats 与 IPC 又各持一份，
    // last_error 将是 None → 红。
    upstream_handle.abort();
    // abort 只是打标记：current_thread 运行时里被中止的 future 要等调度器再转
    // 一圈才真正 drop，监听套接字那一刻才关闭。await 这个句柄把「已取消」逼出来，
    // 否则下面的探测永远看到监听仍在
    let _ = rt.block_on(upstream_handle);
    // 再等端口真的拒绝连接才发请求：轮询把「套接字关闭 → 生效」这段抹成确定性
    let upstream_addr = upstream.trim_start_matches("http://").to_string();
    let mut refused = false;
    for _ in 0..100 {
        if std::net::TcpStream::connect(&upstream_addr).is_err() {
            refused = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(refused, "mock 上游未能关闭，无法构造「上游不可达」场景");

    let resp = rt
        .block_on(client.get(&url).send())
        .expect("上游不可达时必须立刻终结（本模式不重试）");
    let status = resp.status().as_u16();
    let headers = resp.headers().clone();
    let body = rt.block_on(resp.text()).unwrap();
    check_aproxy_error(status, &headers, &body, 502, "upstream_failed");

    let info = rt
        .block_on(aproxy::daemon::ipc_ping_in(&run_dir, &port_str))
        .expect("实例应可 ping");
    assert_eq!(
        info.activity.requests_total,
        REQUESTS + 1,
        "失败的请求同样走 forward_only 分支，必须照常计数"
    );
    let last_error = info
        .activity
        .last_error
        .clone()
        .expect("仅转发模式的上游失败必须经 IPC 可见（status 的「最近错误」）");
    assert_eq!(
        last_error.code, "upstream_failed",
        "仅转发模式的上游失败必须经 IPC 可见（status 的「最近错误」），实际: {last_error:?}"
    );
    assert!(
        last_error.at > 0,
        "最近错误应带发生时刻，实际: {last_error:?}"
    );
}

// ---------------------------------------------------------------------------
// 35. 凭据脱敏（进程级）：start 输出、实例注册表、守护日志
//
// 这三处都是「会被整段粘贴求助」的输出面，且都在守护/父进程里产生，进程内
// 测试覆盖不到。base_url 内嵌 user:pass、客户端查询串带 key，三处都只能出现
// 脱敏形态。隔离：TestHome（理由见 31）。
// ---------------------------------------------------------------------------
#[test]
fn credentials_masked_in_start_output_registry_and_daemon_log() {
    let port = free_port();
    let home = TestHome::new();

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let (upstream, _handle) = rt.block_on(bind_random_router(
        Router::new().fallback(any(|| async { (StatusCode::OK, "{\"ok\":true}") })),
    ));
    let base_url = upstream.replacen("http://", "http://alice:BASEPASS123@", 1);
    let cfg_file = home.path().join("masked.toml");
    std::fs::write(
        &cfg_file,
        format!("base_url = \"{base_url}\"\nlisten_addr = \"127.0.0.1:{port}\"\n"),
    )
    .unwrap();
    home.stop_on_drop(port);

    let out = home
        .cmd()
        .args(["start", "--config"])
        .arg(&cfg_file)
        .output()
        .report_exit()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout).to_string();
    assert!(
        out.status.success(),
        "start 应成功，stderr: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(
        !stdout.contains("BASEPASS123") && !stdout.contains("alice"),
        "start 输出泄露 base_url 凭据:\n{stdout}"
    );
    assert!(
        stdout.contains("forwarded unchanged to http://***@127.0.0.1"),
        "透传提示行应以脱敏形态展示 base_url:\n{stdout}"
    );

    // 实例注册表：status / IPC 展示的源头，只存脱敏值
    let run_dir = home.path().join("run");
    let registry = std::fs::read_to_string(run_dir.join(format!("{port}.instance.json"))).unwrap();
    assert!(
        !registry.contains("BASEPASS123") && registry.contains("***@127.0.0.1"),
        "注册表 base_url 必须是脱敏值: {registry}"
    );

    // 守护日志：一次带 ?key= 的请求，「代理请求」行只能出现脱敏形态
    let port_str = port.to_string();
    let resp = rt
        .block_on(
            local_client()
                .get(format!(
                    "http://127.0.0.1:{port}/v1/masked?key=QUERYSECRET9"
                ))
                .send(),
        )
        .unwrap();
    assert_eq!(resp.status(), 200);
    let info = rt
        .block_on(aproxy::daemon::ipc_ping_in(&run_dir, &port_str))
        .expect("实例应可 ping");
    assert!(
        !info.instance.base_url.contains("BASEPASS123"),
        "IPC 下发的 base_url 未脱敏"
    );
    let mut log = String::new();
    for _ in 0..50 {
        log =
            std::fs::read_to_string(info.instance.log_path.as_deref().unwrap()).unwrap_or_default();
        if log.contains("/v1/masked") {
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(
        log.contains("/v1/masked?key=***"),
        "守护日志应记录脱敏后的请求路径:\n{log}"
    );
    for secret in ["BASEPASS123", "QUERYSECRET9"] {
        assert!(!log.contains(secret), "守护日志泄露 {secret}:\n{log}");
    }
}

// ---------------------------------------------------------------------------
// 36. config show / get：URL 凭据、format 的 args 密钥值与 env 的值一律不显示
// ---------------------------------------------------------------------------
#[test]
fn config_show_masks_url_credentials_and_transform_secrets() {
    let home = TestHome::new();
    let cfg_file = home.path().join("show.toml");
    std::fs::write(
        &cfg_file,
        concat!(
            "base_url = \"https://TOKENUSER@api.example.com/v1\"\n",
            "proxy = \"http://puser:PROXYPASS@127.0.0.1:7890?token=QSECRET\"\n",
            "[[format]]\n",
            "command = \"fmt\"\n",
            "stages = [\"request\"]\n",
            "args = [\"run\", \"--api-key\", \"SUPERSECRET2\", \"--token=TOKSECRET\"]\n",
            "env = { KEYS = \"sk-EXTRASECRET\" }\n",
        ),
    )
    .unwrap();
    // 每一种读法都不给明文；打码后的形态仍可对照 toml（不是整行消失）
    let cases: [(&[&str], &[&str]); 5] = [
        (
            &["show"],
            &[
                "base_url = \"https://***@api.example.com/v1\"",
                "proxy = \"http://***@127.0.0.1:7890?token=***\"",
                "args = [\"run\", \"--api-key\", \"<secret>\", \"--token=<secret>\"]",
                "KEYS = \"<secret>\"",
            ],
        ),
        (
            &["show", "--effective"],
            &[
                "https://***@api.example.com/v1",
                "http://***@127.0.0.1:7890?token=***",
                "--api-key, <secret>, --token=<secret>",
                "env              = KEYS (values hidden)",
            ],
        ),
        (
            &["show", "--json"],
            &[
                r#""base_url":"https://***@api.example.com/v1""#,
                r#""args":["run","--api-key",{"secret":true},"--token=<secret>"]"#,
                r#""env":{"KEYS":{"secret":true}}"#,
            ],
        ),
        (
            &["get", "format", "--json"],
            &[r#""args":["run","--api-key",{"secret":true},"--token=<secret>"]"#],
        ),
        (
            &["get", "proxy"],
            &["\"http://***@127.0.0.1:7890?token=***\""],
        ),
    ];
    for (args, shapes) in cases {
        let out = home
            .cmd()
            .arg("config")
            .arg("--config")
            .arg(&cfg_file)
            .args(args)
            .output()
            .report_exit()
            .unwrap();
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        let stdout = String::from_utf8_lossy(&out.stdout).to_string();
        for secret in [
            "TOKENUSER",
            "PROXYPASS",
            "QSECRET",
            "SUPERSECRET2",
            "TOKSECRET",
            "EXTRASECRET",
        ] {
            assert!(
                !stdout.contains(secret),
                "{args:?} 泄露 {secret}:\n{stdout}"
            );
        }
        for shape in shapes {
            assert!(
                stdout.contains(shape),
                "{args:?} 应含脱敏形态 {shape}:\n{stdout}"
            );
        }
    }
}

// ---------------------------------------------------------------------------
// 37. 非回环监听告警：start 的控制台输出与守护的 startup.log
//
// 用 TEST-NET-1 地址（192.0.2.1，RFC 5737 保留、本机不会拥有）：配置判定为
// 非回环，而 bind 必然失败——告警路径完整走到，却**不在测试机上打开任何对外
// 端口**（绑 0.0.0.0 会真的暴露端口，Windows 还可能弹防火墙对话框）。
// ---------------------------------------------------------------------------
#[test]
fn non_loopback_listen_warns_on_start_and_in_startup_log() {
    let home = TestHome::new();
    let cfg_file = home.path().join("lan.toml");
    std::fs::write(
        &cfg_file,
        "base_url = \"https://lan.example.com\"\nlisten_addr = \"192.0.2.1:46123\"\napi_key = \"sk-LANSECRET\"\n",
    )
    .unwrap();

    // start 父进程：告警打在 stderr，随后因无法绑定而失败退出
    let out = home
        .cmd()
        .args(["start", "--config"])
        .arg(&cfg_file)
        .output()
        .report_exit()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr).to_string();
    assert!(!out.status.success(), "192.0.2.1 不可绑定，start 应失败");
    assert!(
        stderr.contains("not a loopback address") && stderr.contains("at your expense"),
        "配了 api_key 的非回环监听应以重措辞告警:\n{stderr}"
    );
    assert!(!stderr.contains("sk-LANSECRET"), "告警不得带出 key");

    // 守护子进程（看门狗 / restore 拉起的就是这条路径）：没有控制台，告警必须
    // 落进 startup.log。bind 失败即退出；万一本机真有该地址，超时后由本测试
    // 结束自己拉起的这个进程
    let mut child = home
        .serve_cmd(&cfg_file)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut exited = false;
    for _ in 0..150 {
        if child.try_wait().report_exit().unwrap().is_some() {
            exited = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    if !exited {
        let _ = child.kill();
        let _ = child.wait().report_exit();
        panic!("守护子进程绑定 192.0.2.1 竟未失败，测试前提不成立");
    }
    let startup_log =
        std::fs::read_to_string(home.path().join("logs").join("startup.log")).unwrap();
    assert!(
        startup_log
            .contains("Warning: Listening address 192.0.2.1:46123 is not a loopback address"),
        "startup.log 应留下非回环告警:\n{startup_log}"
    );
    assert!(!startup_log.contains("sk-LANSECRET"));
}

// ---------------------------------------------------------------------------
// 数据面错误出口的其余终态（每个能触发的自产 4xx / 5xx 各有一个测试；别处已有的：
// request_too_large、inbound_host_rejected、inbound_origin_rejected、retry_exhausted、
// upstream_failed、仅转发路径的 client_body_aborted，以及 transform_integration 里的
// format_rejected、format_failed）
// ---------------------------------------------------------------------------

// WebSocket 升级：当场 501，不转发、不进重试循环。别的升级（h2c）按 HTTP 的规定忽略，
// 请求照常代理
#[tokio::test]
async fn websocket_upgrade_is_refused_and_other_upgrades_are_ignored() {
    let (upstream_url, hits, _h1) = counting_upstream().await;
    let (proxy_url, _h2) = bind_random_router(aproxy::proxy::router(AppState::new(
        proxy_config_for(&upstream_url),
    )))
    .await;
    let client = local_client();

    for upgrade in ["websocket", "WebSocket", "h2c, websocket/13"] {
        let resp = tokio::time::timeout(
            Duration::from_secs(10),
            client
                .get(format!("{proxy_url}/v1/realtime"))
                .header("connection", "upgrade")
                .header("upgrade", upgrade)
                .send(),
        )
        .await
        .expect("升级请求应当场被拒，而不是转发后进入重试循环")
        .unwrap();
        let aproxy = expect_aproxy_error(resp, 501, "upgrade_unsupported").await;
        assert_eq!(aproxy["details"]["upgrade"], upgrade);
        assert_eq!(aproxy["attempts"], 0, "未转发上游");
    }
    assert_eq!(hits.load(Ordering::SeqCst), 0, "升级请求不得到达上游");

    let resp = client
        .get(format!("{proxy_url}/v1/x"))
        .header("connection", "upgrade, http2-settings")
        .header("upgrade", "h2c")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200, "h2c 升级被忽略，请求照常代理");
    assert!(resp.headers().get("x-aproxy-error").is_none());
    assert_eq!(hits.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn unsolicited_protocol_switch_is_an_upstream_failure() {
    for forward_only in [false, true] {
        let hits = Arc::new(AtomicUsize::new(0));
        let upstream = Router::new().route(
            "/v1/x",
            post({
                let hits = hits.clone();
                move |body: Bytes| {
                    let hits = hits.clone();
                    async move {
                        assert_eq!(body, "payload");
                        if hits.fetch_add(1, Ordering::SeqCst) == 0 {
                            (StatusCode::SWITCHING_PROTOCOLS, "")
                        } else {
                            (StatusCode::OK, "success")
                        }
                    }
                }
            }),
        );
        let (upstream_url, _upstream) = bind_random_router(upstream).await;
        let mut config = proxy_config_for(&upstream_url);
        config.forward_only = Some(forward_only);
        let (proxy_url, _proxy) =
            bind_random_router(aproxy::proxy::router(AppState::new(config))).await;
        let response = local_client()
            .post(format!("{proxy_url}/v1/x"))
            .body("payload")
            .timeout(Duration::from_secs(10))
            .send()
            .await
            .unwrap();
        if forward_only {
            let error = expect_aproxy_error(response, 502, "upstream_failed").await;
            assert_eq!(error["upstream_status"], 101);
            assert_eq!(error["details"]["last_code"], "upstream_status");
            assert_eq!(hits.load(Ordering::SeqCst), 1);
        } else {
            assert_eq!(response.status(), StatusCode::OK);
            assert_eq!(response.text().await.unwrap(), "success");
            assert_eq!(hits.load(Ordering::SeqCst), 2);
        }
    }
}

// 缓冲路径：客户端声明了请求体却没发完就断开 → 400 client_body_aborted，不记「最近错误」
// （那不是上游失败），也不发往上游
#[tokio::test]
async fn buffered_client_upload_abort_is_client_body_aborted() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let (upstream_url, hits, _h1) = counting_upstream().await;
    let state = AppState::new(proxy_config_for(&upstream_url));
    let probe = state.clone();
    let (proxy_url, _h2) = bind_random_router(aproxy::proxy::router(state)).await;

    // 裸 TCP：声明 64 KiB 却只发 1 KiB 就半关写端（保留读端，好读回 400）
    let addr = proxy_url.trim_start_matches("http://").to_string();
    let mut sock = tokio::net::TcpStream::connect(&addr).await.unwrap();
    let head = format!(
        "POST /v1/upload HTTP/1.1\r\nhost: {addr}\r\ncontent-length: {}\r\n\r\n",
        64 * 1024
    );
    sock.write_all(head.as_bytes()).await.unwrap();
    sock.write_all(&vec![b'x'; 1024]).await.unwrap();
    sock.flush().await.unwrap();
    sock.shutdown().await.unwrap();

    let mut raw = Vec::new();
    let _ = tokio::time::timeout(Duration::from_secs(5), sock.read_to_end(&mut raw)).await;
    let text = String::from_utf8_lossy(&raw).to_string();
    assert!(text.starts_with("HTTP/1.1 400"), "实际响应: {text:?}");
    assert!(
        text.contains("x-aproxy-error: client_body_aborted")
            && text.contains("x-aproxy-request-id: ")
            && text.contains("\"code\":\"client_body_aborted\""),
        "实际响应: {text:?}"
    );
    assert_eq!(hits.load(Ordering::SeqCst), 0, "请求体没收完，不得发往上游");
    assert!(
        probe.stats.last_error().is_none(),
        "客户端主动断开不是上游失败，不得记入最近错误"
    );
}

// 上游响应超过缓冲上限：确定性失败，502 response_too_large，不重试
#[tokio::test]
async fn oversized_upstream_response_is_response_too_large() {
    let counter = Arc::new(AtomicUsize::new(0));
    let c2 = counter.clone();
    let upstream = Router::new().route(
        "/v1/big",
        any(move || {
            let c = c2.clone();
            async move {
                c.fetch_add(1, Ordering::SeqCst);
                vec![b'a'; 2 * 1024 * 1024]
            }
        }),
    );
    let (upstream_url, _h1) = bind_random_router(upstream).await;
    let mut cfg = proxy_config_for(&upstream_url);
    cfg.spool_limit_mb = 1;
    let state = AppState::new(cfg);
    let probe = state.clone();
    let (proxy_url, _h2) = bind_random_router(aproxy::proxy::router(state)).await;

    let resp = tokio::time::timeout(
        Duration::from_secs(10),
        local_client().get(format!("{proxy_url}/v1/big")).send(),
    )
    .await
    .expect("超出上限是确定性失败，应立刻终结而不是重试")
    .unwrap();
    let aproxy = expect_aproxy_error(resp, 502, "response_too_large").await;
    assert_eq!(aproxy["details"]["limit_bytes"], 1024 * 1024);
    assert_eq!(aproxy["attempts"], 1);
    assert_eq!(counter.load(Ordering::SeqCst), 1, "不重试");
    let last_error = recorded_error(&probe).unwrap().0;
    assert!(
        last_error.starts_with("response_too_large: "),
        "{last_error}"
    );
}

// 同一个请求在响应头、错误体与日志里是同一个 request_id：拿着其中任何一个，都能在日志里
// 找到这个请求的经过。日志走真实的 tracing 输出（写法与 34 相同）
#[tokio::test]
async fn request_id_is_the_same_in_header_body_and_log() {
    let logs = CapturedLogs::default();
    let sink = logs.clone();
    let subscriber = tracing_subscriber::fmt()
        .with_writer(move || sink.clone())
        .with_ansi(false)
        .with_max_level(tracing::Level::INFO)
        .finish();
    let _guard = tracing::subscriber::set_default(subscriber);
    // 为什么要第二个 Dispatch，见 credentials_masked_in_logs_last_error_and_502
    let _second_dispatch = tracing::Dispatch::new(tracing::subscriber::NoSubscriber::default());

    // 受限路径上游恒回 404：三次尝试之后透传，过程中有重试的日志
    let upstream = Router::new().route(
        "/v1/messages/count_tokens",
        any(|| async { (StatusCode::NOT_FOUND, "nope") }),
    );
    let (upstream_url, _h1) = bind_random_router(upstream).await;
    let mut cfg = proxy_config_with_bounded_paths(&upstream_url, &["/v1/messages/count_tokens"]);
    cfg.max_body_mb = Some(1);
    let (proxy_url, _h2) = bind_random_router(aproxy::proxy::router(AppState::new(cfg))).await;
    let client = local_client();

    // (1) 放弃之后透传的响应：标识在头里
    let resp = client
        .post(format!("{proxy_url}/v1/messages/count_tokens"))
        .body("{}")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 404);
    let passthrough_id = resp.headers()["x-aproxy-request-id"]
        .to_str()
        .unwrap()
        .to_string();

    // (2) 自产的错误响应：标识在头里也在体里（expect_aproxy_error 核对两者相同）
    let resp = client
        .post(format!("{proxy_url}/v1/x"))
        .body(vec![b'a'; 2 * 1024 * 1024])
        .send()
        .await
        .unwrap();
    let aproxy = expect_aproxy_error(resp, 413, "request_too_large").await;
    let rejected_id = aproxy["request_id"].as_str().unwrap().to_string();
    assert_ne!(passthrough_id, rejected_id, "不同请求的标识不同");

    let text = logs.text();
    let lines_of = |id: &str| -> Vec<String> {
        let needle = format!("request_id={id}");
        text.lines()
            .filter(|line| line.contains(&needle))
            .map(str::to_string)
            .collect()
    };
    // 第一个请求：两次「本次尝试失败」带尝试失败码，一次「达到尝试上限」带终态码
    let first = lines_of(&passthrough_id);
    assert_eq!(
        first
            .iter()
            .filter(|line| line.contains(" code=upstream_status "))
            .count(),
        2,
        "日志:\n{text}"
    );
    assert!(
        first
            .iter()
            .any(|line| line.contains(" code=retry_exhausted ")),
        "日志:\n{text}"
    );
    // 第二个请求：超限的那一行带着它自己的标识
    let second = lines_of(&rejected_id);
    assert!(
        second
            .iter()
            .any(|line| line.contains(" code=request_too_large ")),
        "日志:\n{text}"
    );
    assert!(
        !second.iter().any(|line| line.contains("retry_exhausted")),
        "两个请求的日志不串"
    );
}

// ---------------------------------------------------------------------------
// config.toml 的严格解析与写回（命令行一侧）
// ---------------------------------------------------------------------------

/// 任何不认识的键都让启动失败，报错指出文件、键路径与行号——顶层的键、重试规则里的键、
/// `[[format]]` 条目里的键都一样；0.1.x 的旧键名也只是「不认识」。失败发生在拉起任何进程
/// 之前。
#[test]
fn unknown_config_keys_fail_start_naming_file_and_key() {
    let home = TestHome::new();
    let cases = [
        ("forward_only = true\n", "forward_only", 2),
        ("[timeouts]\nread_secs = 1\n", "timeouts.read_secs", 3),
        (
            "[[retry.rules]]\nmax_attempts = 3\nheader = \"x\"\n",
            "retry.rules[0].header",
            4,
        ),
        (
            "[[format]]\ncommand = \"f\"\nstages = [\"request\"]\nmode = \"spawn\"\n",
            "format[0].mode",
            5,
        ),
    ];
    for (index, (extra, key, line)) in cases.iter().enumerate() {
        let cfg_file = home.path().join(format!("unknown-{index}.toml"));
        std::fs::write(
            &cfg_file,
            format!("base_url = \"https://api.example.com\"\n{extra}"),
        )
        .unwrap();
        let out = home
            .cmd()
            .arg("start")
            .arg("--config")
            .arg(&cfg_file)
            .output()
            .report_exit()
            .unwrap();
        assert!(!out.status.success(), "{key}: 应启动失败");
        let stderr = String::from_utf8_lossy(&out.stderr);
        let expected = format!("{}:{line}:", cfg_file.display());
        assert!(
            stderr.contains(&expected)
                && stderr.contains(&format!("{key}: unknown key"))
                && stderr.contains("[config_unknown_key]"),
            "{key}: 报错应指出文件、行与键，实际:\n{stderr}"
        );
    }
    let status = home.cmd().arg("status").output().report_exit().unwrap();
    assert!(
        !String::from_utf8_lossy(&status.stdout).contains("127.0.0.1:"),
        "不应有实例被拉起"
    );
}

/// `aproxy config set` 只改目标键：注释、空行与键的顺序原样保留；`unset` 删得掉不认识的键；
/// 会让配置无效的改动不写入、退出码 3。
#[test]
fn config_command_edits_in_place_and_unsets_unknown_keys() {
    let home = TestHome::new();
    let cfg_file = home.path().join("edit.toml");
    let original = "# 我的上游\nbase_url = \"https://old.example.com\"  # 行尾注释\nlegacy_key = 1\n\n# 超时\n[timeouts]\nconnect_secs = 5\n";
    std::fs::write(&cfg_file, original).unwrap();
    let run = |args: &[&str]| {
        home.cmd()
            .arg("config")
            .arg("--config")
            .arg(&cfg_file)
            .args(args)
            .output()
            .report_exit()
            .unwrap()
    };

    // 文件里有一个不认识的键：展示照常，附上诊断与删除它的命令，退出码 3
    for args in [&["show"][..], &["show", "--effective"]] {
        let show = run(args);
        assert_eq!(show.status.code(), Some(3), "{args:?}");
        let stderr = String::from_utf8_lossy(&show.stderr);
        assert!(
            stderr.contains("legacy_key: unknown key")
                && stderr.contains("aproxy config unset 'legacy_key'"),
            "{stderr}"
        );
        assert!(String::from_utf8_lossy(&show.stdout).contains("old.example.com"));
    }
    // 只看文件里写了的值：不认识的键也在，一个默认值都没有
    let stdout = String::from_utf8_lossy(&run(&["show"]).stdout).to_string();
    assert!(
        stdout.contains("legacy_key = 1") && !stdout.contains("listen_addr"),
        "{stdout}"
    );

    // 原有的错误不挡住无关的改动
    for args in [
        &["set", "base_url", "https://new.example.com"][..],
        &["set", "keepalive.interval_secs", "20"],
    ] {
        let out = run(args);
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    assert_eq!(
        std::fs::read_to_string(&cfg_file).unwrap(),
        "# 我的上游\nbase_url = \"https://new.example.com\"  # 行尾注释\nlegacy_key = 1\n\n# 超时\n[timeouts]\nconnect_secs = 5\n\n[keepalive]\ninterval_secs = 20\n"
    );

    // 删掉不认识的键之后配置有效
    assert!(run(&["unset", "legacy_key"]).status.success());
    let show = run(&["show", "--effective"]);
    assert!(
        show.status.success(),
        "{}",
        String::from_utf8_lossy(&show.stderr)
    );
    let stdout = String::from_utf8_lossy(&show.stdout);
    assert!(
        stdout.contains("timeouts.connect_secs      = 5  (config.toml)")
            && stdout.contains("timeouts.read_idle_secs    = 300  (built-in default)"),
        "每个值后面注明来源:\n{stdout}"
    );

    // 会让配置无效的改动不写入
    let before = std::fs::read_to_string(&cfg_file).unwrap();
    let bad = run(&["set", "base_url", "ftp://nope.example.com"]);
    assert_eq!(bad.status.code(), Some(3));
    assert!(
        String::from_utf8_lossy(&bad.stderr).contains("[config_invalid_value]"),
        "{}",
        String::from_utf8_lossy(&bad.stderr)
    );
    assert_eq!(std::fs::read_to_string(&cfg_file).unwrap(), before);
    // 删一个不存在的键也成功
    assert!(run(&["unset", "never.was.here"]).status.success());
    assert_eq!(std::fs::read_to_string(&cfg_file).unwrap(), before);
    // 不认识的键设不上（退出码 3），写法不对的键路径与值是用法错误（退出码 2）
    assert_eq!(run(&["set", "legacy_key", "1"]).status.code(), Some(3));
    assert_eq!(run(&["set", "bad..path", "1"]).status.code(), Some(2));
    assert_eq!(
        run(&["set", "max_request_mb", "many"]).status.code(),
        Some(2)
    );
    assert_eq!(run(&["set", "format[0].name", "x"]).status.code(), Some(2));
    assert_eq!(run(&["get", "legacy_key"]).status.code(), Some(3));
    assert_eq!(std::fs::read_to_string(&cfg_file).unwrap(), before);
    // 旧的专用旗标一个不留
    for args in [
        &["--show"][..],
        &["--baseurl", "https://x.example.com"],
        &["--unset", "base_url"],
        &["--clear-default"],
        &[],
    ] {
        assert_eq!(run(args).status.code(), Some(2), "{args:?}");
    }
    assert_eq!(std::fs::read_to_string(&cfg_file).unwrap(), before);
}

/// 多个进程同时各改各的键：一个更新都不丢（写锁串行化了「读、改、写」）。
#[test]
fn concurrent_config_writers_do_not_lose_updates() {
    let home = TestHome::new();
    let cfg_file = home.path().join("race.toml");
    std::fs::write(
        &cfg_file,
        "# 保留\nbase_url = \"https://api.example.com\"\n",
    )
    .unwrap();
    const WRITERS: usize = 6;
    let children: Vec<_> = (0..WRITERS)
        .map(|i| {
            home.cmd()
                .arg("config")
                .arg("--config")
                .arg(&cfg_file)
                .args([
                    "set",
                    &format!("extra_headers.x-writer-{i}"),
                    &format!("v{i}"),
                ])
                .stdout(Stdio::null())
                .stderr(Stdio::piped())
                .spawn()
                .unwrap()
        })
        .collect();
    for child in children {
        let out = child.wait_with_output().report_exit().unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    let saved = std::fs::read_to_string(&cfg_file).unwrap();
    assert!(saved.starts_with("# 保留\n"), "{saved}");
    for i in 0..WRITERS {
        assert!(
            saved.contains(&format!("x-writer-{i} = \"v{i}\"")),
            "第 {i} 个写者的更新丢了:\n{saved}"
        );
    }
}

// ---------------------------------------------------------------------------
// 重试的时序与两个超时
// ---------------------------------------------------------------------------

/// 第 `slow_calls` 次及之前的调用先交出响应头与第一块、再停 `stall` 才交第二块；之后的调用
/// 立即完整返回。返回上游地址与调用计数。
async fn stalling_body_upstream(
    slow_calls: usize,
    stall: Duration,
) -> (String, Arc<AtomicUsize>, tokio::task::JoinHandle<()>) {
    let calls = Arc::new(AtomicUsize::new(0));
    let c = calls.clone();
    let router = Router::new().fallback(any(move || {
        let c = c.clone();
        async move {
            let slow = c.fetch_add(1, Ordering::SeqCst) < slow_calls;
            let stream = futures_util::stream::unfold(0u8, move |step| async move {
                match step {
                    0 => Some((
                        Ok::<Bytes, std::io::Error>(Bytes::from_static(b"{\"a\":")),
                        1,
                    )),
                    1 => {
                        if slow {
                            tokio::time::sleep(stall).await;
                        }
                        Some((Ok(Bytes::from_static(b"1}")), 2))
                    }
                    _ => None,
                }
            });
            axum::response::Response::builder()
                .status(StatusCode::OK)
                .header("content-type", "application/json")
                .body(axum::body::Body::from_stream(stream))
                .unwrap()
        }
    }));
    let (url, handle) = bind_random_router(router).await;
    (url, calls, handle)
}

/// 等响应头超过 `timeouts.first_byte_secs`：这次尝试以 `upstream_first_byte_timeout` 失败并
/// 重试；读空闲时限很长，说明两个时限各管各的。
#[tokio::test]
async fn first_byte_timeout_has_its_own_limit_and_code() {
    let calls = Arc::new(AtomicUsize::new(0));
    let c = calls.clone();
    let upstream = Router::new().fallback(any(move || {
        let c = c.clone();
        async move {
            if c.fetch_add(1, Ordering::SeqCst) == 0 {
                // 第一次：迟迟不给响应头
                tokio::time::sleep(Duration::from_secs(20)).await;
            }
            axum::Json(serde_json::json!({"ok": true}))
        }
    }));
    let (upstream_url, _h1) = bind_random_router(upstream).await;
    let mut cfg = proxy_config_for(&upstream_url);
    cfg.first_byte_timeout_secs = 1;
    cfg.read_timeout_secs = 300;
    let state = AppState::new(cfg);
    let probe = state.clone();
    let (proxy_url, _h2) = bind_random_router(aproxy::proxy::router(state)).await;

    let started = std::time::Instant::now();
    let resp = tokio::time::timeout(
        Duration::from_secs(10),
        local_client()
            .post(format!("{proxy_url}/v1/x"))
            .body("{}")
            .send(),
    )
    .await
    .expect("首字节超时之后应立即重试并成功")
    .unwrap();
    assert_eq!(resp.status(), 200);
    assert_eq!(resp.text().await.unwrap(), r#"{"ok":true}"#);
    let elapsed = started.elapsed();
    assert!(
        elapsed >= Duration::from_millis(900) && elapsed < Duration::from_secs(6),
        "应在约 1 秒的首字节时限之后重试，实际 {elapsed:?}"
    );
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    let last_error = recorded_error(&probe).unwrap().0;
    assert!(
        last_error.starts_with("upstream_first_byte_timeout: "),
        "{last_error}"
    );
}

/// 响应头按时到了、响应体中途停住超过 `timeouts.read_idle_secs`：这次尝试以
/// `upstream_read_idle_timeout` 失败并重试；首字节时限很长，没有它的事。
#[tokio::test]
async fn read_idle_timeout_has_its_own_limit_and_code() {
    let (upstream_url, calls, _h1) = stalling_body_upstream(1, Duration::from_secs(20)).await;
    let mut cfg = proxy_config_for(&upstream_url);
    cfg.first_byte_timeout_secs = 300;
    cfg.read_timeout_secs = 1;
    let state = AppState::new(cfg);
    let probe = state.clone();
    let (proxy_url, _h2) = bind_random_router(aproxy::proxy::router(state)).await;

    let started = std::time::Instant::now();
    let resp = tokio::time::timeout(
        Duration::from_secs(10),
        local_client()
            .post(format!("{proxy_url}/v1/x"))
            .body("{}")
            .send(),
    )
    .await
    .expect("读空闲超时之后应立即重试并成功")
    .unwrap();
    assert_eq!(resp.status(), 200);
    assert_eq!(
        resp.text().await.unwrap(),
        r#"{"a":1}"#,
        "客户端只看到完整的那一次"
    );
    let elapsed = started.elapsed();
    assert!(
        elapsed >= Duration::from_millis(900) && elapsed < Duration::from_secs(6),
        "应在约 1 秒的读空闲时限之后重试，实际 {elapsed:?}"
    );
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    let last_error = recorded_error(&probe).unwrap().0;
    assert!(
        last_error.starts_with("upstream_read_idle_timeout: "),
        "{last_error}"
    );
}

/// 读空闲时限限制的是两次读到数据之间的间隔，不是整个响应的时长：每块之间停 0.6 秒、总共
/// 远超 1 秒的响应不算超时。
#[tokio::test]
async fn read_idle_timeout_restarts_on_every_chunk() {
    let calls = Arc::new(AtomicUsize::new(0));
    let c = calls.clone();
    let upstream = Router::new().fallback(any(move || {
        let c = c.clone();
        async move {
            c.fetch_add(1, Ordering::SeqCst);
            let stream = futures_util::stream::unfold(0u8, |step| async move {
                if step == 4 {
                    return None;
                }
                if step > 0 {
                    tokio::time::sleep(Duration::from_millis(600)).await;
                }
                Some((
                    Ok::<Bytes, std::io::Error>(Bytes::from_static(b"x")),
                    step + 1,
                ))
            });
            axum::response::Response::builder()
                .status(StatusCode::OK)
                .header("content-type", "text/plain")
                .body(axum::body::Body::from_stream(stream))
                .unwrap()
        }
    }));
    let (upstream_url, _h1) = bind_random_router(upstream).await;
    let mut cfg = proxy_config_for(&upstream_url);
    cfg.read_timeout_secs = 1;
    cfg.first_byte_timeout_secs = 1;
    let (proxy_url, _h2) = bind_random_router(aproxy::proxy::router(AppState::new(cfg))).await;

    let resp = tokio::time::timeout(
        Duration::from_secs(10),
        local_client()
            .post(format!("{proxy_url}/v1/x"))
            .body("{}")
            .send(),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(resp.text().await.unwrap(), "xxxx");
    assert_eq!(
        calls.load(Ordering::SeqCst),
        1,
        "慢但一直有数据的响应不重试"
    );
}

/// 重试的时序不听上游的：上游回 503 并带 `retry-after: 600`，第 2 次尝试照样立即发出。
#[tokio::test]
async fn retry_after_from_upstream_is_ignored() {
    let calls = Arc::new(AtomicUsize::new(0));
    let c = calls.clone();
    let upstream = Router::new().fallback(any(move || {
        let c = c.clone();
        async move {
            if c.fetch_add(1, Ordering::SeqCst) == 0 {
                axum::response::Response::builder()
                    .status(StatusCode::SERVICE_UNAVAILABLE)
                    .header("retry-after", "600")
                    .body(axum::body::Body::from("busy"))
                    .unwrap()
            } else {
                axum::response::Response::builder()
                    .status(StatusCode::OK)
                    .body(axum::body::Body::from("done"))
                    .unwrap()
            }
        }
    }));
    let (upstream_url, _h1) = bind_random_router(upstream).await;
    let (proxy_url, _h2) = bind_random_router(aproxy::proxy::router(AppState::new(
        proxy_config_for(&upstream_url),
    )))
    .await;

    let started = std::time::Instant::now();
    let resp = tokio::time::timeout(
        Duration::from_secs(10),
        local_client()
            .post(format!("{proxy_url}/v1/x"))
            .body("{}")
            .send(),
    )
    .await
    .expect("不读 Retry-After：第 2 次尝试应立即发出")
    .unwrap();
    assert_eq!(resp.status(), 200);
    assert_eq!(resp.text().await.unwrap(), "done");
    assert_eq!(calls.load(Ordering::SeqCst), 2);
    assert!(
        started.elapsed() < Duration::from_secs(3),
        "{:?}",
        started.elapsed()
    );
}

/// 响应上限：超过 `max_response_mb` 的响应是终态；0 表示不设限，同样的响应照常交付。
#[tokio::test]
async fn max_response_mb_zero_means_no_limit() {
    const SIZE: usize = 2 * 1024 * 1024 + 7;
    let upstream = Router::new().fallback(any(|| async { vec![b'z'; SIZE] }));
    let (upstream_url, _h1) = bind_random_router(upstream).await;

    let mut limited = proxy_config_for(&upstream_url);
    limited.spool_limit_mb = 1;
    let (proxy_url, _h2) = bind_random_router(aproxy::proxy::router(AppState::new(limited))).await;
    let resp = local_client()
        .post(format!("{proxy_url}/v1/x"))
        .body("{}")
        .send()
        .await
        .unwrap();
    expect_aproxy_error(resp, 502, "response_too_large").await;

    let mut unlimited = proxy_config_for(&upstream_url);
    unlimited.spool_limit_mb = 0;
    let (proxy_url, _h3) =
        bind_random_router(aproxy::proxy::router(AppState::new(unlimited))).await;
    let resp = local_client()
        .post(format!("{proxy_url}/v1/x"))
        .body("{}")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), 200);
    assert_eq!(resp.bytes().await.unwrap().len(), SIZE);
}

// ---------------------------------------------------------------------------
// settings.json 的严格解析与 settings 命令
// ---------------------------------------------------------------------------

/// settings.json 无效（这里是 0.1.x 留下的平铺字段）：
/// - 要用它的命令（start、alias、config……）以退出码 3 结束，指出文件与键，给出修法；
/// - status、stop 照常按端口工作，把错误作为告警打印；
/// - `settings` 命令照常可用，能逐项修好；修好之后一切恢复。
#[test]
fn invalid_settings_block_start_but_not_stop_status_or_repair() {
    let home = TestHome::new();
    let settings_path = home.path().join("settings.json");
    let port = free_port();
    home.stop_on_drop(port);
    let cfg_file = home.path().join("inst.toml");
    std::fs::write(
        &cfg_file,
        format!("base_url = \"https://api.example.com\"\nlisten_addr = \"127.0.0.1:{port}\"\n"),
    )
    .unwrap();
    let run = |args: &[&str]| home.cmd().args(args).output().report_exit().unwrap();
    let cfg_arg = cfg_file.to_str().unwrap();

    // 先在有效的 settings 下起一个实例
    let out = run(&["start", "--config", cfg_arg]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );

    // 改成 0.1.x 的形状
    std::fs::write(&settings_path, r#"{"watchdog": false, "max_body_mb": 64}"#).unwrap();

    for args in [
        vec!["start", "--config", cfg_arg],
        vec!["alias", "list"],
        vec!["config", "--config", cfg_arg, "show"],
        vec!["restart", "all"],
    ] {
        let out = run(&args);
        assert_eq!(out.status.code(), Some(3), "{args:?}");
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert!(
            stderr.contains(&settings_path.display().to_string())
                && stderr.contains("watchdog: watchdog must be an object [config_type]")
                && stderr.contains("max_body_mb: unknown key max_body_mb [config_unknown_key]")
                && stderr.contains("aproxy settings unset 'max_body_mb'"),
            "{args:?}: 应指出文件、键与修法，实际:\n{stderr}"
        );
    }

    // status 与 stop 照常按端口工作
    let out = run(&["status"]);
    assert!(out.status.success());
    assert!(
        String::from_utf8_lossy(&out.stdout).contains(&port.to_string()),
        "status 应列出实例: {}",
        String::from_utf8_lossy(&out.stdout)
    );
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("[WARN] settings.json has errors"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );

    // settings 命令照常可用：查看（退出码 3，照样显示）、逐项修
    let out = run(&["settings", "show"]);
    assert_eq!(out.status.code(), Some(3));
    assert!(String::from_utf8_lossy(&out.stdout).contains("\"max_body_mb\": 64"));
    let out = run(&["settings", "unset", "max_body_mb"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    // 还剩一个错误：别的命令仍被挡住
    assert_eq!(run(&["alias", "list"]).status.code(), Some(3));
    let out = run(&["settings", "set", "watchdog", r#"{"enabled": false}"#]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let out = run(&["settings", "show"]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(run(&["alias", "list"]).status.success());

    // 再改坏一次，stop 仍能按端口停掉实例
    std::fs::write(&settings_path, r#"{"schema": 2}"#).unwrap();
    let out = run(&["stop", &port.to_string()]);
    assert!(
        out.status.success(),
        "stop 应照常工作: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    // schema 更高：settings 命令也拒绝写它，并说明出路
    let out = run(&["settings", "set", "language", "en"]);
    assert_eq!(out.status.code(), Some(3));
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert!(
        stderr.contains("[settings_schema_too_new]") && stderr.contains("install --force"),
        "{stderr}"
    );
    assert_eq!(
        std::fs::read_to_string(&settings_path).unwrap(),
        r#"{"schema": 2}"#
    );
}

/// `settings` 命令：没有文件时 get 给内置默认；set 只能设认识的键；密钥从 stdin 读、读出来
/// 是占位，占位写回不改原值；凭据要先有归属；`ui` 里放什么都行。
#[test]
fn settings_command_reads_writes_and_never_shows_secrets() {
    let home = TestHome::unborn();
    let settings_path = home.path().join("settings.json");
    let run = |args: &[&str]| {
        home.cmd()
            .arg("settings")
            .args(args)
            .output()
            .report_exit()
            .unwrap()
    };
    let ok = |args: &[&str]| {
        let out = run(args);
        assert!(
            out.status.success(),
            "{args:?}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).trim().to_string()
    };

    // 没有 settings.json：内置默认
    assert_eq!(ok(&["get", "watchdog.heartbeat_secs"]), "30");
    assert_eq!(ok(&["get", "language"]), "\"system\"");
    assert_eq!(ok(&["get", "defaults.api_key"]), "null");
    assert!(!settings_path.exists(), "读不产生文件");

    // 只能设认识的键；类型要对
    let out = run(&["set", "watchdog.interval", "3"]);
    assert_eq!(out.status.code(), Some(3));
    assert!(String::from_utf8_lossy(&out.stderr).contains("[config_unknown_key]"));
    assert_eq!(
        run(&["set", "logs.rotate_mb", "\"big\""]).status.code(),
        Some(3)
    );
    assert_eq!(
        run(&["set", "logs.rotate_mb", "not json"]).status.code(),
        Some(2)
    );
    assert!(!settings_path.exists(), "被拒绝的改动不产生文件");

    // 先设 key 被拒，报错说先设 base_url；按这个顺序再设就成功
    let out = run(&[
        "set",
        "defaults.api_key",
        "sk-SETTINGSSECRET-0123456789abcdef",
    ]);
    assert_eq!(out.status.code(), Some(3));
    assert!(
        String::from_utf8_lossy(&out.stderr).contains("set defaults.base_url first"),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    ok(&["set", "defaults.base_url", "https://api.example.com"]);
    // 密钥从 stdin 读一行
    let mut child = home
        .cmd()
        .args(["settings", "set", "defaults.api_key", "-"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    {
        use std::io::Write as _;
        child
            .stdin
            .take()
            .unwrap()
            .write_all(b"sk-SETTINGSSECRET-0123456789abcdef\n")
            .unwrap();
    }
    let out = child.wait_with_output().report_exit().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    ok(&["set", "defaults.extra_headers.x-api-key", "HEADERSECRET"]);
    ok(&["set", "defaults.extra_headers.x-team", "core"]);
    ok(&[
        "set",
        "ui",
        r#"{"theme": 7, "anything": [null, {"goes": true}]}"#,
    ]);

    // 文件里是明文（只有本用户能读），schema 排在最前
    let saved = std::fs::read_to_string(&settings_path).unwrap();
    assert!(saved.starts_with("{\n  \"schema\": 1,"), "{saved}");
    assert!(saved.contains("sk-SETTINGSSECRET-0123456789abcdef"));

    // 读出口不给明文：占位对象
    let shown = ok(&["show"]);
    assert!(
        !shown.contains("SETTINGSSECRET") && !shown.contains("HEADERSECRET"),
        "show 泄露了密钥:\n{shown}"
    );
    assert!(shown.contains("\"hint\": \"sk-S…cdef\""), "{shown}");
    assert!(shown.contains("\"x-team\": \"core\""), "{shown}");
    let got = ok(&["get", "defaults.api_key"]);
    assert!(
        got.contains("\"secret\": true") && !got.contains("SETTINGSSECRET"),
        "{got}"
    );
    let got = ok(&["get", "defaults.extra_headers"]);
    assert!(!got.contains("HEADERSECRET"), "{got}");

    // 占位写回不改原值
    let out = run(&[
        "set",
        "defaults.api_key",
        r#"{"secret":true,"hint":"sk-S…cdef"}"#,
    ]);
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert_eq!(std::fs::read_to_string(&settings_path).unwrap(), saved);

    // 删掉 base_url 会让 key 没有归属：被拒；先删 key 与密钥头再删就行
    assert_eq!(run(&["unset", "defaults.base_url"]).status.code(), Some(3));
    ok(&["unset", "defaults.api_key"]);
    ok(&["unset", "defaults.extra_headers.x-api-key"]);
    ok(&["unset", "defaults.base_url"]);
    // 删不存在的键也成功
    ok(&["unset", "never.was.here"]);

    // Windows 上 settings.json 的权限：只有当前用户、SYSTEM、Administrators
    #[cfg(windows)]
    {
        let sddl = aproxy::fsx::dacl_sddl(&settings_path).unwrap();
        assert!(sddl.starts_with("D:P"), "{sddl}");
        assert_eq!(sddl.matches("(A;;FA;;;").count(), 3, "{sddl}");
        assert!(sddl.contains(";;;SY)") && sddl.contains(";;;BA)"), "{sddl}");
    }
}

/// 全局默认经 settings.json 的 `defaults` 进入实例的配置；凭据只跟它的目标走。
#[test]
fn settings_defaults_reach_config_and_credentials_follow_their_target() {
    let home = TestHome::new();
    home.settings(
        r#"{"watchdog": {"enabled": false},
            "defaults": {"base_url": "https://API.example.com/", "api_key": "sk-DEFAULTKEY",
                         "max_request_mb": 7,
                         "extra_headers": {"x-team": "core", "x-api-key": "HDRKEY"}}}"#,
    );
    let show = |name: &str, text: &str| {
        let cfg_file = home.path().join(name);
        std::fs::write(&cfg_file, text).unwrap();
        let out = home
            .cmd()
            .arg("config")
            .arg("--config")
            .arg(&cfg_file)
            .args(["show", "--effective"])
            .output()
            .report_exit()
            .unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        String::from_utf8_lossy(&out.stdout).to_string()
    };

    // 没写 base_url：整套默认都继承
    let stdout = show("same.toml", "");
    assert!(
        stdout.contains("\"https://api.example.com\"  (settings.json global default)"),
        "{stdout}"
    );
    assert!(
        stdout.contains("max_request_mb             = 7  (settings.json global default)"),
        "{stdout}"
    );
    assert!(
        stdout.contains("api_key                    = <secret"),
        "{stdout}"
    );
    assert!(
        stdout.contains("x-api-key") && stdout.contains("x-team"),
        "{stdout}"
    );
    assert!(!stdout.contains("were not inherited"), "{stdout}");

    // 指向别家上游：默认的 key 与密钥头不继承，列出来；不是密钥的头照常继承
    let stdout = show("other.toml", "base_url = \"https://relay.b.example\"\n");
    assert!(
        stdout.contains("api_key                    = (not set)"),
        "{stdout}"
    );
    assert!(!stdout.contains("x-api-key = "), "{stdout}");
    assert!(stdout.contains("x-team"), "{stdout}");
    assert!(
        stdout.contains("were not inherited")
            && stdout.contains("api_key")
            && stdout.contains("https://api.example.com")
            && stdout.contains("https://relay.b.example"),
        "应列出扣下的凭据与两个目标:\n{stdout}"
    );
    assert!(
        !stdout.contains("DEFAULTKEY") && !stdout.contains("HDRKEY"),
        "{stdout}"
    );
}
