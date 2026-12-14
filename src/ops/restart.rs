//! 重启一个运行中的实例：预检 → 停止（留着期望状态记录）→ 按同一份拉起规格拉起 → 等就绪。
//!
//! 语义边界（用户定调）：**只负责重启，不负责启动**——没在运行的 target 由目标解析
//! （[`super::target::select`]）报告，这里绝不顺手拉起。
//!
//! **先预检、后停止**：restart 的主要用途是「改完 config.toml 让它生效」，配置笔误恰恰
//! 最常出现在这一步。若先停旧实例、再由新实例去读配置，配置有错时新实例秒死，一个健康的
//! 服务就此中断。因此停止之前先按新实例将走的同一条解析路径干跑一遍，换端口时再探测
//! 新端口可否绑定；预检不通过就不碰旧实例。
//!
//! **记录留着**：停止用的是带 `keep_restore` 的 shutdown，期望状态记录从头到尾都在。
//! restart 在「旧实例已停、新实例未就绪」的窗口里失败或崩溃，看护者与 `aproxy restore`
//! 仍能按这份记录把实例拉回来。代价是看护者可能抢先拉起它：确认接管者已经按预期规格
//! 就绪时，按成功处理；仅仅同端口或同配置文件不代表它就是要重启的实例。

use std::path::{Path, PathBuf};
use std::time::Duration;
use tokio::time::Instant;

use crate::daemon::{self, InstanceRecord, InstanceStatus};
use crate::spawn::{self, SpawnError};
use crate::spec::{self, InstanceSpec};

use super::start::resolve_runtime_config_in;
use super::stop::{Authority, Intent, StopFailure, StopMode, Stopped, stop_and_observe_in};

/// 重启成功。
#[derive(Debug, Clone)]
pub struct Restarted {
    /// 旧实例是怎样停下的
    pub stopped: Stopped,
    /// 旧实例的 pid
    pub old_pid: u32,
    /// 新实例就绪时的状态。监听地址以它为准：配置改了端口时与旧实例不同
    pub live: InstanceStatus,
}

/// 重启失败所处的阶段——决定旧实例此刻是否还在运行（用户最关心的是「服务还在不在」）。
#[derive(Debug)]
pub enum RestartFailure {
    /// 后台实例正在握手，还没发布可用于重启的规格；未发送停止命令。
    Starting,
    /// 这个实例没有期望状态记录，没有可用来重新拉起它的规格：前台实例（它的日志在控制台，
    /// 重启要在那个终端里做），或记录已被删除。旧实例未被触碰
    Unsupported,
    /// 预检未通过：旧实例未被触碰，保持运行
    Precheck(PrecheckError),
    /// 停止旧实例未确认：旧实例可能仍在运行，未启动新实例（不冒险叠加启动）
    Stop(StopFailure),
    /// 停机之后发现别的实例，无法确认它按期望规格接管。它可能使用了不同的新端口，
    /// 不能把这个结果说成还没有停旧实例，也不能据此操作它。
    UnconfirmedReplacement,
    /// 旧实例已停止，新实例未能启动或就绪：该端口的服务已中断。期望状态记录还在，看护者
    /// 会继续按它重拉，排除原因后执行 `aproxy restore` 也能拉回
    Start {
        stopped: Stopped,
        error: SpawnError,
        /// 实例的配置文件；没有配置文件的实例为 None
        config_path: Option<PathBuf>,
    },
}

/// 预检不通过的原因。
#[derive(Debug)]
pub enum PrecheckError {
    /// 期望状态记录读不懂（损坏，或由更新的版本写下）。`reason` 是给人看的原因
    RecordUnreadable {
        reason: aproxy_ipc::registry::Unreadable,
    },
    /// 配置文件已不存在
    ConfigMissing { path: PathBuf },
    /// 配置解析或校验不通过
    Config(super::start::ConfigError),
    /// 新配置的监听端口上已有另一个 aProxy 实例在运行
    PortTaken { port: String, pid: u32 },
    /// 新配置的监听地址绑定不了
    Bind {
        listen_addr: String,
        error: std::io::Error,
    },
}

/// 重启单个实例：读期望状态记录里的拉起规格 → 预检 → 停止 → 拉起 → 就绪判定。`exe` 是
/// 用来拉起新实例的二进制。
///
/// 就绪的判定按新 pid 在注册表里定位（见 [`crate::spawn`]）：restart 的用途之一就是「改了
/// config.toml（含换端口）后让新配置生效」，新实例监听哪个端口由它读到的配置决定（实测
/// 踩坑：改端口重启误报「未就绪」而实例已在新端口运行）。子进程提前退出时不空等到时限；
/// 只有目标地址被抢先绑定时，才短暂等候接管者登记。
pub async fn restart_instance(
    info: &InstanceRecord,
    mode: StopMode,
    exe: &Path,
    launch: &crate::spec::Launch,
) -> Result<Restarted, RestartFailure> {
    restart_in(
        &aproxy_ipc::home::home(),
        info,
        mode,
        exe,
        Authority::Cli,
        launch,
    )
    .await
}

/// 配置预检、停旧实例和拉起同属一个主目录；桌面的观察到执行之间还要核验控制连接。
pub async fn restart_in(
    home: &Path,
    info: &InstanceRecord,
    mode: StopMode,
    exe: &Path,
    authority: Authority,
    launch: &crate::spec::Launch,
) -> Result<Restarted, RestartFailure> {
    let port = daemon::port_of(&info.listen_addr).to_string();
    let run_dir = home.join("run");
    let mut record = spec::read_restore_in(&run_dir, &port);
    if !info.foreground
        && let Ok(live) = daemon::ipc_ping_in(&run_dir, &port).await
    {
        if live.instance.instance_id != info.instance_id {
            return Err(RestartFailure::Stop(StopFailure::GenerationChanged));
        }
        if live.state == daemon::InstanceState::Starting {
            return Err(RestartFailure::Starting);
        }
        // serving 发布在写记录之后；第一次读空与这次 ping 之间可能刚完成握手。
        if matches!(record, Ok(None)) {
            record = spec::read_restore_in(&run_dir, &port);
        }
    }
    let entry = match record {
        Ok(Some(entry)) => entry,
        Ok(None) => return Err(RestartFailure::Unsupported),
        Err(reason) => {
            return Err(RestartFailure::Precheck(PrecheckError::RecordUnreadable {
                reason,
            }));
        }
    };

    let spec = &entry.spec;
    let (new_addr, pin) = precheck(home, info, &port, spec)
        .await
        .map_err(RestartFailure::Precheck)?;

    let (stopped, observed) = stop_and_observe_in(home, info, mode, Intent::Restart, authority)
        .await
        .map_err(RestartFailure::Stop)?;

    // 可能在等待旧进程退出期间就已接管，也可能在检查与子进程绑定之间抢先一步。
    // 前者不再尝试启动一个注定绑定失败的子进程；后者保留原始的启动错误供诊断。
    let replacement = |seen| raced_by_watchdog(home, info, &entry, &new_addr, pin, stopped, seen);
    let live = if let Some(live) = replacement(observed).await? {
        live
    } else {
        match spawn::spawn_from_spec(home, exe, spec, launch, spawn::READY_TIMEOUT).await {
            Ok(live) => {
                let new_port = daemon::port_of(&live.instance.listen_addr);
                daemon::retire_moved_port_records_in(&run_dir, &port, new_port);
                live
            }
            Err(error) => {
                // 看护者拉起的实例先绑定 TCP，再建立控制端点、发布登记。竞争失败的
                // 子进程可能先退出；只在它确认目标地址被占用时给登记留一秒窗口。
                // 不重试启动，也不把端口被占当作接管证据。看到登记后仍须完整核验。
                let conflict = daemon::port_of(&new_addr) != "0"
                    && matches!(&error, SpawnError::Exited { report: Some(r), .. }
                        if r.address_in_use(&new_addr));
                let deadline = Instant::now() + Duration::from_secs(1);
                let mut interval = Duration::from_millis(4);
                loop {
                    if let Some(live) = replacement(None).await? {
                        break live;
                    }
                    let now = Instant::now();
                    if !conflict || now >= deadline {
                        return Err(RestartFailure::Start {
                            stopped,
                            error,
                            config_path: spec.config_file(),
                        });
                    }
                    tokio::time::sleep_until((now + interval).min(deadline)).await;
                    interval = (interval * 2).min(Duration::from_millis(100));
                }
            }
        }
    };
    Ok(Restarted {
        stopped,
        old_pid: info.pid,
        live,
    })
}

/// 是否有新进程在目标地址接管。只读观察者能读到的就绪信息，不清理或停止占用者。
async fn raced_by_watchdog(
    home: &Path,
    old: &InstanceRecord,
    entry: &spec::RestoreEntry,
    new_addr: &str,
    pin: Option<u16>,
    stopped: Stopped,
    observed: Option<Box<InstanceStatus>>,
) -> Result<Option<InstanceStatus>, RestartFailure> {
    let port = daemon::port_of(new_addr);
    let run_dir = home.join("run");
    // 停机阶段若已收到接管者的应答，就不能因其登记随后消失而当作端口空闲。
    // 未钉选的 :0 由系统分配，不能按任意旧端口去认领一次启动。
    let live = if let Some(live) = observed {
        *live
    } else {
        if port == "0"
            || aproxy_ipc::registry::live_record_in(&run_dir, port).is_none_or(|r| r.pid == old.pid)
        {
            return Ok(None);
        }
        daemon::ipc_ping_in(&run_dir, port)
            .await
            .map_err(|_| RestartFailure::UnconfirmedReplacement)?
    };
    let record = &live.instance;
    let key = |path: &Option<String>| path.as_deref().map(super::target::config_path_key);
    // 配置可以用主机名，实例上报的是实际绑定的数字地址。两边都没有配置文件时，
    // 仍须核对完整规格，不能只凭同一个端口就认为是重拉。
    if record.pid == old.pid
        || record.foreground
        || record.instance_id.is_empty()
        || record.instance_id == old.instance_id
        || key(&record.config_path) != key(&entry.spec.config_path)
        || (record.listen_addr != new_addr
            && !tokio::net::lookup_host(new_addr)
                .await
                .is_ok_and(|mut addrs| addrs.any(|addr| addr.to_string() == record.listen_addr)))
    {
        return Err(RestartFailure::UnconfirmedReplacement);
    }
    // 登记早于 format 握手。只等应答里的这一代，不接收等待期间又换上的进程。
    let ready = match live.state {
        daemon::InstanceState::Serving => live,
        daemon::InstanceState::Starting => {
            let ready = spawn::wait_existing(home, record).await.map_err(|error| {
                RestartFailure::Start {
                    stopped,
                    error,
                    config_path: entry.spec.config_file(),
                }
            })?;
            if &ready.instance != record {
                return Err(RestartFailure::UnconfirmedReplacement);
            }
            ready
        }
        _ => return Err(RestartFailure::UnconfirmedReplacement),
    };
    // serving 在期望记录发布之后。拒绝仍留在原处的旧记录；钉选按预检结果单独核对，
    // 其余字段逐一相等（包括覆盖参数、环境和日志去向），不复制带凭据的规格。
    let Ok(Some(mut published)) = spec::read_restore_in(&run_dir, port) else {
        return Err(RestartFailure::UnconfirmedReplacement);
    };
    if (published.generation, published.written_at) == (entry.generation, entry.written_at)
        || published.spec.pinned_port != pin
    {
        return Err(RestartFailure::UnconfirmedReplacement);
    }
    published.spec.pinned_port = entry.spec.pinned_port;
    if published.spec != entry.spec
        || crate::process::process_exited(old.pid) != Some(true)
        || aproxy_ipc::registry::live_record_in(&run_dir, port).as_ref() != Some(&ready.instance)
    {
        return Err(RestartFailure::UnconfirmedReplacement);
    }
    Ok(Some(ready))
}

/// 停止旧实例之前的干跑预检：用新实例将走的同一条路径解析配置（规格里的覆盖 →
/// [`resolve_runtime_config_in`]：严格解析、settings 的全局默认、校验），监听地址变了再探测
/// 新地址可否绑定。只读，无副作用（bind 探测的 listener 随即释放）。通过返回新实例将
/// 监听的地址和仍应保留的端口钉选。配置改为固定端口时，新实例会清掉先前的钉选。
async fn precheck(
    home: &Path,
    info: &InstanceRecord,
    old_port: &str,
    spec: &InstanceSpec,
) -> Result<(String, Option<u16>), PrecheckError> {
    let cfg_path = spec.config_file();
    if let Some(path) = &cfg_path
        && !path.is_file()
    {
        return Err(PrecheckError::ConfigMissing { path: path.clone() });
    }
    let cfg = resolve_runtime_config_in(home, &spec.overrides, cfg_path.as_deref())
        .map_err(PrecheckError::Config)?;
    // 配置解析出的端口仍是 0 时，新实例回到规格里钉住的端口
    let mut new_addr = cfg.listen_addr.clone();
    let pin = spec
        .pinned_port
        .filter(|_| daemon::port_of(&new_addr) == "0");
    if let Some(pinned) = pin
        && let Some((host, _)) = new_addr.rsplit_once(':')
    {
        new_addr = format!("{host}:{pinned}");
    }
    // 监听地址探测：只在地址变了时做（同地址必然被旧实例自己占着，stop 后
    // 才释放，此刻无从探测）。端口 0 由系统分配，无需探测
    let new_port = daemon::port_of(&new_addr).to_string();
    if new_addr != info.listen_addr && new_port != "0" {
        // 换到的端口上已有 aProxy 实例：新实例 bind 必败（IPC 探测不触碰代理端口）
        if new_port != old_port
            && let Ok(other) = daemon::ipc_ping_in(&home.join("run"), &new_port).await
        {
            return Err(PrecheckError::PortTaken {
                port: new_port,
                pid: other.instance.pid,
            });
        }
        if let Err(error) = tokio::net::TcpListener::bind(&new_addr).await
            // 同端口只换地址（如 127.0.0.1 → 0.0.0.0）时「已占用」可能正是旧
            // 实例自己，stop 后即释放，不据此拦截；其他错误（地址不可用、权限
            // 不足/系统保留端口）与旧实例无关，照拦
            && !(new_port == old_port && error.kind() == std::io::ErrorKind::AddrInUse)
        {
            return Err(PrecheckError::Bind {
                listen_addr: new_addr,
                error,
            });
        }
    }
    Ok((new_addr, pin))
}
