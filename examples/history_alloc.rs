//! `cargo run --locked --release --no-default-features --example history_alloc`
//!
//! 单线程隔离历史的借入块路径：先备好 128 份记录与写者，一起喂入，再一起结束。
//! 每行一个独立的历史，输出整批向 Rust 分配器申请的次数、字节与两个时点的净增量。
//! 不含记录本身、输入和事后逐字节核验；不把申请量当驻留量，也不用插桩程序量吞吐。
//! 追加 `-- --replay` 改量内存回放流，分开未读、首块后取消与读完三种情况。
//! `-- --disk-replay` 则量临时文件打开之后的读取，计入 Tokio 阻塞线程的分配。

use aproxy::history::{History, Part, Phase, Start};
use base64::Engine as _;
use std::alloc::{GlobalAlloc, Layout, System};
use std::sync::atomic::{AtomicUsize, Ordering::Relaxed};

#[global_allocator]
static HEAP: Counted = Counted;
struct Counted;
static ALLOCS: AtomicUsize = AtomicUsize::new(0);
static REALLOCS: AtomicUsize = AtomicUsize::new(0);
static REQUESTED: AtomicUsize = AtomicUsize::new(0);
static RELEASED: AtomicUsize = AtomicUsize::new(0);

// SAFETY: 只旁记成功的分配，指针、布局和大小原样交给 System。记账只用原子整数，
// 不递归分配、不解引用指针，也不改变零初始化或 realloc 失败时原内存的归属。
unsafe impl GlobalAlloc for Counted {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        let p = unsafe { System.alloc(layout) };
        if !p.is_null() {
            ALLOCS.fetch_add(1, Relaxed);
            REQUESTED.fetch_add(layout.size(), Relaxed);
        }
        p
    }

    unsafe fn alloc_zeroed(&self, layout: Layout) -> *mut u8 {
        let p = unsafe { System.alloc_zeroed(layout) };
        if !p.is_null() {
            ALLOCS.fetch_add(1, Relaxed);
            REQUESTED.fetch_add(layout.size(), Relaxed);
        }
        p
    }

    unsafe fn dealloc(&self, p: *mut u8, layout: Layout) {
        unsafe { System.dealloc(p, layout) };
        RELEASED.fetch_add(layout.size(), Relaxed);
    }

    unsafe fn realloc(&self, p: *mut u8, old: Layout, size: usize) -> *mut u8 {
        let p = unsafe { System.realloc(p, old, size) };
        if !p.is_null() {
            // 即使是原地伸缩也记一次新尺寸申请、一次旧尺寸释放，不推断实际搬了多少字节。
            REALLOCS.fetch_add(1, Relaxed);
            REQUESTED.fetch_add(size, Relaxed);
            RELEASED.fetch_add(old.size(), Relaxed);
        }
        p
    }
}

fn live() -> usize {
    REQUESTED.load(Relaxed) - RELEASED.load(Relaxed)
}

fn measure(len: usize, frame: usize) {
    let history = History::new(64, Default::default(), "bench".into());
    let data: Vec<u8> = (0..len).map(|i| (i % 251) as u8).collect();
    let records: Vec<_> = (1..=128)
        .map(|seq| {
            history.begin(
                seq,
                format!("bench-{seq}").into(),
                Start {
                    method: "POST",
                    path_and_query: "/",
                    headers: &http::HeaderMap::new(),
                    delivery: "forward",
                    phase: Phase::ReadingBody,
                },
            )
        })
        .collect();
    let mut writers: Vec<_> = records
        .iter()
        .map(|r| r.request_body(None).unwrap())
        .collect();
    let initial = live();
    let allocations = ALLOCS.load(Relaxed);
    let reallocations = REALLOCS.load(Relaxed);
    let requested = REQUESTED.load(Relaxed);
    for piece in data.chunks(frame) {
        for writer in &mut writers {
            writer.feed_copy(piece);
        }
    }
    let receiving = live() - initial;
    // drain 保留写者数组本身，否则结束时会扣掉测量开始之前就已经分配的空间。
    for writer in writers.drain(..) {
        writer.finish();
    }
    let retained = live() - initial;
    let allocations = ALLOCS.load(Relaxed) - allocations;
    let reallocations = REALLOCS.load(Relaxed) - reallocations;
    let requested = REQUESTED.load(Relaxed) - requested;

    assert_eq!(history.body_bytes(), (records.len() * len) as u64);
    for i in 1..=records.len() {
        let json = history
            .read_body_json(&format!("bench-{i}"), Part::Request, 0, 0, len as u64)
            .unwrap();
        let body: serde_json::Value = serde_json::from_str(&json).unwrap();
        assert_eq!(body["complete"], true);
        let bytes = base64::engine::general_purpose::STANDARD
            .decode(body["data_b64"].as_str().unwrap())
            .unwrap();
        assert_eq!(bytes, data);
    }
    println!(
        "{}",
        serde_json::json!({
            "bytes": len, "frame": frame, "verified": records.len(), "alloc": allocations,
            "realloc": reallocations, "requested": requested, "receiving": receiving, "retained": retained,
        })
    );
}

/// 只测已收齐的内存体。从创建流到丢弃都在同一线程，内存流无需启动异步运行时。
/// 不保留输入的第二个引用，否则会把第一次切片需要的共享计数提前算到测量窗口以外。
fn replay(len: usize, capacity: usize, take: Option<usize>) {
    use aproxy::proxy::SpooledBody;
    use futures_util::{FutureExt as _, StreamExt as _};

    let empty = live();
    let mut data = Vec::with_capacity(capacity);
    data.extend((0..len).map(|i| (i % 251) as u8));
    let mut body = SpooledBody::Memory(data.into());
    let base = body.memory_bytes().as_ptr();
    let initial = live();
    let allocations = ALLOCS.load(Relaxed);
    let reallocations = REALLOCS.load(Relaxed);
    let requested = REQUESTED.load(Relaxed);
    let mut stream = body.into_stream().now_or_never().unwrap().unwrap();
    let built = live() - initial;
    assert!(body.is_empty());
    let frames = len.div_ceil(8192);
    let mut read = 0;
    for i in 0..take.unwrap_or(frames) {
        assert_eq!(stream.size_hint(), (frames - i, Some(frames - i)));
        let part = stream.next().now_or_never().unwrap().unwrap().unwrap();
        assert_eq!(part.len(), (len - read).min(8192));
        assert_eq!(part.as_ptr(), base.wrapping_add(read));
        assert!(
            part.iter()
                .copied()
                .eq((read..read + part.len()).map(|j| (j % 251) as u8))
        );
        read += part.len();
    }
    if take.is_none() {
        assert_eq!(read, len);
        assert_eq!(stream.size_hint(), (0, Some(0)));
        assert!(stream.next().now_or_never().unwrap().is_none());
    }
    drop(stream);
    drop(body);
    // 取消时也要归还输入、流和所有还没发出的切片，包括尚未开始读的情况。
    assert_eq!(live(), empty);
    let allocations = ALLOCS.load(Relaxed) - allocations;
    let reallocations = REALLOCS.load(Relaxed) - reallocations;
    let requested = REQUESTED.load(Relaxed) - requested;
    println!(
        "{}",
        serde_json::json!({
            "bytes": len, "capacity": capacity, "take": take, "verified_bytes": read,
            "alloc": allocations, "realloc": reallocations, "requested": requested, "built": built,
        })
    );
}

/// 同时只有一个读者。文件已写好并打开，测量窗口包括首次读取、Pending 后的重新轮询和
/// 关闭清理；阻塞线程是否抢先完成会影响 Pending 次数，所以保留每轮计数，不推算固定值。
async fn disk_replay(len: usize, cancel: bool) {
    use aproxy::proxy::SpooledBody;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("response.spooltmp");
    let data: Vec<u8> = (0..len).map(|i| (i % 251) as u8).collect();
    std::fs::write(&path, &data).unwrap();
    let mut body = SpooledBody::Disk {
        path: path.clone(),
        len: len as u64,
    };
    let mut stream = body.into_stream().await.unwrap();
    let (mut pending, mut frames, mut read) = (0usize, 0usize, 0usize);
    let allocations = ALLOCS.load(Relaxed);
    let reallocations = REALLOCS.load(Relaxed);
    let requested = REQUESTED.load(Relaxed);
    while let Some(frame) = std::future::poll_fn(|cx| {
        let next = stream.as_mut().poll_next(cx);
        pending += usize::from(next.is_pending());
        next
    })
    .await
    {
        let part = frame.unwrap();
        assert!(!part.is_empty() && part.len() <= 64 * 1024);
        assert_eq!(part, &data[read..read + part.len()]);
        read += part.len();
        frames += 1;
        if cancel {
            break;
        }
    }
    drop(stream);
    let allocations = ALLOCS.load(Relaxed) - allocations;
    let reallocations = REALLOCS.load(Relaxed) - reallocations;
    let requested = REQUESTED.load(Relaxed) - requested;
    assert!(!path.try_exists().unwrap());
    if cancel {
        assert!(frames == 1 && read < len);
    } else {
        assert_eq!(read, len);
    }
    println!(
        "{}",
        serde_json::json!({
            "bytes": len, "cancel": cancel, "verified_bytes": read, "frames": frames,
            "pending": pending, "alloc": allocations, "realloc": reallocations, "requested": requested,
        })
    );
}

fn main() {
    if let Some(mode) = std::env::args().nth(1) {
        if mode == "--disk-replay" {
            let rt = tokio::runtime::Builder::new_current_thread()
                .max_blocking_threads(1)
                .build()
                .unwrap();
            for len in [65536, 1024 * 1024 + 1, 4 * 1024 * 1024 + 8193] {
                rt.block_on(disk_replay(len, false));
            }
            rt.block_on(disk_replay(1024 * 1024 + 1, true));
            return;
        }
        assert_eq!(mode, "--replay");
        for len in [0, 1, 8192, 8193, 315443, 1024 * 1024] {
            replay(len, len, None);
        }
        // 既测容量正好的输入，也测追加时容量长到下一档、有尾部空闲的缓冲。
        for (len, capacity) in [(315443, 524288), (1024 * 1024, 1024 * 1024)] {
            replay(len, capacity, Some(0));
            replay(len, capacity, Some(1));
            if capacity != len {
                replay(len, capacity, None);
            }
        }
        return;
    }
    for (len, frame) in [
        (1, 1),
        (1024, 1024),
        (1024, 512),
        (1024, 1),
        (8192, 8192),
        (65536, 1024),
        (65536, 65536),
        (315443, 15400),
    ] {
        measure(len, frame);
    }
}
