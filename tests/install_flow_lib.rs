//! install 库层诊断：continue_install 从 restarting 残局续作（接管者视角，
//! 进程内直接跑——子进程黑盒链路里看不到的卡点在此暴露）。

mod common;
use common::CopiedExecutable;
use common::ReportExit as _;
use common::{TestHome, free_port};

use std::path::Path;
use std::process::Stdio;
use std::time::{Duration, Instant};

/// live 测试（起真实守护 + 进程级 set_var APROXY_HOME）互斥：env 是进程级
/// 的，并行线程交错 set_var 会把对方守护的注册表指到别的 tempdir（实测
/// 90s 超时的根源）。async Mutex——guard 跨 await 持有整个测试期，串行执行
/// 所有 live 测试。
static LIVE_TEST_LOCK: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

/// 同时看到残留现场的两个安装者至多有一个接管；旧副本也不能再覆盖归属。
#[test]
fn stale_install_state_has_exactly_one_successor() {
    use aproxy::install::state::{self, InstallSource, InstallState};
    let home = TestHome::new();
    let path = home.path();
    let mut old = InstallState::new_marking("0.2.0-beta.1", InstallSource::From);
    old.installer_pid = 0;
    let mut old = state::create_new_in(path, old).unwrap();
    let start = std::sync::Barrier::new(3);
    let (left, right) = std::thread::scope(|scope| {
        let claim = |target| {
            start.wait();
            state::create_new_in(path, InstallState::new_marking(target, InstallSource::From))
        };
        let left = scope.spawn(move || claim("0.2.0-rc.1"));
        let right = scope.spawn(move || claim("0.2.0-rc.2"));
        start.wait();
        (left.join().unwrap(), right.join().unwrap())
    });
    let actual = state::load_in(path).unwrap();
    assert_ne!(left.is_ok(), right.is_ok(), "{left:?} {right:?}");
    let claimed = match (left, right) {
        (Ok(claimed), Err(other)) | (Err(other), Ok(claimed)) => {
            assert_eq!(other.code, "install_in_progress");
            claimed
        }
        _ => unreachable!(),
    };
    assert_eq!(actual, claimed);
    assert_eq!(
        state::write_in(path, &mut old).unwrap_err().code,
        "install_in_progress"
    );
    assert_eq!(
        state::remove_in(path, &old).unwrap_err().code,
        "install_in_progress"
    );
    assert_eq!(state::load_in(path).unwrap(), claimed);
}

/// 同版本的旧 staging 文件仍被占用时，只等短暂的共享冲突。
#[cfg(windows)]
#[test]
fn staged_copy_retries_a_windows_sharing_violation() {
    use std::os::windows::fs::OpenOptionsExt;
    let h = TestHome::new();
    let version = env!("CARGO_PKG_VERSION");
    let staging = aproxy::install::staging::staging_dir_in(h.path(), version);
    std::fs::create_dir_all(&staging).unwrap();
    let target = staging.join(aproxy::install::staging::binary_name());
    let held = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .share_mode(0)
        .open(&target)
        .unwrap();
    let result = std::thread::scope(|scope| {
        scope.spawn(move || {
            std::thread::sleep(Duration::from_millis(300));
            drop(held);
        });
        aproxy::install::staging::stage_from_in(h.path(), Path::new(common::APROXY), version)
    });
    assert_eq!(result.unwrap().path, target);
}

/// Windows 接力交棒：continue_install 返回 `HandedOver` 时状态文件**留给
/// 接棒者**继续完成，命令返回 ≠ 完成——轮询等待其收敛（接棒者要做完整
/// 交换 + 滚动重启，窗口给足 90s）。此前测试在交棒返回后立即断言状态
/// 文件已删，windows-latest 上高概率走进交棒分支而确定性失败——
/// alpha.12 / alpha.15 两次发版被它卡住 Release 的 test 门禁（留档预警
/// 应验后才定位到真正根因：不是超时竞态，是 HandedOver 语义未被测试跟上）。
async fn wait_handed_over_done(home: &std::path::Path, exit: &aproxy::install::flow::FlowExit) {
    if matches!(exit, aproxy::install::flow::FlowExit::HandedOver { .. }) {
        let deadline = std::time::Instant::now() + Duration::from_secs(90);
        while aproxy::install::state::state_path_in(home).exists() {
            if std::time::Instant::now() > deadline {
                panic!("交棒后接棒者 90s 未完成（install.state 仍在）");
            }
            tokio::time::sleep(Duration::from_millis(200)).await;
        }
    }
}

#[tokio::test(flavor = "current_thread")]
async fn continue_from_restarting_reclaims_instance() {
    let _guard = LIVE_TEST_LOCK.lock().await;
    // 测试进程内可见内部日志（tracing 默认无订阅者，输出被丢弃）
    let _ = tracing_subscriber::fmt()
        .with_env_filter(tracing_subscriber::EnvFilter::from_default_env())
        .with_test_writer()
        .try_init();
    let test_home = live_home();
    let home = test_home.path();
    let run_dir = home.join("run");
    std::fs::create_dir_all(&run_dir).unwrap();

    let bin = aproxy::install::swap::bin_path_in(home);
    std::fs::create_dir_all(bin.parent().unwrap()).unwrap();
    std::fs::copy(env!("CARGO_BIN_EXE_aproxy"), &bin).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    // 端口：bind 试探选取——pid 派生可能撞上 Windows 动态端口排除区间
    // （Hyper-V/WinNAT 保留块，bind 报「无权限或被系统保留」）
    let port = free_port();
    let cfg_file = home.join("cfg.toml");
    std::fs::write(
        &cfg_file,
        format!("base_url = \"https://libdiag.example.com\"\nlisten_addr = \"127.0.0.1:{port}\"\n"),
    )
    .unwrap();
    let dbg_err = std::fs::File::create(home.join("daemon-stderr.log")).unwrap();
    let mut child = test_home
        .serve_cmd_with(&bin, &cfg_file)
        .stdout(Stdio::null())
        .stderr(dbg_err)
        .spawn_ready()
        .unwrap();
    std::thread::sleep(Duration::from_millis(500));
    println!(
        "--- 守护早期存活: {:?} stderr: {}",
        child.try_wait().report_exit(),
        std::fs::read_to_string(home.join("daemon-stderr.log")).unwrap_or_default()
    );
    let old_pid = child.id();
    // 就绪：注册表出现
    let mut ready = false;
    for _ in 0..100 {
        if aproxy::daemon::registry_pids_in(&run_dir).contains(&old_pid) {
            ready = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(ready, "实例未就绪");
    // 失败诊断：dump 守护日志与启动错误
    let logs = home.join("logs");
    if let Ok(rd) = std::fs::read_dir(&logs) {
        for f in rd.flatten() {
            println!(
                "--- log {}: {}",
                f.file_name().to_string_lossy(),
                std::fs::read_to_string(f.path()).unwrap_or_default()
            );
        }
    }

    // 真实广播：实例置入 swap_phase（swapping 前的 ACK 形态）——续作 restart
    // 不得跳过它（跳过条件要求 !swap_phase）
    aproxy::install::broadcast::ack_one(&run_dir, &port.to_string())
        .await
        .expect("PrepareSwap 广播应成功");

    // 伪造 restarting 残局（原安装者已死 + updated_at 过期 = is_takeable 通过）
    let mut state = aproxy::install::state::InstallState::new_marking(
        env!("CARGO_PKG_VERSION"),
        aproxy::install::state::InstallSource::From,
    );
    state.phase = aproxy::install::state::InstallPhase::Restarting;
    state.instance_snapshot = vec![port.to_string()];
    state.from_path = Some(bin.display().to_string());
    state.staged_path = Some(bin.display().to_string());
    state.installer_pid = u32::MAX - 7; // 不存在的 pid（原安装者已死）
    state.updated_at =
        aproxy::watchdog::now_secs().saturating_sub(aproxy::install::state::STALE_AFTER_SECS + 60);
    aproxy::install::state::create_new_in(home, state).unwrap();

    let t0 = Instant::now();
    let result = tokio::time::timeout(
        Duration::from_secs(60),
        aproxy::install::flow::continue_install(home, &run_dir, None, true),
    )
    .await;
    match result {
        Err(_) => panic!(
            "continue_install 60s 未返回——卡死复现（phase={:?}）",
            aproxy::install::state::load_in(home).map(|s| s.phase)
        ),
        Ok(Err(e)) => {
            // 失败诊断：dump 守护日志与启动错误
            let logs = home.join("logs");
            if let Ok(rd) = std::fs::read_dir(&logs) {
                for f in rd.flatten() {
                    println!(
                        "--- {}: {}",
                        f.file_name().to_string_lossy(),
                        std::fs::read_to_string(f.path()).unwrap_or_default()
                    );
                }
            }
            println!(
                "--- run/: {:?}",
                std::fs::read_dir(&run_dir).map(|rd| rd
                    .flatten()
                    .map(|x| x.file_name().to_string_lossy().to_string())
                    .collect::<Vec<_>>())
            );
            let startup = home.join("logs").join("startup.log");
            println!(
                "--- startup.log: {}",
                std::fs::read_to_string(&startup).unwrap_or_else(|_| "(无)".into())
            );
            panic!(
                "continue_install 失败: {e}（phase={:?}）",
                aproxy::install::state::load_in(home).map(|s| s.phase)
            );
        }
        Ok(Ok(exit)) => {
            wait_handed_over_done(home, &exit).await;
            println!("continue_install 完成: {exit:?}，耗时 {:?}", t0.elapsed());
        }
    }
    // 终态：state 清理（Completed 直接删；HandedOver 经上方等待接棒者收敛）
    assert!(
        !aproxy::install::state::state_path_in(home).exists(),
        "done 后状态文件应删除"
    );
    // 实例已滚动：新 pid + 退出更换阶段（restart 真跑的证据）
    let ping = aproxy::daemon::ipc_ping(&port.to_string()).await;
    let info = ping.expect("滚动后实例应可 ping");
    assert_ne!(info.instance.pid, old_pid, "实例应已滚动到新 pid");
    assert_eq!(
        info.state,
        aproxy::daemon::InstanceState::Serving,
        "滚动后应退出更换阶段"
    );
    // 收尾：滚动出的新实例是 detached 守护（不是 child），必须经 IPC 优雅
    // 停掉——只 kill 原 child（早已被滚动停止）会把它泄漏在测试机上
    let _ = aproxy::install::restart::stop_and_wait(
        &run_dir,
        &port.to_string(),
        Duration::from_secs(20),
    )
    .await;
    let _ = child.kill();
    let _ = child.wait().report_exit();
}

/// 恢复矩阵行「swapping 中（Windows bin 空窗）」的**有实例版本**：实例已
/// ACK（swap_phase 置位）+ staging 完整在盘。续作重入 run_forward_from_staged
/// 时 phase(Swapping) 已高于 Broadcasting/Acked——相位守卫必须跳过逆向
/// advance，广播幂等重做后重入 Swapping 完成交换与滚动（无守卫版本会被
/// 状态机「非法迁移 Swapping → Broadcasting」拒绝，回归用）。
#[tokio::test(flavor = "current_thread")]
async fn continue_from_swapping_with_live_instance_redoes_swap() {
    let _guard = LIVE_TEST_LOCK.lock().await;
    let test_home = live_home();
    let home = test_home.path();
    let run_dir = home.join("run");
    std::fs::create_dir_all(&run_dir).unwrap();

    let bin = aproxy::install::swap::bin_path_in(home);
    std::fs::create_dir_all(bin.parent().unwrap()).unwrap();
    std::fs::copy(env!("CARGO_BIN_EXE_aproxy"), &bin).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    let port = free_port();
    let cfg_file = home.join("cfg.toml");
    std::fs::write(
        &cfg_file,
        format!("base_url = \"https://libdiag.example.com\"\nlisten_addr = \"127.0.0.1:{port}\"\n"),
    )
    .unwrap();
    let mut child = test_home
        .serve_cmd_with(&bin, &cfg_file)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn_ready()
        .unwrap();
    let old_pid = child.id();
    let mut ready = false;
    for _ in 0..100 {
        if aproxy::daemon::registry_pids_in(&run_dir).contains(&old_pid) {
            ready = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(ready, "实例未就绪");

    // swapping 现场语义：实例已 ACK（swap_phase 置位）+ staging 完整在盘
    aproxy::install::broadcast::ack_one(&run_dir, &port.to_string())
        .await
        .expect("PrepareSwap 广播应成功");
    let staged = aproxy::install::staging::staging_dir_in(home, env!("CARGO_PKG_VERSION"))
        .join(aproxy::install::staging::binary_name());
    std::fs::create_dir_all(staged.parent().unwrap()).unwrap();
    std::fs::copy(env!("CARGO_BIN_EXE_aproxy"), &staged).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    let mut state = aproxy::install::state::InstallState::new_marking(
        env!("CARGO_PKG_VERSION"),
        aproxy::install::state::InstallSource::From,
    );
    state.phase = aproxy::install::state::InstallPhase::Swapping;
    state.instance_snapshot = vec![port.to_string()];
    state.from_path = Some(bin.display().to_string());
    state.staged_path = Some(staged.display().to_string());
    state.installer_pid = u32::MAX - 7;
    state.updated_at =
        aproxy::watchdog::now_secs().saturating_sub(aproxy::install::state::STALE_AFTER_SECS + 60);
    aproxy::install::state::create_new_in(home, state).unwrap();

    let result = tokio::time::timeout(
        Duration::from_secs(90),
        aproxy::install::flow::continue_install(home, &run_dir, None, true),
    )
    .await;
    if result.is_err() {
        let cur = aproxy::install::state::load_in(home).map(|s| format!("{:?}", s.phase));
        panic!("swapping 有实例续作 90s 未返回（phase={cur:?}）");
    }
    let exit = result
        .expect("swapping 有实例续作应完成")
        .expect("swapping 有实例续作不应报错");
    wait_handed_over_done(home, &exit).await;
    assert!(
        !aproxy::install::state::state_path_in(home).exists(),
        "done 后状态文件应删除"
    );
    let info = aproxy::daemon::ipc_ping_in(&run_dir, &port.to_string())
        .await
        .expect("滚动后实例应可 ping");
    assert_ne!(info.instance.pid, old_pid, "实例应已滚动到新 pid");
    assert_eq!(
        info.state,
        aproxy::daemon::InstanceState::Serving,
        "滚动后应退出更换阶段"
    );
    // 收尾：滚动出的新实例是 detached 守护（不是 child），必须经 IPC 优雅
    // 停掉——只 kill 原 child（早已被滚动停止）会把它泄漏在测试机上
    let _ = aproxy::install::restart::stop_and_wait(
        &run_dir,
        &port.to_string(),
        Duration::from_secs(20),
    )
    .await;
    let _ = child.kill();
    let _ = child.wait().report_exit();
}

// ---------------------------------------------------------------------------
// 恢复矩阵崩溃注入（无实例快路径形态——覆盖纯文件舞的各中断点；有实例的
// 续作由上方测试覆盖）。
// ---------------------------------------------------------------------------

use aproxy::install::state::{InstallPhase, InstallSource, InstallState};

/// 残局构造：phase + 过期时间 + 死 pid（is_takeable 通过）+ from/staged 路径。
fn crash_state(phase: InstallPhase, from: &Path, staged: Option<&Path>) -> InstallState {
    let mut state = InstallState::new_marking(env!("CARGO_PKG_VERSION"), InstallSource::From);
    state.phase = phase;
    state.from_path = Some(from.display().to_string());
    state.staged_path = staged.map(|p| p.display().to_string());
    state.installer_pid = u32::MAX - 7;
    state.updated_at =
        aproxy::watchdog::now_secs().saturating_sub(aproxy::install::state::STALE_AFTER_SECS + 60);
    state
}

/// 库层故障注入刻意让进程所见的 home 与安装现场不同：禁止早交棒，才能观察进程内续作。
/// 两者都由 TestHome 隔离；版本探测继承前者，且不会并行下载 skill。
async fn in_process_homes() -> (tokio::sync::MutexGuard<'static, ()>, TestHome, TestHome) {
    let lock = LIVE_TEST_LOCK.lock().await;
    (lock, live_home(), TestHome::new())
}

fn usable_from(home: &Path) -> std::path::PathBuf {
    let from = home.join("download.exe");
    std::fs::copy(env!("CARGO_BIN_EXE_aproxy"), &from).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&from, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    from
}

/// 恢复矩阵行「downloading 中」：staging 半截文件 → 删半截重下 → done。
#[tokio::test(flavor = "current_thread")]
async fn crash_during_downloading_redownloads() {
    let (_lock, _probe_home, dir) = in_process_homes().await;
    let home = dir.path();
    let run_dir = home.join("run");
    std::fs::create_dir_all(&run_dir).unwrap();
    let from = usable_from(home);
    // 半截 staged（损坏的截断文件——备料会整体重做覆盖它）
    let staged = aproxy::install::staging::staging_dir_in(home, env!("CARGO_PKG_VERSION"))
        .join(aproxy::install::staging::binary_name());
    std::fs::create_dir_all(staged.parent().unwrap()).unwrap();
    std::fs::write(&staged, b"truncated").unwrap();
    let state = crash_state(InstallPhase::Downloading, &from, Some(&staged));
    aproxy::install::state::create_new_in(home, state.clone()).unwrap();

    aproxy::install::flow::continue_install(home, &run_dir, None, true)
        .await
        .expect("downloading 中断续作应完成");
    assert!(
        !aproxy::install::state::state_path_in(home).exists(),
        "续作应走到 done 清状态"
    );
    assert!(bin_works(home), "重备料后规范位置应有可用二进制");
}

/// 恢复矩阵行「swapping 中（Windows bin 空窗：旧已让位、新未落位）」——
/// 计划标注的最要命失败态：bin 只有让位的 aproxy.old-…（+半截的 aproxy.tmp-…），
/// staging 完整。让位之前 old_path 已记进状态。续作从 staging 重新落位 → bin 恢复
/// → done。
#[cfg(windows)]
#[tokio::test(flavor = "current_thread")]
async fn crash_during_swapping_recovers_from_staging() {
    let (_lock, _probe_home, dir) = in_process_homes().await;
    let home = dir.path();
    let run_dir = home.join("run");
    std::fs::create_dir_all(&run_dir).unwrap();
    let from = usable_from(home);

    // 空窗现场：bin 缺失、让位的旧二进制在场（可用旧版）、临时名半成品、staging 完整
    let bin_dir = aproxy::install::swap::bin_dir_in(home);
    let old = bin_dir.join(aproxy::install::swap::unique_name(
        aproxy::install::swap::OLD_PREFIX,
    ));
    let new_tmp = bin_dir.join(aproxy::install::swap::unique_name(
        aproxy::install::swap::TMP_PREFIX,
    ));
    std::fs::create_dir_all(&bin_dir).unwrap();
    assert!(!aproxy::install::swap::bin_path_in(home).exists());
    std::fs::copy(env!("CARGO_BIN_EXE_aproxy"), &old).unwrap();
    std::fs::write(&new_tmp, b"half-written-new").unwrap();
    let staged = aproxy::install::staging::staging_dir_in(home, env!("CARGO_PKG_VERSION"))
        .join(aproxy::install::staging::binary_name());
    std::fs::create_dir_all(staged.parent().unwrap()).unwrap();
    std::fs::copy(env!("CARGO_BIN_EXE_aproxy"), &staged).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&staged, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let mut state = crash_state(InstallPhase::Swapping, &from, Some(&staged));
    state.old_path = Some(old.display().to_string());
    aproxy::install::state::create_new_in(home, state).unwrap();

    aproxy::install::flow::continue_install(home, &run_dir, None, true)
        .await
        .expect("swapping 空窗续作应完成");
    // 终态：bin 恢复可用、半截的临时名被清掉、旧二进制在 cleaning 删除（无实例无镜像锁）
    assert!(bin_works(home), "空窗后 bin 应从 staging 恢复");
    assert!(!new_tmp.exists(), "半截的临时名应被清掉");
    assert!(!old.exists(), "让位的旧二进制应在 cleaning 删除");
    assert!(!aproxy::install::state::state_path_in(home).exists());
}

/// 恢复矩阵行「swapped」：bin=新、让位的旧二进制在场 → 续作直接进尾部（滚动/
/// 终验/清理）→ done。
#[tokio::test(flavor = "current_thread")]
async fn crash_after_swap_finishes_tail() {
    let (_lock, _probe_home, dir) = in_process_homes().await;
    let home = dir.path();
    let run_dir = home.join("run");
    std::fs::create_dir_all(&run_dir).unwrap();
    let from = usable_from(home);
    // swapped 现场：bin=新（可用）、让位的旧二进制在场
    let bin = aproxy::install::swap::bin_path_in(home);
    let old = aproxy::install::swap::bin_dir_in(home).join(aproxy::install::swap::unique_name(
        aproxy::install::swap::OLD_PREFIX,
    ));
    std::fs::create_dir_all(bin.parent().unwrap()).unwrap();
    std::fs::copy(env!("CARGO_BIN_EXE_aproxy"), &bin).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    std::fs::write(&old, b"old-binary").unwrap();
    let mut state = crash_state(InstallPhase::Swapped, &from, None);
    state.old_path = Some(old.display().to_string());
    aproxy::install::state::create_new_in(home, state).unwrap();

    aproxy::install::flow::continue_install(home, &run_dir, None, true)
        .await
        .expect("swapped 残留续作应完成");
    assert!(bin_works(home));
    assert!(!old.exists(), "尾部 cleaning 应删除让位的旧二进制");
    assert!(!aproxy::install::state::state_path_in(home).exists());
}

/// 恢复矩阵行「任何阶段：状态文件损坏」→ 按无/失效处理，continue 静默退出
/// （不 crash 不留半成品）。
#[tokio::test(flavor = "current_thread")]
async fn corrupted_state_file_is_handled_cleanly() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let run_dir = home.join("run");
    let state = aproxy::install::state::state_path_in(home);
    std::fs::create_dir_all(state.parent().unwrap()).unwrap();
    std::fs::write(&state, "{corrupted").unwrap();
    // 静默退出：无残留、无 panic（库层返回 Ok——无有效状态即无事发生）
    aproxy::install::flow::continue_install(home, &run_dir, None, true)
        .await
        .expect("损坏状态文件应被静默处置");
}

/// 恢复矩阵行「没有状态文件，宣告却还在」：有效的宣告（安装者健在）不动；unix 上过期的
/// 宣告（安装者崩溃时来不及删的文件）由续作删掉——看护者见到过期宣告就拉起续作，不删就
/// 每轮拉起一个立即退出的续作，一直循环下去。Windows 的宣告节随进程消失，只验前一半。
#[tokio::test(flavor = "current_thread")]
async fn without_state_only_an_expired_announcement_is_removed() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let run_dir = home.join("run");
    let active =
        aproxy::install::announce::Announcer::create(home, &run_dir).expect("宣告创建失败");
    aproxy::install::flow::continue_install(home, &run_dir, None, true)
        .await
        .expect("没有状态文件时续作应静默完成");
    assert!(
        aproxy::install::announce::read(home, &run_dir).is_some(),
        "有效的宣告不得被删"
    );
    drop(active);
    #[cfg(unix)]
    {
        let file = aproxy::install::announce::location(home, &run_dir);
        // 16 个零字节：安装者 pid 0、心跳停在 1970 年——崩溃留下的过期宣告
        std::fs::write(&file, [0u8; 16]).unwrap();
        assert!(aproxy::install::announce::read(home, &run_dir).is_some());
        aproxy::install::flow::continue_install(home, &run_dir, None, true)
            .await
            .expect("没有状态文件时续作应静默完成");
        assert!(!file.exists(), "过期的宣告应已删掉");
    }
}

/// 恢复矩阵行「cleaning 残留（删除旧二进制中崩溃）」→ 重入不回退重验
/// （Cleaning → Verifying 逆向迁移会被状态机拒绝——相位守卫修复的回归），
/// 重做清理即 done。
#[tokio::test(flavor = "current_thread")]
async fn crash_during_cleaning_resumes_without_backward_move() {
    let (_lock, _probe_home, dir) = in_process_homes().await;
    let home = dir.path();
    let run_dir = home.join("run");
    std::fs::create_dir_all(&run_dir).unwrap();
    let from = usable_from(home);
    let bin = aproxy::install::swap::bin_path_in(home);
    let old = aproxy::install::swap::bin_dir_in(home).join(aproxy::install::swap::unique_name(
        aproxy::install::swap::OLD_PREFIX,
    ));
    std::fs::create_dir_all(bin.parent().unwrap()).unwrap();
    std::fs::copy(env!("CARGO_BIN_EXE_aproxy"), &bin).unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&bin, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    std::fs::write(&old, b"old-binary-residual").unwrap();
    let mut state = crash_state(InstallPhase::Cleaning, &from, None);
    state.old_path = Some(old.display().to_string());
    aproxy::install::state::create_new_in(home, state).unwrap();

    aproxy::install::flow::continue_install(home, &run_dir, None, true)
        .await
        .expect("cleaning 残留续作应完成");
    assert!(bin_works(home));
    assert!(!old.exists(), "让位的旧二进制应重做清理");
    assert!(!aproxy::install::state::state_path_in(home).exists());
}

/// 恢复矩阵行「done 残留（清文件前崩溃）」→ 清文件即完成。
#[tokio::test(flavor = "current_thread")]
async fn done_residue_is_cleared() {
    let dir = tempfile::tempdir().unwrap();
    let home = dir.path();
    let run_dir = home.join("run");
    std::fs::create_dir_all(&run_dir).unwrap();
    let state = crash_state(InstallPhase::Done, &usable_from(home), None);
    aproxy::install::state::create_new_in(home, state.clone()).unwrap();
    aproxy::install::flow::continue_install(home, &run_dir, None, true)
        .await
        .expect("done 残留应被清理");
    assert!(!aproxy::install::state::state_path_in(home).exists());
}

/// 交棒的接手判定：安装者健在（宣告、进度都正常）时，只有它指名的续作
/// （`--handover-from <它的 pid>`）能接手。CLI 入口与看护者随手拉起的续作不带
/// 这个参数，指名别人的也不算——它们都得原地拒绝，否则会与指名的接手者同时
/// 推进同一个安装。指名接手者不再往下交：这里它在进程内把安装做完。
#[tokio::test(flavor = "current_thread")]
async fn only_the_named_successor_takes_over_a_live_install() {
    let (_lock, _probe_home, dir) = in_process_homes().await;
    let home = dir.path();
    let run_dir = home.join("run");
    std::fs::create_dir_all(&run_dir).unwrap();
    let from = usable_from(home);
    let staged = aproxy::install::staging::staging_dir_in(home, env!("CARGO_PKG_VERSION"))
        .join(aproxy::install::staging::binary_name());
    std::fs::create_dir_all(staged.parent().unwrap()).unwrap();
    std::fs::copy(env!("CARGO_BIN_EXE_aproxy"), &staged).unwrap();
    make_exec(&staged);
    // 健在的安装者 = 本测试进程，状态刚写过（不 stale）
    let mut state = InstallState::new_marking(env!("CARGO_PKG_VERSION"), InstallSource::From);
    state.phase = InstallPhase::Downloaded;
    state.from_path = Some(from.display().to_string());
    state.staged_path = Some(staged.display().to_string());
    aproxy::install::state::create_new_in(home, state).unwrap();

    for handover_from in [None, Some(u32::MAX - 3)] {
        let err = aproxy::install::flow::continue_install(home, &run_dir, handover_from, true)
            .await
            .expect_err("未被指名的续作不得接手");
        assert!(
            err.code == "install_in_progress",
            "{handover_from:?}: {err}"
        );
    }
    let untouched = aproxy::install::state::load_in(home).unwrap();
    assert_eq!(
        untouched.phase,
        InstallPhase::Downloaded,
        "拒绝时不得改动现场"
    );

    let exit =
        aproxy::install::flow::continue_install(home, &run_dir, Some(std::process::id()), true)
            .await
            .expect("指名的接手者应接手并完成");
    assert!(matches!(
        exit,
        aproxy::install::flow::FlowExit::Completed(_)
    ));
    assert!(!aproxy::install::state::state_path_in(home).exists());
    assert!(bin_works(home));
}

// ---------------------------------------------------------------------------
// 滚动重启失败回滚（实例级失败注入）：新二进制拉不起实例时，实例必须被旧
// 二进制按原参数拉回、.restore 完好、滚动中止且自动续作不再重试。
// ---------------------------------------------------------------------------

/// 隔离 home（TestHome，已关看护者：实验期间不让守护补种看护者）+ 进程级
/// APROXY_HOME（restart 原语 spawn 的隔代守护只继承进程 env）。
fn live_home() -> TestHome {
    let home = TestHome::new();
    // 续作只测二进制与实例，不能让并行的 skill 更新访问真实发布源。
    home.settings(r#"{"watchdog":{"enabled":false},"update":{"skill_auto_update":false}}"#);
    // 进程级注入 APROXY_HOME：本文件独占测试进程（cargo test 每 target 一
    // 进程），可安全 set_var。必须设在进程 env 上——spawn_detached 只继承
    // 父进程环境，仅给直接子进程 cmd.env 注入管不到隔代 spawn（实测教训：
    // 新守护把注册表写进真实 ~/.aproxy/run，测试轮询 tempdir 永远落空）。
    // edition 2024 下 set_var 为 unsafe（本测试单线程且无并发读 env，安全）。
    unsafe { std::env::set_var("APROXY_HOME", home.path()) };
    std::fs::create_dir_all(home.path().join("run")).unwrap();
    home
}

fn make_exec(p: &Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(p, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    #[cfg(windows)]
    let _ = p;
}

/// 在 `exe` 上起一个守护实例（配置写入 home），等注册表与恢复记录都写好，返回
/// (端口, 配置路径, 子进程)。
///
/// 只等注册表不够：守护先写注册表（.pid）、再写恢复记录（.restore），两次都是带 sync_all
/// 的原子写，中间有毫秒级的窗口（Linux 上尤其明显）。调用方紧接着就读 .restore，所以两样
/// 都要等到。
fn start_instance(
    test_home: &TestHome,
    exe: &Path,
    name: &str,
) -> (u16, std::path::PathBuf, std::process::Child) {
    let home = test_home.path();
    let port = free_port();
    let cfg = home.join(format!("{name}.toml"));
    std::fs::write(
        &cfg,
        format!("base_url = \"https://{name}.example.com\"\nlisten_addr = \"127.0.0.1:{port}\"\n"),
    )
    .unwrap();
    let child = test_home
        .serve_cmd_with(exe, &cfg)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn_ready()
        .unwrap();
    let run_dir = home.join("run");
    let pid = child.id();
    let mut ready = false;
    for _ in 0..100 {
        if aproxy::daemon::registry_pids_in(&run_dir).contains(&pid)
            && restore_spec_of(&run_dir, port).is_some()
        {
            ready = true;
            break;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    assert!(ready, "实例未就绪");
    (port, cfg, child)
}

/// 广播期间新启动的实例也要滚动，不能停在 swap 阶段。
#[tokio::test(flavor = "current_thread")]
async fn install_restarts_instances_discovered_during_broadcast() {
    use aproxy::install::state::{self, OBSERVER, Observer};
    use std::{cell::RefCell, rc::Rc};
    thread_local! {
        static HOME: RefCell<Option<Rc<TestHome>>> = const { RefCell::new(None) };
        static LATE: RefCell<Option<(u16, u32)>> = const { RefCell::new(None) };
    }
    let _serial = LIVE_TEST_LOCK.lock().await;
    let h = Rc::new(live_home());
    let home = h.path();
    let run_dir = home.join("run");
    let bin = aproxy::install::swap::bin_path_in(home);
    std::fs::create_dir_all(bin.parent().unwrap()).unwrap();
    std::fs::copy(common::APROXY, &bin).unwrap();
    make_exec(&bin);
    let (_first, _, _child) = start_instance(&h, &bin, "first");
    let staged =
        aproxy::install::staging::stage_from_in(home, &bin, env!("CARGO_PKG_VERSION")).unwrap();
    let mut install = crash_state(InstallPhase::Downloaded, &bin, Some(&staged.path));
    install.target_version = env!("CARGO_PKG_VERSION").into();
    let install = state::create_new_in(home, install).unwrap();
    HOME.replace(Some(h.clone()));
    let result = OBSERVER
        .scope(
            Observer {
                id: (std::process::id(), aproxy::watchdog::now_millis()),
                state: |state| {
                    if state.phase == InstallPhase::Broadcasting
                        && let Some(h) = HOME.take()
                    {
                        let bin = aproxy::install::swap::bin_path_in(h.path());
                        let (port, _, child) = start_instance(&h, &bin, "late");
                        LATE.replace(Some((port, child.id())));
                    }
                },
                progress: |_, _| {},
            },
            aproxy::install::flow::continue_install(
                home,
                &run_dir,
                Some(install.installer_pid),
                true,
            ),
        )
        .await;
    HOME.take();
    result.unwrap();
    let (port, original_pid) = LATE.take().unwrap();
    let info = aproxy::daemon::ipc_ping_in(&run_dir, &port.to_string())
        .await
        .unwrap();
    assert_eq!(info.state, aproxy::daemon::InstanceState::Serving);
    assert_ne!(info.instance.pid, original_pid);
}

/// 模拟 swap 之后的现场：运行中的规范 bin 改名为一个唯一的旧二进制名（Windows
/// 允许 rename 运行中镜像；unix 同理），bin 换成 `new_bin` 的内容。返回旧路径。
fn simulate_swap(home: &Path, new_bin: impl FnOnce(&Path)) -> std::path::PathBuf {
    let bin = aproxy::install::swap::bin_path_in(home);
    let old = aproxy::install::swap::bin_dir_in(home).join(aproxy::install::swap::unique_name(
        aproxy::install::swap::OLD_PREFIX,
    ));
    // Windows 的活镜像可以改名，但别的临时读句柄可能不共享删除权限。只等共享冲突，
    // 不掩盖路径、权限等错误，更不为一次改名中止正在验证的旧实例。
    let mut waits = [25, 50, 100, 200, 400, 800].into_iter();
    loop {
        match std::fs::rename(&bin, &old) {
            Err(e)
                if cfg!(windows)
                    && e.raw_os_error() == Some(32)
                    && let Some(ms) = waits.next() =>
            {
                std::thread::sleep(Duration::from_millis(ms))
            }
            other => break other.unwrap(),
        }
    }
    new_bin(&bin);
    make_exec(&bin);
    old
}

/// swapped 残局：续作直接进滚动尾部。target 取一个与在跑实例都不同的
/// 版本，保证「跳过已就绪」不会误跳。
fn swapped_state(home: &Path, port: u16, old: &Path, bin: &Path) {
    let mut state = InstallState::new_marking("99.0.0", InstallSource::From);
    state.phase = InstallPhase::Swapped;
    state.installer_version = None;
    state.instance_snapshot = vec![port.to_string()];
    state.old_path = Some(old.display().to_string());
    state.from_path = Some(bin.display().to_string());
    state.installer_pid = u32::MAX - 7;
    state.updated_at =
        aproxy::watchdog::now_secs().saturating_sub(aproxy::install::state::STALE_AFTER_SECS + 60);
    aproxy::install::state::create_new_in(home, state).unwrap();
}

/// `port` 的期望状态记录里的拉起规格；没有记录时为 None
fn restore_spec_of(run_dir: &Path, port: u16) -> Option<aproxy::spec::InstanceSpec> {
    aproxy::spec::read_restore_in(run_dir, &port.to_string())
        .expect("期望状态记录应读得懂")
        .map(|entry| entry.spec)
}

fn same_path(a: &Path, b: &Path) -> bool {
    a.canonicalize().unwrap() == b.canonicalize().unwrap()
}

/// 「新二进制拉不起实例」的两种形态：
/// - 不可执行（坏文件——spawn 本身失败：被杀软拦截/下载损坏的形态）；
/// - 启动即退出（新版本拒绝现有配置的形态：bind 之前就退出，不写 .restore
///   也不写注册表）。Windows 上用系统自带的 whoami.exe 充当「能启动、但
///   不认这些参数而立即退出」的二进制；unix 用 `exit 1` 脚本。
#[derive(Clone, Copy)]
enum BrokenNew {
    NotExecutable,
    ExitsImmediately,
}

fn write_broken(kind: BrokenNew, bin: &Path) {
    match kind {
        BrokenNew::NotExecutable => std::fs::write(bin, b"this is not an executable").unwrap(),
        BrokenNew::ExitsImmediately => {
            #[cfg(windows)]
            std::fs::copy(r"C:\Windows\System32\whoami.exe", bin).unwrap();
            #[cfg(unix)]
            std::fs::write(bin, b"#!/bin/sh\nexit 1\n").unwrap();
        }
    }
}

async fn rollback_case(kind: BrokenNew) {
    let dir = live_home();
    let home = dir.path();
    let run_dir = home.join("run");
    let bin = aproxy::install::swap::bin_path_in(home);
    std::fs::create_dir_all(bin.parent().unwrap()).unwrap();
    std::fs::copy(env!("CARGO_BIN_EXE_aproxy"), &bin).unwrap();
    make_exec(&bin);

    let (port, cfg, mut child) = start_instance(&dir, &bin, "rollback");
    let old_pid = child.id();
    let spec_before = restore_spec_of(&run_dir, port).expect("在跑实例应有期望状态记录");
    aproxy::install::broadcast::ack_one(&run_dir, &port.to_string())
        .await
        .expect("PrepareSwap 广播应成功");
    let old = simulate_swap(home, |b| write_broken(kind, b));
    swapped_state(home, port, &old, &bin);

    let err = tokio::time::timeout(
        Duration::from_secs(90),
        aproxy::install::flow::continue_install(home, &run_dir, None, true),
    )
    .await
    .expect("续作不应挂死")
    .expect_err("新二进制起不来，续作应失败");
    assert!(
        err.code == "install_restart_failed",
        "错误应说明已用旧二进制拉回: {err}"
    );

    // 实例已被旧二进制按同一份规格拉回：新 pid、跑在旧二进制上、期望状态记录完好
    let info = aproxy::daemon::ipc_ping_in(&run_dir, &port.to_string())
        .await
        .expect("回滚后实例应在线");
    assert_ne!(info.instance.pid, old_pid, "应是重新拉起的进程");
    let image = aproxy::process::process_image_path(info.instance.pid).expect("镜像路径可查");
    assert!(same_path(&image, &old), "实例应跑在旧二进制上: {image:?}");
    assert_eq!(
        restore_spec_of(&run_dir, port).as_ref(),
        Some(&spec_before),
        "期望状态记录应完好（同一份规格）"
    );
    assert!(
        spec_before
            .config_file()
            .is_some_and(|p| same_path(&p, &cfg)),
        "规格应指向配置文件: {spec_before:?}"
    );

    // 状态：failed + halted + 原因；在途清单已清（实例已恢复）
    let st = aproxy::install::state::load_in(home).expect("failed 现场保留");
    assert_eq!(st.phase, InstallPhase::Failed);
    assert_eq!(st.failed_at, Some(InstallPhase::Restarting));
    assert_eq!(
        st.installer_version.as_deref(),
        Some(env!("CARGO_PKG_VERSION"))
    );
    assert_eq!(st.error_code.as_deref(), Some("install_restart_failed"));
    assert_eq!(st.error_details, Some(serde_json::json!({"port": port})));
    assert_eq!(st.instance_outcomes.len(), 1);
    assert_eq!(st.instance_outcomes[0].port, port);
    assert_eq!(st.instance_outcomes[0].outcome, "rolled_back");
    assert!(st.halted, "实例级失败应置 halted");
    let replay = aproxy::install::InstallFailure::recorded(&st, st.last_error.clone().unwrap());
    assert_eq!(replay.render(aproxy_ipc::i18n::Lang::En), replay.message);
    assert!(replay.message.contains("old binary"));
    let zh = replay.render(aproxy_ipc::i18n::Lang::Zh);
    assert!(
        zh.contains("已用旧二进制") && zh.contains("滚动重启失败"),
        "{zh}"
    );
    assert!(
        st.pending_restores.is_empty(),
        "安装状态不存启动参数：在途清单恒为空"
    );

    // 自动续作不再重试：原地拒绝且不碰实例
    let err2 = aproxy::install::flow::continue_install(home, &run_dir, None, true)
        .await
        .expect_err("halted 后续作应拒绝");
    assert!(matches!(
        err2.into_cause(),
        aproxy::install::reason::Cause::Halted(_)
    ));
    let again = aproxy::daemon::ipc_ping_in(&run_dir, &port.to_string())
        .await
        .expect("实例应仍在线");
    assert_eq!(
        again.instance.pid, info.instance.pid,
        "halted 续作不得重启实例"
    );

    // 收尾：优雅停止本测试拉起的实例（隔离 home 内，按端口经 IPC）
    let _ = aproxy::install::restart::stop_and_wait(
        &run_dir,
        &port.to_string(),
        Duration::from_secs(20),
    )
    .await;
    let _ = child.wait().report_exit();
}

/// 交换后用户停掉快照中的一个端口，只滚动仍在服务的另一个；终验不把被停端口拉回来。
#[tokio::test(flavor = "current_thread")]
async fn rolling_restart_skips_a_port_stopped_during_the_install() {
    let _guard = LIVE_TEST_LOCK.lock().await;
    let dir = live_home();
    let home = dir.path();
    let run_dir = home.join("run");
    let bin = aproxy::install::swap::bin_path_in(home);
    std::fs::create_dir_all(bin.parent().unwrap()).unwrap();
    std::fs::copy(env!("CARGO_BIN_EXE_aproxy"), &bin).unwrap();
    make_exec(&bin);
    let (port, _, mut child) = start_instance(&dir, &bin, "kept");
    dir.stop_on_drop(port);
    let stopped = free_port();
    aproxy::install::broadcast::ack_one(&run_dir, &port.to_string())
        .await
        .unwrap();
    let old = simulate_swap(home, |b| {
        std::fs::copy(env!("CARGO_BIN_EXE_aproxy"), b).unwrap();
    });
    swapped_state(home, port, &old, &bin);
    let mut st = aproxy::install::state::load_in(home).unwrap();
    st.target_version = env!("CARGO_PKG_VERSION").into();
    st.instance_snapshot.insert(0, stopped.to_string());
    aproxy::install::state::write_in(home, &mut st).unwrap();
    // 暂时挡住清场，读到的是终验后的真实结局，而不是轮询碰巧撞到的中间相位。
    let lock = aproxy::install::lock_install_in(home, Duration::ZERO).unwrap();
    let observe = async move {
        loop {
            let st = aproxy::install::state::load_in(home).unwrap();
            if st.phase == InstallPhase::Verifying {
                assert!(
                    st.instance_outcomes
                        .iter()
                        .any(|o| o.port == stopped && o.outcome == "skipped")
                );
                assert!(
                    st.instance_outcomes
                        .iter()
                        .any(|o| o.port == port && o.outcome == "restarted")
                );
                break;
            }
            tokio::time::sleep(Duration::from_millis(30)).await;
        }
        drop(lock);
    };
    let install = aproxy::install::flow::continue_install(home, &run_dir, None, true);
    tokio::time::timeout(Duration::from_secs(90), async {
        tokio::try_join!(install, async {
            observe.await;
            Ok(())
        })
    })
    .await
    .unwrap()
    .unwrap();
    let info = aproxy::daemon::ipc_ping_in(&run_dir, &port.to_string())
        .await
        .unwrap();
    assert_ne!(info.instance.pid, child.id());
    assert_eq!(info.instance.launch_reason, "upgrade");
    let version = env!("CARGO_PKG_VERSION");
    assert_eq!(info.instance.launch_note, format!("{version} -> {version}"));
    assert!(same_path(
        &aproxy::process::process_image_path(info.instance.pid).unwrap(),
        &bin
    ));
    assert!(
        aproxy::daemon::ipc_ping_in(&run_dir, &stopped.to_string())
            .await
            .is_err()
    );
    assert!(restore_spec_of(&run_dir, stopped).is_none());
    child.wait().report_exit().unwrap();
    assert!(!aproxy::install::state::state_path_in(home).exists());
}

/// 失败现场（failed + halted）里的实例其实都已从 bin 的二进制、以目标版本正常
/// 服务：续作收尾清场，不碰实例。只比版本不够——上面的回滚用例里实例跑在
/// 旧二进制上、版本号却相同，那里续作必须照旧拒绝
#[tokio::test(flavor = "current_thread")]
async fn halted_failure_is_cleaned_up_when_the_fleet_already_runs_the_target() {
    let _guard = LIVE_TEST_LOCK.lock().await;
    let dir = live_home();
    let home = dir.path();
    let run_dir = home.join("run");
    let bin = aproxy::install::swap::bin_path_in(home);
    std::fs::create_dir_all(bin.parent().unwrap()).unwrap();
    std::fs::copy(env!("CARGO_BIN_EXE_aproxy"), &bin).unwrap();
    make_exec(&bin);
    let (port, _cfg, mut child) = start_instance(&dir, &bin, "fleet-ok");
    let pid = child.id();

    let mut state = InstallState::new_marking(env!("CARGO_PKG_VERSION"), InstallSource::From);
    state.phase = InstallPhase::Failed;
    state.halted = true;
    state.last_error = Some("核验时找不到实例".into());
    state.instance_snapshot = vec![port.to_string()];
    state.installer_pid = u32::MAX - 7;
    aproxy::install::state::create_new_in(home, state).unwrap();

    let exit = aproxy::install::flow::continue_install(home, &run_dir, None, true)
        .await
        .expect("实例已在目标上，续作应收尾而不是拒绝");
    assert!(matches!(
        exit,
        aproxy::install::flow::FlowExit::Completed(_)
    ));
    assert!(
        aproxy::install::state::load_in(home).is_none(),
        "失败现场应已清除"
    );
    let live = aproxy::daemon::ipc_ping_in(&run_dir, &port.to_string())
        .await
        .expect("实例应仍在线");
    assert_eq!(live.instance.pid, pid, "收尾不得重启实例");

    let _ = aproxy::install::restart::stop_and_wait(
        &run_dir,
        &port.to_string(),
        Duration::from_secs(20),
    )
    .await;
    let _ = child.wait().report_exit();
}

#[tokio::test(flavor = "current_thread")]
async fn rolling_restart_rolls_back_when_new_binary_cannot_spawn() {
    let _guard = LIVE_TEST_LOCK.lock().await;
    rollback_case(BrokenNew::NotExecutable).await;
}

#[tokio::test(flavor = "current_thread")]
async fn rolling_restart_rolls_back_when_new_binary_exits_immediately() {
    let _guard = LIVE_TEST_LOCK.lock().await;
    rollback_case(BrokenNew::ExitsImmediately).await;
}

/// 审查原始复现（install-01）：实例运行中把配置改坏（新旧二进制都起不来）
/// → 滚动重启时新版本起不来、旧二进制拉回也失败。修复前：.restore 已被
/// 守护优雅退出删除、实例永久丢失。修复后：.restore 以原参数保住、在途
/// 记录留存、halted 中止，排除原因后 `aproxy restore` 可恢复。
#[tokio::test(flavor = "current_thread")]
async fn rolling_restart_keeps_restore_when_rollback_also_fails() {
    let _guard = LIVE_TEST_LOCK.lock().await;
    let dir = live_home();
    let home = dir.path();
    let run_dir = home.join("run");
    let bin = aproxy::install::swap::bin_path_in(home);
    std::fs::create_dir_all(bin.parent().unwrap()).unwrap();
    std::fs::copy(env!("CARGO_BIN_EXE_aproxy"), &bin).unwrap();
    make_exec(&bin);

    let (port, cfg, mut child) = start_instance(&dir, &bin, "down");
    let spec_before = restore_spec_of(&run_dir, port).unwrap();
    aproxy::install::broadcast::ack_one(&run_dir, &port.to_string())
        .await
        .unwrap();
    // 运行中改坏配置：在跑的实例不受影响，任何版本按它重启都会在 bind 前退出
    std::fs::write(
        &cfg,
        format!("base_url = \"ftp://bad.example\"\nlisten_addr = \"127.0.0.1:{port}\"\n"),
    )
    .unwrap();
    let old = simulate_swap(home, |b| {
        std::fs::copy(env!("CARGO_BIN_EXE_aproxy"), b).unwrap();
    });
    swapped_state(home, port, &old, &bin);

    let err = tokio::time::timeout(
        Duration::from_secs(90),
        aproxy::install::flow::continue_install(home, &run_dir, None, true),
    )
    .await
    .expect("续作不应挂死")
    .expect_err("新旧二进制都起不来，续作应失败");
    assert!(
        err.message.contains("aproxy restore"),
        "错误应指引 restore: {err}"
    );
    let _ = child.wait().report_exit();

    assert!(
        aproxy::daemon::ipc_ping_in(&run_dir, &port.to_string())
            .await
            .is_err(),
        "实例确实下线（新旧都起不来）"
    );
    assert_eq!(
        restore_spec_of(&run_dir, port).as_ref(),
        Some(&spec_before),
        "期望状态记录必须保住（下线的实例靠它恢复）"
    );
    let st = aproxy::install::state::load_in(home).unwrap();
    assert_eq!(st.phase, InstallPhase::Failed);
    assert_eq!(st.failed_at, Some(InstallPhase::Restarting));
    assert_eq!(
        st.installer_version.as_deref(),
        Some(env!("CARGO_PKG_VERSION"))
    );
    assert_eq!(st.error_code.as_deref(), Some("install_restart_failed"));
    assert_eq!(st.instance_outcomes.len(), 1);
    assert_eq!(st.instance_outcomes[0].outcome, "failed");
    assert!(st.halted);
    assert!(
        st.pending_restores.is_empty(),
        "安装状态不存启动参数：在途清单恒为空"
    );
}

/// 「已停未恢复」的在途实例：安装进程在旧实例已停、新实例未就绪的窗口
/// 崩溃——实例不在跑，留下的是它的期望状态记录（滚动重启的停止不删它）与安装
/// 状态里的端口快照。续作从 swapping 重入时重算快照必须把它并回去并按记录里的
/// 规格拉起（只看 IPC 枚举的话它被永久排除，续作照常 done 而实例从此下线）。
#[tokio::test(flavor = "current_thread")]
async fn continue_restores_instance_stopped_mid_restart() {
    let _guard = LIVE_TEST_LOCK.lock().await;
    let dir = live_home();
    let home = dir.path();
    let run_dir = home.join("run");
    let bin = aproxy::install::swap::bin_path_in(home);
    std::fs::create_dir_all(bin.parent().unwrap()).unwrap();
    std::fs::copy(env!("CARGO_BIN_EXE_aproxy"), &bin).unwrap();
    make_exec(&bin);

    // 实例跑起来再按滚动重启的方式停掉（记录留着），复刻窗口内的现场
    let (port, _cfg, mut child) = start_instance(&dir, &bin, "pending");
    let spec = restore_spec_of(&run_dir, port).unwrap();
    aproxy::install::restart::stop_and_wait(&run_dir, &port.to_string(), Duration::from_secs(20))
        .await
        .unwrap();
    let _ = child.wait().report_exit();
    assert_eq!(
        restore_spec_of(&run_dir, port).as_ref(),
        Some(&spec),
        "滚动重启的停止不得删期望状态记录"
    );

    let staged = aproxy::install::staging::staging_dir_in(home, env!("CARGO_PKG_VERSION"))
        .join(aproxy::install::staging::binary_name());
    std::fs::create_dir_all(staged.parent().unwrap()).unwrap();
    std::fs::copy(env!("CARGO_BIN_EXE_aproxy"), &staged).unwrap();
    make_exec(&staged);
    let mut state = crash_state(InstallPhase::Swapping, &bin, Some(&staged));
    state.instance_snapshot = vec![port.to_string()];
    aproxy::install::state::create_new_in(home, state).unwrap();

    let exit = tokio::time::timeout(
        Duration::from_secs(120),
        aproxy::install::flow::continue_install(home, &run_dir, None, true),
    )
    .await
    .expect("续作不应挂死")
    .expect("续作应完成");
    wait_handed_over_done(home, &exit).await;
    assert!(!aproxy::install::state::state_path_in(home).exists());

    let info = aproxy::daemon::ipc_ping_in(&run_dir, &port.to_string())
        .await
        .expect("在途实例应被续作拉起");
    assert_eq!(info.instance.version, env!("CARGO_PKG_VERSION"));
    assert!(
        restore_spec_of(&run_dir, port).is_some(),
        "拉起后期望状态记录应在"
    );

    let _ = aproxy::install::restart::stop_and_wait(
        &run_dir,
        &port.to_string(),
        Duration::from_secs(20),
    )
    .await;
}

fn bin_works(home: &Path) -> bool {
    let bin = aproxy::install::swap::bin_path_in(home);
    bin.is_file()
        && aproxy::install::staging::probe_version(&bin)
            .map(|v| v == env!("CARGO_PKG_VERSION"))
            .unwrap_or(false)
}
