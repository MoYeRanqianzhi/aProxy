//! `cargo run --locked --release --no-default-features --example history_alloc`
//!
//! 单线程隔离历史的借入块路径：先备好 128 份记录与写者，一起喂入，再一起结束。
//! 每行一个独立的历史，输出整批向 Rust 分配器申请的次数、字节与两个时点的净增量。
//! 不含记录本身、输入和事后逐字节核验；不把申请量当驻留量，也不用插桩程序量吞吐。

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

fn main() {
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
