//! 外部转换器（request_transform / response_transform）的集成测试。
//!
//! 复用 examples/format-echo.rs 作为跨平台假 format（不依赖系统 python）；
//! mock 上游为 axum Router。核心断言面：spawn/persistent 两模式 × 请求/响应
//! 两方向、url 改写、多 key 轮换（persistent 连续 / spawn 重置）、失败语义
//! （请求侧失败不重试：format 拒绝回 422、format 本身故障回 502 / 响应透传原样）、超时、b64 保真、大 body 磁盘路径、
//! forward 与格式程序同配、保活通道透传、进程池加固（format 多写 stdout 时
//! 不串包 / 复用到死 worker 时换新重试）。

mod common;
use common::ReportExit as _;
#[path = "common/manual_clock.rs"]
mod manual_clock;
use common::{TestHome, format_echo_path};

use std::sync::{Arc, Mutex, atomic::AtomicUsize, atomic::Ordering};

use aproxy::config::{
    Config,
    file::{FormatEntry, Process, Stage},
};
use aproxy::proxy::{AppState, router};
use axum::{
    Router,
    body::Body,
    extract::{Request, State},
    http::StatusCode,
    response::IntoResponse,
};
use reqwest::Client;

// ---------------------------------------------------------------------------
// helper（与 proxy_integration.rs 同款，测试 crate 之间不共享私有项）
// ---------------------------------------------------------------------------

static ENV_GUARD: std::sync::Once = std::sync::Once::new();
fn isolate_env_proxy() {
    ENV_GUARD.call_once(|| {
        // SAFETY: 测试进程内仅此一处写环境变量；首次 upstream 客户端构建早于
        // 测试主体。多线程并发读写 env 理论上 UB，但此处一次性写入且早于
        // 测试主体，实践中安全。
        unsafe {
            std::env::set_var("NO_PROXY", "127.0.0.1,localhost");
            std::env::set_var("no_proxy", "127.0.0.1,localhost");
        }
    });
}

fn local_client() -> Client {
    Client::builder().no_proxy().build().unwrap()
}

async fn bind_router(app: Router) -> (String, tokio::task::JoinHandle<()>) {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let handle = tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    (format!("http://{addr}"), handle)
}

fn proxy_config_for(upstream: &str) -> Config {
    Config {
        base_url: upstream.to_string(),
        listen_addr: "127.0.0.1:0".to_string(),
        ..Default::default()
    }
    .normalized()
}

/// 从真实的配置默认值出发；测试分别声明要覆盖的阶段，所有阶段共享一个条目时才共享 state。
fn transform_config(cmd_sub: &str, mode: Process, stages: &[Stage]) -> FormatEntry {
    let (cfg, diags) = aproxy::config::file::parse(
        "[[format]]\nname='echo'\ncommand='f'\nstages=['request']\nrequired=true\ntimeout_secs=10",
        std::path::Path::new("unit.toml"),
    );
    assert!(diags.is_empty());
    let mut e = cfg.format.unwrap().pop().unwrap();
    e.command = format_echo_path().display().to_string();
    e.args = vec![cmd_sub.into()];
    e.process = mode;
    e.stages = stages.to_vec();
    e
}

type Captured = Arc<Mutex<Vec<u8>>>;

/// 记录型上游：完整捕获每次请求的 method/path/headers/body（末次快照 +
/// 调用序列）——url 改写、method 改写、头表替换等改写面的可观测断言面。
#[derive(Clone, Default)]
struct CapturedRequest {
    method: String,
    path: String,
    authorization: Option<String>,
    body: Vec<u8>,
}

type RequestLog = Arc<Mutex<Vec<CapturedRequest>>>;

/// 全量记录上游：method/path/headers/body 逐请求入列并原样回显 body
async fn recording_upstream() -> (String, RequestLog, tokio::task::JoinHandle<()>) {
    let log: RequestLog = Arc::new(Mutex::new(Vec::new()));
    let state_log = log.clone();
    let app = Router::new().fallback(move |req: Request| async move {
        let method = req.method().to_string();
        let path = req
            .uri()
            .path_and_query()
            .map(|pq| pq.as_str().to_string())
            .unwrap_or_default();
        let authorization = req
            .headers()
            .get("authorization")
            .and_then(|v| v.to_str().ok().map(String::from));
        let bytes = axum::body::to_bytes(req.into_body(), usize::MAX)
            .await
            .unwrap();
        state_log.lock().unwrap().push(CapturedRequest {
            method,
            path,
            authorization,
            body: bytes.to_vec(),
        });
        (StatusCode::OK, Body::from(bytes)).into_response()
    });
    let (url, jh) = bind_router(app).await;
    (url, log, jh)
}

/// 回显上游：记录收到的 body 并原样返回
async fn echo_upstream() -> (String, Captured, tokio::task::JoinHandle<()>) {
    let captured: Captured = Arc::new(Mutex::new(Vec::new()));
    let state_captured = captured.clone();
    let app = Router::new().fallback(move |req: Request| async move {
        let bytes = axum::body::to_bytes(req.into_body(), usize::MAX)
            .await
            .unwrap();
        *state_captured.lock().unwrap() = bytes.to_vec();
        (StatusCode::OK, Body::from(bytes)).into_response()
    });
    let (url, jh) = bind_router(app).await;
    (url, captured, jh)
}

/// 固定响应上游（带调用计数）
async fn fixed_upstream(
    status: StatusCode,
    body: &'static str,
) -> (String, Arc<AtomicUsize>, tokio::task::JoinHandle<()>) {
    let count = Arc::new(AtomicUsize::new(0));
    let state_count = count.clone();
    let app = Router::new().fallback(
        move |State(c): State<Arc<AtomicUsize>>, _req: Request| async move {
            c.fetch_add(1, Ordering::SeqCst);
            (status, body).into_response()
        },
    );
    let (url, jh) = bind_router(app.with_state(state_count)).await;
    (url, count, jh)
}

/// 固定字节上游：返回任意（含非 UTF-8）body（带调用计数）
async fn bytes_upstream(
    status: StatusCode,
    body: Vec<u8>,
) -> (String, Arc<AtomicUsize>, tokio::task::JoinHandle<()>) {
    let count = Arc::new(AtomicUsize::new(0));
    let state_count = count.clone();
    let app = Router::new().fallback(
        move |State(c): State<Arc<AtomicUsize>>, _req: Request| async move {
            c.fetch_add(1, Ordering::SeqCst);
            (status, Body::from(body.clone())).into_response()
        },
    );
    let (url, jh) = bind_router(app.with_state(state_count)).await;
    (url, count, jh)
}

/// 固定响应上游（带调用计数）——String body 版（大 body 用）
async fn fixed_upstream_status_body(
    status: StatusCode,
    body: &str,
) -> (String, Arc<AtomicUsize>, tokio::task::JoinHandle<()>) {
    let count = Arc::new(AtomicUsize::new(0));
    let state_count = count.clone();
    let body = body.to_string();
    let app = Router::new().fallback(
        move |State(c): State<Arc<AtomicUsize>>, _req: Request| async move {
            c.fetch_add(1, Ordering::SeqCst);
            (status, body.clone()).into_response()
        },
    );
    let (url, jh) = bind_router(app.with_state(state_count)).await;
    (url, count, jh)
}

/// 按调用序返回的序列上游（保活通道测试：首调 500、次调 200）
async fn sequenced_upstream(
    first: (StatusCode, &'static str),
    second: (StatusCode, &'static str),
) -> (String, Arc<AtomicUsize>, tokio::task::JoinHandle<()>) {
    let count = Arc::new(AtomicUsize::new(0));
    let state_count = count.clone();
    let app = Router::new().fallback(
        move |State(c): State<Arc<AtomicUsize>>, _req: Request| async move {
            let n = c.fetch_add(1, Ordering::SeqCst);
            if n == 0 {
                (first.0, first.1).into_response()
            } else {
                (second.0, second.1).into_response()
            }
        },
    );
    let (url, jh) = bind_router(app.with_state(state_count)).await;
    (url, count, jh)
}

async fn start_proxy(cfg: Config) -> (String, tokio::task::JoinHandle<()>) {
    let (url, jh) = bind_router(router(AppState::new(cfg))).await;
    (url, jh)
}

// ---------------------------------------------------------------------------
// 请求侧
// ---------------------------------------------------------------------------

#[tokio::test]
async fn request_spawn_echo_preserves_body_and_target() {
    isolate_env_proxy();
    let (upstream, captured, _jh) = echo_upstream().await;
    let mut cfg = proxy_config_for(&upstream);
    cfg.formats
        .push(transform_config("echo", Process::Spawn, &[Stage::Request]));
    let (proxy, _pj) = start_proxy(cfg).await;

    let body = r#"{"model":"claude","messages":[]}"#;
    let resp = local_client()
        .post(format!("{proxy}/v1/messages"))
        .body(body)
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        *captured.lock().unwrap(),
        body.as_bytes(),
        "echo 保真：上游收到原样 body"
    );
}

#[tokio::test]
async fn request_transform_rewrites_url() {
    isolate_env_proxy();
    // 全量记录上游：断言上游**实际收到的路径**是改写后的——只断言「200」
    // 没有鉴别力（fallback 路由任意路径都 200，改写被整个移除测试照样绿）
    let (upstream, log, _jh) = recording_upstream().await;
    let mut cfg = proxy_config_for(&upstream);
    // extra 即新 url：改写到上游的 /rewritten 路径（协议转换核心语义）
    cfg.formats.push(FormatEntry {
        args: vec!["rewrite".into(), format!("{upstream}/rewritten?marker=1")],
        ..transform_config("rewrite", Process::Spawn, &[Stage::Request])
    });
    let (proxy, _pj) = start_proxy(cfg).await;

    let resp = local_client()
        .post(format!("{proxy}/v1/original"))
        .body("hello")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let entries = log.lock().unwrap();
    assert_eq!(entries.len(), 1, "恰好一次上游请求");
    assert_eq!(
        entries[0].path, "/rewritten?marker=1",
        "上游收到的必须是改写后的路径+查询串，而非客户端原始 /v1/original"
    );
    assert_eq!(entries[0].body, b"hello", "body 照常送达");
}

#[tokio::test]
async fn request_transform_scrub_deletes_header_and_rewrites_method() {
    isolate_env_proxy();
    // 头表替换的「删头语义」与 method 改写的可观测验证
    let (upstream, log, _jh) = recording_upstream().await;
    let mut cfg = proxy_config_for(&upstream);
    cfg.formats
        .push(transform_config("scrub", Process::Spawn, &[Stage::Request]));
    let (proxy, _pj) = start_proxy(cfg).await;

    let resp = local_client()
        .post(format!("{proxy}/v1/x"))
        .header("authorization", "Bearer client-secret")
        .body("q")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let entries = log.lock().unwrap();
    assert_eq!(entries.len(), 1);
    assert_eq!(entries[0].method, "PUT", "format 改写的 method 应到达上游");
    assert_eq!(
        entries[0].authorization, None,
        "format 删掉的 authorization 不得到达上游"
    );
}

#[tokio::test]
async fn request_persistent_rotate_rotates_keys_continuously() {
    isolate_env_proxy();
    // 全量记录上游：轮换序列（k1→k2）必须可在**上游实际收到的
    // authorization 头**上观测——旧版此测试第二次请求零断言（假覆盖）
    let (upstream, log, _jh) = recording_upstream().await;
    let mut cfg = proxy_config_for(&upstream);
    cfg.formats.push(FormatEntry {
        args: vec!["rotate".into(), r#"["k1","k2"]"#.into()],
        ..transform_config("rotate", Process::Persistent, &[Stage::Request])
    });
    let (proxy, _pj) = start_proxy(cfg).await;
    let client = local_client();

    // persistent 池内同 worker 复用：轮换计数在进程内存连续 → k1, k2
    let r1 = client
        .post(format!("{proxy}/v1/x"))
        .body("r1")
        .send()
        .await
        .unwrap();
    assert_eq!(r1.status(), StatusCode::OK);
    let r2 = client
        .post(format!("{proxy}/v1/x"))
        .body("r2")
        .send()
        .await
        .unwrap();
    assert_eq!(r2.status(), StatusCode::OK);
    let entries = log.lock().unwrap();
    assert_eq!(entries.len(), 2);
    assert_eq!(
        entries[0].authorization.as_deref(),
        Some("Bearer k1"),
        "第一请求拿首 key"
    );
    assert_eq!(
        entries[1].authorization.as_deref(),
        Some("Bearer k2"),
        "第二请求轮换到次 key（persistent 进程内计数连续的实锤）"
    );
}

/// 核对一个响应是 aproxy 自产的错误响应（状态码、JSON 体、两个头与体一致），返回
/// `error.aproxy` 对象与整个体的文本。
async fn aproxy_error(
    resp: reqwest::Response,
    status: StatusCode,
    code: &str,
) -> (serde_json::Value, String) {
    assert_eq!(resp.status(), status);
    let header = |name: &str| {
        resp.headers()
            .get(name)
            .and_then(|v| v.to_str().ok())
            .unwrap_or_else(|| panic!("缺响应头 {name}"))
            .to_string()
    };
    assert_eq!(header("content-type"), "application/json");
    assert_eq!(header("x-aproxy-error"), code);
    let request_id = header("x-aproxy-request-id");
    let text = resp.text().await.unwrap();
    let json: serde_json::Value = serde_json::from_str(&text).unwrap();
    assert_eq!(json["type"], "error", "{text}");
    assert_eq!(json["error"]["type"], format!("aproxy_{code}"), "{text}");
    let aproxy = json["error"]["aproxy"].clone();
    assert_eq!(aproxy["code"], code, "{text}");
    assert_eq!(aproxy["request_id"], request_id.as_str(), "{text}");
    (aproxy, text)
}

#[tokio::test]
async fn request_transform_rejection_returns_422_without_sending_upstream() {
    isolate_env_proxy();
    let (upstream, count, _jh) = fixed_upstream(StatusCode::OK, "ok").await;
    let mut cfg = proxy_config_for(&upstream);
    cfg.formats
        .push(transform_config("error", Process::Spawn, &[Stage::Request]));
    let (proxy, _pj) = start_proxy(cfg).await;

    let resp = local_client()
        .post(format!("{proxy}/v1/x"))
        .body("q")
        .send()
        .await
        .unwrap();
    // format 用 error 行明确拒绝了这个请求：422 而不是 5xx——5xx 会触发客户端 SDK 自己的重试
    let (aproxy, text) =
        aproxy_error(resp, StatusCode::UNPROCESSABLE_ENTITY, "format_rejected").await;
    // 错误体用配置里的名字指明是哪个程序
    assert_eq!(aproxy["details"]["format"], "echo");
    assert_eq!(aproxy["details"]["stage"], "request");
    assert_eq!(aproxy["attempts"], 0, "首轮在格式程序处失败，未发往上游");
    assert!(
        text.contains("error-rejected"),
        "错误体应含 format 报错原因: {text}"
    );
    assert_eq!(count.load(Ordering::SeqCst), 0, "转换失败不应发上游请求");
}

#[tokio::test]
async fn request_transform_crash_opens_the_breaker() {
    isolate_env_proxy();
    let (upstream, count, _jh) = fixed_upstream(StatusCode::OK, "ok").await;
    let mut cfg = proxy_config_for(&upstream);
    cfg.formats
        .push(transform_config("exit1", Process::Spawn, &[Stage::Request]));
    let (proxy, _pj) = start_proxy(cfg).await;

    let resp = local_client()
        .post(format!("{proxy}/v1/x"))
        .body("q")
        .send()
        .await
        .unwrap();
    // format 进程没回信就退出了：程序本身的故障，502
    let (aproxy, _) =
        aproxy_error(resp, StatusCode::SERVICE_UNAVAILABLE, "format_unavailable").await;
    assert_eq!(aproxy["details"]["kind"], "died");
    assert_eq!(count.load(Ordering::SeqCst), 0);
}

#[tokio::test]
async fn request_transform_timeout_opens_the_breaker() {
    isolate_env_proxy();
    let home = TestHome::new();
    let (upstream, calls, _jh) = fixed_upstream(StatusCode::OK, "ok").await;
    let (mut clock, reply) =
        observed_stage_request(&home, &upstream, "request", "no-stage-reply", 1, false).await;
    clock.advance(2);
    let resp = reply.await.unwrap().unwrap();
    assert_eq!(calls.load(Ordering::Relaxed), 0);
    let (aproxy, _) =
        aproxy_error(resp, StatusCode::SERVICE_UNAVAILABLE, "format_unavailable").await;
    assert_eq!(aproxy["details"]["kind"], "timeout");
}

#[tokio::test]
async fn request_transform_b64_body_preserved() {
    isolate_env_proxy();
    let (upstream, captured, _jh) = echo_upstream().await;
    let mut cfg = proxy_config_for(&upstream);
    cfg.formats
        .push(transform_config("echo", Process::Spawn, &[Stage::Request]));
    let (proxy, _pj) = start_proxy(cfg).await;

    // 非 UTF-8 body（gzip magic 头两字节）：必须经 body_b64 保真往返
    let payload: Vec<u8> = vec![0x1f, 0x8b, 0x00, 0xff, 0xfe];
    let resp = local_client()
        .post(format!("{proxy}/v1/upload"))
        .body(payload.clone())
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        *captured.lock().unwrap(),
        payload,
        "非 UTF-8 body 逐字节保真"
    );
}

#[tokio::test]
async fn request_transform_large_body_disk_path_reaches_upstream() {
    isolate_env_proxy();
    let (upstream, captured, _jh) = echo_upstream().await;
    let mut cfg = proxy_config_for(&upstream);
    cfg.formats
        .push(transform_config("echo", Process::Spawn, &[Stage::Request]));
    // 2 MiB：超内存驻留阈值（1 MiB），走「Disk 读出 → 转换 → 新 Disk 落盘」
    // 链路。spool_dir 注入 tempdir——不注入会按端口写真实 ~/.aproxy/spool/
    // （测试卫生：每次运行约 6MiB 临时文件进生产目录）
    let spool = tempfile::tempdir().unwrap();
    cfg.spool_dir_override = Some(spool.path().to_path_buf());
    let (proxy, _pj) = start_proxy(cfg).await;
    let payload: Vec<u8> = (0..(2 * 1024 * 1024)).map(|i| (i % 251) as u8).collect();

    let resp = local_client()
        .post(format!("{proxy}/v1/large"))
        .body(payload.clone())
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    assert_eq!(
        *captured.lock().unwrap(),
        payload,
        "大 body 经转换后逐字节到达"
    );
    // spool 临时文件的清理由 RequestBody/SpooledBody 的 Drop 语义保证
    // （响应返回与 Drop 间存在时序窗口，不做即时目录空断言）
    drop(spool);
}

// ---------------------------------------------------------------------------
// 响应侧
// ---------------------------------------------------------------------------

#[tokio::test]
async fn transform_stages_share_request_id_and_state() {
    // 请求转换回信的 state 经 aProxy 转交给响应转换（两者是不同进程）；两阶段
    // 收到同一个 request_id 与各自的 stage。保活通道与非保活通道各走一次
    isolate_env_proxy();
    let app = Router::new().fallback(|req: Request| async move {
        let seen = req
            .headers()
            .get("x-stage-seen")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("")
            .to_string();
        (
            StatusCode::OK,
            [
                ("content-type", "text/event-stream".to_string()),
                ("x-upstream-saw", seen),
            ],
            "data: {}\n\n",
        )
            .into_response()
    });
    let (upstream, _jh) = bind_router(app).await;
    let mut cfg = proxy_config_for(&upstream);
    cfg.formats.push(transform_config(
        "stateful",
        Process::Persistent,
        &[Stage::Request, Stage::Response],
    ));
    let (proxy, _pj) = start_proxy(cfg).await;

    let mut ids = Vec::new();
    for accept in ["application/json", "text/event-stream"] {
        let resp = local_client()
            .post(format!("{proxy}/v1/messages"))
            .header("accept", accept)
            .body("{}")
            .send()
            .await
            .unwrap();
        assert_eq!(resp.status(), StatusCode::OK);
        let header = |name: &str| {
            resp.headers()
                .get(name)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("")
                .to_string()
        };
        let upstream_saw = header("x-upstream-saw");
        let id = upstream_saw
            .strip_prefix("request|")
            .and_then(|rest| rest.strip_suffix("|-"))
            .unwrap_or_else(|| panic!("请求阶段应收到 stage=request、尚无 state: {upstream_saw:?}"))
            .to_string();
        // 请求标识：16 位十六进制的实例标识、连字符、实例内的请求序号
        let (instance, seq) = id.split_once('-').expect("请求标识里有连字符");
        assert!(
            instance.len() == 16 && instance.chars().all(|c| c.is_ascii_hexdigit()),
            "{id:?}"
        );
        assert!(seq.parse::<u64>().is_ok(), "{id:?}");
        assert_eq!(
            header("x-stage-seen"),
            format!("response|{id}|from-request-{id}"),
            "响应阶段应收到同一 request_id 与请求阶段留下的 state（accept={accept}）"
        );
        ids.push(id);
    }
    assert_ne!(ids[0], ids[1], "不同请求的 request_id 不同");
}

/// 上游收到了请求才让父测试拨钟；回复由父测试在读完预期心跳后单独放行。
async fn gated_sse_upstream() -> (
    String,
    Arc<AtomicUsize>,
    Arc<tokio::sync::Notify>,
    tokio::task::JoinHandle<()>,
) {
    let release = Arc::new(tokio::sync::Notify::new());
    let calls = Arc::new(AtomicUsize::new(0));
    let seen = calls.clone();
    let gate = release.clone();
    let (up, task) = bind_router(Router::new().fallback(move || {
        let gate = gate.clone();
        seen.fetch_add(1, Ordering::Relaxed);
        async move {
            gate.notified().await;
            (
                [("content-type", "text/event-stream")],
                "data: {\"ok\":true}\n\n",
            )
        }
    }))
    .await;
    (up, calls, release, task)
}

#[tokio::test]
async fn heartbeat_reply_cannot_change_state() {
    // 心跳始终只读本程序的 state 且不带请求体；响应层追加它收到的状态以供核对。
    // 回放的上游事件完整出现在所有心跳之后。
    let home = TestHome::new();
    let (up, calls, release, _up) = gated_sse_upstream().await;
    let config = format!(
        "[keepalive]\ninterval_secs=1\n[[format]]\nname='echo'\ncommand={}\nargs=['heartbeat']\nprocess='persistent'\nstages=['heartbeat','response']\n",
        serde_json::to_string(&format_echo_path()).unwrap()
    );
    let (client, proxy, mut clock) = manual_clock::Clock::start(
        &home,
        up.rsplit(':').next().unwrap().parse().unwrap(),
        &config,
    );
    let mut res = clock
        .first_head(
            client
                .post(format!("{proxy}/v1/messages"))
                .header("accept", "text/event-stream")
                .body(r#"{"stream":true}"#),
            &calls,
            1,
        )
        .await;
    let mut bytes = Vec::new();
    for i in [1, 2] {
        if i == 2 {
            clock.advance(1);
        }
        let end = format!(": hb seq={i} attempt=1 body=false\n\n");
        while !bytes.ends_with(end.as_bytes()) {
            bytes.extend_from_slice(&res.chunk().await.unwrap().unwrap());
        }
    }
    release.notify_one();
    bytes.extend_from_slice(&res.bytes().await.unwrap());
    let body = String::from_utf8(bytes).unwrap();
    assert!(
        body.contains(": hb seq=1 attempt=1 body=false\n\n"),
        "首拍应由心跳转换器生成且不带请求体: {body:?}"
    );
    assert!(
        body.contains(": hb seq=2 attempt=1 body=false\n\n"),
        "之后各拍不再带请求体: {body:?}"
    );
    let replay = body.find("data: {\"ok\":true}").expect("应回放上游事件");
    assert!(
        body.rfind(": hb seq=").unwrap() < replay,
        "心跳只出现在回放之前: {body:?}"
    );
    // 最后一拍是第几拍取决于时序，只断言心跳不能改写 state
    assert!(
        body[replay..].contains("\n\n: state=-"),
        "响应转换不应收到心跳回信里的 state: {body:?}"
    );
}

#[tokio::test]
async fn heartbeat_transform_failure_falls_back_to_fixed_heartbeat() {
    // 心跳转换器每拍都回 error：照常发固定心跳，请求本身不受影响
    let home = TestHome::new();
    let (upstream, calls, release, _up) = gated_sse_upstream().await;
    let cfg = format!(
        "[keepalive]\ninterval_secs=1\n[[format]]\ncommand={}\nargs=['error']\nprocess='persistent'\nstages=['heartbeat']",
        serde_json::to_string(&format_echo_path()).unwrap()
    );
    let (client, proxy, mut clock) = manual_clock::Clock::start(
        &home,
        upstream.rsplit(':').next().unwrap().parse().unwrap(),
        &cfg,
    );
    let mut resp = clock
        .first_head(
            client
                .post(format!("{proxy}/v1/messages"))
                .header("accept", "text/event-stream")
                .body(r#"{"stream":true}"#),
            &calls,
            1,
        )
        .await;
    assert_eq!(resp.status(), StatusCode::OK);
    let mut bytes = Vec::new();
    while !bytes.ends_with(b": keepalive\n\n") {
        bytes.extend_from_slice(&resp.chunk().await.unwrap().unwrap());
    }
    release.notify_one();
    bytes.extend_from_slice(&resp.bytes().await.unwrap());
    let body = String::from_utf8(bytes).unwrap();
    assert!(body.contains(": keepalive\n\n"), "应退回固定心跳: {body:?}");
    assert!(
        body.ends_with("data: {\"ok\":true}\n\n"),
        "上游事件照常回放: {body:?}"
    );
}

#[tokio::test]
async fn response_transform_rewrites_body() {
    isolate_env_proxy();
    let (upstream, _count, _jh) = fixed_upstream(StatusCode::OK, "plain-payload").await;
    let mut cfg = proxy_config_for(&upstream);
    cfg.formats.push(transform_config(
        "upper",
        Process::Spawn,
        &[Stage::Response],
    ));
    let (proxy, _pj) = start_proxy(cfg).await;

    let resp = local_client()
        .get(format!("{proxy}/v1/x"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let text = resp.text().await.unwrap();
    assert_eq!(text, "PLAIN-PAYLOAD", "响应 body 应被 upper 转换");
}

#[tokio::test]
async fn response_transform_large_body_disk_path_byte_fidelity() {
    isolate_env_proxy();
    // 2 MiB 上游响应：Disk spool → 分块编码为磁盘帧 → 转换 → 新 Disk 落盘 → 分块回放。
    // spool_dir 注入 tempdir（走真实 Disk 路径且不污染生产目录）
    let payload: Vec<u8> = (0..(2 * 1024 * 1024))
        .map(|i| b'a' + (i % 26) as u8)
        .collect();
    let payload_str = String::from_utf8(payload.clone()).unwrap();
    let (upstream, _count, _jh) = fixed_upstream_status_body(StatusCode::OK, &payload_str).await;
    let mut cfg = proxy_config_for(&upstream);
    let spool = tempfile::tempdir().unwrap();
    cfg.spool_dir_override = Some(spool.path().to_path_buf());
    cfg.formats.push(transform_config(
        "upper",
        Process::Persistent,
        &[Stage::Response],
    ));
    let (proxy, _pj) = start_proxy(cfg).await;

    let resp = local_client()
        .get(format!("{proxy}/v1/x"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let bytes = resp.bytes().await.unwrap();
    let expected: Vec<u8> = payload.iter().map(|b| b.to_ascii_uppercase()).collect();
    assert_eq!(bytes.len(), expected.len(), "转换后响应长度应与预期一致");
    assert_eq!(
        bytes.as_ref(),
        expected.as_slice(),
        "大响应经 Disk 路径转换后字节保真"
    );
}

/// 首层只确认消息、保留解码体，外层再改写；两个 response 层之间不能重新附上
/// 压缩头，也不能把落盘的解码结果当成空正文。
#[tokio::test]
async fn compressed_response_spool_survives_multiple_format_layers() {
    use std::io::Write as _;
    isolate_env_proxy();
    let payload = "decoded-response\n".repeat(128 * 1024);
    let mut gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
    gzip.write_all(payload.as_bytes()).unwrap();
    let encoded = gzip.finish().unwrap();
    let app = Router::new().fallback(move || {
        let body = encoded.clone();
        async move { ([("content-encoding", "gzip")], body) }
    });
    let (upstream, _uj) = bind_router(app).await;
    let spool = tempfile::tempdir().unwrap();
    let mut cfg = proxy_config_for(&upstream);
    cfg.spool_dir_override = Some(spool.path().to_path_buf());
    let mut upper = transform_config("upper", Process::Persistent, &[Stage::Response]);
    upper.name = "upper".into();
    let mut keep = transform_config("noop", Process::Persistent, &[Stage::Response]);
    keep.name = "keep".into();
    cfg.formats = vec![upper, keep];
    let (proxy, _pj) = start_proxy(cfg).await;
    let response = local_client()
        .get(format!("{proxy}/v1/test"))
        .send()
        .await
        .unwrap();
    assert_eq!(response.status(), StatusCode::OK);
    assert!(!response.headers().contains_key("content-encoding"));
    assert_eq!(response.text().await.unwrap(), payload.to_ascii_uppercase());
}

#[tokio::test]
async fn response_transform_failure_passes_through_original() {
    isolate_env_proxy();
    let (upstream, _count, _jh) = fixed_upstream(StatusCode::OK, "original-body").await;
    let mut cfg = proxy_config_for(&upstream);
    cfg.formats.push(transform_config(
        "error",
        Process::Spawn,
        &[Stage::Response],
    ));
    let (proxy, _pj) = start_proxy(cfg).await;

    let resp = local_client()
        .get(format!("{proxy}/v1/x"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK, "响应转换失败仍透传原始 200");
    let text = resp.text().await.unwrap();
    assert_eq!(text, "original-body", "失败透传上游原始 body");
}

#[tokio::test]
async fn response_transform_sse_rewrites_stream() {
    isolate_env_proxy();
    let (upstream, _count, _jh) = fixed_upstream(StatusCode::OK, "data: {\"a\":1}\n\n").await;
    let mut cfg = proxy_config_for(&upstream);
    cfg.formats.push(transform_config(
        "upper",
        Process::Spawn,
        &[Stage::Response],
    ));
    let (proxy, _pj) = start_proxy(cfg).await;

    let resp = local_client()
        .get(format!("{proxy}/v1/x"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let text = resp.text().await.unwrap();
    assert_eq!(text, "DATA: {\"A\":1}\n\n", "SSE body 整流转文本应被转换");
}

#[tokio::test]
async fn response_transform_b64_body_preserved() {
    isolate_env_proxy();
    // 非 UTF-8 上游响应：aproxy 侧以 body_b64 喂 format（echo 原样回显）、
    // 读回后逐字节保真回放——响应侧的 b64 往返此前零覆盖
    let payload: Vec<u8> = vec![0x1f, 0x8b, 0x00, 0xff, 0xfe, 0x80];
    let (upstream, _count, _jh) = bytes_upstream(StatusCode::OK, payload.clone()).await;
    let mut cfg = proxy_config_for(&upstream);
    cfg.formats
        .push(transform_config("echo", Process::Spawn, &[Stage::Response]));
    let (proxy, _pj) = start_proxy(cfg).await;

    let resp = local_client()
        .get(format!("{proxy}/v1/x"))
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let bytes = resp.bytes().await.unwrap();
    assert_eq!(
        bytes.as_ref(),
        payload.as_slice(),
        "非 UTF-8 响应逐字节保真"
    );
}

#[tokio::test]
async fn keepalive_channel_response_transform_failure_passes_through() {
    isolate_env_proxy();
    let (upstream, count, _jh) = sequenced_upstream(
        (StatusCode::INTERNAL_SERVER_ERROR, "boom"),
        (StatusCode::OK, "ok-payload"),
    )
    .await;
    let mut cfg = proxy_config_for(&upstream);
    cfg.formats.push(transform_config(
        "error",
        Process::Spawn,
        &[Stage::Response],
    ));
    let (proxy, _pj) = start_proxy(cfg).await;

    // 首轮 500 → 客户端接受 SSE → 进保活通道；第二轮成功 + 响应转换失败
    // → SSE 流收到原始成功 body（透传语义，不发 error 事件）
    let resp = local_client()
        .post(format!("{proxy}/v1/x"))
        .header("accept", "text/event-stream")
        .body("q")
        .send()
        .await
        .unwrap();
    assert_eq!(resp.status(), StatusCode::OK, "保活骨架");
    let text = resp.text().await.unwrap();
    assert!(
        text.contains("ok-payload"),
        "保活通道响应转换失败应透传原始成功 body: {text}"
    );
    assert_eq!(count.load(Ordering::SeqCst), 2, "恰好重试一轮后成功");
}

/// 保活间隔 1s 的实例配置（转换慢于一个间隔时，骨架头与心跳应先于转换完成到达）
fn keepalive_1s_config_for(upstream: &str) -> Config {
    Config {
        keepalive_interval_secs: 1,
        ..proxy_config_for(upstream)
    }
}

/// 真实 worker 读到消息之后才交回手动时钟；握手或进程调度不能吃掉保活与超时的先后关系。
async fn observed_stage_request(
    home: &TestHome,
    upstream: &str,
    stage: &str,
    mode: &str,
    timeout: u64,
    sse: bool,
) -> (
    manual_clock::Clock,
    tokio::task::JoinHandle<reqwest::Result<reqwest::Response>>,
) {
    let file = home.path().join("observed");
    let cfg = format!(
        "[keepalive]\ninterval_secs=1\n[[format]]\nname='echo'\ncommand={}\nargs=['{mode}',{}]\nprocess='spawn'\nstages=['{stage}']\nrequired=true\ntimeout_secs={timeout}\nbreaker_failures=1\nenv={{ECHO_OBSERVE={}}}",
        serde_json::to_string(&format_echo_path()).unwrap(),
        serde_json::to_string(&home.path().join("release")).unwrap(),
        serde_json::to_string(&file).unwrap()
    );
    let (client, proxy, clock) = manual_clock::Clock::start(
        home,
        upstream.rsplit(':').next().unwrap().parse().unwrap(),
        &cfg,
    );
    let mut req = client.post(format!("{proxy}/hold")).body("blocked");
    if sse {
        req = req.header("accept", "text/event-stream");
    }
    let response = tokio::spawn(req.send());
    tokio::time::timeout(std::time::Duration::from_secs(30), async {
        loop {
            if std::fs::read_to_string(&file)
                .unwrap_or_default()
                .lines()
                .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
                .any(|v| v["event"] == stage)
            {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap();
    (clock, response)
}

/// 在尚未放行的转换进程之外真正读到骨架头和完整一拍，再让程序回信并收取回放。
async fn heartbeat_before_stage_release(
    home: &TestHome,
    upstream: &str,
    stage: &str,
    mode: &str,
) -> String {
    let (mut clock, reply) = observed_stage_request(home, upstream, stage, mode, 0, true).await;
    clock.advance(1);
    let mut resp = reply.await.unwrap().unwrap();
    assert_eq!(resp.status(), StatusCode::OK);
    let mut body = Vec::new();
    while !body.ends_with(b": keepalive\n\n") {
        body.extend_from_slice(&resp.chunk().await.unwrap().unwrap());
    }
    std::fs::write(home.path().join("release"), b"").unwrap();
    body.extend_from_slice(&resp.bytes().await.unwrap());
    String::from_utf8(body).unwrap()
}

/// 记录收到的 `x-retry-seen` 头的上游（every_attempt 故障转移的备用上游）
async fn backup_upstream(
    reply: &'static str,
) -> (String, Arc<Mutex<Vec<String>>>, tokio::task::JoinHandle<()>) {
    let seen: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let state_seen = seen.clone();
    let app = Router::new().fallback(move |req: Request| async move {
        let header = req
            .headers()
            .get("x-retry-seen")
            .and_then(|v| v.to_str().ok())
            .unwrap_or("(none)")
            .to_string();
        state_seen.lock().unwrap().push(header);
        (StatusCode::OK, reply).into_response()
    });
    let (url, jh) = bind_router(app).await;
    (url, seen, jh)
}

fn failover_config(sub: &str, primary: &str, backup: &str, keepalive: bool) -> Config {
    let mut cfg = if keepalive {
        keepalive_1s_config_for(primary)
    } else {
        proxy_config_for(primary)
    };
    cfg.formats.push(FormatEntry {
        args: vec![sub.into(), format!("{backup}/v1/x")],
        ..transform_config(sub, Process::Spawn, &[Stage::Request, Stage::Retry])
    });
    cfg
}

#[tokio::test]
async fn every_attempt_retransforms_the_original_request_before_each_retry() {
    // 主上游一直 500；every_attempt 让重试前的那次转换把请求改发备用上游。备用
    // 上游看到的重试上下文：第 2 次尝试、上次 500、转换器收到的是原始请求
    //（不是首次转换后的产物）。保活与非保活两条重试循环各走一遍
    isolate_env_proxy();
    for keepalive in [false, true] {
        let (primary, primary_hits, _h1) =
            fixed_upstream(StatusCode::INTERNAL_SERVER_ERROR, "down").await;
        let (backup, seen, _h2) = backup_upstream("ok-from-backup").await;
        let (proxy, _h3) =
            start_proxy(failover_config("failover", &primary, &backup, keepalive)).await;
        let mut req = local_client().post(format!("{proxy}/v1/x")).body("q");
        if keepalive {
            req = req.header("accept", "text/event-stream");
        }
        // 限时：转换没把请求改发备用上游时，主上游一直 500，请求会无限重试——
        // 要的是失败，不是挂住
        let (status, text) = tokio::time::timeout(std::time::Duration::from_secs(30), async {
            let resp = req.send().await.unwrap();
            (resp.status(), resp.text().await.unwrap())
        })
        .await
        .expect("30 秒内应由备用上游应答");
        assert_eq!(status, StatusCode::OK, "keepalive={keepalive}");
        assert!(
            text.contains("ok-from-backup"),
            "keepalive={keepalive}: {text}"
        );
        assert_eq!(
            primary_hits.load(Ordering::SeqCst),
            1,
            "只有第一次尝试打到主上游（keepalive={keepalive}）"
        );
        assert_eq!(
            *seen.lock().unwrap(),
            vec!["attempt=2 status=500 original=true".to_string()],
            "keepalive={keepalive}"
        );
    }
}

#[tokio::test]
async fn retry_stage_rejection_does_not_resend_the_previous_request() {
    // 重试前的转换失败不能让请求终止（那会违背无限重试）：沿用上一次发出的请求，
    // 主上游第二次就好了，客户端照样拿到 200
    isolate_env_proxy();
    let (primary, hits, _h1) = sequenced_upstream(
        (StatusCode::INTERNAL_SERVER_ERROR, "down"),
        (StatusCode::OK, "recovered"),
    )
    .await;
    let (proxy, _h2) = start_proxy(failover_config(
        "failover-reject",
        &primary,
        "http://127.0.0.1:1",
        false,
    ))
    .await;
    let resp = local_client()
        .post(format!("{proxy}/v1/x"))
        .body("q")
        .send()
        .await
        .unwrap();
    let (e, _) = aproxy_error(resp, StatusCode::UNPROCESSABLE_ENTITY, "format_rejected").await;
    assert_eq!(e["details"]["stage"], "retry");
    assert_eq!(hits.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn keepalive_covers_slow_request_transform() {
    let home = TestHome::new();
    let (upstream, count, _jh) = fixed_upstream(StatusCode::OK, "ok-payload").await;
    let text = heartbeat_before_stage_release(&home, &upstream, "request", "gate-request").await;
    assert!(text.contains(": keepalive"), "转换期间应有心跳: {text}");
    assert!(
        text.contains("ok-payload"),
        "转换完成后应照常转发并回放: {text}"
    );
    assert_eq!(count.load(Ordering::SeqCst), 1);
}

#[tokio::test]
async fn keepalive_request_transform_failure_after_commit_ends_with_error_event() {
    // 请求转换在骨架头提交之后才失败（超时 2s > 保活间隔 1s）：状态行已发出，
    // 不能再回 502，以终态 SSE error 事件收场；请求未发往上游
    let home = TestHome::new();
    let (upstream, count, _jh) = fixed_upstream(StatusCode::OK, "never").await;
    let (mut clock, reply) =
        observed_stage_request(&home, &upstream, "request", "no-stage-reply", 2, true).await;
    clock.advance(1);
    let resp = reply.await.unwrap().unwrap();
    assert_eq!(resp.status(), StatusCode::OK, "骨架头已提交");
    clock.advance(2);
    let text = resp.text().await.unwrap();
    // 终态事件的 data 与错误体是同一个 JSON
    let data = text
        .lines()
        .skip_while(|line| *line != "event: error")
        .nth(1)
        .and_then(|line| line.strip_prefix("data: "))
        .unwrap_or_else(|| panic!("已提交后请求转换失败应以终态 error 事件收场: {text}"));
    let event: serde_json::Value = serde_json::from_str(data).unwrap();
    assert_eq!(
        event["error"]["type"], "aproxy_format_unavailable",
        "{text}"
    );
    assert_eq!(
        event["error"]["aproxy"]["details"]["kind"], "timeout",
        "{text}"
    );
    assert_eq!(count.load(Ordering::SeqCst), 0, "请求转换失败不得发往上游");
}

#[tokio::test]
async fn keepalive_covers_slow_response_transform() {
    let home = TestHome::new();
    let app = Router::new().fallback(|| async {
        (
            [(axum::http::header::CONTENT_TYPE, "text/event-stream")],
            "data: ok\n\n",
        )
            .into_response()
    });
    let (upstream, _jh) = bind_router(app).await;
    let text = heartbeat_before_stage_release(&home, &upstream, "response", "gate-response").await;
    assert!(text.contains(": keepalive"), "转换期间应有心跳: {text}");
    assert!(text.contains("data: ok"), "应回放转换后的 body: {text}");
}

// ---------------------------------------------------------------------------
// 进程池加固：stdout 错位不得串包、复用的死 worker 不得让请求失败
// ---------------------------------------------------------------------------

/// persistent + pool_max=1：所有请求必经同一个 worker 槽位——stdout 一旦
/// 错位，下一个请求必然踩中，串包若存在一定暴露（多槽位会让错位概率性漏测）。
fn single_worker_persistent(sub_args: &[&str], stages: &[Stage]) -> FormatEntry {
    FormatEntry {
        args: sub_args.iter().map(|s| s.to_string()).collect(),
        pool_max: 1,
        ..transform_config(sub_args[0], Process::Persistent, stages)
    }
}

async fn post_body(client: &Client, proxy: &str, body: &str) -> (StatusCode, String) {
    let resp = client
        .post(format!("{proxy}/v1/x"))
        .body(body.to_string())
        .send()
        .await
        .unwrap();
    let status = resp.status();
    (status, resp.text().await.unwrap())
}

/// 串包判据：200 时回显的必须是**本请求自己的** body（recording_upstream 原样
/// 回显上游收到的 body，所以回显 = 上游实际收到的内容）——绝不允许「200 但
/// 内容是别的请求的」。失败形态由各测试另行断言。
fn assert_not_crosswired(status: StatusCode, text: &str, sent: &str) {
    if status == StatusCode::OK {
        assert_eq!(
            text, sent,
            "串包：本请求发的是 {sent}，上游收到的却是 {text}（读到了上一个请求的输出）"
        );
    }
}

#[tokio::test]
async fn request_persistent_banner_fails_loudly_and_never_crosswires() {
    isolate_env_proxy();
    // 启动横幅让 stdout 永远比请求多一行：每个新 worker 读到的第一行都是
    // 横幅 → 协议错误 + 剔除。剔除才是关键——留在池里的话，下一个请求会读到
    // 上一个请求的回显（A 的 body 被当成 B 的发往上游）
    let (upstream, log, _jh) = recording_upstream().await;
    let mut cfg = proxy_config_for(&upstream);
    cfg.formats
        .push(single_worker_persistent(&["banner"], &[Stage::Request]));
    let (proxy, _pj) = start_proxy(cfg).await;
    let client = local_client();

    // 先跑完全部请求、逐个做串包判定，错误归类放到最后断言：串包是首要
    // 缺陷，归类文案是次要的——断言顺序让串包优先暴露
    let mut texts = Vec::new();
    for sent in ["AAA", "BBB", "CCC"] {
        let (status, text) = post_body(&client, &proxy, sent).await;
        assert_not_crosswired(status, &text, sent);
        assert_eq!(
            status,
            StatusCode::SERVICE_UNAVAILABLE,
            "横幅必定先于回显被读到，每个请求都应失败: {text}"
        );
        texts.push(text);
    }
    assert!(
        log.lock().unwrap().is_empty(),
        "协议错误的请求一个都不得发往上游"
    );
    for text in texts {
        assert!(
            text.contains("format_unavailable"),
            "应归类为协议错误（而非 format 自报的失败）: {text}"
        );
    }
}

#[tokio::test]
async fn request_persistent_multiline_never_crosswires() {
    isolate_env_proxy();
    // 每请求回两行**合法**信封：错位后解析照样成功——这是静默串包的形态
    // （修复前：第二个请求把第一个请求的 body 发往上游，客户端拿到 200）
    let (upstream, log, _jh) = recording_upstream().await;
    let mut cfg = proxy_config_for(&upstream);
    cfg.formats
        .push(single_worker_persistent(&["multiline"], &[Stage::Request]));
    let (proxy, _pj) = start_proxy(cfg).await;
    let client = local_client();

    for sent in ["AAA", "BBB", "CCC", "DDD"] {
        let (status, text) = post_body(&client, &proxy, sent).await;
        assert_not_crosswired(status, &text, sent);
        // 两行同批到达时读完首行即见残行 → 协议错误；残行若分批晚到，则在
        // 下次取用该 worker 前被探测剔除、本请求成功——两种结局都不串包
        assert!(
            status == StatusCode::OK || text.contains("format_unavailable"),
            "失败只应是协议错误: {status} {text}"
        );
    }
    // 上游视角复核：收到的每个 body 都只出现一次（错位重放会出现重复）
    let entries = log.lock().unwrap();
    let mut bodies: Vec<&[u8]> = entries.iter().map(|e| e.body.as_slice()).collect();
    bodies.sort_unstable();
    bodies.dedup();
    assert_eq!(
        bodies.len(),
        entries.len(),
        "上游收到了重复 body（错位重放）"
    );
}

#[tokio::test]
async fn request_persistent_late_stray_line_never_crosswires() {
    isolate_env_proxy();
    // 只在正常回信已交付之后才允许写多余的一行，再用写完的确认控制下一次请求。
    let (upstream, log, _jh) = recording_upstream().await;
    let mut cfg = proxy_config_for(&upstream);
    let home = common::TestHome::new();
    let obs = home.path().join("observed");
    let mut entry = single_worker_persistent(
        &["late-stray", home.path().to_str().unwrap()],
        &[Stage::Request],
    );
    entry
        .env
        .insert("ECHO_OBSERVE".into(), obs.display().to_string());
    cfg.formats.push(entry);
    let (proxy, _pj) = start_proxy(cfg).await;
    let client = local_client();

    for (n, sent) in ["AAA", "BBB", "CCC"].into_iter().enumerate() {
        let (status, text) = post_body(&client, &proxy, sent).await;
        assert_not_crosswired(status, &text, sent);
        assert_eq!(status, StatusCode::OK, "回复本身合法，请求应成功: {text}");
        let events = || {
            std::fs::read_to_string(&obs)
                .unwrap()
                .lines()
                .filter_map(|s| serde_json::from_str::<serde_json::Value>(s).ok())
                .collect::<Vec<_>>()
        };
        let pid = events()
            .into_iter()
            .rfind(|e| e["event"] == "request")
            .unwrap()["pid"]
            .as_u64()
            .unwrap();
        std::fs::write(home.path().join(format!("release-{pid}")), b"").unwrap();
        tokio::time::timeout(std::time::Duration::from_secs(4), async {
            while events()
                .iter()
                .filter(|e| e["event"] == "stray-written")
                .count()
                <= n
            {
                tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            }
        })
        .await
        .unwrap();
    }
    assert_eq!(log.lock().unwrap().len(), 3);
}

#[tokio::test]
async fn response_persistent_multiline_never_crosswires() {
    isolate_env_proxy();
    // 响应侧串包 = A 会话的模型回复回放给 B。echo 上游按请求回显各自 body，
    // 响应转换无论成功（multiline 首行是原样回显）还是失败（透传原始响应），
    // 客户端拿到的都必须是自己的内容
    let (upstream, _captured, _jh) = echo_upstream().await;
    let mut cfg = proxy_config_for(&upstream);
    cfg.formats
        .push(single_worker_persistent(&["multiline"], &[Stage::Response]));
    let (proxy, _pj) = start_proxy(cfg).await;
    let client = local_client();

    for sent in ["r-one", "r-two", "r-three", "r-four"] {
        let (status, text) = post_body(&client, &proxy, sent).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            text, sent,
            "响应串包：本请求应收到自己的回显，却收到了别的请求的响应"
        );
    }
}

#[tokio::test]
async fn request_persistent_idle_worker_death_respawns() {
    isolate_env_proxy();
    // worker 处理完首个请求后空闲 200ms 自行退出：空闲表里留下死 worker。
    // 下一个请求必须换新 worker 成功，而不是写进死管道后 502
    let (upstream, log, _jh) = recording_upstream().await;
    let mut cfg = proxy_config_for(&upstream);
    let home = common::TestHome::new();
    let obs = home.path().join("observed");
    let mut entry = single_worker_persistent(&["die-idle", "200"], &[Stage::Request]);
    entry
        .env
        .insert("ECHO_OBSERVE".into(), obs.display().to_string());
    cfg.formats.push(entry);
    let (proxy, _pj) = start_proxy(cfg).await;
    let client = local_client();

    let (s1, t1) = post_body(&client, &proxy, "AAA").await;
    assert_eq!((s1, t1.as_str()), (StatusCode::OK, "AAA"));
    // 等处理首个请求的进程确实退出，不把调度和回收耗时算成测试的固定延时。
    let pid = std::fs::read_to_string(&obs)
        .unwrap()
        .lines()
        .filter_map(|l| serde_json::from_str::<serde_json::Value>(l).ok())
        .find(|e| e["event"] == "request")
        .unwrap()["pid"]
        .as_u64()
        .unwrap() as u32;
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while aproxy::process::process_exited(pid) != Some(true) {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await
    .expect("idle worker did not exit");
    let (s2, t2) = post_body(&client, &proxy, "BBB").await;
    assert_eq!(
        (s2, t2.as_str()),
        (StatusCode::OK, "BBB"),
        "空闲期死掉的 worker 不得让下一个请求失败"
    );
    assert_eq!(log.lock().unwrap().len(), 2);
}

#[tokio::test]
async fn request_persistent_reused_worker_dying_on_write_is_retried_once() {
    isolate_env_proxy();
    // oneshot：worker 只服务首个请求，之后收到输入即无输出退出——复用它的
    // 请求「写入成功、读到 EOF」，尚未产生任何输出，换新 worker 重试一次即成功
    let (upstream, log, _jh) = recording_upstream().await;
    let mut cfg = proxy_config_for(&upstream);
    cfg.formats
        .push(single_worker_persistent(&["oneshot"], &[Stage::Request]));
    let (proxy, _pj) = start_proxy(cfg).await;
    let client = local_client();

    for sent in ["AAA", "BBB", "CCC"] {
        let (status, text) = post_body(&client, &proxy, sent).await;
        assert_eq!(
            (status, text.as_str()),
            (StatusCode::OK, sent),
            "复用的 worker 死于产出前：应换新 worker 重试成功"
        );
    }
    assert_eq!(log.lock().unwrap().len(), 3);
}

// ---------------------------------------------------------------------------
// forward 与格式程序同配
// ---------------------------------------------------------------------------

/// 临时实例完成请求程序的启动握手；不需要真实上游或默认监听地址。
#[test]
fn forward_and_format_start_together() {
    isolate_env_proxy();
    let home = TestHome::new();
    let cfg_path = home.path().join("forward.toml");
    std::fs::write(&cfg_path,format!("base_url='http://127.0.0.1:{}'\nlisten_addr='127.0.0.1:0'\ndelivery='forward'\n[[format]]\ncommand={}\nstages=['request']\nargs=['echo']\n",common::free_port(),serde_json::to_string(&format_echo_path()).unwrap())).unwrap();
    let out = home
        .cmd()
        .args(["start", "--json", "--config"])
        .arg(cfg_path)
        .output()
        .report_exit()
        .unwrap();
    assert!(out.status.success(), "{out:?}");
    let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
    home.track_started_port(&doc);
    assert_eq!(doc["instance"]["state"], "serving");
    assert_eq!(doc["instance"]["formats"][0]["protocol"], 1);
}
