//! 服务承载：前台与守护子进程共用的主循环（bind、注册、IPC、优雅关闭）、
//! 停止信号、日志初始化与配置错误落盘。
//!
//! 与 `commands/start.rs` 的分工：start 负责启动预检与后台拉起的父进程侧，
//! server 负责真正「跑起来」的服务进程本身。

use std::path::PathBuf;
use std::time::Duration;

use tracing_subscriber::EnvFilter;

use aproxy::config;
use aproxy::daemon;
use aproxy::settings;
use aproxy::spawn::startup::{LaunchReason, LaunchReport};
use aproxy::watchdog;
use aproxy_ipc::i18n::{Lang, current};

use crate::commands::start::text;
use crate::util::chrono_like_timestamp;

/// 本进程守护日志的最终路径（resolve + init 后写入，serve_forever 读取）。
/// `None` = 前台实例（日志走控制台，无文件，注册表 log_path 落空串）。
/// OnceLock 保证「进程生命周期内一次解析、处处一致」：随机名在日志初始化时
/// 生成，注册表/恢复记录/轮转共用同一份，不会各自生成出不同的名字。
static RESOLVED_DAEMON_LOG: std::sync::OnceLock<Option<PathBuf>> = std::sync::OnceLock::new();

/// 当前命令采用进程主目录；路径与后台拉起时写进规格的算法一致。
pub(crate) fn resolve_daemon_log_path(log_file: Option<&str>) -> PathBuf {
    aproxy::ops::start::daemon_log_path_in(&aproxy_ipc::home::home(), log_file)
}

/// 本进程守护日志的最终路径（serve_forever 消费）。None = 前台实例。
/// serve_forever 必在日志初始化之后运行（main.rs 的分支顺序保证），未初始化
/// 的违规调用按前台语义落空串处理（不 panic，与 log_path 空串消费方语义一致）。
pub(crate) fn resolved_daemon_log() -> Option<PathBuf> {
    RESOLVED_DAEMON_LOG.get().cloned().flatten()
}

/// 实例启动失败：绑定错误已经在本地记录，握手错误还要按协议交还父进程。
pub(crate) enum ServeFailure {
    /// 监听或 IPC 创建失败；只在命令入口按读者语言报告一次。
    Launch(LaunchReason),
    /// 工作进程握手失败，仍须传回静态/暂时失败的类别。
    Format(aproxy::transform::StartupError),
}

/// 服务主循环：前台实例与后台实例共用。bind、注册实例、启动 IPC 控制通道，
/// 一直服务到停止信号（Ctrl+C/SIGTERM 或 `aproxy stop` 经 IPC 触发）。
///
/// `cfg_path` 是这个实例的配置文件，None = 没有配置文件。`spec` 是后台实例的拉起规格，
/// None = 前台实例：日志在控制台，不写期望状态记录（关掉终端就是用户要它停下）。
pub(crate) async fn serve_forever(
    mut resolved: config::Resolved,
    cfg_path: Option<&std::path::Path>,
    spec: Option<aproxy::spec::InstanceSpec>,
    launch: aproxy::spec::Launch,
) -> Result<(), ServeFailure> {
    let daemon_child = spec.is_some();
    let cfg = &resolved.config;
    let listen_addr = cfg.listen_addr.clone();
    // 给人看的配置文件路径；没有配置文件时为空串
    let cfg_display = cfg_path
        .map(|p| p.display().to_string())
        .unwrap_or_default();
    // 进程台账（永久兼容契约 C3）：占用端口之前登记，`aproxy install --force` 靠它找到并
    // 结束本实例；端口取配置里的监听端口（强制安装据此核对 restore 有没有把实例拉回来），
    // config 是配置文件的绝对路径（拉不回的实例，强制安装据此告诉用户怎样启动），label
    // 是给人看的同一路径。正常退出由守卫删除；下面经 process::exit 的路径一律改走
    // util::exit，同样会删
    let cfg_abs = cfg_path.map(|p| std::path::absolute(p).unwrap_or_else(|_| p.to_path_buf()));
    let _ledger = crate::util::register_in_ledger(
        &aproxy_ipc::home::home(),
        aproxy_ipc::ledger::ROLE_INSTANCE,
        daemon::port_of(&listen_addr).parse().ok(),
        cfg_path.map(|_| cfg_display.as_str()),
        cfg_abs.as_deref(),
    );
    let listener = match tokio::net::TcpListener::bind(&listen_addr).await {
        Ok(l) => l,
        Err(e) => {
            // 守护子进程无控制台，eprintln 会被 Stdio::null 吞掉——失败原因必须
            // 走 report_config_error 落盘（startup.log），否则父进程超时提示指向
            // 的日志里查不到任何线索
            return Err(ServeFailure::Launch(LaunchReason::from_bind(
                &listen_addr,
                &e,
            )));
        }
    };
    let actual_addr = listener
        .local_addr()
        .expect("could not get the listener address")
        .to_string();
    let port = daemon::port_of(&actual_addr).to_string();

    // 配置的端口是 0（由系统分配）时，台账里登记的也是 0：强制安装据条目里的端口核对
    // 「实例有没有被拉回来」，0 对不上任何端口。拿到实际端口之后原子重写条目（同一个
    // 文件，守卫照旧负责删它）。重写不成只是少了这项核对，条目仍在、仍能据它结束本进程
    if daemon::port_of(&listen_addr) == "0"
        && let Some(entry) = aproxy_ipc::ledger::LedgerEntry::for_current_process(
            aproxy_ipc::ledger::ROLE_INSTANCE,
            port.parse().ok(),
            cfg_path.map(|_| cfg_display.as_str()),
            cfg_abs.as_deref(),
        )
        && let Err(e) = aproxy_ipc::ledger::write_entry_in(&aproxy_ipc::home::home(), &entry)
    {
        tracing::warn!(error = %e, "Could not update the ledger entry with the bound port");
    }

    // R1：先退役比自己旧的看护者，再创建控制端点——旧看护者处理死亡事件时会
    // 删掉同一路径上的 socket（见 watchdog::retire_older_watchdogs_in）
    watchdog::retire_older_watchdogs_in(&aproxy_ipc::home::home()).await;

    // 控制端点紧接 TCP 之后、注册表之前创建：失败就不登记、不写恢复记录、
    // 直接退出。带着一个 stop/status 都找不到的实例跑下去比启动失败更糟——
    // 它占着端口，用户只能按 pid 去杀；它的 .pid 还会覆盖同端口实例的记录。
    let ipc_endpoint = match daemon::bind_ipc(&port).await {
        Ok(endpoint) => endpoint,
        Err(e) => {
            return Err(ServeFailure::Launch(LaunchReason::Control {
                endpoint: daemon::endpoint_for(&port),
                port,
                error: e.to_string(),
            }));
        }
    };

    // 注册实例记录（bind 成功后才写，避免留下死记录）。实时观测值不进记录，
    // 由 IPC ping 应答携带。log_path 是本实例守护日志的最终路径（随机命名或
    // 用户自定义；前台实例无文件，为 null）——客户端（aproxy logs/start 提示）
    // 一律经 IPC/注册表向实例索取，不按端口拼路径。
    let daemon_log_path = resolved_daemon_log();
    let instance_id = aproxy::proxy::AppState::new_instance_id();
    let initial_secrets = cfg.known_secrets();
    let mut info = daemon::InstanceRecord {
        pid: std::process::id(),
        // 身份锚点：实例现算现写的启动标记（看门狗收养/处决/选举与 stop --force 按
        // 「pid + 本值」防 pid 复用，与二进制名无关）。算不出（没有定义标记的平台）落
        // 空串，这样的记录无法核验身份
        start: aproxy_ipc::ledger::start_marker(std::process::id()).unwrap_or_default(),
        // 与请求标识的前半段是同一个值：拿着一个 request_id 就认得出它是哪一次运行的
        instance_id: instance_id.to_string(),
        version: env!("CARGO_PKG_VERSION").to_string(),
        listen_addr: actual_addr.clone(),
        config_path: cfg_path.map(|_| cfg_display.clone()),
        // 注册表与 IPC ping 都会把它交给 status 展示（只用于展示），脱敏后再登记
        base_url: initial_secrets.replace(&aproxy_ipc::redact::url(&cfg.base_url)),
        started_at: daemon::now_millis(),
        log_path: daemon_log_path.as_ref().map(|p| p.display().to_string()),
        foreground: !daemon_child,
        launch_reason: launch.reason,
        launch_note: initial_secrets.replace(launch.note.as_deref().unwrap_or_default()),
    };
    // 提前占住 IPC 端点。只有交接期间需要临时的空历史；无插件实例直接构造最终状态。
    // 两代控制状态共享停机锁，旧连接收到的 stop 也必须阻止期望记录复活。
    use futures_util::FutureExt as _;
    use std::sync::{Arc, atomic::Ordering};
    let (stop_tx, stop_rx) = tokio::sync::watch::channel(false);
    let stop_requested = Arc::new(std::sync::Mutex::new(false));
    let stopping = stop_signal(stop_rx).shared();
    let control_for = |record: &daemon::InstanceRecord,
                       cfg: &config::Config,
                       stats: Arc<daemon::IpcStats>,
                       history| {
        stats.starting.store(true, Ordering::Release);
        Arc::new(daemon::ControlState {
            record: record.clone(),
            behavior: daemon::behavior_of(cfg),
            run_dir: daemon::run_dir().display().to_string(),
            stats,
            history,
            on_shutdown: stop_tx.clone(),
            stop_requested: stop_requested.clone(),
        })
    };
    let register = |record: &daemon::InstanceRecord| {
        if let Err(e) = daemon::write_instance_file(record) {
            tracing::warn!(error = %e, "Could not write the instance registry; proxy traffic is unaffected");
        }
    };
    let mut endpoint = Some(ipc_endpoint);
    let mut starting = None;
    let session = if cfg.plugins.is_empty() {
        aproxy::plugin::Session::default()
    } else {
        let history = aproxy::history::History::new(0, initial_secrets, instance_id.clone());
        let mut stats = daemon::IpcStats::default();
        stats.plugins = cfg.plugins.iter().map(|p| serde_json::json!({"name":p.name,"source":aproxy::plugin::source(p),"status":"starting","timeout_secs":p.timeout_secs})).collect();
        let (tx, rx) =
            tokio::sync::watch::channel(control_for(&info, cfg, Arc::new(stats), history));
        let task = tokio::spawn(daemon::serve_starting(endpoint.take().unwrap(), rx));
        register(&info);
        let address = daemon::endpoint_for(&port);
        let result = tokio::select! {
            result = aproxy::plugin::handoff(&mut resolved,&info,&address) => Some(result),
            _ = stopping.clone() => None,
        };
        match result {
            Some(Ok(session)) => {
                starting = Some((tx, task));
                session
            }
            other => {
                if let Some(Err(e)) = &other {
                    let _ = aproxy::spawn::publish_startup_failure(&daemon::run_dir(), &info, e);
                }
                task.abort();
                let _ = task.await;
                daemon::remove_registry_files(&actual_addr);
                return other.transpose().map(|_| ()).map_err(ServeFailure::Format);
            }
        }
    };
    let base_url = resolved.config.base_url.clone();
    let state = aproxy::proxy::AppState::for_instance(resolved.config, instance_id, &session);
    if let Some(dir) = &state.spool_dir {
        daemon::prepare_spool_dir(dir);
    }
    let app = aproxy::proxy::router(state.clone());
    info.base_url = state.history.redacted_url(&base_url);
    info.launch_note = state.history.secrets().replace(&info.launch_note);
    tracing::info!(launch_reason = %info.launch_reason, launch_note = %info.launch_note, "Instance started");
    register(&info);
    let control = control_for(
        &info,
        &state.config,
        state.stats.clone(),
        state.history.clone(),
    );
    let ipc_task = if let Some((tx, task)) = starting {
        let initial = tx.send_replace(control.clone());
        initial.history.announce_closing("startup");
        task
    } else {
        tokio::spawn(daemon::serve_ipc(endpoint.unwrap(), control.clone()))
    };
    let mut outcome = if state.config.formats.is_empty() {
        Some(Ok(()))
    } else {
        tokio::select! {
            result=state.handshake_formats()=>Some(result),
            _=stopping.clone()=>None,
        }
    };

    // 期望状态记录：后台实例到这里就算「应当在运行」，把拉起规格记下来。之后进程不在而
    // 记录还在（崩溃、断电、系统重启），restore 与看护者据此把它拉回来；只有 stop 删它。
    // 按实际端口命名。配置解析出的端口是 0（由系统分配）时，把实际拿到的端口钉进规格：
    // 否则记录按实际端口命名、规格却还是端口 0，每次恢复都换一个端口、多留一份拉不回的
    // 记录。
    //
    // 必须写在发布 serving 之前，否则紧跟着的 restart 可能读不到记录。握手期间收到的 stop
    // 通过 write_restore 共用的锁阻止记录复活，不能用一次无锁的就绪检查代替它。
    if matches!(outcome, Some(Ok(())))
        && let Some(mut spec) = spec
    {
        if daemon::port_of(&listen_addr) == "0" {
            spec.pinned_port = port.parse().ok();
        }
        match control.write_restore(&spec, launch.restore.as_ref()) {
            Ok(true) => {}
            Ok(false) => outcome = None,
            Err(e) if launch.restore.is_some() => {
                tracing::warn!(error = %e, "Failed to write the desired-state record");
                outcome = None;
            }
            Err(e) => {
                tracing::warn!(error = %e, "Could not write the desired-state record; proxy traffic is unaffected");
            }
        }
    }

    if !matches!(outcome, Some(Ok(()))) {
        if let Some(Err(error)) = &outcome
            && let Err(e) = aproxy::spawn::publish_startup_failure(&daemon::run_dir(), &info, error)
        {
            tracing::warn!(error=%e,"could not save format startup diagnosis for observers");
        }
        state.retire_formats().await;
        ipc_task.abort();
        let _ = ipc_task.await;
        daemon::remove_registry_files(&actual_addr);
        if let Some(dir) = &state.spool_dir {
            daemon::remove_spool_dir(dir);
        }
        return outcome.unwrap_or(Ok(())).map_err(ServeFailure::Format);
    }

    state
        .stats
        .starting
        .store(false, std::sync::atomic::Ordering::Release);
    control.stats.state_changed.notify_waiters();

    // 实例记录每 30 秒核对一次：被删掉、或内容已不是本进程的（有人清 run 目录、别的工具
    // 误删），就补写。没有记录的实例 status 看不见、看护者不收养、restart 也找不到它，而它
    // 明明还占着端口在服务。已经在退出的实例不补写：退出时会删记录，补写会留下一份死记录。
    {
        let control = control.clone();
        let run_dir = daemon::run_dir();
        tokio::spawn(async move {
            let port = daemon::port_of(&control.record.listen_addr).to_string();
            loop {
                tokio::time::sleep(Duration::from_secs(30)).await;
                if *control.on_shutdown.borrow() {
                    return;
                }
                let intact = daemon::read_instance_file_in(&run_dir, &port)
                    .is_some_and(|on_disk| on_disk == control.record);
                if intact {
                    continue;
                }
                match daemon::write_instance_file_in(&run_dir, &control.record) {
                    Ok(()) => tracing::warn!("Missing or modified instance record restored"),
                    Err(e) => tracing::warn!(error = %e, "Could not restore the instance record"),
                }
                // 补写期间开始退出的：退出路径可能已经删过记录，把刚写下的这一份收掉
                if *control.on_shutdown.borrow() {
                    let _ = std::fs::remove_file(daemon::instance_file_path_in(&run_dir, &port));
                    return;
                }
            }
        });
    }

    // 看门狗心跳：独立 ticker 每 10s 写一次毫秒时间戳——挂死的定义是「runtime 无法
    // 调度」，ticker 停摆与 runtime 死锁等价；不经请求热路径（零请求成本）。写入本身交给
    // 阻塞线程池：unix 上心跳是 home 里的一个文件，home 在网络文件系统上时一次写可能卡住，
    // 不能让它占着运行时的工作线程。创建失败只降级（看护者对该实例退化为纯进程死亡检测），
    // 绝不阻断启动。句柄存活于整个服务生命周期（随进程退出由系统回收）。
    if let Some(writer) = watchdog::HeartbeatWriter::create(&daemon::run_dir(), &port) {
        let writer = std::sync::Arc::new(writer);
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(std::time::Duration::from_secs(
                    watchdog::HEARTBEAT_WRITE_INTERVAL_SECS,
                ))
                .await;
                let writer = writer.clone();
                let _ = tokio::task::spawn_blocking(move || writer.beat()).await;
            }
        });
    } else {
        tracing::warn!(
            "Could not create the watchdog heartbeat; hang detection is unavailable, but process death detection is unaffected"
        );
    }

    // 守护侧互保（watchdog 总开关，settings 层）：看护者是增值层而非依赖层——
    // 它崩溃实例不死，本任务只负责把「无人看护」状态在 5 分钟内修复。
    // 选举规范：claim 判定缺席后，存活实例中 PID 最小者才有权 spawn（防
    // N 个守护同时拉起看护者）；claim 原子接管兜底唯一性。
    if settings::load().watchdog {
        tokio::spawn(async move {
            const SELF_CHECK_INTERVAL: Duration = Duration::from_secs(300);
            loop {
                tokio::time::sleep(SELF_CHECK_INTERVAL).await;
                let run_dir = daemon::run_dir();
                let fresh = watchdog::heartbeat_fresh_secs(&settings::load());
                if watchdog::watchdog_in_effect_in(&run_dir, fresh, watchdog::now_millis()) {
                    continue;
                }
                // 安装态宣告有效 → 跳过补种（install 的差异化行为之一）：
                // restarting 窗口内本守护（尚为旧版本）补种的看护者会把滚动
                // 重启误判为崩溃、用旧二进制重拉，与 install 拉锯。install
                // 结束宣告消失 → 自检恢复 → 新看护者出簇（新 exe）。
                if aproxy::install::announce::read(&aproxy_ipc::home::home(), &run_dir).is_some_and(
                    |a| {
                        aproxy::install::announce::is_active(&a, watchdog::now_millis())
                            != Some(false)
                    },
                ) {
                    continue;
                }
                if !watchdog::this_process_may_spawn_watchdog_in(&run_dir) {
                    continue; // 有更小 PID 的存活实例，拉起是它的事
                }
                // 无效的看护者记录留给新看护者接管时处理（它要靠记录找到假死的前任）；
                // spawn 失败下轮再试
                let exe = match std::env::current_exe() {
                    Ok(e) => e,
                    Err(_) => continue,
                };
                match watchdog::spawn_watchdog(&exe, &aproxy_ipc::home::home()) {
                    Ok(pid) => {
                        tracing::info!(
                            pid,
                            "Watchdog was absent; this instance won the election and started it"
                        );
                    }
                    Err(e) => {
                        tracing::error!(error = %e, "Could not start the missing watchdog; the next self-check will retry");
                    }
                }
            }
        });
    }

    // 清理（见 daemon::collect_garbage_in）：实例已经登记、控制端点在应答，这时清掉别的
    // 进程崩溃留下的记录、交接文件与没人引用的旧日志。放在这里而不是放在 status 里：
    // 查看状态的命令不该删东西。文件系统操作放进阻塞线程，不占运行时的工作线程
    tokio::task::spawn_blocking(|| {
        let report = daemon::collect_garbage_in(&daemon::run_dir(), &daemon::logs_dir());
        if !report.removed.is_empty() {
            tracing::info!(
                removed = report.removed.len(),
                "Cleaned up leftover runtime files and old logs"
            );
        }
        let spool = daemon::collect_stale_spool_in(&daemon::spool_root());
        if !spool.is_empty() {
            tracing::info!(
                removed = spool.len(),
                "Cleaned up spool directories left by exited processes"
            );
        }
        if report.logs_paused {
            tracing::warn!(
                "The run directory contains unreadable records, possibly from a newer version; old-log cleanup is paused"
            );
        }
    });

    // 运行期日志轮转：守护日志只在启动时做过一次 2MiB 检查，长期运行的实例
    // （正是本项目的目标形态）仍会无限膨胀。每小时检查一次，超过 settings 的
    // log_rotate_mb（全局治理项，默认 8MB，0=不轮转）即截断；
    // `aproxy logs` 跟随器已有截断检测（文件变小时自动从头重跟），不会被破坏。
    // 路径是本实例解析出的最终日志路径（随机命名或用户自定义 log_file 均适用）。
    // 仅守护实例执行——前台实例的日志走控制台，无文件可轮转。
    if daemon_child {
        let rotate_limit = settings::load().log_rotate_mb.saturating_mul(1024 * 1024);
        if rotate_limit > 0
            && let Some(rotate_path) = daemon_log_path
        {
            tokio::spawn(async move {
                loop {
                    tokio::time::sleep(std::time::Duration::from_secs(3600)).await;
                    if let Ok(meta) = std::fs::metadata(&rotate_path)
                        && meta.len() > rotate_limit
                    {
                        // 截断而非 rename 轮转：跟随器与启动时的 2MiB 检查都按
                        // 「文件变小」设计，且不产生需要再治理的轮转文件堆
                        let _ = std::fs::write(&rotate_path, b"");
                        tracing::info!(
                            "Log file exceeded {} MB and was truncated",
                            rotate_limit / 1024 / 1024
                        );
                    }
                }
            });
        }
    }

    // 日志与控制台都可能被粘贴分享，内嵌凭据的 base_url 一律打码后输出
    tracing::info!(
        listen = %actual_addr,
        base_url = %aproxy_ipc::redact::url(&base_url),
        config = %cfg_display,
        pid = %std::process::id(),
        "Starting aProxy"
    );
    // forward 是默认投递方式而非关闭缓存的全局开关。按协商的正文需求缓冲上传；
    // response 层或错误响应的 decide 可收齐下载，均受相应的磁盘策略与大小上限约束。
    if state.config.forward_only_enabled() {
        tracing::warn!(
            "Default delivery is forward: no keepalive or retry while forwarding. A request body requirement or decide program can buffer uploads; response programs and failure decisions can buffer responses. Disk cache and size limits apply to buffered bodies."
        );
    }
    // 保活适用的请求发往上游时 accept-encoding 一律改为 identity（往压缩流里插
    // 明文心跳会让客户端解压失败，见 proxy.rs 保活通道）。override_headers 里
    // 用户显式配的 accept-encoding 因此只对不走保活的请求生效——这条覆盖是
    // 静默的，启动时说一次，免得用户以为配置被无视了却查不到原因
    if let Some(value) = state
        .config
        .accept_encoding_override_shadowed_by_keepalive()
    {
        tracing::warn!(
            configured = %value,
            "The accept-encoding override does not apply to keepalive requests. They always use identity upstream because heartbeats cannot be inserted into compressed streams. Other requests use the configured value."
        );
    }
    // 格式程序可能改写消息，启动日志逐项列出参与的程序。
    for entry in &state.config.formats {
        tracing::info!(format=%state.history.secrets().replace(&entry.name),"format enabled");
    }
    if !daemon_child {
        println!("{}", text::foreground(current()));
        println!("{}", text::listen(current(), &actual_addr));
        println!(
            "{}",
            text::base(current(), &aproxy_ipc::redact::url(&base_url))
        );
        println!("{}", text::quit(current()));
    }

    if state.serve_until_stopped(listener, app, stopping).await {
        daemon::remove_registry_files(&actual_addr);
        crate::util::exit_after_shutdown_deadline();
    }
    // 订阅连接各自把 `closing` 那一行写出去就断开；最多等半秒，不为一个不读的客户端拖住退出
    let closing_deadline = tokio::time::Instant::now() + Duration::from_millis(500);
    while state.history.subscribers() > 0 && tokio::time::Instant::now() < closing_deadline {
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    daemon::remove_registry_files(&actual_addr);
    // 在途请求都已结束，各自的临时文件已删，这里收掉本进程的 spool 目录。上面那条强制
    // 退出的路径不收：还有请求在写它，留给下一个开始服务的实例或看护者清理
    if let Some(dir) = &state.spool_dir {
        daemon::remove_spool_dir(dir);
    }
    tracing::info!("aProxy stopped");
    Ok(())
}

/// 优雅停止信号：控制台 Ctrl+C/SIGTERM，或 `aproxy stop` 经 IPC 触发，任一即到。
///
/// 注意 watch 通道关闭（Err）不是停止信号：唯一的 Sender 在 IPC serve 任务里，
/// 该任务任何故障退出都会关闭通道——若把关闭当信号，IPC 的任何失败都会令守护
/// 进程静默自杀（与错误日志宣称的「仅 stop/status 不可用、代理继续运行」相反）。
/// 因此通道关闭后转为永久挂起，只等控制台信号；仅值变为 true 才是 IPC 停止请求。
async fn stop_signal(mut ipc_rx: tokio::sync::watch::Receiver<bool>) {
    tokio::select! {
        _ = shutdown_signal() => {},
        _ = async {
            loop {
                match ipc_rx.changed().await {
                    Ok(()) if *ipc_rx.borrow() => return,
                    Ok(()) => {}
                    Err(_) => std::future::pending::<()>().await,
                }
            }
        } => {},
    }
    tracing::info!("Stop signal received; shutting down...");
}

async fn shutdown_signal() {
    let ctrl_c = async {
        tokio::signal::ctrl_c()
            .await
            .expect("could not install the Ctrl+C listener");
    };

    #[cfg(unix)]
    let terminate = async {
        tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
            .expect("could not install the SIGTERM listener")
            .recv()
            .await;
    };

    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
    // 停止原因的日志由调用方 stop_signal 统一输出
}

pub(crate) fn init_stdout_logging() {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .init();
}

/// 守护子进程日志：写解析出的日志文件（随机命名或用户自定义，见
/// `resolve_daemon_log_path`；超过 2 MiB 截断重写，保留最近一次运行的日志
/// 即可，避免无限膨胀）。UTF-8 无 BOM——历史上曾写过 BOM 后撤销（部分
/// 工具链对 BOM 敏感），日志查看依赖终端/编辑器自身的 UTF-8 解码；Windows
/// 控制台乱码与文件无关（进程入口已切 65001）。路径在此写入 OnceLock，
/// 供 serve_forever 组装注册表/恢复记录/轮转共用。
pub(crate) fn init_daemon_logging(log_path: &std::path::Path) {
    let _ = RESOLVED_DAEMON_LOG.set(Some(log_path.to_path_buf()));
    if let Some(parent) = log_path.parent() {
        // 自定义 log_file 的父目录可能不存在（内置随机名已由调用方在
        // resolve 阶段指向既有 logs 目录，此调用对其是无害的重复创建）
        let _ = aproxy::fsx::create_dir_all(parent);
    }
    if let Ok(meta) = std::fs::metadata(log_path)
        && meta.len() > 2 * 1024 * 1024
    {
        let _ = std::fs::write(log_path, b"");
    }
    match std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(log_path)
    {
        Ok(file) => {
            tracing_subscriber::fmt()
                .with_env_filter(
                    EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
                )
                .with_writer(std::sync::Mutex::new(file))
                .with_ansi(false)
                .init();
        }
        // 日志文件打不开则回退 stdout（会被 Stdio::null 吞掉，但至少不 panic）。
        // OnceLock 保持已写入的 Some：注册表仍指向该路径，logs 命令会以
        // 「日志文件迟迟未生成」暴露这个极端退化（磁盘满/权限），不静默伪装正常
        Err(_) => init_stdout_logging(),
    }
}

/// 强制安装的日志：与前台命令一样走 stdout，但写失败一律忽略——永久兼容契约 C7：写输出
/// 失败不得改变退出码。`tracing_subscriber::fmt()` 默认在写失败时改用 `eprintln!` 报告，
/// 标准错误也断了的话 `eprintln!` 会 panic（退出码 101）。
pub(crate) fn init_force_logging() {
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
        )
        .log_internal_errors(false)
        .init();
}

/// 普通命令的 stdout 留给人和程序解析主输出，日志单走 stderr；默认 WARN，只报问题，
/// 可用 RUST_LOG 调整。捕获 stderr 时不加颜色，保留纯文本；忽略内部写错误，避免
/// 对端关闭 stderr 后报告写失败又触发 panic。
pub(crate) fn init_cli_logging() {
    use std::io::IsTerminal;
    tracing_subscriber::fmt()
        .with_env_filter(
            EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("warn")),
        )
        .with_writer(std::io::stderr)
        .with_ansi(std::io::stderr().is_terminal())
        .log_internal_errors(false)
        .init();
}

/// 前台实例的日志初始化：stdout + 标记「本进程无日志文件」（OnceLock 落
/// None，serve_forever 据此在注册表/恢复记录里写空串 log_path）。
pub(crate) fn init_foreground_logging() {
    let _ = RESOLVED_DAEMON_LOG.set(None);
    init_stdout_logging();
}

/// 配置错误报告：前台/父进程走 stderr；守护子进程无控制台，错误写
/// startup.log——就绪等待超时的提示虽指向端口日志，但配置错误发生在
/// 日志初始化之前，只有这里能留下线索。logs 目录不可写时退回 config 目录，
/// 尽量留下线索，两级都失败才放弃。
pub(crate) fn report_config_error(msg: &str, daemon_child: bool) -> String {
    let stamp = chrono_like_timestamp();
    if daemon_child {
        let _ = aproxy::fsx::create_dir_all(daemon::logs_dir());
        let open = |path: &std::path::Path| {
            std::fs::OpenOptions::new()
                .create(true)
                .append(true)
                .open(path)
                .ok()
        };
        let mut file = open(&daemon::logs_dir().join("startup.log")).or_else(|| {
            let _ = aproxy::fsx::create_dir_all(config::config_dir());
            open(&config::config_dir().join("startup.log"))
        });
        if let Some(f) = file.as_mut() {
            use std::io::Write;
            let _ = writeln!(f, "[{stamp}] {msg}");
        }
    }
    eprintln!("{msg}");
    stamp
}

/// 未登记实例的失败只发布到启动者自己的槽。前台错误不写盘，后台诊断不读进程语言。
pub(crate) fn report_launch(reason: LaunchReason, spec_slot: Option<&std::path::Path>) {
    let Some(slot) = spec_slot else {
        eprintln!("{}", reason.render(current()));
        return;
    };
    let stamp = report_config_error(&reason.render(Lang::En), true);
    LaunchReport::new(reason, stamp).publish(&daemon::run_dir(), slot);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relative_log_file_resolves_against_aproxy_home() {
        // 相对路径一律相对 APROXY_HOME，与当前工作目录无关；绝对路径原样；`~` 展开
        let home = aproxy_ipc::home::home();
        assert_eq!(
            resolve_daemon_log_path(Some("logs/a.log")),
            home.join("logs/a.log")
        );
        let abs = std::env::temp_dir().join("aproxy-abs.log");
        assert_eq!(
            resolve_daemon_log_path(Some(&abs.display().to_string())),
            abs
        );
        let tilde = resolve_daemon_log_path(Some("~/aproxy-tilde.log"));
        assert!(
            tilde.is_absolute() && tilde.ends_with("aproxy-tilde.log"),
            "{}",
            tilde.display()
        );
    }
}
