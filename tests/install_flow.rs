//! install 主流程端到端：--from 全流程（无实例快路径 / 有实例滚动重启，都经
//! 早交接由 staging 里的目标二进制驱动）、交棒失败与失败转告、管辖检查、
//! --adopt 收编、--abort 回滚窗口。
//!
//! 隔离：每个测试一个 common::TestHome 作为 APROXY_HOME，实例与安装进程都经它拉起、
//! 注入同一环境；端口向系统要（common::free_port），绝不触碰生产实例（12345/12349）。
//!
//! 形态说明：旧/新二进制都是 CARGO_BIN_EXE 副本（同版本——测的是舞步与
//! 状态机推进，不是版本差异；verifying 的 version==target 对同版本成立）。

mod common;
use common::CopiedExecutable;
use common::ReportExit as _;
use common::{TestHome, free_port};

use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

struct TestEnv {
    home: TestHome,
    port: u16,
}

impl Drop for TestEnv {
    fn drop(&mut self) {
        if std::thread::panicking() {
            // 在 TestHome 清场前留证。完整现场可能含私有拉起规格，只打印阶段和错误。
            use aproxy::install::state::{ExitEvidence, load_in};
            if let Some(s) = load_in(self.home.path()) {
                eprintln!(
                    "installer pid={} phase={:?} failed_at={:?} code={:?} reason={:?} exit={:?}",
                    s.installer_pid,
                    s.phase,
                    s.failed_at,
                    s.error_code,
                    s.last_error,
                    ExitEvidence::read(self.home.path(), &s).map(|e| e.reason)
                );
            } else {
                eprintln!("installer state absent or unreadable");
            }
        }
    }
}

impl TestEnv {
    fn new() -> Self {
        let home = TestHome::new();
        let port = free_port();
        // 实例都起在这个端口上：测试结束（含断言失败）时按端口停掉它
        home.stop_on_drop(port);
        Self { home, port }
    }
    fn home(&self) -> std::path::PathBuf {
        self.home.path().to_path_buf()
    }
    /// 规范位置预放「旧版本」二进制（已安装形态）
    fn seed_bin(&self) -> std::path::PathBuf {
        let bin = aproxy::install::swap::bin_path_in(&self.home());
        std::fs::create_dir_all(bin.parent().unwrap()).unwrap();
        std::fs::copy(env!("CARGO_BIN_EXE_aproxy"), &bin).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        bin
    }
    /// --from 源（bin 外的副本——模拟新版本下载产物）
    fn source_file(&self, tag: &str) -> std::path::PathBuf {
        let from = self.home().join(format!("download-{tag}"));
        std::fs::copy(env!("CARGO_BIN_EXE_aproxy"), &from).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&from, std::fs::Permissions::from_mode(0o755)).unwrap();
        }
        from
    }
    /// install 子进程（经 TestHome 拉起，带着它注入的环境）
    fn install_cmd(&self, args: &[&str]) -> Command {
        let mut cmd = self.home.cmd();
        cmd.arg("install").args(args);
        cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
        cmd
    }
}

/// 轮询安装完成标志：状态文件**先出现（installer 抢锁）后消失（done 清场）**。
/// 两段缺一不可——直接等「消失」有启动竞态：installer 尚未 create_new 时
/// state 也不存在，会被误判为已完成（实测三轮 1.6s 假通过的根源）。
fn wait_install_done(env: &TestEnv, timeout: Duration) -> bool {
    let state = aproxy::install::state::state_path_in(&env.home());
    let deadline = Instant::now() + timeout;
    // 段 1：等抢锁（state 出现）
    while !state.exists() {
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    // 段 2：等清场（state 消失 = done）
    while state.exists() {
        if Instant::now() >= deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(200));
    }
    true
}

/// 规范位置的镜像必须能在同一个临时 home 中自报本次构建的版本。
fn bin_works(home: &TestHome) -> bool {
    let bin = aproxy::install::swap::bin_path_in(home.path());
    home.cmd_with(&bin)
        .arg("--version")
        .output_ready()
        .is_ok_and(|out| {
            out.status.success()
                && aproxy::install::staging::version_of(&bin, &String::from_utf8_lossy(&out.stdout))
                    .is_ok_and(|v| v == env!("CARGO_PKG_VERSION"))
        })
}

/// bin 里交换留下的中间文件（`aproxy.old-…`、`aproxy.tmp-…`）
fn residues(home: &std::path::Path) -> Vec<std::path::PathBuf> {
    std::fs::read_dir(aproxy::install::swap::bin_dir_in(home))
        .map(|dir| {
            dir.flatten()
                .map(|e| e.path())
                .filter(|p| {
                    p.file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(aproxy::install::swap::is_residue_name)
                })
                .collect()
        })
        .unwrap_or_default()
}

/// 路径是 bin 里一个让位的旧二进制（`aproxy.old-…`）
#[cfg(unix)]
fn is_retired_old(home: &std::path::Path, path: &std::path::Path) -> bool {
    // 镜像路径可能已经解析了 /tmp 或 /var 的符号链接，目录按真实路径比较。
    path.parent().unwrap().canonicalize().unwrap()
        == aproxy::install::swap::bin_dir_in(home)
            .canonicalize()
            .unwrap()
        && path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.starts_with(aproxy::install::swap::OLD_PREFIX))
}

// ---------------------------------------------------------------------------
// 1. 无实例快路径：bin 预放旧二进制 → install --from → 落位 + 旧二进制清理 +
//    状态文件删除（broadcasting/restarting 全部跳过）
// ---------------------------------------------------------------------------
#[test]
fn install_from_without_instances_fast_path() {
    let env = TestEnv::new();
    env.seed_bin();
    let from = env.source_file("fast");

    // --no-skills：skill 支线会去 GitHub/npm 下载，测试不依赖外网
    let out = env
        .install_cmd(&["--from", &from.display().to_string(), "--no-skills"])
        .output()
        .report_exit()
        .unwrap();
    assert!(
        out.status.success(),
        "install 应成功: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    // 看到 done 即可退出；接手者稍后删除状态文件（Windows 上让位的旧镜像可能要等
    // 安装者退出才删得掉）。
    let state = aproxy::install::state::state_path_in(&env.home());
    let deadline = Instant::now() + Duration::from_secs(30);
    while state.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(200));
    }
    // 终态：bin 可运行、让位的旧二进制已删、staging 清理（Windows 上接手者交换后
    // 把剩余阶段交给了 bin 里的二进制，staging 里的副本已不在运行）、状态文件删除
    //（done 的完成语义）
    assert!(bin_works(&env.home));
    assert!(
        residues(&env.home()).is_empty(),
        "无实例快路径下让位的旧二进制应在 cleaning 删除（无镜像锁）: {:?}",
        residues(&env.home())
    );
    assert!(!aproxy::install::state::state_path_in(&env.home()).exists());
    assert!(
        !aproxy::install::staging::staging_dir_in(&env.home(), env!("CARGO_PKG_VERSION")).exists(),
        "staging 应在 done 清理"
    );
    // 幂等：二进制可再执行（fallback 脚本也不干扰正常解析）
    //（bin_works 已覆盖 --version 试跑）
}

#[test]
fn install_warns_about_live_records_without_control_endpoints() {
    for json in [false, true] {
        let env = TestEnv::new();
        env.seed_bin();
        // 登记仍存活的身份，不建控制端点；无须冻结真实实例或依赖 IPC 超时。
        let pid = std::process::id();
        let listener = std::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0)).unwrap();
        let addr = listener.local_addr().unwrap();
        let port = addr.port();
        let record = aproxy::daemon::InstanceRecord {
            pid,
            start: aproxy_ipc::ledger::start_marker(pid).unwrap(),
            instance_id: "01d1506a2de7f901".into(),
            version: "0.2.0-beta.1".into(),
            listen_addr: addr.to_string(),
            config_path: None,
            base_url: "http://127.0.0.1/".into(),
            started_at: 1,
            log_path: None,
            foreground: false,
            launch_reason: "unknown".into(),
            launch_note: String::new(),
        };
        let run = env.home().join("run");
        aproxy::daemon::write_instance_file_in(&run, &record).unwrap();
        let from = env.source_file("unresponsive");
        let mut cmd = env.install_cmd(&["--from", from.to_str().unwrap(), "--no-skills"]);
        if json {
            cmd.arg("--json");
        }
        let out = cmd.output().report_exit().unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr);
        let stdout = String::from_utf8_lossy(&out.stdout);
        assert!(out.status.success(), "{stdout}\n{stderr}");
        if json {
            for line in stdout.lines() {
                serde_json::from_str::<serde_json::Value>(line).unwrap();
            }
            assert!(stdout.contains(r#""outcome":"installed""#), "{stdout}");
        } else {
            assert!(
                stdout.contains("The target version has taken over"),
                "{stdout}"
            );
        }
        let line = format!(
            "Installed. Instance on port {port} (pid {pid}) did not answer and was not replaced; it still runs the old version. Run `aproxy restart {port}` once it answers."
        );
        assert_eq!(stderr.lines().filter(|s| *s == line).count(), 1, "{stderr}");
        assert_eq!(
            aproxy::daemon::read_instance_file_in(&run, &port.to_string()),
            Some(record)
        );
    }
}

// ---------------------------------------------------------------------------
// 2. 有实例滚动重启：实例跑在规范 bin → install --from → 交给 staging 里的
//    目标二进制 → 广播 ACK → swap →（Windows 再交给 bin 里的二进制）→ 滚动
//    重启实例 → 终验 → 清理 → done
// ---------------------------------------------------------------------------
#[test]
fn install_from_with_instance_rolling_restart() {
    use std::io::Read;

    let env = TestEnv::new();
    let bin = env.seed_bin();
    let cfg_file = env.home().join("inst.toml");
    std::fs::write(
        &cfg_file,
        format!(
            "base_url = \"https://inst.example.com\"\nlisten_addr = \"127.0.0.1:{}\"\n",
            env.port
        ),
    )
    .unwrap();

    // 实例跑在规范 bin 二进制上（管辖内的真实升级形态）
    let child = env
        .home
        .serve_cmd_with(&bin, &cfg_file)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn_ready()
        .unwrap();
    let old_pid = child.id();
    std::mem::forget(child);
    // 就绪：注册表出现该实例（bind 成功才写）
    let run_dir = env.home().join("run");
    let mut ready = false;
    for _ in 0..100 {
        if aproxy::daemon::registry_pids_in(&run_dir).contains(&old_pid) {
            ready = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(ready, "实例未就绪");

    let from = env.source_file("rolling");
    let mut installer = env
        .install_cmd(&["--from", &from.display().to_string(), "--no-skills"])
        .spawn()
        .unwrap();
    // 安装含两次交棒（各等接手最多 30s）+ 滚动重启 + 终验，给 120s
    let done = wait_install_done(&env, Duration::from_secs(120));
    let mut output = String::new();
    let _ = installer.stdout.take().unwrap().read_to_string(&mut output);
    let _ = installer.stderr.take().unwrap().read_to_string(&mut output);
    let status = installer.wait().report_exit().unwrap();
    assert!(
        done,
        "安装未在预期时间内完成（状态文件残留）; 输出: {output}"
    );
    // 交棒后 CLI 等到接手者终验通过才退出：退出码 0 + 完成提示即真实结局
    assert!(
        status.success()
            && output.contains("The target version has taken over")
            && output.contains("Installation complete"),
        "CLI 应交棒、在接手者完成后以 0 退出并报告完成; 输出: {output}"
    );

    // 终态断言：bin 可运行、让位的旧二进制已删（尾部由 bin 里的二进制执行，非自
    // 镜像）、实例已滚动到新 pid（旧实例被优雅停止后用新二进制拉起）
    assert!(bin_works(&env.home));
    assert!(
        residues(&env.home()).is_empty(),
        "{:?}",
        residues(&env.home())
    );
    let live = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            aproxy::daemon::ipc_ping_in(&env.home().join("run"), &env.port.to_string()).await
        });
    let info = live.expect("滚动后实例应可 ping");
    assert_ne!(info.instance.pid, old_pid, "实例应已滚动到新 pid");
    assert_eq!(info.instance.version, env!("CARGO_PKG_VERSION"));
    assert_eq!(
        info.state,
        aproxy::daemon::InstanceState::Serving,
        "滚动完成后实例应退出更换阶段"
    );

    // 清理实例（测试收尾——同 home 找得到注册表）
    let _ = env
        .home
        .cmd()
        .args(["stop", &env.port.to_string()])
        .output()
        .report_exit();
}

// ---------------------------------------------------------------------------
// 3. 管辖检查：实例二进制在 bin 外 → 拒绝安装并指路 --adopt
// ---------------------------------------------------------------------------
#[tokio::test]
async fn jurisdiction_check_rejects_foreign_binary() {
    let env = TestEnv::new();
    // 下载链指向一个必然连不上的地址：在线安装若在管辖检查之前就开始下载，
    // 报的会是下载失败而不是管辖错误
    std::fs::write(
        env.home().join("settings.json"),
        r#"{"watchdog": {"enabled": false}, "update": {"download_chain": [{"url": "http://127.0.0.1:1/{asset}"}]}}"#,
    )
    .unwrap();
    // 不 seed_bin：实例将跑在 from 源（bin 外）
    let cfg_file = env.home().join("foreign.toml");
    std::fs::write(
        &cfg_file,
        format!(
            "base_url = \"https://foreign.example.com\"\nlisten_addr = \"127.0.0.1:{}\"\n",
            env.port
        ),
    )
    .unwrap();
    let foreign_bin = env.source_file("foreign");
    let child = env
        .home
        .serve_cmd_with(&foreign_bin, &cfg_file)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn_ready()
        .unwrap();
    std::mem::forget(child);
    let run_dir = env.home().join("run");
    let mut ready = false;
    for _ in 0..100 {
        if !aproxy::daemon::registry_pids_in(&run_dir).is_empty() {
            ready = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(ready, "外域实例未就绪");

    // 管辖检查（库层直接断言）：bin 外实例 → 拒绝
    let err = aproxy::install::flow::check_jurisdiction(&run_dir, &env.home(), false)
        .await
        .unwrap_err();
    assert!(
        err.render(aproxy_ipc::i18n::Lang::En).contains("--adopt"),
        "应指路 --adopt: {err}"
    );
    // adopt 豁免
    assert!(
        aproxy::install::flow::check_jurisdiction(&run_dir, &env.home(), true)
            .await
            .is_ok()
    );
    // 在线路径同样拒绝，且在任何下载之前（显式版本号跳过 latest 查询）
    let out = env
        .install_cmd(&["9.9.9", "--no-skills"])
        .output()
        .report_exit()
        .unwrap();
    let text = format!(
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!out.status.success(), "在线安装应被拒绝: {text}");
    assert!(text.contains("--adopt"), "在线安装应报管辖错误: {text}");
    assert!(
        !text.contains("Downloading aProxy"),
        "管辖检查应先于下载: {text}"
    );

    let _ = env
        .home
        .cmd()
        .args(["stop", &env.port.to_string()])
        .output()
        .report_exit();
}

/// Windows：路径的 8.3 短名写法（GetShortPathNameW）。卷上没有生成短名时，返回的与
/// 原路径相同。
#[cfg(windows)]
fn short_path(path: &std::path::Path) -> std::path::PathBuf {
    use std::os::windows::ffi::{OsStrExt, OsStringExt};
    let wide: Vec<u16> = path.as_os_str().encode_wide().chain(Some(0)).collect();
    let mut buf = vec![0u16; 1024];
    let len = unsafe {
        windows_sys::Win32::Storage::FileSystem::GetShortPathNameW(
            wide.as_ptr(),
            buf.as_mut_ptr(),
            buf.len() as u32,
        )
    } as usize;
    assert!(
        len > 0 && len < buf.len(),
        "GetShortPathNameW 失败: {}",
        path.display()
    );
    std::path::PathBuf::from(std::ffi::OsString::from_wide(&buf[..len]))
}

// ---------------------------------------------------------------------------
// 3b. 管辖检查认得 8.3 短名：实例经 bin 的短名写法启动，镜像路径带着短名，仍算在
//     管辖内（CI 的临时目录就是 `C:\Users\RUNNER~1\…`）
// ---------------------------------------------------------------------------
#[cfg(windows)]
#[tokio::test]
async fn jurisdiction_accepts_an_instance_started_through_a_short_path() {
    let env = TestEnv::new();
    std::fs::write(
        env.home().join("settings.json"),
        r#"{"watchdog": {"enabled": false}}"#,
    )
    .unwrap();
    let bin = env.seed_bin();
    let short_bin = short_path(&bin);
    if short_bin.as_os_str().eq_ignore_ascii_case(bin.as_os_str()) {
        eprintln!(
            "跳过：{} 所在的卷没有生成 8.3 短名（GetShortPathNameW 返回的就是长名），造不出短名写法",
            bin.display()
        );
        return;
    }
    let cfg_file = env.home().join("short.toml");
    std::fs::write(
        &cfg_file,
        format!(
            "base_url = \"https://short.example.com\"\nlisten_addr = \"127.0.0.1:{}\"\n",
            env.port
        ),
    )
    .unwrap();
    let mut child = env
        .home
        .serve_cmd_with(&short_bin, &cfg_file)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn_ready()
        .unwrap();
    let run_dir = env.home().join("run");
    let mut ready = false;
    for _ in 0..100 {
        if aproxy::daemon::registry_pids_in(&run_dir).contains(&child.id()) {
            ready = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let image = aproxy::process::process_image_path(child.id());
    let verdict = aproxy::install::flow::check_jurisdiction(&run_dir, &env.home(), false).await;
    // 收尾放在断言之前：断言失败也不留下实例
    let _ = env
        .home
        .cmd()
        .args(["stop", &env.port.to_string()])
        .output()
        .report_exit();
    let _ = child.kill();
    let _ = child.wait().report_exit();

    assert!(ready, "实例未就绪");
    assert!(
        image
            .as_ref()
            .is_some_and(|i| i.to_string_lossy().contains('~')),
        "镜像路径应带着短名（{} 经 {} 启动）: {image:?}",
        bin.display(),
        short_bin.display()
    );
    assert!(
        verdict.is_ok(),
        "经短名启动的 bin 实例应算在管辖内: {verdict:?}（镜像 {image:?}，bin {}）",
        bin.display()
    );
}

// ---------------------------------------------------------------------------
// 4. --adopt：bin 外安装的实例收编到标准位置（管辖检查豁免 + 完整流水线）
// ---------------------------------------------------------------------------
#[test]
#[cfg(windows)]
fn adopt_migrates_foreign_instance() {
    let env = TestEnv::new();
    // 实例跑在 bin 外的「npm 安装形态」
    let cfg_file = env.home().join("adopted.toml");
    std::fs::write(
        &cfg_file,
        format!(
            "base_url = \"https://adopt.example.com\"\nlisten_addr = \"127.0.0.1:{}\"\n",
            env.port
        ),
    )
    .unwrap();
    let foreign_bin = env.source_file("adopt");
    let child = env
        .home
        .serve_cmd_with(&foreign_bin, &cfg_file)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn_ready()
        .unwrap();
    std::mem::forget(child);
    let run_dir = env.home().join("run");
    let old_pid = {
        let mut pid = 0;
        for _ in 0..100 {
            let pids = aproxy::daemon::registry_pids_in(&run_dir);
            if let Some(p) = pids.first() {
                pid = *p;
                break;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
        pid
    };
    assert!(old_pid != 0, "外域实例未就绪");

    // --adopt：当前进程（CARGO_BIN_EXE）作为源收编
    // CLI 交棒后会等接手者到达终点（状态为 done 或已清场）才以 0 退出——
    // 退出码即结局；此后只可能剩下状态文件清场与被等待者占用的旧镜像
    let out = env
        .install_cmd(&["--adopt", "--no-skills", "--no-path", "--no-shortcut"])
        .output()
        .report_exit()
        .unwrap();
    assert!(
        out.status.success(),
        "收编应成功: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let state = aproxy::install::state::state_path_in(&env.home());
    let deadline = Instant::now() + Duration::from_secs(30);
    while state.exists() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(200));
    }
    assert!(!state.exists(), "收编未完成（状态文件残留）");

    // 终态：标准位置出现二进制、实例滚动到 bin 二进制
    assert!(bin_works(&env.home));
    let live = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap()
        .block_on(async {
            aproxy::daemon::ipc_ping_in(&env.home().join("run"), &env.port.to_string()).await
        })
        .expect("收编后实例应可 ping");
    assert_ne!(live.instance.pid, old_pid);
    // 新实例的镜像在 bin 下（收编完成的事实）
    let image = aproxy::process::process_image_path(live.instance.pid).expect("新实例镜像可查");
    assert!(
        image.starts_with(env.home().join("bin")),
        "收编后实例应跑在标准位置: {image:?}"
    );

    let _ = env
        .home
        .cmd()
        .args(["stop", &env.port.to_string()])
        .output()
        .report_exit();
}

// ---------------------------------------------------------------------------
// 5. --abort：swapping 前干净回滚（清 staging + 状态文件）
// ---------------------------------------------------------------------------
#[test]
fn abort_rolls_back_cleanly_before_swap() {
    let env = TestEnv::new();
    let home = env.home();
    // 伪造 downloaded 现场：状态文件 + staging 完整副本（二进制未动的形态）
    let mut state = aproxy::install::state::InstallState::new_marking(
        env!("CARGO_PKG_VERSION"),
        aproxy::install::state::InstallSource::From,
    );
    let staged = aproxy::install::staging::staging_dir_in(&env.home(), env!("CARGO_PKG_VERSION"))
        .join(aproxy::install::staging::binary_name());
    std::fs::create_dir_all(staged.parent().unwrap()).unwrap();
    std::fs::write(&staged, b"staged-content").unwrap();
    state.phase = aproxy::install::state::InstallPhase::Downloaded;
    state.staged_path = Some(staged.display().to_string());
    aproxy::install::state::create_new_in(&home, state).unwrap();

    let out = env
        .install_cmd(&["--abort"])
        .output()
        .report_exit()
        .unwrap();
    assert!(out.status.success(), "abort 应成功");
    assert!(
        !aproxy::install::state::state_path_in(&home).exists(),
        "状态文件应删除"
    );
    assert!(!staged.exists(), "staged 副本应清理");
}

// ---------------------------------------------------------------------------
// 6. --abort：swapping 后只进不退 → 拒绝
// ---------------------------------------------------------------------------
#[test]
fn abort_rejected_after_swap_phase() {
    let env = TestEnv::new();
    let home = env.home();
    let mut state = aproxy::install::state::InstallState::new_marking(
        env!("CARGO_PKG_VERSION"),
        aproxy::install::state::InstallSource::From,
    );
    state.phase = aproxy::install::state::InstallPhase::Swapped;
    aproxy::install::state::create_new_in(&home, state).unwrap();

    let out = env
        .install_cmd(&["--abort"])
        .output()
        .report_exit()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "swapping 后 abort 应拒绝");
    assert!(
        aproxy::install::state::state_path_in(&home).exists(),
        "现场保留（续作或人工兜底）"
    );
}

// ---------------------------------------------------------------------------
// 6b. 实例运行中配置被改坏，目标版本应在交换之前报告诊断；配置、原实例与恢复记录都保住。
// ---------------------------------------------------------------------------
#[test]
fn install_instance_failure_exits_nonzero_and_keeps_restore() {
    let env = TestEnv::new();
    std::fs::write(
        env.home().join("settings.json"),
        r#"{"watchdog": {"enabled": false}}"#,
    )
    .unwrap();
    let bin = env.seed_bin();
    let cfg_file = env.home().join("broken.toml");
    std::fs::write(
        &cfg_file,
        format!(
            "base_url = \"https://broken.example.com\"\nlisten_addr = \"127.0.0.1:{}\"\n",
            env.port
        ),
    )
    .unwrap();
    let mut child = env
        .home
        .serve_cmd_with(&bin, &cfg_file)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn_ready()
        .unwrap();
    let run_dir = env.home().join("run");
    let restore_file = aproxy::spec::restore_path_in(&run_dir, &env.port.to_string());
    let mut ready = false;
    for _ in 0..100 {
        // 实例先写注册记录、再写恢复记录（src/server.rs），两个都在才算就绪：只等注册记录，
        // 紧接着读恢复记录在负载高时会扑空
        if aproxy::daemon::registry_pids_in(&run_dir).contains(&child.id())
            && restore_file.is_file()
        {
            ready = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(ready, "实例未就绪");
    let restore_before = std::fs::read_to_string(&restore_file).unwrap();

    // 运行中改坏配置（在跑的实例不受影响；任何版本按它重启都在 bind 前退出）
    std::fs::write(
        &cfg_file,
        format!(
            "base_url = \"ftp://bad.example\"\nlisten_addr = \"127.0.0.1:{}\"\n",
            env.port
        ),
    )
    .unwrap();

    let from = env.source_file("broken");
    let started = Instant::now();
    let out = env
        .install_cmd(&["--from", &from.display().to_string(), "--no-skills"])
        .output()
        .report_exit()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert_eq!(
        out.status.code(),
        Some(3),
        "实例级失败必须非零退出（Windows 接力路径修复前为 0）; stdout: {stdout} stderr: {stderr}"
    );
    assert!(
        stderr.contains("Precheck failed for the instance on port")
            && !stderr.contains("Rolling restarts stopped"),
        "应给出预检诊断: {stderr}"
    );
    // 失败发生在接手的目标版本进程里，经 CLI 轮询 install.state 转告
    assert!(
        stdout.contains("The target version has taken over"),
        "应交给目标版本驱动: {stdout}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(120),
        "失败应在有限时间内报告"
    );
    assert!(
        child.try_wait().report_exit().unwrap().is_none(),
        "原进程应继续服务"
    );

    // .restore 以原参数保住（修复前被删）
    let restore_after = std::fs::read_to_string(aproxy::spec::restore_path_in(
        &run_dir,
        &env.port.to_string(),
    ))
    .expect(".restore 必须保住");
    let spec_of = |s: &str| serde_json::from_str::<serde_json::Value>(s).unwrap()["spec"].clone();
    assert_eq!(spec_of(&restore_after), spec_of(&restore_before));
    let st = aproxy::install::state::load_in(&env.home()).expect("failed 现场保留");
    assert_eq!(st.phase, aproxy::install::state::InstallPhase::Failed);
    assert!(st.halted, "实例级失败应置 halted");
}

// ---------------------------------------------------------------------------
// 6c. unix 端到端回滚：--from 一个「能自报版本、但拉不起实例」的新二进制
//     → 交换前保留的 bin/aproxy.old-… 把实例按原参数拉回，CLI 非零退出。
//     假二进制自报 0.2.0-0：不低于版本下限，又比当前低（semver 里 0.2.0 线上
//     最小的版本），是降级：不交棒，滚动在 CLI 进程内执行
//     （交棒路径上的同一失败见 6d；Windows 的同一逻辑由 install_flow_lib 的
//     回滚用例覆盖——Windows 上造不出「能答 --version 却拒绝启动」的假 exe）
// ---------------------------------------------------------------------------
#[cfg(unix)]
#[test]
fn unix_install_rolls_back_instance_to_preserved_old_binary() {
    use std::os::unix::fs::PermissionsExt;
    let env = TestEnv::new();
    std::fs::write(
        env.home().join("settings.json"),
        r#"{"watchdog": {"enabled": false}}"#,
    )
    .unwrap();
    let bin = env.seed_bin();
    let cfg_file = env.home().join("unixrb.toml");
    std::fs::write(
        &cfg_file,
        format!(
            "base_url = \"https://unixrb.example.com\"\nlisten_addr = \"127.0.0.1:{}\"\n",
            env.port
        ),
    )
    .unwrap();
    let mut child = env
        .home
        .serve_cmd_with(&bin, &cfg_file)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn_ready()
        .unwrap();
    let old_pid = child.id();
    let run_dir = env.home().join("run");
    let mut ready = false;
    for _ in 0..100 {
        if aproxy::daemon::registry_pids_in(&run_dir).contains(&old_pid) {
            ready = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(ready, "实例未就绪");

    let fake = env.home().join("fake-new");
    std::fs::write(
        &fake,
        "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo \"aproxy v0.2.0-0\"; exit 0; fi\nexit 1\n",
    )
    .unwrap();
    std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();

    let out = env
        .install_cmd(&[
            "--from",
            &fake.display().to_string(),
            "--allow-downgrade",
            "--no-skills",
        ])
        .output()
        .report_exit()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "应非零退出: {stderr}");
    assert!(
        stderr.contains("old binary"),
        "应说明已用旧二进制拉回: {stderr}"
    );
    let _ = child.wait().report_exit();

    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let info = rt
        .block_on(aproxy::daemon::ipc_ping_in(&run_dir, &env.port.to_string()))
        .expect("实例应被旧二进制拉回");
    assert_ne!(info.instance.pid, old_pid);
    assert_eq!(
        info.instance.version,
        env!("CARGO_PKG_VERSION"),
        "拉回的是旧版本"
    );
    let image = aproxy::process::process_image_path(info.instance.pid).unwrap();
    assert!(
        is_retired_old(&env.home(), &image),
        "实例应跑在让位的旧二进制上: {image:?}"
    );
    assert!(
        aproxy::spec::restore_path_in(&run_dir, &env.port.to_string()).is_file(),
        ".restore 应在"
    );

    let _ = rt.block_on(aproxy::install::restart::stop_and_wait(
        &run_dir,
        &env.port.to_string(),
        Duration::from_secs(20),
    ));
}

/// unix 上起一个跑在规范 bin 上的实例，等它就绪
#[cfg(unix)]
fn start_bin_instance(env: &TestEnv, name: &str) -> std::process::Child {
    let cfg_file = env.home().join(format!("{name}.toml"));
    std::fs::write(
        &cfg_file,
        format!(
            "base_url = \"https://{name}.example.com\"\nlisten_addr = \"127.0.0.1:{}\"\n",
            env.port
        ),
    )
    .unwrap();
    let mut child = env
        .home
        .serve_cmd_with(aproxy::install::swap::bin_path_in(&env.home()), &cfg_file)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn_ready()
        .unwrap();
    let run_dir = env.home().join("run");
    for _ in 0..100 {
        if aproxy::daemon::registry_pids_in(&run_dir).contains(&child.id()) {
            return child;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    let _ = child.kill();
    let _ = child.wait().report_exit();
    panic!("实例未就绪");
}

/// unix 上把 `body` 写成可执行脚本
#[cfg(unix)]
fn write_script(path: &std::path::Path, body: &str) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::write(path, body).unwrap();
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(0o755)).unwrap();
}

// ---------------------------------------------------------------------------
// 6d. 交棒失败：目标二进制自报同一版本（会交给它），但不接手安装就退出 →
//     安装以失败收场，失败说清楚且可续作（不是 halted），实例与 bin 都没动。
// ---------------------------------------------------------------------------
#[cfg(unix)]
#[test]
fn handover_to_a_target_that_never_takes_over_fails_without_touching_anything() {
    let env = TestEnv::new();
    std::fs::write(
        env.home().join("settings.json"),
        r#"{"watchdog": {"enabled": false}}"#,
    )
    .unwrap();
    env.seed_bin();
    let mut child = start_bin_instance(&env, "refuse");
    let pid = child.id();

    let fake = env.home().join("fake-refuse");
    write_script(
        &fake,
        &format!(
            "#!/bin/sh\nif [ \"$1\" = \"--version\" ]; then echo \"aproxy v{}\"; exit 0; fi\nexit 1\n",
            env!("CARGO_PKG_VERSION")
        ),
    );
    let started = Instant::now();
    let out = env
        .install_cmd(&["--from", &fake.display().to_string(), "--no-skills"])
        .output()
        .report_exit()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "应非零退出: {stderr}");
    assert!(
        stderr.contains("did not take over"),
        "应说明目标没有接手: {stderr}"
    );
    assert!(
        started.elapsed() < Duration::from_secs(20),
        "接手者退出应被立即发现，而不是等满超时"
    );

    let run_dir = env.home().join("run");
    let st = aproxy::install::state::load_in(&env.home()).expect("failed 现场保留");
    assert_eq!(st.phase, aproxy::install::state::InstallPhase::Failed);
    assert!(!st.halted, "交棒失败可续作，不是实例级失败");
    assert_eq!(
        std::fs::read(aproxy::install::swap::bin_path_in(&env.home())).unwrap(),
        std::fs::read(env!("CARGO_BIN_EXE_aproxy")).unwrap(),
        "bin 不应被换"
    );
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let info = rt
        .block_on(aproxy::daemon::ipc_ping_in(&run_dir, &env.port.to_string()))
        .expect("实例应仍在线");
    assert_eq!(info.instance.pid, pid, "实例不应被重启");
    assert_eq!(info.state, aproxy::daemon::InstanceState::Serving);

    let _ = rt.block_on(aproxy::install::restart::stop_and_wait(
        &run_dir,
        &env.port.to_string(),
        Duration::from_secs(20),
    ));
    let _ = child.wait().report_exit();
}

// ---------------------------------------------------------------------------
// 6e. 早交接的证据与失败转告：目标二进制是一层包装（记下自己被怎样调用，
//     install 交给真二进制，其余一律失败）。安装者应以 `install --continue
//     --handover-from <pid>` 拉起它；接手者滚动时新二进制拉不起实例 → 用
//     旧二进制拉回、halted；安装者把接手者记下的原因转告用户并非零退出。
// ---------------------------------------------------------------------------
#[cfg(unix)]
#[test]
fn staged_target_drives_the_install_and_its_failure_reaches_the_installer() {
    let env = TestEnv::new();
    std::fs::write(
        env.home().join("settings.json"),
        r#"{"watchdog": {"enabled": false}}"#,
    )
    .unwrap();
    env.seed_bin();
    let mut child = start_bin_instance(&env, "wrapped");

    let calls = env.home().join("wrapper-calls.log");
    let wrapper = env.home().join("wrapper");
    write_script(
        &wrapper,
        &format!(
            "#!/bin/sh\necho \"$*\" >> '{calls}'\n\
             if [ \"$1\" = \"--version\" ]; then echo \"aproxy v{version}\"; exit 0; fi\n\
             if [ \"$1\" = \"install\" ]; then exec '{real}' \"$@\"; fi\n\
             exit 1\n",
            calls = calls.display(),
            version = env!("CARGO_PKG_VERSION"),
            real = env!("CARGO_BIN_EXE_aproxy"),
        ),
    );
    let out = env
        .install_cmd(&["--from", &wrapper.display().to_string(), "--no-skills"])
        .output()
        .report_exit()
        .unwrap();
    let stdout = String::from_utf8_lossy(&out.stdout);
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(
        out.status.code(),
        Some(1),
        "stdout: {stdout} stderr: {stderr}"
    );
    assert!(
        stdout.contains("The target version has taken over"),
        "{stdout}"
    );
    // 「实例 <端口> 滚动重启失败」只出现在接手者记下的 last_error 里（中止指引
    // 是安装者自己的文案），据此确认原因是从接手者转告过来的
    assert!(
        stderr.contains(&format!(
            "Rolling restart failed for the instance on port {}",
            env.port
        )) && stderr.contains("Rolling restarts stopped"),
        "应转告接手者的失败原因与中止指引: {stderr}"
    );
    let log = std::fs::read_to_string(&calls).unwrap();
    assert!(
        log.lines()
            .any(|l| l.starts_with("install --continue --handover-from ")),
        "安装者应指名交给目标二进制: {log}"
    );

    let run_dir = env.home().join("run");
    let st = aproxy::install::state::load_in(&env.home()).expect("failed 现场保留");
    assert_eq!(st.phase, aproxy::install::state::InstallPhase::Failed);
    assert!(st.halted);
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .unwrap();
    let info = rt
        .block_on(aproxy::daemon::ipc_ping_in(&run_dir, &env.port.to_string()))
        .expect("实例应被旧二进制拉回");
    let image = aproxy::process::process_image_path(info.instance.pid).unwrap();
    assert!(
        is_retired_old(&env.home(), &image),
        "实例应跑在让位的旧二进制上: {image:?}"
    );

    let _ = rt.block_on(aproxy::install::restart::stop_and_wait(
        &run_dir,
        &env.port.to_string(),
        Duration::from_secs(20),
    ));
    let _ = child.wait().report_exit();
}

// ---------------------------------------------------------------------------
// 7. 并发安装锁：已有新鲜安装 → 第二个 install 拒绝
// ---------------------------------------------------------------------------
#[test]
fn concurrent_install_rejected_by_lock() {
    let env = TestEnv::new();
    env.seed_bin();
    // 新鲜锁（installer_pid = 本进程 = 活着的 pid）
    let state = aproxy::install::state::InstallState::new_marking(
        env!("CARGO_PKG_VERSION"),
        aproxy::install::state::InstallSource::From,
    );
    aproxy::install::state::create_new_in(&env.home(), state).unwrap();

    let from = env.source_file("lock");
    let out = env
        .install_cmd(&["--json", "--from", &from.display().to_string()])
        .output()
        .report_exit()
        .unwrap();
    assert_eq!(out.status.code(), Some(1), "并发安装应被锁拒绝");
    let stdout = std::str::from_utf8(&out.stdout).unwrap();
    let result: serde_json::Value = serde_json::from_str(stdout.lines().last().unwrap()).unwrap();
    assert_eq!(result["error"]["code"], "install_in_progress");
}

// ---------------------------------------------------------------------------
// 8. `--version` 先于一切副作用（永久兼容契约 C5）：安装状态残留时，变更类命令
//    会顺带拉起续作，`--version`/`-V` 不会。对照组 restore 证明这个测试看得见
//    续作——终态残留一被续作接手就会删掉
// ---------------------------------------------------------------------------
#[test]
fn version_flag_does_not_resume_a_leftover_install() {
    let env = TestEnv::new();
    let state = aproxy::install::state::state_path_in(&env.home());
    std::fs::create_dir_all(state.parent().unwrap()).unwrap();
    std::fs::write(&state, r#"{"phase":"aborted","target_version":"0.2.0"}"#).unwrap();
    let run = |arg: &str| {
        let out = env.home.cmd().arg(arg).output().report_exit().unwrap();
        assert!(
            out.status.success(),
            "{arg}: {}",
            String::from_utf8_lossy(&out.stderr)
        );
    };

    run("--version");
    run("-V");
    std::thread::sleep(Duration::from_secs(2));
    assert!(state.exists(), "--version 不得拉起续作");

    run("restore");
    let deadline = Instant::now() + Duration::from_secs(15);
    while state.exists() {
        assert!(
            Instant::now() < deadline,
            "restore 应拉起续作并清掉终态残留"
        );
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// 写一个只会回答 `--version` 的假二进制（Windows 为 .cmd，unix 为 sh 脚本），
/// 输出给定的一行
fn fake_version_binary(env: &TestEnv, name: &str, line: &str) -> std::path::PathBuf {
    #[cfg(windows)]
    {
        let path = env.home().join(format!("{name}.cmd"));
        std::fs::write(&path, format!("@echo {line}\r\n")).unwrap();
        path
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let path = env.home().join(name);
        std::fs::write(&path, format!("#!/bin/sh\necho \"{line}\"\n")).unwrap();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o755)).unwrap();
        path
    }
}

// ---------------------------------------------------------------------------
// 9. 版本下限：低于 0.2.0 的目标一律拒绝，--allow-downgrade 也放不过去，什么都
//    不动。--from 两种来源：0.1.x 的二进制（输出 `aproxy 0.1.0`）、新格式里自报
//    低于下限的；在线安装指定版本号时在下载之前就拒绝（这里不联网）
// ---------------------------------------------------------------------------
#[test]
fn install_refuses_versions_below_0_2_0() {
    let env = TestEnv::new();
    let bin = env.seed_bin();
    let before = std::fs::read(&bin).unwrap();
    let legacy = fake_version_binary(&env, "legacy", "aproxy 0.1.0");
    let below = fake_version_binary(&env, "below", "aproxy v0.1.5 (desktop; fake)");
    let legacy = legacy.display().to_string();
    let below = below.display().to_string();
    for args in [
        vec![
            "--from",
            legacy.as_str(),
            "--allow-downgrade",
            "--no-skills",
        ],
        vec!["--from", below.as_str(), "--allow-downgrade", "--no-skills"],
        vec!["0.1.0", "--allow-downgrade", "--no-skills"],
    ] {
        let out = env.install_cmd(&args).output().report_exit().unwrap();
        let stderr = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(1), "{args:?}: {stderr}");
        assert!(
            stderr.contains("below the minimum 0.2.0") && stderr.contains("0.1.x"),
            "{args:?}: {stderr}"
        );
    }
    assert_eq!(std::fs::read(&bin).unwrap(), before, "bin 不应被动");
    assert!(
        !aproxy::install::install_dir_in(&env.home()).exists(),
        "拒绝发生在建安装状态与备料之前"
    );
}

// ---------------------------------------------------------------------------
// 10. --from 与 --variant 同用是核对（与 install --force --from --variant 同一语义）：
//     文件的变体（--version 的变体段）不是写的那一个就拒绝，什么都不动
// ---------------------------------------------------------------------------
#[test]
fn install_from_checks_the_variant() {
    let env = TestEnv::new();
    let bin = env.seed_bin();
    let before = std::fs::read(&bin).unwrap();
    let own = aproxy::install::force::VersionLine::own().variant.unwrap();
    let other = if own == aproxy::install::force::VARIANT_DESKTOP {
        aproxy::install::force::VARIANT_HEADLESS
    } else {
        aproxy::install::force::VARIANT_DESKTOP
    };
    let from = env.source_file("other-variant");
    let from = from.display().to_string();
    let out = env
        .install_cmd(&["--from", from.as_str(), "--variant", other, "--no-skills"])
        .output()
        .report_exit()
        .unwrap();
    let stderr = String::from_utf8_lossy(&out.stderr);
    assert_eq!(out.status.code(), Some(1), "{stderr}");
    assert!(
        stderr.contains(&format!("is a {own} build; --variant requires {other}")),
        "{stderr}"
    );
    assert_eq!(std::fs::read(&bin).unwrap(), before, "bin 不应被动");
    assert!(
        !aproxy::install::install_dir_in(&env.home()).exists(),
        "拒绝发生在建安装状态与备料之前"
    );
}

// ---------------------------------------------------------------------------
// 11. 带界面的产物在下载链的哪个渠道都没拿到：以 1 结束、不改装 headless（下载链分不清
//     「这一版没有它」与网络暂时出错）；没写 --variant 时提示 --variant headless 与
//     install --force，写了 --variant 的不提示
// ---------------------------------------------------------------------------
#[test]
fn a_desktop_build_no_channel_delivers_is_not_replaced() {
    let env = TestEnv::new();
    // 下载链只有一个必然连不上的地址：渠道全部失败，与 404 一样走「下载链失败」
    std::fs::write(
        env.home().join("settings.json"),
        r#"{"watchdog": {"enabled": false}, "update": {"download_chain": [{"url": "http://127.0.0.1:1/{asset}"}]}}"#,
    )
    .unwrap();
    let run = |args: &[&str]| {
        let out = env.install_cmd(args).output().report_exit().unwrap();
        let text = format!(
            "{}{}",
            String::from_utf8_lossy(&out.stdout),
            String::from_utf8_lossy(&out.stderr)
        );
        (out.status.code(), text)
    };
    let hint = "The default variant includes the desktop interface";
    let own = aproxy::install::force::VersionLine::own().variant.unwrap();

    // 没写 --variant：要装的就是本构建的变体，带界面的构建才提示
    let (code, text) = run(&["9.9.9", "--no-skills"]);
    assert_eq!(code, Some(1), "{text}");
    assert!(
        !text.contains("Trying "),
        "下载链失败不改试别的产物: {text}"
    );
    assert_eq!(
        text.contains(hint),
        own == aproxy::install::force::VARIANT_DESKTOP,
        "{text}"
    );
    for variant in ["desktop", "headless"] {
        let (code, text) = run(&["9.9.9", "--no-skills", "--variant", variant]);
        assert_eq!(code, Some(1), "{text}");
        assert!(!text.contains(hint), "写了 --variant 不提示: {text}");
    }
    assert!(
        !aproxy::install::swap::bin_path_in(&env.home()).exists(),
        "什么都没装"
    );
}
/// 真正的收编完成（含交棒）才发布环境结果。Windows 的注册表与菜单另经注入测试，
/// 子进程只验证跳过、已有 PATH 等不会打开真实系统存储的分支。
#[test]
fn adopt_reports_profile_integration_after_installing() {
    let home = TestHome::new();
    let profile = home.path().join("user profile");
    std::fs::create_dir(&profile).unwrap();
    let mut cmd = home.cmd();
    cmd.env(aproxy_ipc::home::USER_DIR_ENV, &profile)
        .env("XDG_DATA_HOME", profile.join("data"))
        .args(["install", "--adopt", "--no-skills", "--json"]);
    #[cfg(windows)]
    cmd.args(["--no-shortcut", "--no-path"]);
    let out = cmd.output_ready().unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8(out.stdout).unwrap();
    let result: serde_json::Value = serde_json::from_str(stdout.lines().last().unwrap()).unwrap();
    assert_eq!(result["outcome"], "installed");
    let steps = &result["integration"];
    #[cfg(windows)]
    {
        assert_eq!(steps["path"]["status"], "skipped");
        assert_eq!(steps["shortcut"]["status"], "skipped");
        assert!(std::fs::read_dir(&profile).unwrap().next().is_none());
    }
    #[cfg(unix)]
    {
        assert_eq!(steps["path"]["status"], "changed");
        assert!(profile.join(".profile").is_file());
        assert_eq!(
            steps["shortcut"]["status"],
            if cfg!(feature = "desktop") {
                "changed"
            } else {
                "skipped"
            }
        );
    }
    assert!(steps["path"]["reason"].is_string());
    assert!(steps["shortcut"]["touched"].is_array());
    let exe = aproxy::install::swap::bin_path_in(home.path());
    // 引导脚本从已在 bin 的同一镜像调用；禁用两个动作时不应重装，且没有下载。
    let out = home
        .cmd_with(&exe)
        .env(aproxy_ipc::home::USER_DIR_ENV, &profile)
        .env("XDG_DATA_HOME", profile.join("data"))
        .args([
            "install",
            "--adopt",
            "--integrate-only",
            "--no-path",
            "--no-shortcut",
        ])
        .output_ready()
        .unwrap();
    assert!(
        out.status.success(),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let text = String::from_utf8(out.stdout).unwrap();
    assert!(text.contains("Skipped PATH setup"));
    assert_eq!(text.contains("application menu"), cfg!(feature = "desktop"));

    #[cfg(unix)]
    {
        // 人工造成 PATH 步骤的局部失败：二进制仍然可用，退出码与安装结局都不能改变。
        let not_dir = profile.join("not-a-directory");
        std::fs::write(&not_dir, []).unwrap();
        let out = home
            .cmd_with(&exe)
            .env("HOME", not_dir)
            .args([
                "install",
                "--adopt",
                "--integrate-only",
                "--no-shortcut",
                "--json",
            ])
            .output_ready()
            .unwrap();
        assert!(out.status.success());
        let doc: serde_json::Value = serde_json::from_slice(&out.stdout).unwrap();
        assert_eq!(doc["integration"]["path"]["status"], "failed");
        assert!(
            String::from_utf8(out.stderr)
                .unwrap()
                .contains("to your user PATH manually")
        );
    }
}
