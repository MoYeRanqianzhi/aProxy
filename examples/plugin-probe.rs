//! 跨平台协议测试夹具。只在调用者指定的临时 home 留下启动交接的观测值。
use serde_json::{Value, json};
use std::io::{Read, Write};

fn main() {
    if std::env::args().nth(1).as_deref() == Some("command") {
        println!(
            "{}",
            json!({"args":std::env::args().skip(2).collect::<Vec<_>>(),"home":std::env::var_os("APROXY_HOME").map(std::path::PathBuf::from)})
        );
        std::process::exit(19);
    }
    let mut line = String::new();
    std::io::stdin().read_line(&mut line).unwrap();
    let req: Value = serde_json::from_str(&line).unwrap();
    let mode = std::env::args().nth(1).unwrap_or_default();
    if mode == "hang" {
        std::thread::sleep(std::time::Duration::from_secs(60));
        return;
    }
    if mode == "short" {
        return;
    }
    if mode == "large" {
        println!("{}", "x".repeat(1024 * 1024));
        return;
    }
    let dry = req["mode"] == "dry_run";
    assert_eq!(req["ipc"]["endpoint"] == "", dry);
    assert_eq!(req["instance"]["instance_id"] == "", dry);
    let dir = std::path::Path::new(req["plugin"]["data_dir"].as_str().unwrap());
    if !dry {
        let endpoint = req["ipc"]["endpoint"].as_str().unwrap();
        // 在应答前使用真实控制端点，验证顺序和身份，而不是观察一个已经完成启动的进程。
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        let ping = rt
            .block_on(aproxy_ipc::client::request_raw(
                endpoint,
                aproxy_ipc::wire::IpcOp::Ping,
            ))
            .unwrap();
        assert_eq!(ping.instance.instance_id, req["instance"]["instance_id"]);
        assert_eq!(ping.state, aproxy_ipc::wire::InstanceState::Starting);
        std::fs::write(dir.join("observed.json"), line).unwrap();
    }
    let identity = json!({"v":1,"protocol":1,"name":"probe","version":"1.0","features":[]});
    println!("\u{feff}{identity}\r");
    let layer = std::env::var("LAYER").unwrap_or_else(|_| "{}".into());
    println!("{layer}");
    match mode.as_str() {
        "invalid" => println!("not-json-DO-NOT-ECHO\nsuccess"),
        "reject" => println!(
            "{}\nfailure",
            json!({"code":"declined","reason":"intentional refusal"})
        ),
        "missing" => println!("{{}}"),
        _ => println!("{{}}\nsuccess"),
    }
    std::io::stdout().flush().unwrap();
    if mode == "resident" {
        assert_eq!(std::io::stdin().read(&mut [0]).unwrap(), 0);
        if !dry {
            std::fs::write(dir.join("eof"), b"yes").unwrap();
        }
    }
}
