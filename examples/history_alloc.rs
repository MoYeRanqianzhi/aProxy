//! `cargo run --locked --release --no-default-features --example history_alloc`
//!
//! 单线程隔离历史的借入块路径：先备好 128 份记录与写者，一起喂入，再一起结束。
//! 每行一个独立的历史，输出整批向 Rust 分配器申请的次数、字节与两个时点的净增量。
//! 不含记录本身、输入和事后逐字节核验；不把申请量当驻留量，也不用插桩程序量吞吐。
//! 追加 `-- --replay` 改量内存回放流，分开未读、首块后取消与读完三种情况。
//! `-- --disk-replay` 则量临时文件打开之后的读取，计入 Tokio 阻塞线程的分配。
//! `-- --http plain` 或 `-- --http response` 量单独进程里的 HTTP 数据面。另构建同目录下的
//! loadgen、mock_upstream 和 format-echo；每轮给一个全新的绝对路径 APROXY_HOME，NO_PROXY=*。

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

/// 模拟上游、压测端与 format 各跑在独立进程，不把它们的堆记到代理账上。代理用正式的
/// HTTP 服务循环，预热至历史满员之后取一批申请量；计入启动和等待这批压测端的一次性开销。
async fn http_round(mode: &str) {
    use aproxy::{config::Config, proxy::AppState};
    use futures_util::FutureExt;
    use std::process::Stdio;
    use tokio::{io::AsyncBufReadExt, process::Command};

    let home = std::path::PathBuf::from(std::env::var_os("APROXY_HOME").unwrap());
    assert!(home.is_absolute() && home.read_dir().unwrap().next().is_none());
    assert_eq!(std::env::var("NO_PROXY").unwrap(), "*");
    assert!(!std::env::vars_os().any(|(k, _)| k.to_string_lossy().starts_with("ECHO_")));
    let exe = std::env::current_exe().unwrap();
    let tool = |name: &str| exe.with_file_name(format!("{name}{}", std::env::consts::EXE_SUFFIX));
    let mut mock = Command::new(tool("mock_upstream"))
        .arg("0")
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn()
        .unwrap();
    let mut banner = String::new();
    tokio::io::BufReader::new(mock.stderr.take().unwrap())
        .read_line(&mut banner)
        .await
        .unwrap();
    let port: u16 = banner
        .trim()
        .strip_prefix("mock-upstream listening on 127.0.0.1:")
        .unwrap()
        .parse()
        .unwrap();
    let mut cfg = Config {
        listen_addr: "127.0.0.1:0".into(),
        base_url: format!("http://127.0.0.1:{port}"),
        ..Default::default()
    };
    let events = home.join("events");
    let stages: &[&str] = match mode {
        "plain" => &[],
        "request" => &["request"],
        "response" => &["response"],
        "request-decide-response" => &["request", "decide", "response"],
        _ => panic!("unknown HTTP workload"),
    };
    if !stages.is_empty() {
        let (file, diags) = aproxy::config::file::parse(
            &format!(
                "[[format]]\nname='bench'\ncommand='echo'\nstages={stages:?}\nargs=['digest-only']\nprocess='persistent'\npool_max=1\nenv={{ ECHO_DECIDE_SUCCESS='1' }}"
            ),
            &home.join("config.toml"),
        );
        assert!(diags.is_empty());
        cfg.formats = file.format.unwrap();
        cfg.formats[0].command = tool("format-echo").to_str().unwrap().into();
        cfg.formats[0]
            .env
            .insert("ECHO_OBSERVE".into(), events.to_str().unwrap().into());
    }
    let listener = tokio::net::TcpListener::bind(&cfg.listen_addr)
        .await
        .unwrap();
    let target = format!("http://{}", listener.local_addr().unwrap());
    let state = AppState::new(cfg.normalized());
    state.handshake_formats().await.unwrap();
    let (stop, stopped) = tokio::sync::oneshot::channel();
    let server = tokio::spawn(async move {
        let app = aproxy::proxy::router(state.clone());
        state
            .serve_until_stopped(listener, app, async { stopped.await.unwrap() }.shared())
            .await
    });
    const WARMUP: usize = 1_024;
    const N: usize = 2_048;
    let mut counts = [0; 3];
    for n in [WARMUP, N] {
        let mut load = Command::new(tool("loadgen"));
        load.args([
            "--target",
            &target,
            "--small",
            "-c",
            "4",
            "-n",
            &n.to_string(),
            "--timeout-secs",
            "15",
        ])
        .kill_on_drop(true);
        let before = [&ALLOCS, &REALLOCS, &REQUESTED].map(|v| v.load(Relaxed));
        let output = load.output().await.unwrap();
        for (i, value) in [&ALLOCS, &REALLOCS, &REQUESTED].iter().enumerate() {
            counts[i] = value.load(Relaxed) - before[i];
        }
        assert!(output.status.success());
        let result: serde_json::Value = serde_json::from_slice(&output.stdout).unwrap();
        assert_eq!(result["ok"], n);
        assert_eq!(result["failed"], 0);
        assert_eq!(result["bytes_rx_mb"], n as f64 / 1024.0);
    }
    stop.send(()).unwrap();
    assert!(!server.await.unwrap());
    let total = reqwest::get(format!("http://127.0.0.1:{port}/bench/count"))
        .await
        .unwrap()
        .text()
        .await
        .unwrap();
    assert_eq!(total, (WARMUP + N).to_string());
    mock.kill().await.unwrap();
    // 只量申请，不量耗时。由子进程另记小型观察行，事后核验同一进程、连续序号和正常退役，
    // 防止无变化回信与实际跳过了整层的结果看起来一样。
    if !stages.is_empty() {
        let log = std::fs::read_to_string(events).unwrap();
        let mut records = log
            .lines()
            .map(|s| serde_json::from_str::<serde_json::Value>(s).unwrap());
        let hello = records.next().unwrap();
        assert_eq!(hello["event"], "hello");
        assert_eq!(hello["seq"], 0);
        // 四路请求的帧可以交错，序号在整个会话上连续，次数按阶段分别核对。
        let mut seen = vec![0; stages.len()];
        for seq in 1..=(WARMUP + N) * stages.len() {
            let record = records.next().unwrap();
            assert_eq!(record["pid"], hello["pid"]);
            assert_eq!(record["seq"], seq);
            let i = stages.iter().position(|s| record["event"] == *s).unwrap();
            seen[i] += 1;
        }
        assert!(seen.into_iter().all(|n| n == WARMUP + N));
        let eof = records.next().unwrap();
        assert_eq!(eof["event"], "eof");
        assert_eq!(eof["pid"], hello["pid"]);
        assert!(records.next().is_none());
    }
    println!(
        "{}",
        serde_json::json!({
            "http": mode, "warmup": WARMUP, "verified": N, "frames": N * stages.len(),
            "alloc": counts[0], "realloc": counts[1], "requested": counts[2],
        })
    );
}

fn main() {
    if let Some(mode) = std::env::args().nth(1) {
        if mode == "--http" {
            tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap()
                .block_on(async {
                    tokio::time::timeout(
                        std::time::Duration::from_secs(60),
                        http_round(&std::env::args().nth(2).unwrap()),
                    )
                    .await
                    .unwrap();
                });
            return;
        }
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
