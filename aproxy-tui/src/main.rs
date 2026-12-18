//! `start` 只登记本次运行，`view` 才连接控制端点。没有后台轮询、订阅或代理请求钩子。
mod screen;

use aproxy_ipc::{client, endpoint, home, registry, wire::InstanceStatus};
use serde_json::{Value, json};
use std::{
    env, fs,
    io::{self, BufRead, IsTerminal, Read, Write},
    path::{Path, PathBuf},
    process::{Command, ExitCode, Stdio},
    time::Duration,
};

const NAME: &str = env!("CARGO_PKG_NAME");
const LIMIT: u64 = 1024 * 1024;

/// 本例只在固定的插件名下注册一个全局 `tui` 命令。不同实例只替换自己的端口槽，
/// 不会争用一份索引；记录中没有上游、命令参数、凭据或其他配置内容。
fn directory(home: &Path) -> PathBuf {
    home.join("data").join("plugins").join(NAME)
}

fn register(req: &Value) -> Result<(), &'static str> {
    if req["v"] != 1
        || !req["protocols"]
            .as_array()
            .is_some_and(|v| v.iter().any(|n| n == 1))
        || !req["ipc"]["protocols"]
            .as_array()
            .is_some_and(|v| v.iter().any(|n| n == 1))
    {
        return Err("unsupported_protocol");
    }
    if req["plugin"]["name"] != NAME {
        return Err("use_name_aproxy-tui");
    }
    match req["mode"].as_str() {
        Some("dry_run") => return Ok(()),
        Some("start") => (),
        _ => return Err("unsupported_mode"),
    }
    let root = home::resolve_home().map_err(|_| "invalid_home")?;
    let data = directory(&root);
    if req["home"] != json!(root) || req["plugin"]["data_dir"] != json!(data) {
        return Err("wrong_home");
    }
    let instance = &req["instance"];
    let id = instance["instance_id"]
        .as_str()
        .filter(|s| !s.is_empty() && s.len() <= 256)
        .ok_or("missing_identity")?;
    let port = registry::port_of(instance["listen_addr"].as_str().ok_or("missing_address")?)
        .parse::<u16>()
        .ok()
        .filter(|p| *p > 0)
        .ok_or("invalid_address")?
        .to_string();
    if req["ipc"]["endpoint"] != endpoint::instance(&root.join("run"), &port) {
        return Err("wrong_endpoint");
    }
    let proxy = Path::new(req["aproxy_exe"].as_str().ok_or("missing_host")?);
    if !proxy.is_absolute() {
        return Err("invalid_host");
    }
    // 子命令绝不能继承协议管道；否则它的一行人类输出就会破坏四行回复。
    let mut cmd = Command::new(proxy);
    #[cfg(windows)]
    std::os::windows::process::CommandExt::creation_flags(&mut cmd, 0x08000000);
    let status = cmd
        .args(["plugin", "register", "tui", "--plugin", NAME])
        .arg(env::current_exe().map_err(|_| "missing_executable")?)
        .args(["--", "view"])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .status()
        .map_err(|_| "cannot_register")?;
    if !status.success() {
        return Err("cannot_register");
    }
    let mut file =
        tempfile::NamedTempFile::new_in(&data).map_err(|_| "cannot_write_registration")?;
    file.write_all(id.as_bytes())
        .map_err(|_| "cannot_write_registration")?;
    file.persist(data.join(format!("{port}.run")))
        .map_err(|_| "cannot_write_registration")?;
    Ok(())
}

/// 宿主让 stdin 保持打开作为关机信号，所以只能读取一行，不能等待 EOF。
fn start(input: impl BufRead, mut output: impl Write) -> io::Result<bool> {
    let mut line = Vec::new();
    input.take(LIMIT + 1).read_until(b'\n', &mut line)?;
    let result = if line.len() as u64 <= LIMIT && line.last() == Some(&b'\n') {
        serde_json::from_slice(&line)
            .map_err(|_| "invalid_request")
            .and_then(|req| register(&req))
    } else {
        Err("invalid_request")
    };
    let identity =
        json!({"v":1,"protocol":1,"features":[],"name":NAME,"version":env!("CARGO_PKG_VERSION")});
    writeln!(output, "{identity}\n{{}}")?;
    match result {
        Ok(()) => writeln!(output, "{{}}\nsuccess")?,
        Err(reason) => writeln!(
            output,
            "{}\nfailure",
            json!({"code":reason,"reason":reason})
        )?,
    }
    output.flush()?;
    Ok(result.is_ok())
}

/// 只读取本插件登记的槽。先核对运行记录以跳过已停/已换主的端口，再用实时应答
/// 核对身份和声明，消除读文件与 IPC 之间的重启竞态。磁盘数据不能指定任意端点。
fn enrolled(root: &Path) -> io::Result<Vec<(u16, String)>> {
    let entries = match fs::read_dir(directory(root)) {
        Ok(v) => v,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let run = root.join("run");
    let mut slots = Vec::new();
    for file in entries.flatten() {
        let name = file.file_name();
        let Some(port) = name
            .to_str()
            .and_then(|s| s.strip_suffix(".run"))
            .and_then(|s| s.parse::<u16>().ok())
        else {
            continue;
        };
        if port == 0
            || name != format!("{port}.run").as_str()
            || !file.file_type().is_ok_and(|t| t.is_file())
        {
            continue;
        }
        let Some(record) = registry::read_instance_file_in(&run, &port.to_string()) else {
            continue;
        };
        let mut id = String::new();
        if fs::File::open(file.path())
            .and_then(|f| f.take(257).read_to_string(&mut id))
            .is_ok()
            && !id.is_empty()
            && id.len() <= 256
            && record.instance_id == id
        {
            slots.push((port, id));
        }
    }
    Ok(slots)
}

async fn sample(root: &Path) -> io::Result<Vec<InstanceStatus>> {
    let run = root.join("run");
    let mut pending = tokio::task::JoinSet::new();
    let mut live = Vec::new();
    let mut slots = enrolled(root)?.into_iter();
    loop {
        while pending.len() < 16 {
            let Some((port, id)) = slots.next() else {
                break;
            };
            let run = run.clone();
            pending.spawn(async move {
                let port = port.to_string();
                let status = tokio::time::timeout(
                    Duration::from_millis(750),
                    client::ipc_probe_in(&run, &port),
                )
                .await
                .ok()?
                .ok()?;
                (status.instance.instance_id == id
                    && registry::port_of(&status.instance.listen_addr) == port
                    && status.plugins.iter().any(|p| {
                        p["name"] == NAME && p["program"] == NAME && p["status"] == "success"
                    }))
                .then_some(status)
            });
        }
        let Some(result) = pending.join_next().await else {
            break;
        };
        if let Some(status) = result? {
            live.push(status);
        }
    }
    live.sort_by_key(|s| {
        registry::port_of(&s.instance.listen_addr)
            .parse::<u16>()
            .unwrap_or_default()
    });
    Ok(live)
}

fn run() -> io::Result<ExitCode> {
    let mut args = env::args().skip(1).peekable();
    if args.peek().is_some_and(|s| s == "start") {
        return Ok(if start(io::stdin().lock(), io::stdout().lock())? {
            ExitCode::SUCCESS
        } else {
            ExitCode::FAILURE
        });
    }
    if args.peek().is_some_and(|s| s == "view") {
        args.next();
    }
    let mut once = !io::stdout().is_terminal() || !io::stdin().is_terminal();
    let mut json = false;
    for arg in args {
        match arg.as_str() {
            "--once" => once = true,
            "--json" => json = true,
            // 插件独立于宿主发版。直接执行和注册后的 `aproxy tui` 都报告插件自身的版本，
            // 不访问 home 或启动采样，便于安装前对照下载的资产和协议握手中的身份。
            "-V" | "--version" => {
                // 交叉编译的二进制在构建机上不一定能运行，保留完整字面量供逐字节核对。
                println!(concat!(
                    env!("CARGO_PKG_NAME"),
                    " v",
                    env!("CARGO_PKG_VERSION")
                ));
                return Ok(ExitCode::SUCCESS);
            }
            "-h" | "--help" => {
                println!(
                    "aproxy tui [--once | --json | --version]\n\
                     Show live instances enrolled in aproxy-tui.\n\
                     Click a row, scroll or use Up/Down (k/j) to select an instance.\n\
                     Click the chart or press Tab to switch between live rates and history.\n\
                     Click the footer buttons or press r to refresh and q or Esc to exit.\n\
                     Use aproxy-tui start only as a [[plugin]] entry."
                );
                return Ok(ExitCode::SUCCESS);
            }
            _ => {
                eprintln!("Usage: aproxy tui [--once | --json | --version]");
                return Ok(ExitCode::from(2));
            }
        }
    }
    let root = home::resolve_home().map_err(io::Error::other)?;
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()?;
    if json || once {
        let instances = runtime.block_on(sample(&root))?;
        if json {
            writeln!(
                io::stdout(),
                "{}",
                json!({"schema":1,"instances":instances})
            )?;
        } else {
            screen::print_once(&instances)?;
        }
    } else {
        screen::watch(&root, runtime)?;
    }
    Ok(ExitCode::SUCCESS)
}

fn main() -> ExitCode {
    run().unwrap_or_else(|e| {
        eprintln!("aproxy-tui: {e}");
        ExitCode::FAILURE
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dry_run_is_inert_and_unknown_modes_fail_in_four_lines() {
        for (mode, success) in [("dry_run", true), ("other", false), ("start", false)] {
            let req = json!({"v":1,"protocols":[1],"ipc":{"protocols":[1]},"mode":mode,"plugin":{"name":NAME}});
            let mut output = Vec::new();
            assert_eq!(
                start(format!("{req}\nignored").as_bytes(), &mut output).unwrap(),
                success
            );
            let text = String::from_utf8(output).unwrap();
            let lines: Vec<_> = text.lines().collect();
            assert_eq!(lines.len(), 4);
            assert_eq!(lines[1], "{}");
            assert_eq!(lines[3], if success { "success" } else { "failure" });
        }
    }

    #[test]
    fn malformed_input_is_bounded_and_not_echoed() {
        for input in [b"not-a-request\n".to_vec(), vec![b'x'; LIMIT as usize + 10]] {
            let mut output = Vec::new();
            assert!(!start(input.as_slice(), &mut output).unwrap());
            assert!(output.len() < 256);
            assert!(output.ends_with(b"\nfailure\n"));
        }
    }
}
