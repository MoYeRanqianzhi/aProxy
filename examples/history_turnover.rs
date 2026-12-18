//! `cargo run --release --locked --no-default-features --example history_turnover`
//!
//! 隔离历史记录的建档和淘汰。让一批旧请求一直在途，同时不断完成新请求；另测在途
//! 总量不变、分槽乱序交付的情形。默认正文预算、无订阅者，不写正文，不把这里的耗时
//! 当作代理的请求延迟。每行一个新历史，计时不含预热、逐条验证与最后的清理。

use aproxy::history::{History, MAX_RECORDS, Phase, Start};
use std::time::Instant;

const WARMUP: usize = 2000;
const COUNT: usize = 20000;

fn measure(held: usize, rotate: bool) {
    let history = History::new(64, Default::default(), "bench".into());
    let headers = http::HeaderMap::new();
    let begin = |seq: usize| {
        history.begin(
            seq as u64,
            format!("bench-{seq}").into(),
            Start {
                method: "POST",
                path_and_query: "/bench",
                headers: &headers,
                delivery: "retry",
                phase: Phase::ReadingBody,
            },
        )
    };
    let mut active: Vec<_> = (1..=held).map(|seq| (seq, begin(seq))).collect();
    let mut step = |i: usize| {
        let seq = held + i + 1;
        if rotate {
            // 13 与各个轮换档位互质，一轮恰好替换所有槽，但不是按开始顺序完成。
            let slot = &mut active[i * 13 % held];
            slot.1.end(true);
            *slot = (seq, begin(seq));
        } else {
            begin(seq).end(true);
        }
    };
    (0..WARMUP).for_each(&mut step);
    let start = Instant::now();
    (WARMUP..WARMUP + COUNT).for_each(step);
    let elapsed = start.elapsed();

    // 检查实际保留下来的所有序号，而不只查长度。在途的一个也不能丢；没轮换时，最后
    // 完成的一条到下次建档才参与淘汰，即使此刻光在途的旧请求就超过了记录上限。
    let check = |mut expected: Vec<usize>| {
        expected.sort_unstable_by(|a, b| b.cmp(a));
        let list = history.list_json(None, expected.len() + 1).unwrap();
        let page: serde_json::Value = serde_json::from_str(&list).unwrap();
        assert_eq!(page["more"], false);
        let records = page["requests"].as_array().unwrap();
        assert_eq!(records.len(), expected.len());
        for (record, seq) in records.iter().zip(expected) {
            assert_eq!(record["request_seq"], seq);
        }
    };
    let last = held + WARMUP + COUNT;
    let mut expected: Vec<_> = active.iter().map(|(seq, _)| *seq).collect();
    if !rotate {
        let recent = MAX_RECORDS.saturating_sub(held).max(1);
        expected.extend(last + 1 - recent..=last);
    }
    check(expected.clone());
    for (_, rec) in active {
        rec.end(true);
    }
    begin(last + 1).end(true);
    expected.push(last + 1);
    expected.sort_unstable();
    check(expected.split_off(expected.len() - MAX_RECORDS));
    println!(
        "{}",
        serde_json::json!({
            "held": held, "rotate": rotate, "warmup": WARMUP, "count": COUNT,
            "elapsed_ns": elapsed.as_nanos(), "limit": MAX_RECORDS,
        })
    );
}

fn main() {
    for held in [0, 64, 512, 1000, 2048, 4096] {
        measure(held, false);
        if held >= MAX_RECORDS {
            measure(held, true);
        }
    }
}
