//! 响应体解码：把「按 `content-encoding` 压缩的上游响应体」解出一份副本，
//! **仅供检查与日志预览使用**——转发给客户端的字节始终是上游原样。
//!
//! 为什么需要它：agent 客户端普遍发送 `accept-encoding: gzip, deflate, br, zstd`，
//! 而本代理刻意不让 reqwest 自动解压（上游字节必须原样转发，才能兑现
//! 「status/头/体字节保真」这一既有契约，见 `proxy.rs` 模块头）。但**检查**
//! 是跑在同一份原始字节上的，于是压缩响应会让三项能力同时静默失效：
//!
//! - `retry::is_error_body` 对压缩体做 JSON 解析必然失败 → 「HTTP 200 携带错误
//!   JSON」不再触发重试
//! - `retry::is_stream_error_body` 的 SSE 行扫描对压缩体全失效 → 流尾 error
//!   事件检测不到
//! - `proxy::preview_body` 只看到高熵数据 → 只能打 hex 摘要，排障时读不出内容。
//!   而 **brotli 没有 magic number**（gzip 的 `1f 8b`、zstd 的 `28 b5 2f fd`
//!   都能一眼认出），连「这是压缩体」都难判断
//!
//! 2026-09-14 实测暴露的正是最后一例：`opencode.ai` 把 404 页以 brotli 返回，
//! 日志里只剩一串 hex（解出来是 Cloudflare 的 HTML 404 页），用户完全无法定位。
//!
//! 所以这里解出一份**副本**喂给检查路径，转发路径丝毫不受影响。
//!
//! 能力与边界：
//! - 支持 `gzip` / `x-gzip` / `deflate`（zlib 与裸 deflate 两种变体都试）/
//!   `br` / `zstd`；多层编码（如 `gzip, br`，按规范后列者后应用）按逆序逐层解
//! - 截断的压缩流取「已解出的前缀」——磁盘模式只喂 1 KiB 头部快照，全量解码
//!   既不可能也无必要（预览用前缀足够）
//! - 解码输出超 [`MAX_DECODED`] 视为失控，返回 `None`（防解压炸弹）
//! - 返回 `None` 的语义一律是「请用原始字节」，调用方无需区分失败原因
//!
//! 不能使用前缀的场合走 [`decode_strict`]：保活通道已向客户端提交了不带
//! content-encoding 的响应头，而上游无视 `accept-encoding: identity` 仍回了压缩体
//! ——此时原样转发必坏，只能完整解码后回放。它与 `for_inspection` 契约相反：
//! 截断/损坏即失败、流式处理（上限由调用方给出）。重试规则也要求完整正文，
//! 但只在失败已确定且确实需要正文时检查，原始体与解码结果均受 8 MiB 限制。
//!
//! 已知边界：**磁盘模式（响应 > 1 MiB）的错误检测不做解码**——增量扫描器
//! （`proxy::StreamErrorScanner`）吃的是原始字节流，为它改造成流式解码的收益与
//! 风险不成比例（> 1 MiB 的压缩错误体现实中不存在）。该路径只解头部快照用于
//! 预览，判定仍以状态码为准。

use std::io::Read;

/// 检查用解码的输出上限：超出即按「不可解码」处理（调用方回退原始字节）。
/// 真实错误体解压后都是 KB 级；上限只为把恶意/失控上游的 CPU 与内存开销钉死
/// 在常数——压缩炸弹可以用几百字节换出几十 GB。
///
/// **注意它只约束输出，不约束解码器自身的内部缓冲**——brotli 是唯一例外，
/// 且不受本常数约束：解码器在解出第一个 metablock 之前，就按**流头自己声明**
/// 的 window 预分配环形缓冲（brotli-decompressor 6.0.0 `src/decode.rs` 的
/// `BrotliAllocateRingBuffer`：`1 << window_bits` + 566 字节 slack，后者是
/// 542 字节 write-ahead 余量加 24 字节字典字长），而
/// `Content-Encoding: br` 的 `window_bits` 由上游流自由声明。
///
/// 上界 = 2^30 = **1 GiB**（单次解码，结束即释放）：
/// - `kBrotliLargeMaxWbits = 30`（`src/decode.rs`），即 large-window 流允许
///   `window_bits` 取 10..=30；普通流是 9..=24，对应 ≤ 16 MiB
/// - 要走到 30 需要 large-window 流被接受，而 `brotli::Decompressor` 恰好接受：
///   `DecompressorCustomIo::new_with_custom_dictionary`（`src/reader.rs`）调
///   `BrotliState::new_with_custom_dictionary`（`src/state.rs`），后者把
///   `large_window` 置位
/// - crate 自带的 canny 收缩救不了：它只在流声明 `ISLAST` 的 metablock 上把
///   缓冲缩到贴合实际长度，恶意流把首个 metablock 标成非末块即可拿满
///
/// 这里如实记录而不额外设防，是因为**没有低成本的限制手段**：
/// `disallow_large_window_size` 特性只作用于编码器（`src/enc/`，本仓库不使用）；
/// 解码侧能关掉 large window 的只有 `BrotliState::new_strict`，但
/// `brotli::Decompressor` 不接受外部 state——要用它就得自己重写
/// `BrotliDecompressStream` 的输入/输出缓冲循环，为一个「仅用于检查」的副本
/// 冒这个险不划算。影响面有限：仅当上游主动发这种流时生效，单个 brotli 响应
/// 最多让进程多占约 1 GiB 且随解码结束释放；上游是用户自己配置的 API 端点。
pub const MAX_DECODED: usize = 8 * 1024 * 1024;

/// brotli 解码器的内部窗口缓冲（`Decompressor::new` 的参数，与文件 IO 块同量级）
const BROTLI_BUF: usize = 4096;

/// 按 `content-encoding` 解出一份响应体副本（仅供检查/预览）。
///
/// 返回 `None` = 调用方应使用原始字节，三种情形：无需解码（无该头或
/// `identity`）、编码不支持/解码无产出（含截断到无法解出任何内容）、输出超上限。
pub fn for_inspection(content_encoding: Option<&str>, body: &[u8]) -> Option<Vec<u8>> {
    let encoding = content_encoding?.trim();
    if encoding.is_empty() {
        return None;
    }
    // 多层编码按逆序解：`gzip, br` 表示先 gzip 后 br，故先解 br 再解 gzip。
    // 首层直接在原始字节上解——单层是绝对常态，这样能省掉一次整体拷贝
    //（压缩体可达 1 MiB，且首轮判定对**每个**响应都要跑一遍）。
    //
    // identity 层在此**当 no-op 跳过**，而不是交给 decode_one 当未知层。
    // 理由：identity 出现在 Content-Encoding 里自 RFC 2616 起就是 SHOULD NOT，
    // RFC 9110 更不再把它列为注册的 content-coding，现实中若出现必然只有单值
    //——单值被过滤成空列表，与旧的入口特判（整串等于 identity 则不解码）等价。
    // 若交给 decode_one，`identity, gzip` 这类列表会让它落进 `_ => None`，链式
    // `?` 直接放弃整条链、回退原始压缩字节，三项能力静默失效；而同一个 token
    // 在入口被当 no-op、在 decode_one 里被当致命未知层，本身也自相矛盾。
    // decode_one 对其他未知层**保持致命**（整链放弃是有意设计，不在此改动）。
    let mut layers = encoding
        .split(',')
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("identity"))
        .rev();
    // 过滤后为空 = 全部是 identity/空层，等同无需解码
    let mut data = decode_one(layers.next()?, body)?;
    for layer in layers {
        data = decode_one(layer, &data)?;
    }
    Some(data)
}

/// 解一层编码。空层（`gzip,` 这类尾随逗号产生的空串）与未知编码一律 `None`。
fn decode_one(encoding: &str, body: &[u8]) -> Option<Vec<u8>> {
    if encoding.is_empty() {
        return None;
    }
    let lower = encoding.to_ascii_lowercase();
    match lower.as_str() {
        "gzip" | "x-gzip" => decode_reader(flate2::read::GzDecoder::new(body)),
        // `deflate` 的规范含义是 zlib 包装，但历史上大量实现直接发裸 deflate。
        // 先按 zlib 试（其前两字节有 CMF/FLG 校验，裸流会在头校验处立即失败且
        // 无任何产出），无产出再按裸流试——顺序不能反，否则 zlib 流的头会被
        // 当成 deflate 数据解出垃圾。
        "deflate" => decode_reader(flate2::read::ZlibDecoder::new(body))
            .or_else(|| decode_reader(flate2::read::DeflateDecoder::new(body))),
        // 这里只解不编：依赖直接用 brotli-decompressor，编码器（只在单测里造
        // 样本用）留在 dev-dependencies，生产构建不编译它。另外 br 的内部窗口
        // 预分配不受 MAX_DECODED 约束，见该常数的文档。
        "br" => decode_reader(brotli_decompressor::Decompressor::new(body, BROTLI_BUF)),
        // zstd 帧头解析失败（非 zstd 数据）即无解码器可用
        "zstd" => decode_reader(ruzstd::decoding::StreamingDecoder::new(body).ok()?),
        _ => None,
    }
}

/// 按 `content-encoding` **完整、严格**地解码一段响应体，边解边写进 `output`，
/// 返回解出的字节数。与 `for_inspection` 是两种契约：
///
/// - `for_inspection` 只为检查/预览：容忍截断（取已解出前缀）、输出封顶 8 MiB、
///   失败回退原始字节——它的产物绝不进入转发路径
/// - 本函数产出的是**要回放给客户端的字节**（保活通道已提交的响应头里不带
///   content-encoding，上游却无视 identity 仍压缩时，只能解码后回放）：任何
///   截断、损坏、未知编码都必须失败，绝不能把半截内容当成功交给客户端；输出
///   上限由调用方给出（spool 上限——回放体与缓冲体同一量级约束），超出即失败
///
/// 流式解码：`input` 与 `output` 都按块处理，内存占用与 body 大小无关（调用方
/// 对大 body 传文件读写端）。多层编码按逆序逐层解；identity 与空层跳过。
/// 返回的 Err 是人类可读的原因，供日志与终态错误事件使用。
pub fn decode_strict<R: Read, W: std::io::Write>(
    content_encoding: &str,
    input: R,
    output: &mut W,
    max_output: u64,
) -> Result<u64, String> {
    let mut layers = content_encoding
        .rsplit(',')
        .map(str::trim)
        .filter(|s| !s.is_empty() && !s.eq_ignore_ascii_case("identity"));
    if layers.clone().nth(4).is_some() {
        return Err("content encoding exceeds four layers".into());
    }
    decode_layers(
        &mut std::io::BufReader::new(input),
        &mut layers,
        output,
        max_output,
    )
}

/// 每层借用外层的读端。内层结束后再向外层取 EOF，校验它自己的校验和，而不是只排空原始运输流。
fn decode_layers(
    reader: &mut dyn std::io::BufRead,
    layers: &mut dyn Iterator<Item = &str>,
    output: &mut dyn std::io::Write,
    max_output: u64,
) -> Result<u64, String> {
    use std::io::BufRead as _;
    if let Some(layer) = layers.next() {
        let decoded: Box<dyn Read + '_> = match layer.to_ascii_lowercase().as_str() {
            // MultiGz：多个 gzip member 首尾相接也是合法 gzip 流；每个 member 都
            // 校验尾部 CRC 与长度，截断即报错
            "gzip" | "x-gzip" => Box::new(flate2::bufread::MultiGzDecoder::new(&mut *reader)),
            // zlib 包装与裸 deflate 只能看头两字节区分（不能像 for_inspection 那样
            // 「失败再换一种」重试——输入是流，读过就回不去了）
            "deflate" => {
                // 流式输入的第一次 read 可能只有一个字节，不能据此把合法 zlib 错判成裸 deflate。
                let mut prefix = [0; 2];
                reader.read_exact(&mut prefix).map_err(|e| e.to_string())?;
                let zlib = looks_like_zlib(&prefix);
                let reader = Box::new(std::io::BufReader::new(
                    std::io::Cursor::new(prefix).chain(&mut *reader),
                ));
                Box::new(StrictInflate {
                    inner: reader,
                    state: flate2::Decompress::new(zlib),
                    done: false,
                })
            }
            "br" => Box::new(brotli_decompressor::Decompressor::new(
                &mut *reader,
                BROTLI_BUF,
            )),
            "zstd" => Box::new(
                ruzstd::decoding::StreamingDecoder::new(&mut *reader)
                    .map_err(|e| format!("invalid zstd frame header: {e}"))?,
            ),
            other => return Err(format!("unsupported content-encoding: {other}")),
        };
        let mut wrapped = std::io::BufReader::new(decoded);
        let written = decode_layers(&mut wrapped, layers, output, max_output)?;
        if !wrapped
            .fill_buf()
            .map_err(|e| format!("invalid coding trailer: {e}"))?
            .is_empty()
        {
            return Err("unexpected bytes after a coding layer".into());
        }
        // 解码输出已读完，还要检查编码输入。按块读取的解码器未必会自行取下一块。
        drop(wrapped);
        if !reader
            .fill_buf()
            .map_err(|e| format!("invalid coding trailer: {e}"))?
            .is_empty()
        {
            return Err("unexpected bytes after a coding layer".into());
        }
        return Ok(written);
    }
    // take(max+1)：多读 1 字节才能区分「恰好等于上限」与「已超限」
    let written = std::io::copy(&mut reader.take(max_output.saturating_add(1)), output)
        .map_err(|e| format!("decoding failed (data is corrupt or truncated): {e}"))?;
    if written > max_output {
        return Err(format!(
            "decoded output exceeds the {max_output}-byte limit"
        ));
    }
    Ok(written)
}

/// zlib 头判定（RFC 1950）：CM = 8（deflate）、CINFO ≤ 7、且 CMF·256 + FLG
/// 能被 31 整除。裸 deflate 流的头两字节几乎不可能同时满足三条。
fn looks_like_zlib(head: &[u8]) -> bool {
    match head {
        [cmf, flg, ..] => {
            cmf & 0x0F == 8 && cmf >> 4 <= 7 && (u16::from(*cmf) * 256 + u16::from(*flg)) % 31 == 0
        }
        _ => false,
    }
}

/// 严格的 deflate/zlib 解码器：flate2 的 Read 包装在输入耗尽时把「流未结束」
/// 也当成正常 EOF 返回（截断静默成功），这里直接驱动 `Decompress`，没见到
/// `StreamEnd` 就耗尽输入一律报 UnexpectedEof。
struct StrictInflate<R> {
    inner: R,
    state: flate2::Decompress,
    done: bool,
}

impl<R: std::io::BufRead> Read for StrictInflate<R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        if buf.is_empty() {
            return Ok(0);
        }
        loop {
            if self.done {
                // 私有读缓冲可能已从外层预取 member 之后的字节；释放它之前必须核对。
                if !self.inner.fill_buf()?.is_empty() {
                    return Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        "unexpected bytes after deflate stream",
                    ));
                }
                return Ok(0);
            }
            let input = self.inner.fill_buf()?;
            let eof = input.is_empty();
            let (in_before, out_before) = (self.state.total_in(), self.state.total_out());
            let status = self
                .state
                .decompress(input, buf, flate2::FlushDecompress::None)
                .map_err(|e| std::io::Error::new(std::io::ErrorKind::InvalidData, e))?;
            let consumed = (self.state.total_in() - in_before) as usize;
            let produced = (self.state.total_out() - out_before) as usize;
            self.inner.consume(consumed);
            if status == flate2::Status::StreamEnd {
                self.done = true;
                // 解码已产出的最后一块先交付；下一次读再等 HTTP EOF，不能让迟到的中断扣住此前的明文。
                if produced > 0 {
                    return Ok(produced);
                }
                continue;
            }
            if produced > 0 {
                return Ok(produced);
            }
            if eof {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::UnexpectedEof,
                    "truncated deflate stream",
                ));
            }
            // 有输入却既不消费也不产出：解码器卡死，报错而不是空转
            if consumed == 0 {
                return Err(std::io::Error::new(
                    std::io::ErrorKind::InvalidData,
                    "deflate decoder made no progress",
                ));
            }
        }
    }
}

/// 读完解码器的全部输出；截断流（磁盘模式的头部快照、上游中途断开）取已解出的
/// 前缀。无任何产出即视为解码失败——调用方回退原始字节。
fn decode_reader<R: Read>(reader: R) -> Option<Vec<u8>> {
    let mut out = Vec::new();
    // take(MAX+1)：多读 1 字节才能区分「恰好等于上限」与「已超限」
    let mut limited = reader.take(MAX_DECODED as u64 + 1);
    match limited.read_to_end(&mut out) {
        // 正常读完；或截断流但已解出部分内容——后者是磁盘模式与上游半途断开的常态
        Ok(_) => {}
        Err(_) if !out.is_empty() => {}
        Err(_) => return None,
    }
    if out.is_empty() || out.len() > MAX_DECODED {
        None
    } else {
        Some(out)
    }
}

/// 只有真实的编码层才需要解码，identity 和空层不改变字节。
fn has_coding(encoding: &str) -> bool {
    encoding
        .split(',')
        .map(str::trim)
        .any(|coding| !coding.is_empty() && !coding.eq_ignore_ascii_case("identity"))
}

/// 代理与离线试算共用的规则正文。没有编码时直接借用内存里的原件；绝不在
/// 有损 UTF-8、压缩体原始字节或预览片段上判定一次重试是否应该终止。
pub fn retry_body_text<'a>(
    encoding: &str,
    raw: &'a [u8],
    cancelled: impl Fn() -> bool,
) -> Option<std::borrow::Cow<'a, str>> {
    if raw.len() > MAX_DECODED || cancelled() {
        return None;
    }
    if !has_coding(encoding) {
        return std::str::from_utf8(raw)
            .ok()
            .map(std::borrow::Cow::Borrowed);
    }
    read_retry_body(encoding, raw, raw.len() as u64, cancelled).map(std::borrow::Cow::Owned)
}

/// 磁盘 spool 直接流进解码器，内存里只留一份明文。既要读完声明的字节数，
/// 也要确认所有编码层都正常结束；和预览不同，任一条件不成立就没有匹配依据。
pub fn read_retry_body(
    encoding: &str,
    input: impl Read,
    len: u64,
    cancelled: impl Fn() -> bool,
) -> Option<String> {
    if len > MAX_DECODED as u64 || cancelled() {
        return None;
    }
    struct Text<F> {
        bytes: Vec<u8>,
        cancelled: F,
    }
    impl<F: Fn() -> bool> std::io::Write for Text<F> {
        fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
            // 严格解码要多读一字节来区分恰好到顶与超限，不能让这一个字节
            // 触发 Vec 再扩一倍。客户端离开后也不再收集后面的块。
            if (self.cancelled)() || buf.len() > MAX_DECODED - self.bytes.len() {
                return Err(std::io::ErrorKind::BrokenPipe.into());
            }
            self.bytes.extend_from_slice(buf);
            Ok(buf.len())
        }
        fn flush(&mut self) -> std::io::Result<()> {
            Ok(())
        }
    }
    let mut input = input.take(len);
    let mut text = Text {
        bytes: Vec::with_capacity(if has_coding(encoding) {
            8192
        } else {
            len as usize
        }),
        cancelled,
    };
    decode_strict(encoding, &mut input, &mut text, MAX_DECODED as u64).ok()?;
    if input.limit() != 0 {
        return None;
    }
    String::from_utf8(text.bytes).ok()
}

/// 正文预览的总预算；先保留开头，剩余预算给结尾。
pub const PREVIEW_BYTES: usize = 1024 * 1024;
/// 预览中始终可见的前缀，独立于输入采用的编码与 spool 形式。
const PREVIEW_HEAD: usize = 64 * 1024;

/// 先保留 64 KiB 头，再用环形队列保留其余预算所能容纳的尾部。即使来自压缩流，
/// 总长也按解码后的字节计；中间丢掉的部分不分配内存，断开时阻塞线程在下一块退出。
struct Preview<F> {
    /// 前缀固定不动，保留序列的开头与协议标记。
    head: Vec<u8>,
    /// 滚动保存最近的字节，它与前缀合起来不超过 1 MiB。
    tail: std::collections::VecDeque<u8>,
    /// 解码后的总长，用来计算被跳过的字节，而非输入流长。
    count: u64,
    /// 请求被取消后不再扫描剩余输入。
    cancel: F,
}
impl<F: Fn(u64) -> bool> std::io::Write for Preview<F> {
    /// 只追加仍在头尾预算内的部分，向解码器确认整块已消费。
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        const TAIL: usize = PREVIEW_BYTES - PREVIEW_HEAD;
        self.count += buf.len() as u64;
        if (self.cancel)(self.count) {
            return Err(std::io::ErrorKind::BrokenPipe.into());
        }
        let first = (PREVIEW_HEAD - self.head.len()).min(buf.len());
        self.head.extend_from_slice(&buf[..first]);
        let rest = &buf[first..];
        let keep = rest.len().min(TAIL);
        self.tail
            .drain(..(self.tail.len() + keep).saturating_sub(TAIL));
        self.tail.extend(&rest[rest.len() - keep..]);
        Ok(buf.len())
    }
    /// 预览位于内存中，无需将任何数据刷回上游 spool。
    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// 尝试按完整编码表解码，最多扫描 8 MiB 明文。无效编码、损坏或超预算不妨碍投票：
/// 丢弃部分解码结果，从原始 spool 取头尾。超预算时不知道解码后的总长，不能把已解出的
/// 前缀当成完整预览或给出错误的截断字节数。
pub fn read_preview(
    reader: impl std::io::Read + std::io::Seek,
    len: u64,
    encoding: Option<&str>,
    cancel: impl Fn(u64) -> bool,
) -> Option<(Vec<u8>, u64, bool)> {
    read_preview_capped(reader, len, encoding, cancel, MAX_DECODED as u64)
}

fn read_preview_capped(
    mut reader: impl std::io::Read + std::io::Seek,
    len: u64,
    encoding: Option<&str>,
    cancel: impl Fn(u64) -> bool,
    max_decoded: u64,
) -> Option<(Vec<u8>, u64, bool)> {
    use std::io::SeekFrom;
    // 没有实际编码的响应可直接定位头尾，不必顺序读取被跳过的中间部分。
    let needs_decode = encoding.is_some_and(has_coding);
    let mut preview = Preview {
        head: Vec::new(),
        tail: Default::default(),
        count: 0,
        cancel,
    };
    if let Some(encoding) = encoding.filter(|_| needs_decode)
        && decode_strict(encoding, &mut reader, &mut preview, max_decoded).is_ok()
    {
        preview.head.extend(preview.tail);
        let skipped = preview.count - preview.head.len() as u64;
        return Some((preview.head, skipped, true));
    }
    if (preview.cancel)(preview.count) {
        return None;
    }
    drop(preview);
    let keep = len.min(PREVIEW_BYTES as u64) as usize;
    let head = PREVIEW_HEAD.min(keep);
    let mut raw = vec![0; keep];
    reader.rewind().ok()?;
    reader.read_exact(&mut raw[..head]).ok()?;
    let tail = keep - head;
    reader.seek(SeekFrom::Start(len - tail as u64)).ok()?;
    reader.read_exact(&mut raw[head..]).ok()?;
    Some((raw, len - keep as u64, encoding.is_some() && !needs_decode))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write as _;

    /// 测试样本：同时含 ASCII、中文与换行，覆盖多字节 UTF-8 的边界
    const SAMPLE: &str = "错误响应预览：404 Not Found\n<html><body>Not Found</body></html>\n";

    fn gzip(data: &[u8]) -> Vec<u8> {
        let mut enc = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
        enc.write_all(data).unwrap();
        enc.finish().unwrap()
    }

    fn brotli(data: &[u8]) -> Vec<u8> {
        // into_inner 会以 BROTLI_OPERATION_FINISH 收尾（否则流不完整）
        let mut enc = brotli::CompressorWriter::new(Vec::new(), 4096, 5, 22);
        enc.write_all(data).unwrap();
        enc.into_inner()
    }

    fn zstd(data: &[u8]) -> Vec<u8> {
        ruzstd::encoding::compress_to_vec(data, ruzstd::encoding::CompressionLevel::Fastest)
    }

    #[test]
    fn retry_body_requires_complete_text_within_both_limits() {
        let bytes = SAMPLE.as_bytes();
        assert!(matches!(
            retry_body_text("identity", bytes, || false),
            Some(std::borrow::Cow::Borrowed(SAMPLE))
        ));
        assert_eq!(retry_body_text("", b"", || false).as_deref(), Some(""));
        let compressed = brotli(&gzip(bytes));
        assert_eq!(
            retry_body_text("gzip, br", &compressed, || false).as_deref(),
            Some(SAMPLE)
        );
        assert!(read_retry_body("", bytes, bytes.len() as u64 + 1, || false).is_none());
        assert!(retry_body_text("", &[0xff], || false).is_none());
        assert!(retry_body_text("unknown", bytes, || false).is_none());
        assert!(retry_body_text("gzip", &gzip(bytes)[..11], || false).is_none());
        assert!(retry_body_text("gzip, br", &compressed, || true).is_none());
        let mut large = vec![b'a'; MAX_DECODED];
        assert_eq!(
            retry_body_text("gzip", &gzip(&large), || false)
                .unwrap()
                .len(),
            MAX_DECODED
        );
        large.push(b'b');
        assert!(retry_body_text("", &large, || false).is_none());
        assert!(retry_body_text("gzip", &gzip(&large), || false).is_none());
    }

    #[test]
    fn preview_budget_falls_back_to_raw_bytes_without_claiming_a_decoded_tail() {
        let raw = gzip(SAMPLE.as_bytes());
        let observed = std::cell::Cell::new(0);
        let preview = read_preview_capped(
            std::io::Cursor::new(&raw),
            raw.len() as u64,
            Some("gzip"),
            |count| {
                observed.set(count);
                false
            },
            12,
        );
        assert_eq!(observed.get(), 13, "读取第 13 字节即可判为超限");
        assert_eq!(preview, Some((raw.clone(), 0, false)));
        assert_eq!(
            read_preview_capped(
                std::io::Cursor::new(&raw),
                raw.len() as u64,
                Some("gzip"),
                |_| false,
                SAMPLE.len() as u64,
            ),
            Some((SAMPLE.as_bytes().to_vec(), 0, true)),
        );
        assert_eq!(
            read_preview_capped(
                std::io::Cursor::new(SAMPLE),
                SAMPLE.len() as u64,
                Some("identity"),
                |_| false,
                12,
            ),
            Some((SAMPLE.as_bytes().to_vec(), 0, true)),
        );
    }

    #[test]
    fn gzip_decodes_to_original() {
        let raw = gzip(SAMPLE.as_bytes());
        assert_ne!(raw, SAMPLE.as_bytes(), "样本应确实被压缩");
        let got = for_inspection(Some("gzip"), &raw).expect("gzip 应可解码");
        assert_eq!(String::from_utf8(got).unwrap(), SAMPLE);
    }

    #[test]
    fn encoding_name_is_case_insensitive_and_has_alias() {
        // HTTP 头值大小写不敏感；x-gzip 是 gzip 的历史别名
        let raw = gzip(SAMPLE.as_bytes());
        for name in ["GZIP", "Gzip", "x-gzip", "X-GZIP"] {
            let got = for_inspection(Some(name), &raw).unwrap_or_else(|| panic!("{name} 应可解码"));
            assert_eq!(String::from_utf8(got).unwrap(), SAMPLE);
        }
    }

    #[test]
    fn zlib_and_raw_deflate_both_decode() {
        // 规范说 deflate = zlib，但裸 deflate 实现广泛存在，两种都必须能解
        let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        z.write_all(SAMPLE.as_bytes()).unwrap();
        let zlib = z.finish().unwrap();

        let mut d = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
        d.write_all(SAMPLE.as_bytes()).unwrap();
        let raw_deflate = d.finish().unwrap();

        assert_ne!(zlib, raw_deflate, "两种 deflate 变体的字节应不同");
        for (label, data) in [("zlib", &zlib), ("raw", &raw_deflate)] {
            let got = for_inspection(Some("deflate"), data)
                .unwrap_or_else(|| panic!("{label} deflate 应可解码"));
            assert_eq!(String::from_utf8(got).unwrap(), SAMPLE, "{label}");
        }
    }

    #[test]
    fn brotli_decodes_to_original() {
        // 回归锚点：brotli **没有 magic number**，正是 2026-09-14 事故里
        // 「日志只剩 hex、连是压缩体都判断不出」的原因
        let raw = brotli(SAMPLE.as_bytes());
        let got = for_inspection(Some("br"), &raw).expect("brotli 应可解码");
        assert_eq!(String::from_utf8(got).unwrap(), SAMPLE);
    }

    #[test]
    fn zstd_decodes_to_original() {
        let raw = zstd(SAMPLE.as_bytes());
        let got = for_inspection(Some("zstd"), &raw).expect("zstd 应可解码");
        assert_eq!(String::from_utf8(got).unwrap(), SAMPLE);
    }

    #[test]
    fn layered_encodings_decode_in_reverse_order() {
        // `gzip, br` 语义：先 gzip 后 br，故解码须先 br 再 gzip
        let raw = brotli(&gzip(SAMPLE.as_bytes()));
        let got = for_inspection(Some("gzip, br"), &raw).expect("多层编码应可解码");
        assert_eq!(String::from_utf8(got).unwrap(), SAMPLE);
    }

    #[test]
    fn absent_or_identity_encoding_needs_no_decode() {
        // None / identity / 空白：本就不需要解码，返回 None 让调用方用原始字节
        for enc in [
            None,
            Some(""),
            Some("  "),
            Some("identity"),
            Some("IDENTITY"),
        ] {
            assert!(
                for_inspection(enc, SAMPLE.as_bytes()).is_none(),
                "{enc:?} 不应触发解码"
            );
        }
    }

    #[test]
    fn identity_layer_in_list_is_skipped() {
        // identity 是 no-op 层：它出现在逗号列表的任意位置都不该让整条链放弃。
        // 回归锚点——修复前 `identity, gzip` 会因 decode_one 的 `_ => None`
        // 连带 `?` 一起放弃解码，压缩体上的三项能力静默失效。
        let raw = gzip(SAMPLE.as_bytes());
        for enc in [
            "identity, gzip",
            "gzip, identity",
            "identity,gzip",
            "gzip,identity",
            "  identity , gzip ",
        ] {
            let got = for_inspection(Some(enc), &raw)
                .unwrap_or_else(|| panic!("{enc} 应可解码（identity 层应被跳过）"));
            assert_eq!(String::from_utf8(got).unwrap(), SAMPLE, "{enc}");
        }
        // 全是 identity（含尾随/前导逗号产生的空层）：等同无需解码，仍回退原始字节
        for enc in [
            "identity, identity",
            "IDENTITY,identity",
            "identity,",
            ",identity",
        ] {
            assert!(
                for_inspection(Some(enc), SAMPLE.as_bytes()).is_none(),
                "{enc} 全是 no-op 层，不应触发解码"
            );
        }
    }

    #[test]
    fn unknown_encoding_returns_none() {
        for enc in ["compress", "exotic-future-codec", ""] {
            assert!(
                for_inspection(Some(enc), SAMPLE.as_bytes()).is_none(),
                "{enc} 是未知编码，应回退原始字节"
            );
        }
    }

    #[test]
    fn undecodable_body_returns_none() {
        // 明文 body 配上虚假的 content-encoding：解码无产出 → None（回退原始字节，
        // 不能把垃圾当解码结果返回）
        for enc in ["gzip", "br", "zstd", "deflate"] {
            assert!(
                for_inspection(Some(enc), SAMPLE.as_bytes()).is_none(),
                "{enc}: 非压缩数据不应被当作解码成功"
            );
        }
    }

    #[test]
    fn truncated_stream_yields_decoded_prefix() {
        // 磁盘模式只喂 1 KiB 头部快照，且上游可能半途断开——此时应取已解出的
        // 前缀（预览够用），而不是整体判为失败
        let long = "错误响应预览与排障：".repeat(400);
        let compressed = gzip(long.as_bytes());
        let truncated = &compressed[..compressed.len() * 3 / 5];

        let got = for_inspection(Some("gzip"), truncated).expect("截断流应解出前缀");
        assert!(!got.is_empty(), "前缀不应为空");
        assert!(got.len() < long.len(), "截断流不应解出完整内容");
        // 按**字节**比较而非字符串：截断点落在多字节 UTF-8 字符中间是常态，
        // 前缀本就不保证是合法 UTF-8（调用方 preview_body 走 from_utf8_lossy，
        // 判定路径的 serde_json 解析失败即视为非错误体，均不受影响）
        assert_eq!(
            got,
            long.as_bytes()[..got.len()],
            "解出的前缀必须是原文的字节前缀（否则是错位解码）"
        );
    }

    #[test]
    fn decompression_bomb_is_refused() {
        // 解压炸弹：几百 KB 输入解出 9 MiB（> MAX_DECODED）。必须拒绝而不是
        // 把内存吃满——返回 None 让调用方用原始字节（hex 摘要）
        let bomb = gzip(&vec![0u8; MAX_DECODED + 1024 * 1024]);
        assert!(
            bomb.len() < 1024 * 1024,
            "测试前提：炸弹输入应远小于其输出（实际 {} 字节）",
            bomb.len()
        );
        assert!(
            for_inspection(Some("gzip"), &bomb).is_none(),
            "超过输出上限应拒绝解码"
        );
    }

    // ---- decode_strict：回放用的完整严格解码 ----

    fn strict(enc: &str, data: &[u8], max: u64) -> Result<Vec<u8>, String> {
        let mut out = Vec::new();
        let n = decode_strict(enc, data, &mut out, max)?;
        assert_eq!(n as usize, out.len(), "返回值应等于写出的字节数");
        Ok(out)
    }

    fn deflate_variants(data: &[u8]) -> (Vec<u8>, Vec<u8>) {
        let mut z = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::default());
        z.write_all(data).unwrap();
        let mut d = flate2::write::DeflateEncoder::new(Vec::new(), flate2::Compression::default());
        d.write_all(data).unwrap();
        (z.finish().unwrap(), d.finish().unwrap())
    }

    #[test]
    fn strict_decodes_every_supported_encoding_fully() {
        // 大于任何内部缓冲的样本（跨多个读块），验证流式解码完整无损
        let long = SAMPLE.repeat(5000);
        let (zlib, raw_deflate) = deflate_variants(long.as_bytes());
        let mut two_members = gzip(&long.as_bytes()[..1000]);
        two_members.extend(gzip(&long.as_bytes()[1000..]));
        for (enc, data) in [
            ("gzip", gzip(long.as_bytes())),
            ("x-gzip", gzip(long.as_bytes())),
            ("gzip", two_members),
            ("deflate", zlib),
            ("deflate", raw_deflate),
            ("br", brotli(long.as_bytes())),
            ("zstd", zstd(long.as_bytes())),
            ("gzip, br", brotli(&gzip(long.as_bytes()))),
            ("identity, gzip", gzip(long.as_bytes())),
            ("identity", long.as_bytes().to_vec()),
        ] {
            let got = strict(enc, &data, u64::MAX).unwrap_or_else(|e| panic!("{enc}: {e}"));
            assert!(got == long.as_bytes(), "{enc}: 解码结果与原文不符");
        }
    }

    /// 外层校验和正确也不能覆盖内层尾随的字节；合法编码在同一组合中照常解出。
    #[test]
    fn strict_checks_each_decoders_remaining_encoded_input() {
        let (zlib, raw) = deflate_variants(SAMPLE.as_bytes());
        for (enc, mut body) in [
            ("deflate", zlib),
            ("deflate", raw),
            ("br", brotli(SAMPLE.as_bytes())),
            ("zstd", zstd(SAMPLE.as_bytes())),
            ("gzip", gzip(SAMPLE.as_bytes())),
        ] {
            let layers = format!("{enc}, gzip");
            assert_eq!(
                strict(&layers, &gzip(&body), u64::MAX).unwrap(),
                SAMPLE.as_bytes()
            );
            body.extend_from_slice(b"remainder");
            assert!(strict(&layers, &gzip(&body), u64::MAX).is_err(), "{enc}");
            assert!(strict(enc, &body, u64::MAX).is_err(), "{enc}");
        }
    }

    #[test]
    fn strict_rejects_truncated_streams() {
        // 回放用解码绝不能把截断流的前缀当成功（for_inspection 恰恰相反）
        let long = SAMPLE.repeat(400);
        let (zlib, raw_deflate) = deflate_variants(long.as_bytes());
        for (enc, data) in [
            ("gzip", gzip(long.as_bytes())),
            ("deflate", zlib),
            ("deflate", raw_deflate),
            ("br", brotli(long.as_bytes())),
            ("zstd", zstd(long.as_bytes())),
        ] {
            let cut = &data[..data.len() * 3 / 5];
            assert!(strict(enc, cut, u64::MAX).is_err(), "{enc}: 截断流必须失败");
        }
    }

    #[test]
    fn strict_rejects_garbage_unknown_and_oversized() {
        for enc in ["gzip", "br", "zstd", "deflate"] {
            assert!(
                strict(enc, SAMPLE.as_bytes(), u64::MAX).is_err(),
                "{enc}: 非压缩数据必须失败"
            );
        }
        let err = strict("compress", SAMPLE.as_bytes(), u64::MAX).unwrap_err();
        assert!(err.contains("compress"), "{err}");
        // 输出上限：恰好等于上限通过，超出 1 字节失败
        let raw = gzip(SAMPLE.as_bytes());
        let len = SAMPLE.len() as u64;
        assert!(strict("gzip", &raw, len).is_ok());
        assert!(strict("gzip", &raw, len - 1).is_err());
    }

    #[test]
    fn exactly_at_limit_is_accepted() {
        // 边界：输出恰好等于上限时应接受（take(MAX+1) 的 +1 正是为此）
        let raw = gzip(&vec![0u8; MAX_DECODED]);
        let got = for_inspection(Some("gzip"), &raw).expect("恰好等于上限应接受");
        assert_eq!(got.len(), MAX_DECODED);
    }
}
