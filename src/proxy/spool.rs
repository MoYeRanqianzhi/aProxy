//! 响应缓冲（spool）：内存 / 磁盘双模缓冲、磁盘回放流、提交后解码用的溢写写端。

use super::*;

/// 尚未交付的 spool 临时文件路径：Drop 时删除文件。缓冲在收集途中被丢弃的
/// 一切路径——客户端断开让在途的 forward_once future 整体被 drop、TooLarge、
/// 读取中断、写盘失败——都经此清理，不留半截 `.spooltmp` 等到下次启动才回收；
/// 正常收尾经 `into_path` 把路径交给 `SpooledBody`（文件从此由它负责）。
///
/// 删除时写句柄可能仍在 tokio 阻塞池的在途写操作里持有：Rust 标准库在 Windows
/// 上以 FILE_SHARE_DELETE 打开文件，删除照样成功（最后一个句柄关闭时文件消失），
/// unix 上 unlink 本就不受打开句柄影响。
pub(crate) struct SpoolPath(pub(crate) PathBuf);

impl SpoolPath {
    /// 在建文件的阻塞任务里接管删除责任。等待方即使在任务排队时就被取消，任务仍会
    /// 执行；无人领取的结果先关句柄再删文件，不能让等待方提前删一个还不存在的路径。
    pub(crate) async fn create(path: PathBuf) -> std::io::Result<(tokio::fs::File, Self)> {
        tokio::task::spawn_blocking(move || {
            let file = std::fs::File::create(&path)?;
            Ok((tokio::fs::File::from_std(file), Self(path)))
        })
        .await?
    }

    /// 交出路径并解除删除责任（取走后自身成空路径，Drop 不再删）
    pub(crate) fn into_path(mut self) -> PathBuf {
        std::mem::take(&mut self.0)
    }
}

impl Drop for SpoolPath {
    fn drop(&mut self) {
        if !self.0.as_os_str().is_empty() {
            let _ = std::fs::remove_file(&self.0);
        }
    }
}

/// 响应 spool 缓冲：内存累积，超 `RESIDENT_LIMIT` 溢写磁盘。
/// 完成后统一为 `SpooledBody` 消费（判定/回放）；中途丢弃时磁盘文件经
/// `SpoolPath` 的 Drop 删除。
pub(super) enum SpoolBuffer {
    Memory(Vec<u8>),
    Disk {
        // 字段顺序即 drop 顺序：先关写句柄，再由 SpoolPath 删文件
        file: tokio::fs::File,
        path: SpoolPath,
        len: u64,
    },
    /// 收集中途写盘失败：内部状态不可用，forward_once 以 SpoolFailed 终态返回
    /// （本地磁盘故障与上游无关，重试无意义）
    Poisoned,
}

impl SpoolBuffer {
    pub(super) fn len(&self) -> u64 {
        match self {
            SpoolBuffer::Memory(mem) => mem.len() as u64,
            SpoolBuffer::Disk { len, .. } => *len,
            SpoolBuffer::Poisoned => 0,
        }
    }

    /// 收集完成：内存 → SpooledBody::Memory（重试判定走整体扫描旧路径，
    /// disk_scan=None）；磁盘 → flush 后关写句柄产出 SpooledBody::Disk +
    /// （增量扫描结论, 头部快照）。消费 scanner。
    ///
    /// Err = 磁盘模式收尾 flush 失败（磁盘满/IO 故障），调用方按 SpoolFailed
    /// 处理；半截文件已在此删除。
    pub(super) async fn finish(
        self,
        scanner: StreamErrorScanner,
    ) -> Result<(SpooledBody, Option<(bool, Vec<u8>)>), String> {
        match self {
            SpoolBuffer::Memory(mem) => Ok((SpooledBody::Memory(Bytes::from(mem)), None)),
            SpoolBuffer::Disk {
                mut file,
                path,
                len,
            } => {
                // drop 前必须 flush：tokio File 的 poll_write 把写操作派发到阻塞池后
                // **立刻**报 Ok，真实写入结果只在下一次 write/flush 时浮现——前面
                // 各块的错误会被后一块的 write_all 捕获（走 Poisoned），但**最后
                // 一块**之后再没有写操作，不 flush 就 drop 会把它的错误连同未完成
                // 的写一起吞掉，把写盘错误拖到回放时才发现。内存→磁盘切换块
                // 恰是最后一块时同理——切换后本变体就是 Disk，同样由这里兜住。
                // flush 只把写推进 OS（不等物理落盘），与 read_request_body 同款。
                if let Err(e) = file.flush().await {
                    drop(file); // 先关句柄，再由 SpoolPath 的 Drop 删半截文件
                    drop(path);
                    return Err(format!("Could not flush the disk spool: {e}"));
                }
                drop(file); // 关写句柄，头部快照以只读重新打开
                let head = match tokio::fs::File::open(&path.0).await {
                    Ok(mut f) => {
                        let mut buf = vec![0u8; 1024];
                        match f.read(&mut buf).await {
                            Ok(n) => {
                                buf.truncate(n);
                                buf
                            }
                            Err(_) => Vec::new(),
                        }
                    }
                    Err(_) => Vec::new(),
                };
                let error = scanner.finish();
                Ok((
                    SpooledBody::Disk {
                        path: path.into_path(),
                        len,
                    },
                    Some((error, head)),
                ))
            }
            // 不可达：Poisoned 在 forward_once 收集循环中提前返回。防御性产出
            // 空 body 成功（与磁盘判定缺失同样按不重试处理，服务不因内部
            // 不变量被破坏而失能）
            SpoolBuffer::Poisoned => {
                Ok((SpooledBody::Memory(Bytes::new()), Some((false, Vec::new()))))
            }
        }
    }
}

/// 收集一段响应体到 SpoolBuffer（内存累积 + 溢写磁盘）。
/// 磁盘不可用（目录创建失败/写失败）时回退纯内存继续收集——磁盘满不应使
/// 代理失能，最多退化为内存模式；唯有「已落盘后中途写失败」才 Poisoned。
pub(super) async fn spool_chunk(buf: &mut SpoolBuffer, chunk: &[u8], spool_dir: Option<&Path>) {
    match buf {
        SpoolBuffer::Memory(mem) => {
            if mem.len() + chunk.len() <= RESIDENT_LIMIT {
                mem.extend_from_slice(chunk);
                return;
            }
            // 超阈值：已有内存迁移到磁盘；磁盘不可用则留在内存（退化）
            let Some(dir) = spool_dir else {
                mem.extend_from_slice(chunk);
                return;
            };
            // 文件一创建就交给 SpoolPath 守卫：下面两次 write_all（含 1 MiB 的
            // 内存前缀）期间本 future 随时可能被 drop（客户端断开），守卫保证
            // 迁移中途的半截文件同样被删
            let path = dir.join(format!(
                "spool-{}-{}.spooltmp",
                std::process::id(),
                unique_seq()
            ));
            match SpoolPath::create(path).await {
                Ok((mut file, path)) => {
                    if file.write_all(mem).await.is_ok() && file.write_all(chunk).await.is_ok() {
                        let len = (mem.len() + chunk.len()) as u64;
                        *buf = SpoolBuffer::Disk { file, path, len };
                        return;
                    }
                    // 写失败：文件句柄已创建但内容不完整，删除（关句柄后守卫
                    // 随作用域结束删文件）；保持 Memory 退化
                    //（create 成功 write 失败极罕见，但半截文件绝不能留下）
                    drop(file);
                    mem.extend_from_slice(chunk);
                }
                Err(_) => mem.extend_from_slice(chunk),
            }
        }
        SpoolBuffer::Disk { file, len, .. } => {
            // 已落盘后写失败：进程内 spool 无法回退（数据已在盘上），只能
            // Poisoned。被替换掉的 Disk 变体随之 drop：先关句柄、再删半截文件
            if file.write_all(chunk).await.is_err() {
                *buf = SpoolBuffer::Poisoned;
                return;
            }
            *len += chunk.len() as u64;
        }
        SpoolBuffer::Poisoned => {}
    }
}

/// 临时文件名唯一序号：进程内单调即可（同进程不重名；跨进程由 pid 区分）
pub(crate) fn unique_seq() -> u64 {
    use std::sync::atomic::AtomicU64;
    static SEQ: AtomicU64 = AtomicU64::new(0);
    SEQ.fetch_add(1, AtomicOrdering::Relaxed)
}

/// 完整收集后的响应体：消费方式统一（判定 + 回放），磁盘模式自带 Drop 清理
pub enum SpooledBody {
    Memory(Bytes),
    Disk { path: PathBuf, len: u64 },
}

impl Drop for SpooledBody {
    fn drop(&mut self) {
        if let SpooledBody::Disk { path, .. } = self {
            // 消费式回放接管文件后 path 已被置空，此处只删「未消费即丢弃」的
            // （重试 continue / TooLarge 判定后 / 客户端断开）
            if !path.as_os_str().is_empty()
                && let Err(e) = std::fs::remove_file(&*path)
            {
                tracing::warn!(error = %e, path = %path.display(), "Could not remove the temporary spool file");
            }
            *path = PathBuf::new();
        }
    }
}

impl SpooledBody {
    pub fn len(&self) -> u64 {
        match self {
            SpooledBody::Memory(b) => b.len() as u64,
            SpooledBody::Disk { len, .. } => *len,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// 内存模式的字节视图（整体判定用）。仅内存模式调用——磁盘模式的判定
    /// 走增量扫描结论（forward_once 的 disk_scan 字段）。
    pub fn memory_bytes(&self) -> &[u8] {
        match self {
            SpooledBody::Memory(b) => b,
            SpooledBody::Disk { .. } => &[],
        }
    }

    /// 摘出内存字节（Drop 语义下的安全消费：经 &mut swap，不走字段 move）。
    /// 磁盘模式返回空（调用方保证不会走到）。
    pub(super) fn take_memory(&mut self) -> Bytes {
        match self {
            SpooledBody::Memory(b) => std::mem::take(b),
            SpooledBody::Disk { .. } => Bytes::new(),
        }
    }

    /// 回放流：内存按 8 KiB 零拷贝切块；磁盘流式读 64 KiB 块，EOF/Drop 时
    /// 删除临时文件。读取失败产出 Err（本地磁盘故障，回放中断）。
    pub async fn into_stream(
        &mut self,
    ) -> std::io::Result<futures_util::stream::BoxStream<'static, std::io::Result<Bytes>>> {
        match self {
            SpooledBody::Memory(b) => Ok(MemorySpoolStream(std::mem::take(b)).boxed()),
            SpooledBody::Disk { path, len } => {
                // 打开和检查同一只句柄，合在一次阻塞任务里。两次 I/O 都可能失败或被取消，
                // 直到交给流之前仍由 SpooledBody 删文件，不能先把路径移入任务。
                let name = path.clone();
                let remaining = *len;
                let file = tokio::task::spawn_blocking(move || -> std::io::Result<_> {
                    let file = std::fs::File::open(name)?;
                    if file.metadata()?.len() < remaining {
                        return Err(std::io::ErrorKind::UnexpectedEof.into());
                    }
                    Ok(file)
                })
                .await??;
                Ok(DiskSpoolStream {
                    read: DiskRead::Idle(file),
                    path: SpoolPath(std::mem::take(path)),
                    remaining,
                }
                .boxed())
            }
        }
    }
}

/// 内存回放流只持有尚未发出的部分。下游要下一块时才切，不为每个 8 KiB 预先分配一个
/// 切片描述符。切片共享整份 spool 的底层分配，最后一块直接接手剩余字节的所有权。
pub(super) struct MemorySpoolStream(pub(super) Bytes);

const MEMORY_CHUNK: usize = 8 * 1024;

impl Stream for MemorySpoolStream {
    type Item = std::io::Result<Bytes>;

    fn poll_next(
        mut self: std::pin::Pin<&mut Self>,
        _: &mut std::task::Context<'_>,
    ) -> Poll<Option<Self::Item>> {
        let n = self.0.len().min(MEMORY_CHUNK);
        Poll::Ready((n != 0).then(|| Ok(self.0.split_to(n))))
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        // Stream 报的是剩余块数，不是字节数；部分消费后仍能算出精确值。
        let frames = self.0.len().div_ceil(MEMORY_CHUNK);
        (frames, Some(frames))
    }
}

/// 同一时刻只有一只文件句柄，或者在流上等下游要下一块，或者由读任务持有。
/// 阻塞线程直接填最终交付的缓冲，Pending 和重复轮询既不分配块，也不提前读下一块。
enum DiskRead {
    Idle(std::fs::File),
    Reading(tokio::task::JoinHandle<std::io::Result<(std::fs::File, Bytes)>>),
    Done,
}

struct DiskSpoolStream {
    // 按字段顺序先释放读端，再由 SpoolPath 清理临时文件。
    read: DiskRead,
    path: SpoolPath,
    remaining: u64,
}

impl DiskSpoolStream {
    /// 读到结尾或错误就清理，不等流本身被丢弃。删除失败时 SpoolPath 还能再试一次；
    /// 删除成功或原文件已不存在时，不能在 Drop 里再删除后来占用同一路径的文件。
    fn finish(&mut self) {
        self.read = DiskRead::Done;
        match std::fs::remove_file(&self.path.0) {
            Ok(()) => self.path.0.clear(),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => self.path.0.clear(),
            Err(_) => {}
        }
    }
}

impl Drop for DiskSpoolStream {
    fn drop(&mut self) {
        // 尚在队列中的读取可以取消。若已开始，句柄可能晚于流关闭，删除语义同 SpoolPath。
        if let DiskRead::Reading(task) = &self.read {
            task.abort();
        }
    }
}

impl Stream for DiskSpoolStream {
    type Item = Result<Bytes, std::io::Error>;
    fn poll_next(
        self: std::pin::Pin<&mut Self>,
        cx: &mut std::task::Context<'_>,
    ) -> Poll<Option<Self::Item>> {
        let this = self.get_mut();
        let mut task = match std::mem::replace(&mut this.read, DiskRead::Done) {
            DiskRead::Idle(file) if this.remaining == 0 => {
                drop(file);
                this.finish();
                return Poll::Ready(None);
            }
            DiskRead::Idle(mut file) => {
                // 只读记录的长度，文件即使变长也不能把额外字节发给客户端。
                let want = this.remaining.min(64 * 1024) as usize;
                tokio::task::spawn_blocking(move || {
                    use std::io::Read as _;
                    let mut buf = vec![0; want];
                    let n = loop {
                        match file.read(&mut buf) {
                            Err(e) if e.kind() == std::io::ErrorKind::Interrupted => continue,
                            // 文件在检查长度之后仍可能被截短。它不是 HTTP 消息的正常结尾。
                            Ok(0) => return Err(std::io::ErrorKind::UnexpectedEof.into()),
                            result => break result?,
                        }
                    };
                    buf.truncate(n);
                    Ok((file, Bytes::from(buf.into_boxed_slice())))
                })
            }
            DiskRead::Reading(task) => task,
            DiskRead::Done => return Poll::Ready(None),
        };
        let read = match std::pin::Pin::new(&mut task).poll(cx) {
            Poll::Pending => {
                this.read = DiskRead::Reading(task);
                return Poll::Pending;
            }
            Poll::Ready(Ok(result)) => result,
            Poll::Ready(Err(error)) => Err(error.into()),
        };
        match read {
            Ok((file, part)) => {
                this.remaining -= part.len() as u64;
                this.read = DiskRead::Idle(file);
                Poll::Ready(Some(Ok(part)))
            }
            Err(error) => {
                this.finish();
                Poll::Ready(Some(Err(error)))
            }
        }
    }
}

/// 同步溢写写入器（在阻塞线程里写解码结果）：先写内存，超 `RESIDENT_LIMIT` 且
/// 有 spool 目录时整体迁到磁盘临时文件——与响应 spool 同一阈值与命名；中途
/// 失败或被放弃时由 `SpoolPath` 删除半截文件。
pub(crate) enum SpillWriter {
    Memory {
        buf: Vec<u8>,
        dir: Option<PathBuf>,
    },
    Disk {
        // 字段顺序即 drop 顺序：先关句柄，再由 SpoolPath 删文件
        file: std::fs::File,
        path: SpoolPath,
        len: u64,
    },
}

impl std::io::Write for SpillWriter {
    fn write(&mut self, data: &[u8]) -> std::io::Result<usize> {
        match self {
            Self::Memory { buf, dir } => match dir {
                Some(dir) if buf.len() + data.len() > RESIDENT_LIMIT => {
                    let path = SpoolPath(dir.join(format!(
                        "spool-{}-{}.spooltmp",
                        std::process::id(),
                        unique_seq()
                    )));
                    let mut file = std::fs::File::create(&path.0)?;
                    file.write_all(buf)?;
                    file.write_all(data)?;
                    let len = (buf.len() + data.len()) as u64;
                    *self = Self::Disk { file, path, len };
                }
                _ => buf.extend_from_slice(data),
            },
            Self::Disk { file, len, .. } => {
                file.write_all(data)?;
                *len += data.len() as u64;
            }
        }
        Ok(data.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Self::Memory { .. } => Ok(()),
            Self::Disk { file, .. } => file.flush(),
        }
    }
}

impl SpillWriter {
    pub(crate) fn into_body(self) -> std::io::Result<SpooledBody> {
        use std::io::Write as _;
        Ok(match self {
            Self::Memory { buf, .. } => SpooledBody::Memory(Bytes::from(buf)),
            Self::Disk {
                mut file,
                path,
                len,
            } => {
                file.flush()?;
                drop(file);
                SpooledBody::Disk {
                    path: path.into_path(),
                    len,
                }
            }
        })
    }
}
