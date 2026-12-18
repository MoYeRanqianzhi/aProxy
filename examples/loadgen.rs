//! 压测客户端：向 aproxy 打 N 路并发流式请求，全部接收至结束（流式丢弃），
//! 输出吞吐/延迟/错误统计。
//!
//! 大请求体用 Bytes 共享，流式响应逐块丢弃。客户端保留的是每次测量的时间和错误，
//! 不随收发的正文总量增长。逐请求计时并统计延迟分位数与总吞吐。
//! `--small` 改用 mock_upstream 的 1 KiB 回显，核对每份正文和序号；`--rate` 按固定到达率
//! 发出 `-n` 个请求，把未能按时发出的排队时间也记入延迟，并按计划窗口报告已开始和已
//! 完成的数量，不拿降载后的低延迟或停发之后的排空当作能跟上到达率的证据。

use bytes::Bytes;
use std::{
    sync::Arc,
    time::{Duration, Instant},
};

#[derive(Clone)]
struct Args {
    target: String,
    concurrency: usize,
    requests: usize,
    /// 指定测量窗口时，各槽到点停止领取下一条，仍完整接收已经发出的请求。
    duration: Option<Duration>,
    timeout: Duration,
    query: String,
    small: bool,
    rate: Option<std::num::NonZeroU32>,
}

fn parse_args() -> Args {
    let mut a = Args {
        target: "http://127.0.0.1:25990".into(),
        concurrency: 10,
        requests: 10,
        duration: None,
        timeout: Duration::from_secs(600),
        query: String::new(),
        small: false,
        rate: None,
    };
    let mut it = std::env::args().skip(1);
    while let Some(k) = it.next() {
        let mut val = || it.next().expect("缺少参数值");
        match k.as_str() {
            "--target" => a.target = val(),
            "-c" => a.concurrency = val().parse().expect("-c 需数字"),
            "-n" => a.requests = val().parse().expect("-n 需数字"),
            "--duration-secs" => {
                a.duration = Some(Duration::from_secs(
                    val().parse().expect("expected integer seconds"),
                ))
            }
            "--timeout-secs" => {
                a.timeout = Duration::from_secs(val().parse().expect("expected integer seconds"))
            }
            "--query" => a.query = val(),
            "--small" => a.small = true,
            "--rate" => a.rate = Some(val().parse().expect("--rate 需正整数")),
            other => panic!("未知参数: {other}"),
        }
    }
    assert!(a.concurrency > 0, "-c 需正整数");
    assert!(
        a.rate.is_none() || a.duration.is_none(),
        "--rate 配合 -n 使用，不能同时指定 --duration-secs"
    );
    assert!(
        !a.small || a.query.is_empty(),
        "--small 是固定负载，不接受 --query"
    );
    a
}

/// 请求体：对齐「50 万 token 会话」画像。纯文本填充约 2 MiB
///（Anthropic 每 token ≈ 4 字符），每请求再带 50KiB（模拟若干图片的
/// base64 碎片）让体量接近真实混合负载。
fn build_body() -> Vec<u8> {
    let mut b = Vec::with_capacity(2 * 1024 * 1024 + 64 * 1024);
    b.extend_from_slice(
        b"{\"model\":\"claude-sonnet-5\",\"messages\":[{\"role\":\"user\",\"content\":[",
    );
    b.extend_from_slice(b"{\"type\":\"text\",\"text\":\"");
    b.resize(b.len() + 2 * 1024 * 1024, b'a');
    b.extend_from_slice(b"\"},{\"type\":\"image\",\"source\":{\"data\":\"");
    b.resize(b.len() + 64 * 1024, b'Q');
    b.extend_from_slice(b"\"}}]}]}");
    b
}

/// 对已排序的进入、离开时间做一次归并。按左闭右开的占用区间计数，同一时刻释放的槽
/// 可以立刻给下一条使用；时间分辨率内的零时长不占槽。两批事件不需要按请求一一对应。
fn peak(entered: impl Iterator<Item = Duration>, left: &[Duration]) -> usize {
    let (mut released, mut high) = (0, 0);
    for (i, at) in entered.enumerate() {
        while released < left.len() && left[released] <= at {
            released += 1;
        }
        high = high.max((i + 1).saturating_sub(released));
    }
    high
}

/// 在计划窗口的十等分点重建进度，端点本身的到达与完成归入下段。分段之间可能积压又
/// 排空，所以另按所有请求的时间点算峰值。统计在计时结束后做，不给热路径加锁或定时器。
fn progress(
    rate: std::num::NonZeroU32,
    starts: &[(Duration, Duration)],
    latency: &[Duration],
) -> (Vec<serde_json::Value>, serde_json::Value) {
    assert_eq!(starts.len(), latency.len());
    // 汇总顺序是按槽，不是计划顺序。必须先用各自的计划时刻还原绝对时间，再分别排序。
    let mut dispatch = Vec::with_capacity(starts.len());
    let mut finish = Vec::with_capacity(starts.len());
    for (&(planned, lag), &elapsed) in starts.iter().zip(latency) {
        dispatch.push(planned + lag);
        finish.push(planned + elapsed);
    }
    dispatch.sort_unstable();
    finish.sort_unstable();
    let planned = |i: usize| Duration::from_secs_f64(i as f64 / f64::from(rate.get()));
    let steps = starts.len().min(10);
    let timeline = (1..=steps)
        .map(|i| {
            let due = (i * starts.len()).div_ceil(steps);
            let at = planned(due);
            let started = dispatch.partition_point(|&t| t < at);
            let completed = finish.partition_point(|&t| t < at);
            serde_json::json!({"due": due, "started": started, "completed": completed})
        })
        .collect();
    let due = (0..starts.len()).map(planned);
    let peaks = serde_json::json!({
        "backlog": peak(due.clone(), &finish),
        "not_started": peak(due, &dispatch),
        "in_flight": peak(dispatch.iter().copied(), &finish),
    });
    (timeline, peaks)
}

#[tokio::main]
async fn main() {
    let args = Arc::new(parse_args());
    let body = Arc::new(if args.small {
        let mut json = b"{\"padding\":\"".to_vec();
        json.resize(1022, b'a');
        json.extend_from_slice(b"\"}");
        Bytes::from(json)
    } else {
        Bytes::from(build_body())
    });
    eprintln!(
        "loadgen: target={} c={} {} body={} KiB query='{}'",
        args.target,
        args.concurrency,
        args.duration.map_or_else(
            || format!("n={}", args.requests),
            |d| format!("duration={}s", d.as_secs())
        ),
        body.len() / 1024,
        args.query
    );

    let client = reqwest::Client::builder()
        .timeout(args.timeout)
        .build()
        .expect("构建 client");

    // 每槽串行领请求，直到领完
    let target = args.target.trim_end_matches('/');
    let url = if args.small {
        format!("{target}/bench/echo")
    } else {
        format!("{target}/v1/messages?stream=true{}", args.query)
    };
    let mut handles = Vec::with_capacity(args.concurrency);
    let t_start = Instant::now();
    let deadline = args.duration.map(|d| t_start + d);
    // 固定到达率时，空下来的槽领取下一个计划时间；不能让某一条慢连接卡住分给它的后续请求。
    let next = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    for slot in 0..args.concurrency {
        let next = next.clone();
        let client = client.clone();
        let url = url.clone();
        let body = body.clone();
        let args = args.clone();
        handles.push(tokio::spawn(async move {
            let mut latencies = Vec::new();
            let mut bytes_rx = 0u64;
            let mut errors = Vec::new();
            let mut starts = Vec::new();
            let mut i = slot;
            loop {
                let t0 = if let Some(rate) = args.rate {
                    i = next.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    if i >= args.requests {
                        break;
                    }
                    let planned =
                        t_start + Duration::from_secs_f64(i as f64 / f64::from(rate.get()));
                    if planned > Instant::now() {
                        tokio::time::sleep_until(planned.into()).await;
                    }
                    starts.push((planned - t_start, planned.elapsed()));
                    planned
                } else if deadline.map_or(i < args.requests, |end| Instant::now() < end) {
                    Instant::now()
                } else {
                    break;
                };
                let req = client
                    .post(&url)
                    .header("content-type", "application/json")
                    .body(reqwest::Body::from(Bytes::clone(&body)));
                let id = args.small.then(|| i.to_string());
                let req = match &id {
                    Some(id) => req.header("x-bench-id", id),
                    None => req.header("accept", "text/event-stream"),
                };
                match req.send().await {
                    Ok(resp) => {
                        if !resp.status().is_success() {
                            errors.push(format!(
                                "{} HTTP {}",
                                t0.elapsed().as_millis(),
                                resp.status()
                            ));
                        } else if let Some(id) = id {
                            // 只对有界的小请求合并接收；序号防止两份相同的正文掩盖交付错配。
                            let matched = resp.status() == 200
                                && resp
                                    .headers()
                                    .get("x-bench-id")
                                    .is_some_and(|value| value.as_bytes() == id.as_bytes());
                            match resp.bytes().await {
                                Ok(bytes) if matched && bytes == *body => {
                                    bytes_rx += bytes.len() as u64;
                                    latencies.push(t0.elapsed());
                                }
                                _ => errors.push(format!("invalid echo for request {id}")),
                            }
                        } else {
                            // 流式接收至结束：内存恒定（逐 chunk 丢弃），计入总接收量
                            let mut resp = resp;
                            loop {
                                match resp.chunk().await {
                                    Ok(Some(chunk)) => bytes_rx += chunk.len() as u64,
                                    Ok(None) => {
                                        latencies.push(t0.elapsed());
                                        break;
                                    }
                                    Err(e) => {
                                        errors
                                            .push(format!("{} body {e}", t0.elapsed().as_millis()));
                                        break;
                                    }
                                }
                            }
                        }
                    }
                    Err(e) => errors.push(format!("{} net {}", t0.elapsed().as_millis(), e)),
                }
                i += args.concurrency;
            }
            (latencies, bytes_rx, errors, starts)
        }));
    }

    let mut all_lat = Vec::new();
    let mut total_rx = 0u64;
    let mut all_err = Vec::new();
    let mut starts = Vec::new();
    for h in handles {
        let (lat, rx, err, times) = h.await.expect("worker panic");
        all_lat.extend(lat);
        total_rx += rx;
        all_err.extend(err);
        starts.extend(times);
    }
    let elapsed = t_start.elapsed();

    // 失败请求没有完成耗时，不再能和计划时间一一配对。该轮保留错误，不生成虚假的进度。
    let (timeline, peaks) = args
        .rate
        .filter(|_| all_err.is_empty())
        .map(|rate| progress(rate, &starts, &all_lat))
        .unzip();
    let mut all_lag: Vec<_> = starts.into_iter().map(|(_, lag)| lag).collect();
    all_lat.sort();
    all_lag.sort_unstable();
    let pick = |samples: &[Duration], p: f64| -> f64 {
        if samples.is_empty() {
            return 0.0;
        }
        samples[((samples.len() as f64 - 1.0) * p).round() as usize].as_secs_f64()
    };
    let stats = serde_json::json!({
        "concurrency": args.concurrency,
        "requests": all_lat.len() + all_err.len(),
        "elapsed_s": elapsed.as_secs_f64(),
        "rps": all_lat.len() as f64 / elapsed.as_secs_f64(),
        "ok": all_lat.len(),
        "failed": all_err.len(),
        "bytes_rx_mb": total_rx as f64 / 1024.0 / 1024.0,
        "throughput_mb_s": total_rx as f64 / 1024.0 / 1024.0 / elapsed.as_secs_f64(),
        "latency_s": {
            "p50": pick(&all_lat, 0.5), "p95": pick(&all_lat, 0.95), "p99": pick(&all_lat, 0.99),
            "p999": pick(&all_lat, 0.999), "max": pick(&all_lat, 1.0),
        },
        "rate": args.rate,
        "timeline": timeline,
        "peaks": peaks,
        "dispatch_lag_s": { "p99": pick(&all_lag, 0.99), "max": pick(&all_lag, 1.0) },
    });
    println!("{stats}");
    if !all_err.is_empty() {
        eprintln!("错误样例（前 5）:");
        for e in all_err.iter().take(5) {
            eprintln!("  {e}");
        }
    }
}

#[test]
fn progress_distinguishes_late_starts_from_slow_completions() {
    // 汇总时第 3 条在第 2 条之前。第 1 条到 2 ms 整才结束，第 2 条到 3 ms 整才启动。
    let ms = Duration::from_millis;
    let starts = [(ms(0), ms(0)), (ms(2), ms(0)), (ms(1), ms(2))];
    let (points, peaks) = progress(1000.try_into().unwrap(), &starts, &[ms(2), ms(0), ms(3)]);
    assert_eq!(
        peaks,
        serde_json::json!({"backlog":2, "not_started":1, "in_flight":1})
    );
    assert_eq!(
        points,
        [
            serde_json::json!({"due": 1, "started": 1, "completed": 0}),
            serde_json::json!({"due": 2, "started": 1, "completed": 0}),
            serde_json::json!({"due": 3, "started": 2, "completed": 2}),
        ]
    );
}

#[test]
fn progress_counts_a_burst_between_samples_without_double_counting_reused_slots() {
    // 每十条的前四条一起拖到第 5 ms 才结束。下一批在同一刻接手这些槽。
    let ms = Duration::from_millis;
    let starts: Vec<_> = (0..100).map(|i| (ms(i), ms(0))).collect();
    let latency: Vec<_> = (0..100)
        .map(|i| {
            ms(match i % 10 {
                n @ 0..=3 => 5 - n,
                4 => 0,
                _ => 1,
            })
        })
        .collect();
    let (points, peaks) = progress(1000.try_into().unwrap(), &starts, &latency);
    assert!(
        points
            .iter()
            .all(|p| p["due"].as_u64().unwrap() - p["completed"].as_u64().unwrap() == 1)
    );
    assert_eq!(
        peaks,
        serde_json::json!({"backlog":4, "not_started":0, "in_flight":4})
    );
}
