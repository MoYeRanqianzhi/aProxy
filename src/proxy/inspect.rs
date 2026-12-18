//! 响应检查：是否需要重试的判定（状态码、错误体、流内错误事件）与日志预览。

use super::*;
use aproxy_ipc::redact::Secrets;

pub(super) use aproxy_ipc::inspection::StreamErrorScanner;

/// 第一条路径和状态都合适的规则还要求检查正文。在阻塞池读盘、解码、匹配，
/// 一次尝试只取一次完整正文；原件仍归响应所有，供 decide、透传或重试时清理。
/// 不能确定前面一条豁免是否命中时，不能跳过它去用后面的宽规则终止重试。
pub(super) async fn match_retry_body(
    response: &UpstreamResponse,
    candidates: &[(usize, &CompiledRetryRule)],
) -> Option<(usize, u32)> {
    let len = response.body.len();
    if len > crate::decode::MAX_DECODED as u64 {
        return None;
    }
    let encoding = request_encoding(&response.raw_headers, true);
    let encoding = encoding
        .as_deref()
        .map(HeaderValue::to_str)
        .transpose()
        .ok()?
        .unwrap_or("")
        .to_owned();
    let mut rules = Vec::new();
    for &(index, rule) in candidates {
        if !rule.matches_status(response.status) {
            continue;
        }
        rules.push((index, rule.body.clone(), rule.max_attempts));
        if rule.body.is_none() {
            break;
        }
    }
    // wait 被取消时接收端随 future 一起释放。阻塞任务可能还没开始，不必再打开文件。
    let (cancel, alive) = tokio::sync::oneshot::channel::<()>();
    enum Source {
        Memory(Bytes),
        Disk(PathBuf),
    }
    let source = match &response.body {
        SpooledBody::Memory(bytes) => Source::Memory(bytes.clone()),
        SpooledBody::Disk { path, .. } => Source::Disk(path.clone()),
    };
    let task = tokio::task::spawn_blocking(move || {
        let cancelled = || cancel.is_closed();
        if cancelled() {
            return None;
        }
        let text = match &source {
            Source::Memory(bytes) => crate::decode::retry_body_text(&encoding, bytes, cancelled)?,
            Source::Disk(path) => {
                let file = std::fs::File::open(path).ok()?;
                std::borrow::Cow::Owned(crate::decode::read_retry_body(
                    &encoding, file, len, cancelled,
                )?)
            }
        };
        for (index, pattern, max) in rules {
            if cancelled() {
                return None;
            }
            if pattern.is_none_or(|re| re.is_match(&text)) {
                return Some((index, max));
            }
        }
        None
    });
    let matched = task.await.ok()?;
    drop(alive);
    matched
}

/// 统一的重试判定入口：内存模式走整体判定（旧行为），磁盘模式走增量扫描
/// 结论 + 头部快照预览。三处（首轮/两个重试通道）共用，保证判定语义一致。
pub(super) fn needs_retry_response(
    attempt: u32,
    status: &StatusCode,
    raw_headers: &reqwest::header::HeaderMap,
    body: &SpooledBody,
    disk_scan: &Option<(bool, Vec<u8>)>,
    secrets: &Secrets,
) -> bool {
    match (body, disk_scan) {
        (SpooledBody::Memory(b), _) => {
            should_retry_response(attempt, status, raw_headers, b, secrets)
        }
        // 真实响应大小取自 spool 长度（`head` 只是 1 KiB 头部快照，其长度不能
        // 当响应大小用——预览日志的「共 N 字节」正因此改成显式传入）
        (SpooledBody::Disk { len, .. }, Some((error, head))) => should_retry_response_disk(
            attempt,
            status,
            raw_headers,
            *error,
            head,
            *len as usize,
            secrets,
        ),
        // 不可能：磁盘模式必有增量扫描结果。防御性回退到「不重试」并留痕，
        // 而非 panic——代理服务不能因内部不变量被破坏而失能
        (SpooledBody::Disk { .. }, None) => {
            tracing::error!(
                "On-disk spool has no scan result; treating the response as successful"
            );
            false
        }
    }
}

/// 判定一次上游响应是否需要重试，并输出对应的诊断日志。
///
/// 判定顺序：可重试状态码（4xx/5xx）→ 内容错误（流式扫描 data 行，或非流式错误 JSON）。
/// 首轮与两个重试通道共用，保证三处判定语义一致。
pub(super) fn should_retry_response(
    attempt: u32,
    status: &StatusCode,
    raw_headers: &reqwest::header::HeaderMap,
    body: &[u8],
    secrets: &Secrets,
) -> bool {
    // 压缩响应体（上游按客户端 accept-encoding 压缩，而 reqwest 为保真透传刻意
    // 不解压）在**原始字节**上做任何内容判定都是无效的：JSON 解析与 SSE 行扫描
    // 会静默失败，预览只能打 hex。故检查一律走解码副本——转发给客户端的字节
    // 不受影响（`decode` 模块文档记录了这组失效的完整清单与事故由来）。
    // 无 content-encoding 时 for_inspection 立即返回 None，不产生任何拷贝。
    let inspected = crate::decode::for_inspection(
        header_opt(raw_headers, http::header::CONTENT_ENCODING),
        body,
    );
    let body = inspected.as_deref().unwrap_or(body);

    let is_streaming = retry::is_streaming_response(raw_headers, body);

    // 1. HTTP 状态码可重试：无论是否流式，都重试
    if retry::is_retryable_status(status.as_u16()) {
        tracing::warn!(attempt, status = %status, is_streaming, "Upstream returned a retryable status; retrying");
        warn_preview(raw_headers, body, 500, body.len(), secrets);
        return true;
    }

    // 2. 内容错误检测：对所有错误都重试——原型期 4xx 亦视为易发生的瞬时错误。
    //    即使状态码未命中可重试（如 200 携带 error JSON），只要 body 语义为报错就重试。
    let is_error = if is_streaming {
        retry::is_stream_error_body(body)
    } else {
        retry::is_error_body(body)
    };
    if is_error {
        tracing::warn!(
            attempt,
            is_streaming,
            "Upstream returned an error in the body; retrying"
        );
        warn_preview(raw_headers, body, 1000, body.len(), secrets);
        return true;
    }

    false
}

/// 磁盘模式的重试判定：状态码/流式判定用响应头；内容错误用收集期间的增量
/// 扫描结论；预览用头部快照（磁盘全量不可得，头部 1 KiB 足够排障）。
///
/// `total_bytes` 是 spool 里的**实际响应字节数**（`SpooledBody::Disk::len`）：
/// 内存模式那份 body 就是全部内容，长度自证；磁盘模式给到这里的只是 1 KiB 快照，
/// 快照长度与响应大小无关，日志里的字节数必须由调用方从 spool 长度补进来。
pub(super) fn should_retry_response_disk(
    attempt: u32,
    status: &StatusCode,
    raw_headers: &reqwest::header::HeaderMap,
    scan_error: bool,
    head_snapshot: &[u8],
    total_bytes: usize,
    secrets: &Secrets,
) -> bool {
    let is_streaming = retry::is_streaming_content_type(raw_headers);

    // 预览用解码：头部快照正是压缩流的开头，解出的前缀足以看清错误页内容
    //（截断流取已解出部分）。**判定**不在此列——`scan_error` 来自原始字节的
    // 增量扫描结论；为 >1 MiB 的响应改造成流式解码，收益与风险不成比例，
    // 见 `decode` 模块文档的「已知边界」。
    let inspected = crate::decode::for_inspection(
        header_opt(raw_headers, http::header::CONTENT_ENCODING),
        head_snapshot,
    );
    let head = inspected.as_deref().unwrap_or(head_snapshot);

    // 1. HTTP 状态码可重试：无论是否流式，都重试
    if retry::is_retryable_status(status.as_u16()) {
        tracing::warn!(attempt, status = %status, is_streaming, "Upstream returned a retryable status; retrying");
        warn_preview(raw_headers, head, 500, total_bytes, secrets);
        return true;
    }

    // 2. 内容错误：增量扫描结论（SSE data 行 / NDJSON 行级判定）
    if scan_error {
        tracing::warn!(
            attempt,
            is_streaming,
            "Upstream returned an error in the body; retrying"
        );
        warn_preview(raw_headers, head, 1000, total_bytes, secrets);
        return true;
    }

    false
}

/// 取响应头值的字符串视图；缺失或非 UTF-8 → `None`。
/// 保留 `None`（而非直接给占位符）是因为调用方需要区分「有没有这个头」——
/// 解码与否正取决于此（`"-"` 会被当成一个未知编码）。
pub(super) fn header_opt(
    headers: &reqwest::header::HeaderMap,
    name: http::header::HeaderName,
) -> Option<&str> {
    headers.get(name).and_then(|v| v.to_str().ok())
}

/// 错误响应预览日志：预览内容 + `content-type` / `content-encoding`。
///
/// 两个头在任何情况下都打——**解码失败退化为 hex 摘要时，它们正是判断「上游
/// 到底回了什么」的关键线索**：brotli 没有 magic number，光看字节连「这是压缩体」
/// 都认不出（2026-09-14 事故：Cloudflare 的 brotli 404 页在日志里只剩一串 hex）。
/// 缺失时以 `"-"` 占位，日志字段不留空以便 grep 与扫读。
/// `total_bytes` 是「共 N 字节」的口径，由调用方按自己掌握的信息给出：
/// 内存模式传整份 body 的长度（body 就在手上，长度即响应大小）；磁盘模式只能
/// 传真值——传 `SpooledBody::Disk::len`（spool 里的实际字节数）。见 `preview_body`。
fn warn_preview(
    raw_headers: &reqwest::header::HeaderMap,
    body: &[u8],
    limit: usize,
    total_bytes: usize,
    secrets: &Secrets,
) {
    tracing::warn!(
        content_type = %header_opt(raw_headers, http::header::CONTENT_TYPE).unwrap_or("-"),
        content_encoding = %header_opt(raw_headers, http::header::CONTENT_ENCODING).unwrap_or("-"),
        preview = %preview_body(body, limit, total_bytes, secrets),
        "Error response preview"
    );
}

/// 错误响应体的日志预览。**压缩体已在调用方按 `content-encoding` 解码**
/// （见 `decode` 模块），走到这里的是解不出的、本就二进制/压缩但编码未知的体；
/// 直接 from_utf8_lossy 会把控制字节渲染成整片乱码污染日志。判定：替换符/控制
/// 字符占比超阈值视为二进制，改为 hex 摘要（hex 可识别压缩 magic：zstd
/// 28 b5 2f fd、gzip 1f 8b 等，据此判断解码为何没成功）。
/// `total_bytes` 是日志里「共 N 字节」用的**实际响应字节数**，不是本函数手里
/// 这份字节的长度。两者只在内存模式相同；磁盘模式传入的是 1 KiB **头部快照**
/// （且可能已被 `content-encoding` 解码成更短的副本），其长度只反映快照本身，
/// 与响应大小无关——照快照长度打印会让读日志的人以为上游只回了这么点数据，
/// 把排障方向带偏（磁盘模式 > 1 MiB 的响应恰恰最需要看真实量级）。
pub(super) fn preview_body(
    body: &[u8],
    limit: usize,
    total_bytes: usize,
    secrets: &Secrets,
) -> String {
    let prefix = &body[..body.len().min(limit)];
    // 先在实际截点遮住可能只剩前缀的密钥，再转文字或 hex；截断提示不属于上游字节。
    let head = if secrets.is_empty() {
        std::borrow::Cow::Borrowed(prefix)
    } else {
        std::borrow::Cow::Owned(secrets.replace_cut_prefix(prefix))
    };
    // lossy 渲染后统计非文本占比：U+FFFD 与 C0 控制字符
    let text = String::from_utf8_lossy(&head);
    let total = text.chars().count().max(1);
    let weird = text
        .chars()
        .filter(|&c| c == '\u{FFFD}' || (c.is_control() && c != '\t' && c != '\n' && c != '\r'))
        .count();
    if weird * 10 >= total {
        // 二进制/压缩内容：hex 前 48 字节足够识别压缩 magic 与排障
        let hex: String = head.iter().take(48).map(|b| format!("{b:02x} ")).collect();
        format!(
            "(binary or compressed, {total_bytes} bytes; first 48 in hex: {}…)",
            hex.trim_end()
        )
    } else {
        let s = text.trim_end();
        if body.len() > limit {
            format!("{s}… (truncated, {total_bytes} bytes total)")
        } else {
            s.to_string()
        }
    }
}
