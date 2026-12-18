//! 判定完整上游响应是否携带错误；内存实体与大实体的增量扫描分别遵循实例的边界。

use std::collections::VecDeque;

/// 内存驻留阈值：缓冲超过即溢写磁盘（disk_cache 开启时）。
/// 1 MiB：覆盖真实 agent 流量（SSE/JSON 错误体 KB 级）使其零磁盘开销，
/// 大请求体/大响应才进入磁盘路径。
pub const RESIDENT_LIMIT: usize = 1024 * 1024;

/// 普通响应只认顶层的非空 `error` 或 `type == "error"`。嵌套的同名字段可能只是业务数据。
pub fn is_error_body(body: &[u8]) -> bool {
    json_error(body, false) == Some(true)
}

/// 先筛掉不可能命中的体，含转义或重复键时仍由 JSON 解析器裁决。只有疑似错误、
/// 却不能解析为一个 JSON 值时才返回 None，让缺少事件分隔空行的流还能逐行检查。
fn json_error(body: &[u8], event: bool) -> Option<bool> {
    if memchr::memmem::find(body, b"error").is_none()
        && memchr::memmem::find(body, br"\u").is_none()
        && (!event || memchr::memmem::find(body, b"response.failed").is_none())
    {
        return Some(false);
    }
    let v = serde_json::from_slice::<serde_json::Value>(body).ok()?;
    let Some(obj) = v.as_object() else {
        return Some(false);
    };
    let kind = obj.get("type").and_then(|t| t.as_str());
    // 成功响应也常带 error:null。只对明确的失败事件读取 response 里的错误，
    // 不把正常输出里引用的错误、response.incomplete 或单纯的状态字符串当成失败。
    Some(
        obj.get("error").is_some_and(|e| !e.is_null())
            || kind == Some("error")
            || (event
                && kind == Some("response.failed")
                && obj.get("response").is_some_and(|r| {
                    r.get("status").is_some_and(|s| s == "failed")
                        || r.get("error").is_some_and(|e| !e.is_null())
                })),
    )
}

/// 完整流与落盘流共用分行和事件判定。内存里能看到全体，优先检查 SSE，
/// 没有 data 载荷才按 NDJSON 或单个（可能跨行的）JSON 对象判定。
pub fn is_stream_error_body(body: &[u8]) -> bool {
    let mut scan = StreamErrorScanner::new();
    scan.scan_chunk(body, true);
    if scan.saw_data_line {
        scan.sse_has_error
    } else {
        scan.ndjson_error || is_error_body(body)
    }
}

/// 允许上游未标 Content-Type。这里只找字段，不组装事件，CRLF 算两个分隔也无妨。
pub fn sniffs_stream(body: &[u8]) -> bool {
    let body = body.strip_prefix(b"\xef\xbb\xbf").unwrap_or(body);
    // 普通 JSON 也会到这里；没有字段名时不必解码和逐行检查整个响应。
    if memchr::memmem::find(body, b"data").is_none() {
        return false;
    }
    std::str::from_utf8(body).is_ok_and(|text| {
        text.split('\r')
            .flat_map(str::lines)
            .any(|line| data_field(line.trim()).is_some())
    })
}

/// 兼容冒号前留一个空格的上游。各行之间保留换行，不能把两个 JSON 词法单元粘在一起。
fn data_field(line: &str) -> Option<&str> {
    line.strip_prefix("data:")
        .or_else(|| line.strip_prefix("data :"))
        .map(str::trim)
}

/// 判定时接受含流媒体类型的头；这不是客户端实际收到流的证明。
pub fn stream_content_type(ct: &str) -> bool {
    let lower = ct.to_ascii_lowercase();
    lower.contains("text/event-stream") || lower.contains("application/x-ndjson")
}

/// 跨块的残行和跨行的事件各有独立上界。单块里的完整行可以直接借用，不受此限。
const SCAN_MAX_LINE: usize = 512 * 1024;

/// SSE 以空行分事件，一个事件可能用多行 data 传递一个 JSON 对象。
/// 只有确实需要等下一行时才拷贝；常见的 `data: ...\n\n` 直接在原块上检查。
#[derive(Default)]
struct EventData {
    pending: Vec<u8>,
    /// 超过拼接预算后仅按原来的单行语义检查，直到下个事件再恢复拼接。
    by_line: bool,
}

impl EventData {
    fn push(&mut self, data: &[u8], followed_by_blank: bool) -> bool {
        if self.by_line || (self.pending.is_empty() && followed_by_blank) {
            return json_error(data, true) == Some(true);
        }
        if data.len() >= SCAN_MAX_LINE - self.pending.len() {
            self.by_line = true;
            return self.check_lines() || json_error(data, true) == Some(true);
        }
        self.pending.extend_from_slice(data);
        self.pending.push(b'\n');
        false
    }

    fn check_lines(&self) -> bool {
        self.pending
            .split(|&b| b == b'\n')
            .any(|line| json_error(line, true) == Some(true))
    }

    fn finish(&mut self) -> bool {
        // 只有载荷整体不是合法 JSON 才退回逐行检查。否则恰好独占一行的
        // {"error":...} 可能只是外层成功对象中的一个值。
        let error = !self.by_line
            && !self.pending.is_empty()
            && json_error(&self.pending, true).unwrap_or_else(|| self.check_lines());
        self.pending.clear();
        self.by_line = false;
        error
    }
}

/// 大实体按传输块增量扫描，不保留已经结束的事件，也不修改回放的原始字节。
#[derive(Default)]
pub struct StreamErrorScanner {
    /// 跨块保留未成行的后缀；环形缓冲让超长行每多到一字节也不必搬移已有的后缀。
    tail: VecDeque<u8>,
    event: EventData,
    started: bool,
    after_cr: bool,
    saw_data_line: bool,
    sse_has_error: bool,
    ndjson_error: bool,
}

impl StreamErrorScanner {
    /// 按每次上游尝试独立累计行，不保留前一次结果。
    pub fn new() -> Self {
        Self::default()
    }

    /// 已完整收到的 NDJSON 错误行和 SSE 错误事件都可以提前锁定落盘判定。
    pub fn feed(&mut self, chunk: &[u8]) {
        if !self.sse_has_error && !self.ndjson_error && !chunk.is_empty() {
            self.scan_chunk(chunk, false);
        }
    }

    fn scan_chunk(&mut self, chunk: &[u8], whole: bool) {
        let mut start = usize::from(self.after_cr && chunk.starts_with(b"\n"));
        let mut tail = std::mem::take(&mut self.tail);
        for end in memchr::memchr2_iter(b'\r', b'\n', chunk) {
            // 单独的 CR 也是行尾。成对的 CRLF 只结束一行，即便中间隔了传输块，
            // 否则每条 data 行之后都会多出一个空行，提前结束本应拼接的事件。
            if end < start {
                continue;
            }
            let part = &chunk[start..end];
            let line = if tail.is_empty() {
                part
            } else {
                tail.extend(part);
                tail.make_contiguous()
            };
            start = end + 1;
            if chunk[end] == b'\r' && chunk.get(start) == Some(&b'\n') {
                start += 1;
            }
            self.scan_line(line, matches!(chunk.get(start), Some(b'\r' | b'\n')));
            if self.sse_has_error || (!whole && self.ndjson_error) {
                return;
            }
            if !tail.is_empty() {
                tail.clear();
                // 拼成的完整行可能远超上界；不用为接下来的一小段残行保留那块分配。
                if tail.capacity() > SCAN_MAX_LINE {
                    tail = VecDeque::new();
                }
            }
        }
        if whole {
            // 内存实体的最后一行已经完整，直接借用（不截短也不复制）。
            self.scan_line(&chunk[start..], true);
            self.sse_has_error |= self.event.finish();
            return;
        }
        self.after_cr = chunk.last() == Some(&b'\r');
        // 只裁剪最后一个换行符之后的残行。若新到的字节已占满窗口，旧尾巴可全部丢弃。
        let rest = &chunk[start.max(chunk.len().saturating_sub(SCAN_MAX_LINE))..];
        let discard = tail.len().saturating_sub(SCAN_MAX_LINE - rest.len());
        tail.drain(..discard);
        tail.extend(rest);
        self.tail = tail;
    }

    fn scan_line(&mut self, line: &[u8], followed_by_blank: bool) {
        // SSE 只忽略整个流开头的一个 BOM；等首行收齐再剥，允许切在 BOM 中间。
        let line = if self.started {
            line
        } else {
            self.started = true;
            line.strip_prefix(b"\xef\xbb\xbf").unwrap_or(line)
        };
        if line.is_empty() {
            self.sse_has_error |= self.event.finish();
            return;
        }
        let Ok(text) = std::str::from_utf8(line) else {
            return;
        };
        let trimmed = text.trim();
        if let Some(data) = data_field(trimmed) {
            if !data.is_empty() && data != "[DONE]" {
                self.saw_data_line = true;
                self.sse_has_error |= self.event.push(data.as_bytes(), followed_by_blank);
            }
        } else if trimmed.starts_with('{') && json_error(trimmed.as_bytes(), true) == Some(true) {
            self.ndjson_error = true;
        }
    }

    /// 兼容没有换行或空行结尾的流。整份 JSON 兜底只适用于内存实体。
    pub fn finish(mut self) -> bool {
        if self.sse_has_error || self.ndjson_error {
            return true;
        }
        if !self.tail.is_empty() {
            let mut tail = std::mem::take(&mut self.tail);
            self.scan_line(tail.make_contiguous(), true);
        }
        if self.saw_data_line {
            self.sse_has_error || self.event.finish()
        } else {
            self.ndjson_error
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    // 对照组不经字节筛选，总是构建完整的 JSON 值。
    fn parsed_error_body(body: &[u8]) -> bool {
        let Ok(v) = serde_json::from_slice::<serde_json::Value>(body) else {
            return false;
        };
        let Some(obj) = v.as_object() else {
            return false;
        };
        if obj.contains_key("error") {
            // error: null 视为未携带有效错误——某些上游成功体会带 error:null 字段，
            // 若判为错误会导致 200 成功响应被无限重试
            if !obj.get("error").map(|v| v.is_null()).unwrap_or(false) {
                return true;
            }
        }
        obj.get("type").and_then(|t| t.as_str()) == Some("error")
    }

    // 固定种子让生成的输入与切分点可以复现，不依赖系统的随机源。
    fn sample(state: &mut u32, limit: usize) -> usize {
        *state ^= *state << 13;
        *state ^= *state >> 17;
        *state ^= *state << 5;
        *state as usize % limit
    }

    #[test]
    fn byte_filter_agrees_with_full_parse() {
        let check = |body: &[u8]| {
            assert_eq!(is_error_body(body), parsed_error_body(body), "{body:?}");
        };
        for body in [
            br#"{"error": "overloaded"}"#.as_slice(),
            br#"{"error": {"message": "x"}}"#,
            br#"{"type": "error", "message": "x"}"#,
            br#"{"content": "hello"}"#,
            br#"{"error": []}"#,
            br#"{"error": null}"#,
            br#"{"error": null, "ok": true}"#,
            br#"{"type": "Error"}"#,
            br#"{"data":{"error":"x"}}"#,
            br#"{"\u0065rror":1}"#,
            br#"{"type":"\u0065rror"}"#,
            br#"{"err\u006fr":null}"#,
            br#"{"error":1,"error":null}"#,
            br#"{"type":"error","type":"x"}"#,
            b"not json",
            b"error outside JSON",
            b"[]",
            br#"[{"error":1}]"#,
            b"null",
            b"42",
            br#""hello""#,
            br#"{"error":1"#,
            b"\xff",
            b"{\"error\":\"\xff\"}",
        ] {
            check(body);
        }

        // 手工拼 JSON 源码：序列化一个 map 会先折叠重复键，也保不住指定字母的转义。
        let keys = [
            "error",
            r"\u0065rror",
            r"err\u006fr",
            "type",
            r"typ\u0065",
            "data",
            "other",
        ];
        let values = [
            "null",
            "false",
            "1",
            "[]",
            r#""x""#,
            r#""error""#,
            r#""\u0065rror""#,
            r#""\\u0065rror""#,
            r#"{"error":"x"}"#,
        ];
        let mut state = 0xa30d51;
        for _ in 0..2048 {
            let mut object = String::from("{");
            for i in 0..sample(&mut state, 7) {
                if i != 0 {
                    object.push(',');
                }
                let key = keys[sample(&mut state, keys.len())];
                let value = values[sample(&mut state, values.len())];
                object.push_str(&format!(r#""{key}":{value}"#));
            }
            object.push('}');
            check(object.as_bytes());
        }
    }

    // 对照组先把块追加到缓冲，再裁剪、逐行 drain；判定不使用字节筛选。
    fn draining_scan<'a>(chunks: impl Iterator<Item = &'a [u8]>) -> bool {
        let (mut saw_data, mut sse_error, mut ndjson_error) = (false, false, false);
        let mut scan = |line: &[u8]| {
            let Ok(text) = std::str::from_utf8(line) else {
                return false;
            };
            let t = text.trim();
            if let Some(data) = t.strip_prefix("data:").or_else(|| t.strip_prefix("data :")) {
                saw_data = true;
                let data = data.trim();
                sse_error =
                    !data.is_empty() && data != "[DONE]" && parsed_error_body(data.as_bytes());
            } else if t.starts_with('{') {
                ndjson_error = parsed_error_body(t.as_bytes());
            }
            sse_error || ndjson_error
        };
        let mut tail = Vec::new();
        for chunk in chunks {
            tail.extend_from_slice(chunk);
            if tail.len() > SCAN_MAX_LINE {
                tail.drain(..tail.len() - SCAN_MAX_LINE);
            }
            while let Some(end) = tail.iter().position(|&b| b == b'\n') {
                let mut line: Vec<_> = tail.drain(..=end).collect();
                line.pop();
                if line.last() == Some(&b'\r') {
                    line.pop();
                }
                if scan(&line) {
                    return true;
                }
            }
        }
        if !tail.is_empty() {
            scan(&tail);
        }
        if saw_data { sse_error } else { ndjson_error }
    }

    #[test]
    fn scanner_agrees_across_chunk_boundaries() {
        let ok = b"data: {\"type\":\"delta\",\"text\":\"ok\"}\n\n".as_slice();
        let err = b"data: {\"type\":\"error\"}\n\n".as_slice();
        let mut state = 0x39ed02;
        for body in [
            [err, ok, ok].concat(),
            [ok, err, ok].concat(),
            [ok, ok, err].concat(),
            b"\r\n: comment\r\n  data : {\"\\u0065rror\":1}\r\n".to_vec(),
            b"data:\n\ndata: [DONE]\r\n:event\n".to_vec(),
            b"".to_vec(),
            b"\n{}\n# comment\n{\"error\":null}\n".to_vec(),
            b"\n# comment\r\n{}\r\n{\"type\":\"\\u0065rror\"}".to_vec(),
            b"data: {\"error\": [1]}".to_vec(),
            b"data: {\"message\":\"\xe4\xbd\xa0\"}".to_vec(),
            b"data: \xff\n{\"error\":1}\n".to_vec(),
            b"\xff\r\ndata:{\"error\":1}\n".to_vec(),
            b"data: {}\n{\"error\":1}".to_vec(),
            b"{\"error\":1}\ndata: {}\n".to_vec(),
            [ok.repeat(120), err.to_vec()].concat(),
        ] {
            let expected = draining_scan(std::iter::once(body.as_slice()));
            let resident = is_stream_error_body(&body);
            let check = |cuts: &[usize]| {
                let starts = std::iter::once(0).chain(cuts.iter().copied());
                let ends = cuts.iter().copied().chain(std::iter::once(body.len()));
                let chunks = starts.zip(ends).map(|(start, end)| &body[start..end]);
                let mut scanner = StreamErrorScanner::new();
                for chunk in chunks.clone() {
                    scanner.feed(chunk);
                }
                let actual = scanner.finish();
                assert_eq!(actual, draining_scan(chunks), "cuts {cuts:?}");
                if expected == resident {
                    assert_eq!(actual, resident, "cuts {cuts:?}");
                }
            };
            if body.len() < 2048 {
                for cut in 0..=body.len() {
                    check(&[cut]);
                }
            }
            // 允许切在同一点（空块）以及多字节字符、转义或 CRLF 的中间。
            for _ in 0..300 {
                let mut cuts: Vec<_> = (0..2 + sample(&mut state, 18))
                    .map(|_| sample(&mut state, body.len() + 1))
                    .collect();
                cuts.sort_unstable();
                check(&cuts);
            }
        }
    }

    /// 内存检查、任意两块和逐字节到达应当一致，包括 BOM、CRLF、事件内注释、
    /// 末行没有换行的情形。多行中的嵌套错误不能触发无限重试。
    #[test]
    fn sse_event_boundaries_do_not_depend_on_transport_chunks() {
        for (body, expected) in [
            ("\u{feff}data: {\"error\":1}\n\n", true),
            ("\u{feff}\u{feff}data: {\"error\":1}\n\n", false),
            (": ping\r\rdata: {\"error\":1}\r\r", true),
            (
                "data: {\r\n: comment\r\ndata: \"error\":1\r\ndata: }\r\n\r\n",
                true,
            ),
            ("data: {\rdata: \"type\":\"error\"\rdata: }", true),
            ("data: {\n\ndata: \"error\":1}\n\n", false),
            (
                "data: {\"ok\":\r\ndata: {\"error\":1}\r\ndata: }\r\n\r\n",
                false,
            ),
            ("data: {}\ndata: {\"error\":1}\n", true),
            (
                r#"data: {"type":"response.failed","response":{"status":"failed"}}"#,
                true,
            ),
            (
                r#"data: {"type":"response.\u0066ailed","response":{"error":"busy"}}"#,
                true,
            ),
            (
                r#"data: {"type":"response.incomplete","response":{"error":null}}"#,
                false,
            ),
            (
                r#"data: {"type":"response.completed","response":{"error":"quoted"}}"#,
                false,
            ),
            (
                r#"data: {"text":"response.failed","response":{"status":"failed"}}"#,
                false,
            ),
            (
                r#"data: {"type":"response.failed","response":{"error":null}}"#,
                false,
            ),
        ] {
            let bytes = body.as_bytes();
            assert_eq!(is_stream_error_body(bytes), expected, "{body:?}");
            if expected {
                assert!(sniffs_stream(bytes), "{body:?}");
            }
            for cut in 0..=bytes.len() {
                let mut scan = StreamErrorScanner::new();
                scan.feed(&bytes[..cut]);
                scan.feed(&[]);
                scan.feed(&bytes[cut..]);
                assert_eq!(scan.finish(), expected, "{body:?} at {cut}");
            }
            let mut scan = StreamErrorScanner::new();
            for byte in bytes.chunks(1) {
                scan.feed(byte);
            }
            assert_eq!(scan.finish(), expected, "{body:?} byte by byte");
        }
        assert!(!is_error_body(
            br#"{"type":"response.failed","response":{"error":1}}"#
        ));
    }

    #[test]
    fn bounded_event_buffer_resets_and_accepts_the_next_event() {
        let mut scan = StreamErrorScanner::new();
        scan.feed(b"data: {}\r\n\r\ndata: {}\n\n");
        assert_eq!(scan.event.pending.capacity(), 0);
        for _ in 0..=SCAN_MAX_LINE / 8 {
            scan.feed(b"data: 1234567\n");
        }
        assert!(scan.event.by_line);
        assert!(scan.event.pending.len() <= SCAN_MAX_LINE);
        scan.feed(b"\n");
        assert!(!scan.event.by_line);
        assert!(scan.event.pending.is_empty());
        scan.feed(b"data: {\ndata: \"error\":1}\n\n");
        assert!(scan.finish());
    }

    #[test]
    fn large_feed_keeps_complete_lines() {
        let error = b"\ndata: {\"error\":1}\n";
        for mut body in [
            b"data: {}\n".repeat(SCAN_MAX_LINE / 9 + 1),
            vec![b'x'; SCAN_MAX_LINE + 1],
        ] {
            body.extend_from_slice(error);
            // 错误行既不在块开头，也不在最后的缓存窗口内；整块裁剪会漏判。
            body.resize(body.len() + SCAN_MAX_LINE, b'x');
            let mut scanner = StreamErrorScanner::new();
            scanner.feed(&body);
            assert!(scanner.finish());
        }
    }

    #[test]
    fn unterminated_line_retains_only_its_suffix() {
        // 遗弃的前缀会使整行不是 JSON；环绕后的后缀本身则是合法的 SSE 错误行。
        for terminated in [false, true] {
            let mut scanner = StreamErrorScanner::new();
            scanner.feed(&vec![b'x'; SCAN_MAX_LINE + 71]);
            assert_eq!(scanner.tail.len(), SCAN_MAX_LINE);
            let end = b"data: {\"error\":true}";
            scanner.feed(&vec![b' '; SCAN_MAX_LINE - end.len()]);
            for b in end {
                scanner.feed(std::slice::from_ref(b));
            }
            assert_eq!(scanner.tail.len(), SCAN_MAX_LINE);
            if terminated {
                scanner.feed(b"\r\n");
            }
            assert!(scanner.finish());
        }
    }
}
