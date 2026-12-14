//! response 的正文按块解码与编码到协议 1 的 JSON 行。磁盘缓冲不因经过 format
//! 又被整体读回内存；纯内存配置仍遵守用户关闭磁盘缓冲的选择。

use crate::proxy::{SpillWriter, SpooledBody};
use aproxy_envelope as wire;
use std::{
    io::{self, Cursor, Read, Seek, Write},
    path::Path,
};

/// 打开后的句柄独立于路径；请求取消并删除原 spool 时，阻塞任务仍能安全结束。
/// 剩余字节数同时限制尾部增长，并把中途截短识别为本地读取失败。
enum Source {
    Memory(Cursor<bytes::Bytes>),
    Disk {
        file: std::fs::File,
        len: u64,
        left: u64,
    },
}
impl Source {
    async fn open(body: &SpooledBody) -> io::Result<Self> {
        Ok(match body {
            SpooledBody::Memory(bytes) => Self::Memory(Cursor::new(bytes.clone())),
            SpooledBody::Disk { path, len } => {
                let file = tokio::fs::File::open(path).await?;
                if file.metadata().await?.len() < *len {
                    return Err(io::ErrorKind::UnexpectedEof.into());
                }
                Self::Disk {
                    file: file.into_std().await,
                    len: *len,
                    left: *len,
                }
            }
        })
    }
    fn rewind(&mut self) -> io::Result<()> {
        match self {
            Self::Memory(bytes) => bytes.rewind(),
            Self::Disk { file, len, left } => {
                file.rewind()?;
                *left = *len;
                Ok(())
            }
        }
    }
}
impl Read for Source {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Memory(cursor) => cursor.read(bytes),
            Self::Disk { file, left, .. } => {
                let limit = (*left).min(bytes.len() as u64) as usize;
                if limit == 0 {
                    return Ok(0);
                }
                let n = file.read(&mut bytes[..limit])?;
                if n == 0 {
                    return Err(io::ErrorKind::UnexpectedEof.into());
                }
                *left -= n as u64;
                Ok(n)
            }
        }
    }
}

/// 取消异步等待时关闭接收端；阻塞解码或编码在下次读取前退出，已建的临时文件
/// 由 SpillWriter/SpooledBody 回收，不让断开的请求继续处理任意大的本地正文。
struct Input {
    source: Source,
    cancelled: tokio::sync::oneshot::Sender<()>,
}
impl Read for Input {
    fn read(&mut self, bytes: &mut [u8]) -> io::Result<usize> {
        if self.cancelled.is_closed() {
            return Err(io::Error::other("response preparation cancelled"));
        }
        self.source.read(bytes)
    }
}

/// 保留原始体供失败透传；成功的解码副本也使用现有的 1 MiB 溢写阈值。
pub(crate) async fn decode_response_body(
    body: &SpooledBody,
    encoding: &str,
    dir: Option<&Path>,
    limit: usize,
) -> Result<SpooledBody, String> {
    let source = Source::open(body).await.map_err(|e| e.to_string())?;
    let encoding = encoding.to_owned();
    let dir = dir.map(Path::to_path_buf);
    let (cancelled, alive) = tokio::sync::oneshot::channel();
    let result = tokio::task::spawn_blocking(move || {
        let mut input = Input { source, cancelled };
        let mut output = SpillWriter::Memory {
            buf: Vec::new(),
            dir,
        };
        crate::decode::decode_strict(&encoding, &mut input, &mut output, limit as u64)?;
        output.into_body().map_err(|e| e.to_string())
    })
    .await
    .map_err(|e| e.to_string())?;
    drop(alive);
    result
}

/// 用固定大小窗口检查 UTF-8 与转义开销，保持 Body::from_bytes 的文本/base64
/// 选择。最多保留三个跨块的 UTF-8 前缀字节，不能按每块独立判定编码。
fn uses_text(input: &mut Input) -> io::Result<bool> {
    let mut buffer = [0u8; 64 * 1024 + 3];
    let (mut carry, mut len, mut escapes) = (0, 0u64, 0u64);
    loop {
        let n = input.read(&mut buffer[carry..64 * 1024 + carry])?;
        if n == 0 {
            return Ok(carry == 0 && escapes <= len);
        }
        len += n as u64;
        let bytes = &buffer[..carry + n];
        for byte in bytes {
            escapes += match byte {
                b'"' | b'\\' | b'\n' | b'\r' | b'\t' | 0x08 | 0x0c => 1,
                0x00..=0x1f => 5,
                _ => 0,
            };
        }
        match std::str::from_utf8(bytes) {
            Ok(_) => carry = 0,
            Err(e) if e.error_len().is_none() => {
                let valid = e.valid_up_to();
                carry = bytes.len() - valid;
                buffer.copy_within(valid..valid + carry, 0);
            }
            Err(_) => return Ok(false),
        }
    }
}

/// 已验证的 UTF-8 可以按原始字节切块；只转义 JSON 的 ASCII 控制字节，跨块的
/// 多字节字符会在输出里原样相接，不产生中间 String 或整个 base64 副本。
fn write_body(input: &mut Input, output: &mut impl Write, text: bool) -> io::Result<()> {
    output.write_all(b"\"")?;
    if text {
        let mut buffer = [0u8; 64 * 1024];
        loop {
            let n = input.read(&mut buffer)?;
            if n == 0 {
                break;
            }
            let mut start = 0;
            for (i, byte) in buffer[..n].iter().copied().enumerate() {
                if byte == b'"' || byte == b'\\' || byte < 0x20 {
                    output.write_all(&buffer[start..i])?;
                    match byte {
                        b'"' => output.write_all(b"\\\"")?,
                        b'\\' => output.write_all(b"\\\\")?,
                        b'\n' => output.write_all(b"\\n")?,
                        b'\r' => output.write_all(b"\\r")?,
                        b'\t' => output.write_all(b"\\t")?,
                        0x08 => output.write_all(b"\\b")?,
                        0x0c => output.write_all(b"\\f")?,
                        _ => write!(output, "\\u{byte:04x}")?,
                    }
                    start = i + 1;
                }
            }
            output.write_all(&buffer[start..n])?;
        }
    } else {
        let mut encoder = base64::write::EncoderWriter::new(
            &mut *output,
            &base64::engine::general_purpose::STANDARD,
        );
        io::copy(input, &mut encoder)?;
        encoder.finish()?;
    }
    output.write_all(b"\"")
}

/// 小内存体直接交给信封编码，省掉两遍分块读取、阻塞任务和 64 KiB 写缓冲。只看正文
/// 不够：state、URL 或整个头表也可能很大，限制输出写入量也挡不住扫描一条很长的字符串。
/// 先按原长扣除预算，每对头再扣引号、冒号和逗号；超出就沿用可溢写的阻塞路径。
const INLINE_BODY: usize = 8 * 1024;
const INLINE_META: usize = 4 * 1024;
// 即使全部按 JSON 控制字符的最坏 6 倍转义（也覆盖 base64），再算上固定字段和换行，
// 同步路径也不需要写盘。这里的预算只是选择编码方式，不会截断或拒绝任何帧。
const _: () = assert!(6 * (INLINE_BODY + INLINE_META) + 512 <= crate::proxy::RESIDENT_LIMIT);

fn small_metadata(m: &wire::ResponseMessage) -> bool {
    let context = &m.context;
    let lengths = [
        context.request_id.len(),
        context.state.as_ref().map_or(0, String::len),
        context
            .digest
            .as_ref()
            .and_then(Option::as_ref)
            .map_or(0, String::len),
        m.client.as_ref().map_or(0, |c| c.path.len()),
        m.request.method.len(),
        m.request.url.len(),
    ];
    lengths
        .into_iter()
        .chain(
            m.response
                .headers
                .iter()
                .flat_map(|(k, v)| [k.len(), v.len(), 6]),
        )
        .try_fold(INLINE_META, usize::checked_sub)
        .is_some()
}

/// 两条路径的字段次序不参与协议。分块时先移出 response 对象，避免依赖结构体最后
/// 一个字段恰好是正文；元数据仍由信封类型序列化，只有正文值按块写入。
pub(super) async fn frame(
    seq: u64,
    mut message: wire::ResponseMessage,
    body: &SpooledBody,
    dir: Option<&Path>,
) -> io::Result<SpooledBody> {
    assert_eq!(message.response.body, wire::Body::Absent);
    if let SpooledBody::Memory(bytes) = body
        && bytes.len() <= INLINE_BODY
        && small_metadata(&message)
    {
        message.response.body = wire::Body::from_bytes(bytes.to_vec());
        let mut line = Vec::with_capacity(bytes.len() + 512);
        serde_json::to_writer(
            &mut line,
            &wire::Message::new(seq, wire::Stage::Response(message)),
        )?;
        line.push(b'\n');
        return Ok(SpooledBody::Memory(line.into()));
    }
    let source = Source::open(body).await?;
    let dir = dir.map(Path::to_path_buf);
    let (cancelled, alive) = tokio::sync::oneshot::channel();
    let result = tokio::task::spawn_blocking(move || {
        let mut input = Input { source, cancelled };
        let text = uses_text(&mut input)?;
        input.source.rewind()?;
        let mut metadata =
            serde_json::to_value(wire::Message::new(seq, wire::Stage::Response(message)))
                .expect("protocol messages serialize");
        let fields = metadata.as_object_mut().expect("message is an object");
        let response = fields
            .remove("response")
            .expect("response stage has a response");
        // JSON 转义会产生很多很小的写入；固定缓冲将它们合并，不能逐个字符写磁盘。
        let mut output = io::BufWriter::with_capacity(
            64 * 1024,
            SpillWriter::Memory {
                buf: Vec::new(),
                dir,
            },
        );
        output.write_all(b"{")?;
        for (key, value) in fields.iter() {
            serde_json::to_writer(&mut output, key)?;
            output.write_all(b":")?;
            serde_json::to_writer(&mut output, value)?;
            output.write_all(b",")?;
        }
        output.write_all(b"\"response\":{")?;
        for (key, value) in response.as_object().expect("response is an object") {
            serde_json::to_writer(&mut output, key)?;
            output.write_all(b":")?;
            serde_json::to_writer(&mut output, value)?;
            output.write_all(b",")?;
        }
        output.write_all(if text { b"\"body\":" } else { b"\"body_b64\":" })?;
        write_body(&mut input, &mut output, text)?;
        output.write_all(b"}}\n")?;
        output.into_inner().map_err(|e| e.into_error())?.into_body()
    })
    .await?;
    drop(alive);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message() -> wire::ResponseMessage {
        let mut response = wire::Response::new(201);
        response
            .headers
            .insert("x-test".into(), "escaped \"value\"".into());
        let mut message = wire::ResponseMessage::new(
            wire::Context::new("response-测试".into()),
            wire::RequestMeta::new("POST".into(), "http://localhost/v1/test?q=1".into()),
            response,
        );
        message.client = Some(wire::Client::new("/original".into(), Some(false)));
        message
    }

    /// 与正式信封序列化结果比较，覆盖 UTF-8 跨块、JSON 全部转义与 base64 补齐；
    /// 大输入必须在编码后继续落盘，临时文件的所有权不能泄漏。
    #[tokio::test]
    async fn spooled_frames_keep_the_wire_body_spelling_and_bytes() {
        let mut unicode = vec![b'x'; 64 * 1024 - 1];
        unicode.extend_from_slice("四字节😀跨块".as_bytes());
        let mut controls = vec![b'x'; 1024];
        controls.extend(0..=31);
        controls.extend_from_slice(b"\"\\\r\n");
        let mut binary = vec![b'x'; 2 * 1024 * 1024];
        binary.push(0xff);
        for bytes in [
            Vec::new(),
            vec![b'"'; INLINE_BODY],
            vec![0; INLINE_BODY],
            vec![b'"'; INLINE_BODY + 1],
            unicode,
            controls,
            b"{\"text\":\"escaped\\n\"}\n".repeat(128 * 1024),
            vec![0; 2 * 1024 * 1024],
            binary,
            vec![0xff],
            vec![0xff, 0],
            vec![0xff, 0, 1],
            vec![0xf0, 0x9f, 0x98],
        ] {
            for disk in [false, true] {
                let dir = tempfile::tempdir().unwrap();
                let input = if disk {
                    let path = dir.path().join("source");
                    std::fs::write(&path, &bytes).unwrap();
                    SpooledBody::Disk {
                        path,
                        len: bytes.len() as u64,
                    }
                } else {
                    SpooledBody::Memory(bytes.clone().into())
                };
                let encoded = frame(19, message(), &input, Some(dir.path()))
                    .await
                    .unwrap();
                if bytes.len() > crate::proxy::RESIDENT_LIMIT {
                    assert!(matches!(encoded, SpooledBody::Disk { .. }));
                }
                let mut source = Source::open(&encoded).await.unwrap();
                let mut line = Vec::new();
                source.read_to_end(&mut line).unwrap();
                assert_eq!(line.iter().filter(|&&b| b == b'\n').count(), 1);
                assert_eq!(line.last(), Some(&b'\n'));
                let mut expected = message();
                expected.response.body = wire::Body::from_bytes(bytes.clone());
                assert_eq!(
                    serde_json::from_slice::<serde_json::Value>(&line).unwrap(),
                    serde_json::to_value(wire::Message::new(19, wire::Stage::Response(expected)))
                        .unwrap(),
                );
                drop(source);
                drop(encoded);
                drop(input);
                assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
            }
        }
    }

    /// 很多短头也不能绕过预算。小正文配上转义后超过驻留阈值的状态时，仍按配置
    /// 溢写整行；对照完整信封，不能漏掉尾部字段或混淆空正文和没有正文。
    #[tokio::test]
    async fn small_body_still_spills_large_metadata() {
        let mut m = message();
        assert!(small_metadata(&m));
        for i in 0..INLINE_META / 6 {
            m.response.headers.insert(format!("x-{i}"), String::new());
        }
        assert!(!small_metadata(&m));
        let mut m = message();
        m.context.state = Some("\0".repeat(crate::proxy::RESIDENT_LIMIT / 6 + 1));
        assert!(!small_metadata(&m));
        let dir = tempfile::tempdir().unwrap();
        let body = SpooledBody::Memory(bytes::Bytes::new());
        for spool in [Some(dir.path()), None] {
            let encoded = frame(u64::MAX, m.clone(), &body, spool).await.unwrap();
            assert_eq!(matches!(encoded, SpooledBody::Disk { .. }), spool.is_some());
            let mut line = Vec::new();
            Source::open(&encoded)
                .await
                .unwrap()
                .read_to_end(&mut line)
                .unwrap();
            assert!(line.len() > crate::proxy::RESIDENT_LIMIT);
            assert_eq!(line.last(), Some(&b'\n'));
            let mut expected = m.clone();
            expected.response.body = wire::Body::Text(String::new());
            assert_eq!(
                serde_json::from_slice::<wire::Message>(&line).unwrap(),
                wire::Message::new(u64::MAX, wire::Stage::Response(expected)),
            );
        }
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    /// 解压后的大小而不是压缩大小决定溢写；损坏与超限都丢掉副本并保留原始体。
    #[tokio::test]
    async fn response_decode_spills_and_cleans_up_failed_output() {
        let dir = tempfile::tempdir().unwrap();
        let payload = vec![b'x'; 3 * 1024 * 1024];
        let mut gzip = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
        gzip.write_all(&payload).unwrap();
        let compressed = gzip.finish().unwrap();
        let path = dir.path().join("source");
        std::fs::write(&path, &compressed).unwrap();
        let input = SpooledBody::Disk {
            path: path.clone(),
            len: compressed.len() as u64,
        };
        let decoded = decode_response_body(&input, "gzip", Some(dir.path()), payload.len())
            .await
            .unwrap();
        assert!(matches!(decoded, SpooledBody::Disk { .. }));
        let mut actual = Vec::new();
        Source::open(&decoded)
            .await
            .unwrap()
            .read_to_end(&mut actual)
            .unwrap();
        assert_eq!(actual, payload);
        drop(decoded);
        assert!(
            decode_response_body(&input, "gzip", Some(dir.path()), payload.len() - 1)
                .await
                .is_err()
        );
        let mut corrupt = compressed.clone();
        *corrupt.last_mut().unwrap() ^= 0x80;
        std::fs::write(&path, &corrupt).unwrap();
        assert!(
            decode_response_body(&input, "gzip", Some(dir.path()), payload.len())
                .await
                .is_err()
        );
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 1);
        assert_eq!(std::fs::read(&path).unwrap(), corrupt);
        drop(input);
        assert_eq!(std::fs::read_dir(dir.path()).unwrap().count(), 0);
    }

    /// 不能把被截短的本地文件发成完整但缺字节的帧；取消读也必须尽早返回。
    #[tokio::test]
    async fn source_read_rejects_truncation_and_cancellation() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("source");
        std::fs::write(&path, b"original").unwrap();
        let body = SpooledBody::Disk {
            path: path.clone(),
            len: 8,
        };
        let source = Source::open(&body).await.unwrap();
        std::fs::OpenOptions::new()
            .write(true)
            .open(&path)
            .unwrap()
            .set_len(0)
            .unwrap();
        let (cancelled, alive) = tokio::sync::oneshot::channel();
        let mut input = Input { source, cancelled };
        assert_eq!(
            input.read(&mut [0; 1]).unwrap_err().kind(),
            io::ErrorKind::UnexpectedEof
        );
        assert!(Source::open(&body).await.is_err());
        drop(alive);
        assert!(
            input
                .read(&mut [0; 1])
                .unwrap_err()
                .to_string()
                .contains("cancelled")
        );
    }
}
