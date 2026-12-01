//! install 主流程编排：把状态机、备料、交换、广播、滚动重启、终验、清理
//! 串成一次完整安装（四条铁律的执行主体，顺序即铁律顺序）。
//!
//! ```text
//! 管辖检查 → marking（锁+宣告）→ downloading（备料校验）
//!   → 早交接（交给 staging 里的目标二进制，本进程只等结局）→ 快照
//!   → broadcasting（换血+广播 ACK）→ swapping（旧二进制让位到唯一名、新二进制到位）
//!   → （Windows）交给 bin 里刚落位的二进制 → restarting（逐实例滚动）
//!   → verifying（版本+阶段终验）→ cleaning（删让位的旧二进制/staging）→ done
//! ```
//!
//! - 早交接：备料校验通过后，广播、交换、滚动、终验、清理一律由**目标版本**
//!   的二进制执行（`install --continue --handover-from <安装者 pid>`），安装者
//!   只等待并转告结局。这样每次升级都由新版本驱动：新版本能修旧安装器的缺陷，
//!   兼容只需要「新读旧」（新版本读旧记录、用旧方言联系旧实例），只有
//!   install.state 需要旧版本读得懂（等待中的安装者靠它报告结局，所以阶段词表
//!   冻结）。降级（目标比本进程旧）不交：较新的一方驱动，见 [`target_drives`]。
//!   `--handover-from` 与它的接手语义从此是永久接口，以后的版本都要认。
//! - 失败语义：任何一步 Err → phase=failed + 原因（last_error）落盘（保留
//!   现场）后返回。滚动重启中某实例在新版本下起不来 → 用旧二进制按同一份拉起规格
//!   把它拉回（只恢复服务，阶段不回退），置 halted 中止滚动，自动续作不再
//!   重试（见 restart.rs 模块文档）。
//! - 中断语义：任何时刻崩溃/被杀 → install.state 残留，`continue_install`
//!   从残留 phase 幂等续作（断电恢复矩阵的执行体）。
//!
//! 无实例快路径：broadcasting 直接跳过（restarting 为空）。

use super::{files::FileIssue, flow_issue::FlowIssue};
use aproxy_ipc::i18n::diagnostic::Reason;
use std::path::Path;

use super::InstallFailure;
use super::skills::AgentSkills;
use super::staging::stage_from_in;
use super::state::{InstallPhase, InstallSource, InstallState, SkillPhase, write_in};
use super::swap;

/// 安装输入（--from/--adopt 归一后的产物）。
pub struct InstallPlan {
    /// staging 校验过的目标版本
    pub target_version: String,
    /// 安装来源
    pub source: InstallSource,
    /// --from 源路径（--adopt = 当前进程镜像）
    pub from: std::path::PathBuf,
}

/// 从只读台账与实例普查先找管不了的进程，再找不能重启的前台实例；成功时交回计划端口。
/// 按进程身份辨认台账项，不把退出后被复用的 pid 当作还在跑的旧实例。
pub async fn check_restartable(home: &Path) -> Result<Vec<u16>, InstallFailure> {
    use super::reason::Cause;
    use aproxy_ipc::ledger;
    let run_dir = home.join("run");
    // IPC 仍能应答也不能代替磁盘记录：滚动快照只收录本版本能读出的实例文件。
    let mut pids: Vec<_> = ledger::read_all_in(home)
        .into_iter()
        .map(|f| f.entry)
        .filter(|e| e.role == ledger::ROLE_INSTANCE && ledger::is_alive(e))
        .filter(|e| {
            !e.port
                .and_then(|p| crate::daemon::read_instance_file_in(&run_dir, &p.to_string()))
                .is_some_and(|r| r.pid == e.pid && r.start == e.start)
        })
        .map(|e| e.pid)
        .collect();
    pids.sort_unstable();
    if !pids.is_empty() {
        return Err(InstallFailure::because(
            "install_unmanaged_instances",
            Cause::Unmanaged(pids),
        ));
    }
    let survey = crate::daemon::survey_instances_in(&run_dir).await;
    let mut ports = Vec::new();
    let mut foreground = Vec::new();
    for rec in survey.responsive.iter().map(|s| &s.instance) {
        if let Ok(port) = crate::daemon::port_of(&rec.listen_addr).parse::<u16>() {
            ports.push(port);
        }
    }
    for rec in survey
        .responsive
        .iter()
        .map(|s| &s.instance)
        .chain(&survey.unresponsive)
    {
        if rec.foreground
            && let Ok(port) = crate::daemon::port_of(&rec.listen_addr).parse::<u16>()
        {
            foreground.push(port);
        }
    }
    ports.sort_unstable();
    foreground.sort_unstable();
    if !foreground.is_empty() {
        let mut error = InstallFailure::because(
            "install_foreground_instances",
            Cause::Foreground(foreground.clone()),
        );
        *error.details = serde_json::json!({"ports": foreground});
        return Err(error);
    }
    Ok(ports)
}

/// 管辖检查（铁律前置）：运行实例的进程镜像必须在 `<home>/bin/` 下——
/// 包管理器管辖目录的实例交给对应渠道升级，或显式 `--adopt` 收编。
/// 镜像路径不可判（进程刚死/权限）→ 不拦（只拦「确认在管辖外」）。
/// `--adopt` 自身豁免——它就是管辖外迁移的正规通道。
pub async fn check_jurisdiction(run_dir: &Path, home: &Path, adopt: bool) -> Result<(), FlowIssue> {
    if adopt {
        return Ok(());
    }
    let bin_dir = swap::bin_dir_in(home);
    for port in live_ports(run_dir).await {
        let Ok(info) = crate::daemon::ipc_ping_in(run_dir, &port).await else {
            continue;
        };
        let Some(image) = crate::process::process_image_path(info.instance.pid) else {
            continue;
        };
        if !super::file_is_within(&image, &bin_dir) {
            return Err(FlowIssue::Jurisdiction {
                port: port.to_string(),
                dir: bin_dir.display().to_string(),
                image: image.display().to_string(),
            });
        }
    }
    Ok(())
}

/// 当前存活实例端口（IPC 探活过滤后的真实清单）
async fn live_ports(run_dir: &Path) -> Vec<String> {
    let mut out = Vec::new();
    for info in crate::daemon::list_instances_in(run_dir).await {
        out.push(crate::daemon::port_of(&info.instance.listen_addr).to_string());
    }
    out
}

/// 实例快照 = 存活实例 ∪ 「被本安装停止、尚未恢复」的在途实例。返回
/// `(live, snapshot)`：广播只对 live（不在跑的实例没有 IPC 可表达）；滚动
/// 重启按 snapshot（在途实例由 restart 原语按它的期望状态记录直接拉起）。
///
/// 只靠 IPC 枚举重算快照会把在途实例永久排除——安装进程在「旧实例已停、
/// 新实例未就绪」的窗口崩溃后续作，该实例不在跑，续作照常完成而它从此下线。
/// 保留原快照中的端口，到滚动时再区分在途实例（记录还在）和用户停掉的端口（记作跳过）。
async fn snapshot_with_pending(run_dir: &Path, state: &InstallState) -> (Vec<String>, Vec<String>) {
    let live = live_ports(run_dir).await;
    let mut snapshot = live.clone();
    for port in &state.instance_snapshot {
        if snapshot.contains(port) {
            continue;
        }
        snapshot.push(port.clone());
    }
    (live, snapshot)
}

/// 不能读出重启所需文件时也给出定位到文件的 error 诊断，不能把没有诊断误当作通过。
fn unreadable(code: &'static str, path: &Path, message: Reason) -> aproxy_ipc::diag::Diagnostic {
    aproxy_ipc::diag::Diagnostic {
        code,
        severity: aproxy_ipc::diag::Level::Error,
        file: path.display().to_string(),
        key: None,
        line: None,
        column: None,
        message,
        details: Default::default(),
    }
}

/// 仅解析期望规格及此刻的配置，不探测监听地址（运行中的实例占着它）。按快照顺序报告首错。
fn precheck_snapshot(run_dir: &Path, snapshot: &[String]) -> Result<(), InstallFailure> {
    use crate::ops::start::{ConfigError, resolve_runtime_config};
    for port in snapshot {
        let diagnostics = match crate::spec::read_restore_in(run_dir, port) {
            Ok(None) => continue,
            Err(e) => vec![unreadable(
                "install_restore_unreadable",
                &crate::spec::restore_path_in(run_dir, port),
                e.diagnostic(),
            )],
            Ok(Some(record)) => {
                let spec = record.spec;
                match resolve_runtime_config(&spec.overrides, spec.config_file().as_deref()) {
                    Ok(_) => continue,
                    Err(
                        ConfigError::Settings { diagnostics, .. }
                        | ConfigError::Invalid { diagnostics, .. },
                    ) => diagnostics,
                    Err(ConfigError::Missing(file)) => vec![unreadable(
                        "install_config_unreadable",
                        &file,
                        Reason::InstallMissing,
                    )],
                    Err(ConfigError::Read { file, error }) => vec![unreadable(
                        "install_config_unreadable",
                        &file,
                        Reason::InstallRead {
                            error: error.to_string(),
                        },
                    )],
                }
            }
        };
        let port: u16 = port.parse::<u16>().map_err(|e| e.to_string())?;
        let mut error = InstallFailure::because(
            "install_precheck_failed",
            super::reason::Cause::Precheck {
                port,
                issues: diagnostics.iter().map(|d| d.message.clone()).collect(),
            },
        );
        *error.details = serde_json::json!({"port":port,"diagnostics":diagnostics});
        return Err(error);
    }
    Ok(())
}

/// 回滚用旧二进制：本次交换记下的 old_path（`aproxy.old-…`：Windows 是让位的原文件，
/// unix 是交换前保留的硬链接或副本）。不存在（首次安装、已被清理）→ None，实例起不来
/// 时实例下线，期望状态记录还在。
fn rollback_binary(state: &InstallState) -> Option<std::path::PathBuf> {
    state
        .old_path
        .as_ref()
        .map(std::path::PathBuf::from)
        .filter(|p| p.is_file())
}

/// 宣告：节本身 + 独立 ticker 周期 beat。
struct AnnounceGuard {
    announcer: std::sync::Arc<super::announce::Announcer>,
    ticker: tokio::task::JoinHandle<()>,
}

/// 创建宣告并开始 beat。创建失败只降级（None = 无宣告，差异化行为退化为常态）。
fn spawn_announcer(home: &Path, run_dir: &Path) -> Option<AnnounceGuard> {
    let announcer = std::sync::Arc::new(super::announce::Announcer::create(home, run_dir)?);
    let beating = announcer.clone();
    let ticker = tokio::spawn(async move {
        loop {
            tokio::time::sleep(super::announce::BEAT_INTERVAL).await;
            beating.beat();
        }
    });
    Some(AnnounceGuard { announcer, ticker })
}

/// 撤宣告（完成或失败）：ticker 停下后最后一个引用释放，节随之解除。
fn stop_announcer(guard: Option<AnnounceGuard>) {
    if let Some(g) = guard {
        g.ticker.abort();
    }
}

/// 交棒之后：停止 beat，但不撤节——接手者已在同一个节名上宣告（unix 上就是
/// 同一个文件，撤销会把它的宣告一起删掉）。本进程还要留下来等结局，若继续
/// beat，两个进程会以不同 pid 交替写同一宣告节，挂死判定（宣告 pid 与
/// installer_pid 比对）随之失真。
fn release_announcer(guard: Option<AnnounceGuard>) {
    if let Some(g) = guard {
        g.announcer.release();
        g.ticker.abort();
    }
}

/// 结局对应的宣告收尾：交棒是释放，其余（完成）是撤销。
fn end_announcer(guard: Option<AnnounceGuard>, exit: &FlowExit) {
    match exit {
        FlowExit::HandedOver { .. } => release_announcer(guard),
        FlowExit::Completed(_) => stop_announcer(guard),
    }
}

/// 二进制事务之外的文档选择：跳过整包与只跳过指路文件是两件事。
#[derive(Clone, Copy)]
pub struct SkillOptions {
    /// 安装版本配套的文档，仍受全局自动更新开关控制。
    pub enabled: bool,
    /// 不改用户的 agent 目录，随事务保存到续作。
    pub no_agent_skills: bool,
}

/// 交棒后由发起者完成的文档更新，它仍持有本次下载代理。
#[derive(Debug)]
pub struct SkillUpdate {
    version: String,
    no_agent_skills: bool,
}

/// 流程退出方式：正常完成（done）或交棒（接手者继续完成剩余阶段，本进程
/// 只剩等待并转告结局，见 commands/install.rs 的 await_handover）。
#[derive(Debug)]
pub enum FlowExit {
    /// 二进制事务完成，携带可独立失败的指路文件结局。
    Completed(AgentSkills),
    /// 技能更新仍归发起者，它带着本次的下载代理等待同一事务落位。
    HandedOver {
        /// 启用了文档更新时才有后续工作。
        skill: Option<SkillUpdate>,
    },
}

/// 失败的二进制事务不触碰已安装的技能。交棒时由发起者在看到该事务的终态后更新。
async fn drive_with_skill(
    home: &Path,
    version: &str,
    skill: SkillOptions,
    download_proxy: Option<&str>,
    fut: impl std::future::Future<Output = Result<FlowExit, InstallFailure>>,
) -> Result<FlowExit, InstallFailure> {
    let enabled = skill.enabled && crate::settings::load().skill_auto_update;
    let mut exit = fut.await?;
    if enabled {
        let update = SkillUpdate {
            version: version.to_owned(),
            no_agent_skills: skill.no_agent_skills,
        };
        match &mut exit {
            FlowExit::Completed(agents) => {
                *agents = update_installed_skills(home, &update, download_proxy).await
            }
            FlowExit::HandedOver { skill } => *skill = Some(update),
        }
    }
    Ok(exit)
}

/// 只在已确认二进制落位后调用。文档是可选的，网络故障不能改变二进制安装的结局。
pub async fn update_installed_skills(
    home: &Path,
    skill: &SkillUpdate,
    download_proxy: Option<&str>,
) -> AgentSkills {
    let update = async {
        let ctx = super::download::DownloadCtx::build(&skill.version, download_proxy, None)?;
        let settings = crate::settings::load();
        let chain = super::download::effective_chain(&settings);
        super::skills::install(
            &ctx,
            &chain,
            home,
            skill.no_agent_skills || !settings.agent_skills,
        )
        .await
    };
    match tokio::time::timeout(std::time::Duration::from_secs(90), update).await {
        Ok(Ok((_, agents))) => return agents,
        Ok(Err(e)) => {
            tracing::warn!(error=%e,"Skills were not updated. Binary installation is unaffected. Run aproxy skill install to retry.");
        }
        Err(_) => {
            tracing::warn!("Skill update did not finish. Run aproxy skill install to retry.");
        }
    }
    AgentSkills::default()
}

/// 一次完整安装（--from/--adopt 流水线）。`home`/`run_dir` 显式传入
/// （测试注入 tempdir；生产为同一 APROXY_HOME 派生值）。`download_proxy`
/// 为本次生效的下载代理（CLI 参数优先于 settings 的归一结果，skill 支线
/// 与二进制链共用）。
pub async fn run_install(
    home: &Path,
    run_dir: &Path,
    plan: &InstallPlan,
    skill: SkillOptions,
    download_proxy: Option<&str>,
) -> Result<FlowExit, InstallFailure> {
    // ---- marking：第一件事写状态文件（铁律 1）——此后任何时刻崩溃，
    // 下一次启动都能识别「正在 install」并恢复。宣告节在停看护者之前创建
    //（守护自检的补种抑制依赖它的有效性，时序严格咬合）。
    let mut state = InstallState::new_marking(plan.target_version.clone(), plan.source);
    state.from_path = Some(plan.from.display().to_string());
    note_skill_choice(&mut state, skill.enabled);
    state.no_agent_skills = skill.no_agent_skills;
    let mut state = super::state::create_new_in(home, state)?;
    let announcer = spawn_announcer(home, run_dir);

    drive_with_skill(home, &plan.target_version, skill, download_proxy, async {
        match run_forward(home, run_dir, &mut state, &plan.from, true).await {
            Ok(exit) => {
                end_announcer(announcer, &exit);
                Ok(exit)
            }
            Err(e) => {
                // failed 保留现场（staging 不清），续作由 --continue 从残留推进
                super::state::fail_in(home, &mut state, &e);
                stop_announcer(announcer);
                Err(e)
            }
        }
    })
    .await
}

/// 本次安装不更新 skill（--no-skills）就在状态里记下 skipped：安装者中途死掉、
/// 由别的进程续作时，续作据此不去下载 skill。
fn note_skill_choice(state: &mut InstallState, skill_enabled: bool) {
    if !skill_enabled {
        state.skill = Some(super::state::SkillState {
            status: SkillPhase::Skipped,
            attempt: 0,
            version: state.target_version.clone(),
        });
    }
}

/// 备料（downloading），然后从 staged 副本继续（见 run_forward_from_staged）。
/// `state` 已持锁；失败调用方置 failed。
async fn run_forward(
    home: &Path,
    run_dir: &Path,
    state: &mut InstallState,
    from: &Path,
    may_hand_over: bool,
) -> Result<FlowExit, InstallFailure> {
    // ---- downloading：先下载后 rename（铁律 2）——备料校验全过才许动 bin
    super::state::advance_in(home, state, InstallPhase::Downloading)?;
    let staged = stage_from_in(home, from, &state.target_version)
        .map_err(|e| e.context(|e| FileIssue::Staging { e: Box::new(e) }))?;
    state.staged_path = Some(staged.path.display().to_string());
    state.sha256 = Some(staged.sha256.clone());
    super::state::advance_in(home, state, InstallPhase::Downloaded)?;
    run_forward_from_staged(home, run_dir, state, &staged.path, may_hand_over).await
}

/// 谁来驱动交换及之后的一切：目标不比本进程旧（升级、同版本重装）就交给目标
/// 二进制；降级由本进程驱动——较新的一方认得较旧一方的记录与方言，反过来不
/// 成立。版本号解析不了时不交，本进程自己驱动。
fn target_drives(target: &str) -> bool {
    match (
        semver::Version::parse(target),
        semver::Version::parse(env!("CARGO_PKG_VERSION")),
    ) {
        (Ok(target), Ok(own)) => target >= own,
        _ => false,
    }
}

/// 接手者继承本进程的环境，按它重新推导 home 与 run 目录。只有推导结果与本次
/// 安装用的一致才能交棒，否则接手者会去另一个 home 找 install.state（库层测试
/// 显式传 home、进程环境却指向别处，就是这种情形）。
fn successor_sees_same_home(home: &Path, run_dir: &Path) -> bool {
    aproxy_ipc::home::home() == home && crate::daemon::run_dir() == run_dir
}

/// 本进程是否就是 `path` 这个文件（规范化后比较）。
fn is_current_exe(path: &Path) -> bool {
    let canonical = |p: &Path| std::fs::canonicalize(p).ok();
    match (
        std::env::current_exe().ok().and_then(|p| canonical(&p)),
        canonical(path),
    ) {
        (Some(own), Some(other)) => own == other,
        _ => false,
    }
}

/// 等接手者确认的上限。接手只是读写一次 install.state，正常不到一秒；余量留给
/// 杀毒软件对新下载二进制的首次扫描。
const TAKEOVER_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(30);

/// 等安装锁的上限。普通安装之间已由 install.state 互斥，会来争这把锁的只有强制安装
/// ——而它先结束全部安装者再拿锁，本进程多半等不到它放手就已被结束。拿不到就落
/// failed 现场，交给续作。
const BIN_LOCK_WAIT: std::time::Duration = std::time::Duration::from_secs(30);

/// 在 async 流程里拿安装锁（最多等 [`BIN_LOCK_WAIT`]）。`lock_install_in` 是阻塞的轮询
/// （每 100 毫秒一次），放到 blocking 线程上去等，不占着 tokio 的工作线程——同一个运行时
/// 上还跑着宣告心跳等任务，被阻塞 30 秒，心跳就会过期。
async fn lock_install(home: &Path) -> Result<super::InstallLock, InstallFailure> {
    let home = home.to_path_buf();
    tokio::task::spawn_blocking(move || super::lock_for_install(&home, BIN_LOCK_WAIT))
        .await
        .map_err(|e| FlowIssue::LockTask { e: e.to_string() })?
}

/// 被拉起的接手者进程。unix 留着 Child：它是本进程的子进程，没接手就退出时会
/// 变成僵尸，父进程用 try_wait 同时确认退出并收割。
/// Windows 经 spawn_detached 拉起：不继承句柄，接手者不会捏着本进程的
/// stdout 管道，让调用 install 的人等它退出才读到 EOF；判活查退出码。
struct Successor {
    pid: u32,
    #[cfg(unix)]
    child: std::process::Child,
    #[cfg(windows)]
    start: Option<u64>,
}

impl Successor {
    fn spawn(exe: &Path) -> std::io::Result<Self> {
        let args = [
            "install".to_string(),
            "--continue".to_string(),
            "--handover-from".to_string(),
            std::process::id().to_string(),
        ];
        #[cfg(unix)]
        {
            use std::process::Stdio;
            let child = std::process::Command::new(exe)
                .args(&args)
                .stdin(Stdio::null())
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .spawn()?;
            Ok(Self {
                pid: child.id(),
                child,
            })
        }
        #[cfg(windows)]
        {
            let pid = crate::daemon::spawn_detached(exe, &args)?;
            Ok(Self {
                pid,
                start: crate::process::process_start_time(pid),
            })
        }
    }

    fn exited(&mut self) -> bool {
        #[cfg(unix)]
        {
            !matches!(self.child.try_wait(), Ok(None))
        }
        #[cfg(windows)]
        {
            crate::process::process_exited(self.pid) == Some(true)
        }
    }

    /// 已接手：不用再等它完成，但 unix 上仍须异步 wait，以免它退出后占着僵尸表项。
    fn detach(self) {
        #[cfg(unix)]
        {
            let mut child = self.child;
            std::thread::spawn(move || {
                let _ = child.wait();
            });
        }
    }

    /// 终止并等它退出：此后它不可能再接手。
    async fn kill(&mut self) {
        #[cfg(unix)]
        {
            let _ = self.child.kill();
            let _ = self.child.wait();
        }
        #[cfg(windows)]
        {
            if let Some(start) = self.start {
                let _ = crate::process::terminate_verified_process(self.pid, start);
            }
            for _ in 0..50 {
                if self.exited() {
                    break;
                }
                tokio::time::sleep(std::time::Duration::from_millis(100)).await;
            }
        }
    }
}

/// 把安装交给 `exe`：以 `install --continue --handover-from <本进程 pid>` 拉起它，
/// 等它把 install.state 的 installer_pid 改成自己（接手，见 continue_install）。
/// 返回 HandedOver 之后本进程不再写状态文件。它没接手就退出、或超时（先终止它并
/// 等它退出，它就不可能在本进程放弃之后才接手）→ Err，状态文件仍归本进程。
/// 调用方的宣告此间照常 beat：没被指名的续作（CLI 入口、看护者拉起的）据此
/// 判定安装者健在，不来争抢。
async fn hand_over(home: &Path, exe: &Path) -> Result<FlowExit, FlowIssue> {
    let me = std::process::id();
    let mut successor = Successor::spawn(exe).map_err(|e| FlowIssue::Start {
        path: exe.display().to_string(),
        e: e.to_string(),
    })?;
    let taken = || match super::state::load_in(home) {
        Some(s) => s.installer_pid != me,
        // 状态文件没了 = 接手者已经做完（done 清场）；读不出来但文件还在不算
        None => !super::state::state_path_in(home).exists(),
    };
    let deadline = std::time::Instant::now() + TAKEOVER_TIMEOUT;
    let outcome = loop {
        if taken() {
            break Ok(FlowExit::HandedOver { skill: None });
        }
        let gave_up = if successor.exited() {
            FlowIssue::GaveUp {
                path: exe.display().to_string(),
                pid: successor.pid,
            }
        } else if std::time::Instant::now() >= deadline {
            successor.kill().await;
            FlowIssue::TimedOut {
                path: exe.display().to_string(),
                pid: successor.pid,
                secs: TAKEOVER_TIMEOUT.as_secs(),
            }
        } else {
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            continue;
        };
        // 它退出之前的最后一次写可能正是接手
        break if taken() {
            Ok(FlowExit::HandedOver { skill: None })
        } else {
            Err(gave_up)
        };
    };
    if outcome.is_ok() {
        successor.detach();
    }
    outcome
}

/// 交换之后的公共尾部：滚动重启 → 终验 → 清理 → done。
/// `skip_ready`：续作幂等开关——续作跳过已就绪实例（崩溃前已滚动的不再
/// 动）；forward 首次推进必须全部滚动（广播已把实例置入 swap_phase，
/// verifying 要求退出更换阶段，不重启永不过验——「退出更换阶段由逐实例
/// 重启天然完成」）。
async fn run_tail(
    home: &Path,
    run_dir: &Path,
    state: &mut InstallState,
    new_bin: &Path,
    skip_ready: bool,
) -> Result<(), InstallFailure> {
    let snapshot = state.instance_snapshot.clone();

    // ---- restarting：逐实例滚动（任一时刻至多一个下线）
    if !snapshot.is_empty() && state.phase < InstallPhase::Restarting {
        super::state::advance_in(home, state, InstallPhase::Restarting)?;
    }
    let mut verify = Vec::new();
    for port in &snapshot {
        if matches!(crate::spec::read_restore_in(run_dir, port), Ok(None))
            && !aproxy_ipc::registry::port_has_instance_in(run_dir, port).await
        {
            // 用户 stop 后没有期望状态，续作也不能把它拉回来，终验只检查剩余端口。
            if let Ok(port) = port.parse()
                && !state
                    .instance_outcomes
                    .iter()
                    .any(|o| o.port == port && o.outcome == "skipped")
            {
                state.instance_outcomes.push(super::state::InstanceOutcome {
                    port,
                    outcome: "skipped".into(),
                });
                write_in(home, state)?;
            }
            continue;
        }
        verify.push(port);
        // 跳过已就绪（仅续作：崩溃前已滚动的实例不再动）
        if skip_ready
            && let Ok(info) = crate::daemon::ipc_ping_in(run_dir, port).await
            && info.instance.version == state.target_version
            && info.state == crate::daemon::InstanceState::Serving
        {
            continue;
        }
        // 任一实例失败即中止滚动、剩余实例不再动（restart 原语已就该实例
        // 尽力恢复服务并置 halted；不动剩余实例 = 不再扩大影响面）
        let fallback = rollback_binary(state);
        let result = super::restart::restart_instance(
            home,
            run_dir,
            state,
            port,
            new_bin,
            fallback.as_deref(),
        )
        .await;
        state.record_restart(port, &result);
        match result {
            Ok(pid) => {
                tracing::info!(port = %port, new_pid = pid, "Instance restarted on the target version");
            }
            Err(e) => {
                return Err(e.failure(port, |e| FlowIssue::Rolling {
                    port: port.to_string(),
                    e: Box::new(e),
                }));
            }
        }
        // 每实例重启后推进状态文件（进度可观察 + updated_at 保活）
        write_in(home, state)?;
    }

    // ---- verifying：全实例版本==target 且已退出更换阶段。不满足（restarting
    // 中用户新启的旧版本实例等竞态）→ 补 restart 一轮，仍不满足 → failed。
    // 相位守卫：Cleaning 及以后的续作重入不回退重验（逆向迁移非法）
    if state.phase < InstallPhase::Verifying {
        super::state::advance_in(home, state, InstallPhase::Verifying)?;
    }
    for round in 0..2 {
        let mut bad = Vec::new();
        for &port in &verify {
            match crate::daemon::ipc_ping_in(run_dir, port).await {
                Ok(info)
                    if info.instance.version == state.target_version
                        && info.state == crate::daemon::InstanceState::Serving => {}
                _ => bad.push(port.clone()),
            }
        }
        if bad.is_empty() {
            break;
        }
        if round == 1 {
            return Err(FlowIssue::Verify { bad }.into());
        }
        for port in &bad {
            let fallback = rollback_binary(state);
            // 补 restart 的「未被动过」类失败照旧忽略（下一轮终验如实判定）；
            // 实例级失败（新版本起不来、已回滚/下线）必须立即中止
            let result = super::restart::restart_instance(
                home,
                run_dir,
                state,
                port,
                new_bin,
                fallback.as_deref(),
            )
            .await;
            state.record_restart(port, &result);
            match result {
                Ok(_) | Err(super::restart::RestartError::NotRestarted(_)) => {}
                Err(e) => {
                    return Err(e.failure(port, |e| FlowIssue::FinalRestart {
                        port: port.to_string(),
                        e: Box::new(e),
                    }));
                }
            }
        }
    }

    // ---- cleaning：删让位的旧二进制与本次的 staging（它是 swapping 中断的恢复源，
    // done 后即无用）；入口脚本常驻不删（防线 0 是基础设施）。两者在 Windows 上都可能
    // 暂时被镜像锁住：旧二进制可能是等待安装结局的进程镜像；
    // staging 里的副本可能是刚把剩余阶段交出来的那个进程的镜像。短重试吸收这段
    // 退出窗口，仍删不掉就保留待下次（唯一名的残留挡不住以后的安装），绝不强杀。
    // 删 bin/ 里的文件也是改 bin/，持有安装锁（永久兼容契约 C4）。
    // 相位守卫：Cleaning 残留的续作重入不重复迁移
    let _lock = lock_install(home).await?;
    super::state::ensure_owner(home, state)?;
    if state.phase < InstallPhase::Cleaning {
        super::state::advance_in(home, state, InstallPhase::Cleaning)?;
    }
    let staging = super::staging::staging_dir_in(home, &state.target_version);
    let gone = |result: std::io::Result<()>| match result {
        Ok(()) => true,
        Err(e) => e.kind() == std::io::ErrorKind::NotFound,
    };
    for attempt in 0..6 {
        let old = state.old_path.as_deref().map(Path::new);
        let old_gone = old.is_none_or(|old| gone(std::fs::remove_file(old)));
        let staging_gone =
            state.phase == InstallPhase::Done || gone(std::fs::remove_dir_all(&staging));
        if state.phase != InstallPhase::Done && (staging_gone || attempt == 5) {
            // 顺带清掉以前留下、此刻删得掉的中间文件残留。
            swap::sweep_residue_in(home, old);
            // 已退出或被其他进程替换的实例不再警告；此处只查身份，不再等待原先失联的 IPC。
            use aproxy_ipc::registry::{RecordIdentity, record_identity};
            state.unresponsive_instances.retain(|(port, pid, start)| {
                crate::daemon::read_instance_file_in(run_dir, &port.to_string())
                    .is_some_and(|r| r.pid == *pid && r.start == *start)
                    && record_identity(*pid, start) == RecordIdentity::Alive
            });
            super::state::advance_in(home, state, InstallPhase::Done)?;
            // 等待者见到 done 才退出。此后只重试本次的唯一旧名，不再碰状态或 staging。
            let waiter = state.report_to.filter(|id| {
                id.0 != std::process::id() && crate::process::process_exited(id.0) != Some(true)
            });
            // 等待者还来不及读到结局时也能清场：原子移动同一份状态，由它读完再删。
            super::state::finish_in(home, state, waiter)?;
        }
        if old_gone && staging_gone {
            break;
        }
        if attempt == 5 {
            tracing::warn!(old = ?state.old_path, staging = %staging.display(), "Could not remove the old binary or staging directory; leaving it for the next installation");
        } else {
            tokio::time::sleep(std::time::Duration::from_millis(500)).await;
        }
    }
    Ok(())
}

/// 在线渠道安装：产物已由下载链条落 staging → 从 staged 继续（交棒或自己
/// 推进，与 --from 同一条路）。与 --from 的差异只在备料来源（网络下载而非
/// 本地复制）与 source 记录。
pub async fn run_install_online(
    home: &Path,
    run_dir: &Path,
    version: &str,
    staged: &Path,
    source: InstallSource,
    skill: SkillOptions,
    download_proxy: Option<&str>,
) -> Result<FlowExit, InstallFailure> {
    let mut state = InstallState::new_marking(version.to_string(), source);
    note_skill_choice(&mut state, skill.enabled);
    state.no_agent_skills = skill.no_agent_skills;
    let mut state = super::state::create_new_in(home, state)?;
    // 在线路径的备料（下载链条落 staging）发生在建状态之前——state 直接
    // 推进到 Downloaded（staged_path/sha256 补记）。缺此步时 phase 停在
    // Marking，无实例场景 run_forward_from_staged 跳过广播段直进
    // advance(Swapping) → 「非法状态迁移 Marking → Swapping」（实测暴露：
    // 此前在线路径一直被下载问题挡住，从未跑通到安装段）
    let announcer = spawn_announcer(home, run_dir);
    drive_with_skill(home, version, skill, download_proxy, async {
        let result = async {
            super::state::advance_in(home, &mut state, InstallPhase::Downloading)?;
            state.staged_path = Some(staged.display().to_string());
            state.sha256 = Some(crate::install::staging::hash_for_install(staged)?);
            super::state::advance_in(home, &mut state, InstallPhase::Downloaded)?;
            run_forward_from_staged(home, run_dir, &mut state, staged, true).await
        }
        .await;
        match result {
            Ok(exit) => {
                end_announcer(announcer, &exit);
                Ok(exit)
            }
            Err(e) => {
                super::state::fail_in(home, &mut state, &e);
                stop_announcer(announcer);
                Err(e)
            }
        }
    })
    .await
}

/// 快照里的每个实例都在应答、状态为 serving、版本是目标版本，且进程镜像就是
/// `<home>/bin` 里的二进制。只比版本不够：回滚到旧二进制的实例与目标版本号
/// 相同时（同版本重装、测试）也会对上。快照为空不下结论。
async fn fleet_already_on_target(home: &Path, run_dir: &Path, state: &InstallState) -> bool {
    if state.instance_snapshot.is_empty() {
        return false;
    }
    let canonical = |p: &Path| std::fs::canonicalize(p).ok();
    let Some(bin) = canonical(&swap::bin_path_in(home)) else {
        return false;
    };
    for port in &state.instance_snapshot {
        let Ok(status) = crate::daemon::ipc_ping_in(run_dir, port).await else {
            return false;
        };
        let image =
            crate::process::process_image_path(status.instance.pid).and_then(|p| canonical(&p));
        if status.instance.version != state.target_version
            || status.state != crate::daemon::InstanceState::Serving
            || image.as_ref() != Some(&bin)
        {
            return false;
        }
    }
    true
}

/// --continue 续作（隐藏标志，恢复机制与交棒的统一入口）：读状态文件 → 判定
/// 当前 phase → 从该步幂等推进。全自动无人工询问（用户调 install 的期望
/// 就是「装完」，安装的每一步本就安全/幂等/可回滚，续作无破坏性）。
///
/// `handover_from`：`--handover-from` 的值，非 None 表示本进程是被安装者指名
/// 拉起的接手者（见 [`hand_over`]）。
pub async fn continue_install(
    home: &Path,
    run_dir: &Path,
    handover_from: Option<u32>,
    no_agent_skills: bool,
) -> Result<FlowExit, InstallFailure> {
    let Some(mut state) = super::state::load_in(home) else {
        // 没有状态文件 = 没有要续作的安装。本进程却可能正是看护者因为过期的宣告拉起的
        //（unix 上宣告是文件，安装者崩溃时来不及删）：删掉它，否则看护者每轮都拉起一个
        // 立即退出的续作，一直循环下去
        super::announce::clear_expired(home, run_dir);
        return Ok(FlowExit::Completed(AgentSkills::default()));
    };
    if state.phase.is_terminal() {
        // done/aborted 残留（正常结束但清文件前崩溃）→ 清文件即完成
        super::state::remove_in(home, &state)?;
        return Ok(FlowExit::Completed(AgentSkills::default()));
    }
    // 实例级失败后中止的安装不自动重试：原因（多为新版本不接受现有配置）
    // 不会自己消失，每次续作都会让该实例再经历一次「停止 → 起不来 → 拉回」
    // 的中断——看护者/CLI 入口会反复拉起续作，这里必须原地拒绝且不碰现场。
    // 用户排除原因后显式重新执行 install（新安装接管 stale 残留）收尾。
    if state.phase == InstallPhase::Failed && state.halted {
        // 例外：快照里的实例其实都已从规范位置的新二进制、以目标版本正常服务
        // （例如用户排除原因后用 `aproxy restore` 把下线的实例从新二进制拉了
        // 起来）。没有什么可重试的，收尾清场——否则这份现场会让看护者每天拉起
        // 一次注定被拒的续作，`install latest` 又报「已是最新」
        if fleet_already_on_target(home, run_dir, &state).await {
            tracing::info!(target = %state.target_version, "All instances in the failed installation are running the target version; cleaning up");
            super::state::remove_in(home, &state)?;
            return Ok(FlowExit::Completed(AgentSkills::default()));
        }
        let mut error = InstallFailure::recorded(
            &state,
            state.last_error.clone().unwrap_or_else(|| {
                super::reason::Cause::NoReason.render(aproxy_ipc::i18n::Lang::En)
            }),
        );
        let original = error.cause.take().unwrap_or_else(|| {
            Box::new(match &state.last_error {
                Some(s) => super::reason::Cause::Evidence(s.clone()),
                None => super::reason::Cause::NoReason,
            })
        });
        let cause = super::reason::Cause::Halted(original);
        error.message = cause.render(aproxy_ipc::i18n::Lang::En);
        error.cause = Some(Box::new(cause));
        return Err(error);
    }
    // 接管判定：常规 stale（超时+原进程死）或宣告心跳过期（runtime 挂死
    // 的即时证据）。原安装进程健康 → 不动（并发防重；误触发的 --continue 与
    // 健康安装并存时拒绝是正确行为）。豁免指名接手：安装者此刻活着、在等接手，
    // 它以 `--handover-from <它的 pid>` 拉起本进程，且状态文件仍归它
    // （installer_pid 相同）。CLI 入口与看护者拉起的续作不带这个参数，不会与
    // 指名的接手者抢同一个安装。
    let named = handover_from.is_some_and(|pid| pid == state.installer_pid);
    super::state::take_over_in(home, run_dir, &mut state, named, no_agent_skills)?;
    tracing::info!(phase = ?state.phase, target = %state.target_version, named, "Resuming interrupted installation");
    let announcer = spawn_announcer(home, run_dir);
    // skill 支线：交到手里的安装，skill 归交出它的那个进程（它还活着、带着
    // 用户的 --no-skills/--download-proxy 在跑），这里不再跑一遍；接管死掉的
    // 安装时，failed 与 skipped 都不自动重跑（failed 避免每次续作都拖一遍
    // 下载，--skills-only 手动重试；skipped 是用户的 --no-skills）
    let skill_should_run = !named
        && !matches!(
            state.skill.as_ref().map(|s| s.status),
            Some(SkillPhase::Failed | SkillPhase::Skipped)
        );
    let target_version = state.target_version.clone();
    // 续作无 CLI 上下文，下载代理按 settings（与首跑 --download-proxy 未设
    // 时的归一结果一致）
    let settings = crate::settings::load();

    drive_with_skill(
        home,
        &target_version,
        SkillOptions {
            enabled: skill_should_run,
            no_agent_skills: state.no_agent_skills,
        },
        settings.download_proxy.as_deref(),
        async {
            let result = async {
                match state.phase {
                    // 备料前/备料中中断：staging 可能半截——重新备料（幂等重做；
                    // --from 源路径已记录；网络渠道续作因 from_path 缺失而请用户重跑）
                    InstallPhase::Marking | InstallPhase::Downloading | InstallPhase::Failed => {
                        let Some(from) = state.from_path.clone() else {
                            return Err(FlowIssue::NoFrom.into());
                        };
                        run_forward(home, run_dir, &mut state, Path::new(&from), !named).await
                    }
                    // 备料完成、交换前：staging 完整在盘——直接从广播重入。
                    // swapping 中断：Windows bin 可能空窗（旧二进制已让位到 aproxy.old-…、
                    // 新的未落位）——swap 原语对「bin 缺失」幂等（首次安装同款路径），重新
                    // 执行交换即恢复；让位的旧二进制在让位之前就记进了 old_path，回滚照样
                    // 用它。unix 两态（rename 前中断 = 原文件完好 / rename 后 = 新文件已就位）
                    // 都无需修复。重入走广播（ACK 是幂等置位）+ 交换。
                    InstallPhase::Downloaded
                    | InstallPhase::Broadcasting
                    | InstallPhase::Acked
                    | InstallPhase::Swapping => {
                        let Some(staged_path) = state.staged_path.clone() else {
                            return Err(FlowIssue::NoStage.into());
                        };
                        run_forward_from_staged(
                            home,
                            run_dir,
                            &mut state,
                            Path::new(&staged_path),
                            !named,
                        )
                        .await
                    }
                    // 交换完成及以后：新 bin 已在规范位置——直接进尾部（滚动/终验/清理）
                    InstallPhase::Swapped
                    | InstallPhase::Restarting
                    | InstallPhase::Verifying
                    | InstallPhase::Cleaning => {
                        run_tail(home, run_dir, &mut state, &swap::bin_path_in(home), true)
                            .await
                            .map(|_| FlowExit::Completed(AgentSkills::default()))
                    }
                    InstallPhase::Done | InstallPhase::Aborted => {
                        unreachable!("terminal installation phases were handled at entry")
                    }
                }
            }
            .await;

            match result {
                Ok(exit) => {
                    end_announcer(announcer, &exit);
                    Ok(exit)
                }
                Err(e) => {
                    super::state::fail_in(home, &mut state, &e);
                    stop_announcer(announcer);
                    Err(e)
                }
            }
        },
    )
    .await
}

/// 从已就绪的 staged 副本推进：（早交接）→ 快照 → 广播 → 交换 → 尾部。新安装
/// 备料之后、downloaded..swapping 的续作都从这里进（不重新备料，staging 是
/// swapping 中断的恢复源）。
///
/// `may_hand_over`：本进程可以把安装交给目标二进制（早交接，见模块文档）。
/// 指名接手者传 false——它就是被交到手里的那一个，不再往下交。不靠「本进程
/// 是不是 staged 那个文件」防循环：staged 若是转调真二进制的包装，那个判断
/// 认不出来，会一直交下去。
async fn run_forward_from_staged(
    home: &Path,
    run_dir: &Path,
    state: &mut InstallState,
    staged_path: &Path,
    may_hand_over: bool,
) -> Result<FlowExit, InstallFailure> {
    if !staged_path.is_file() {
        // staging 也没了（极端中的极端）→ 从 --from 源重新备料兜底
        let Some(from) = state.from_path.clone() else {
            return Err(FlowIssue::BothMissing.into());
        };
        return Box::pin(run_forward(
            home,
            run_dir,
            state,
            Path::new(&from),
            may_hand_over,
        ))
        .await;
    }

    // ---- 早交接：此刻实例与 bin 都还没动，交不出去就以失败收场，现场是干净的
    if may_hand_over
        && target_drives(&state.target_version)
        && !is_current_exe(staged_path)
        && successor_sees_same_home(home, run_dir)
    {
        return hand_over(home, staged_path).await.map_err(|e| {
            FlowIssue::Takeover {
                e: Box::new(e.into()),
            }
            .into()
        });
    }

    if let Err(e) = check_restartable(home).await {
        state.halted = true;
        return Err(e);
    }

    // ---- 实例快照（ACK 阶段清单）：续作重算时必须并回在途实例（见
    // snapshot_with_pending）
    let (live, snapshot) = snapshot_with_pending(run_dir, state).await;
    state.instance_snapshot = snapshot.clone();
    write_in(home, state)?;

    if let Err(e) = precheck_snapshot(run_dir, &snapshot) {
        state.halted = true;
        return Err(e);
    }

    // ---- broadcasting：ACK 齐了才交换（铁律 3）。无实例 → 跳过（快路径）
    if !snapshot.is_empty() {
        // 换血：广播之前停掉旧看护者——它的 respawn 用 current_exe 拉实例，
        // 换血后那条路径已不是新二进制（Windows 指向让位后的 aproxy.old-…，升级
        // 永不完成；Linux 读到的是 `… (deleted)`，重拉必然失败）。
        stop_old_watchdog(home).await;
        // 相位守卫（与 run_tail 同款）：Acked/Swapping 残留的续作重入时
        // phase 已高于 Broadcasting/Acked——逆向迁移非法，保留高位重做即可
        //（广播是幂等置位）
        if state.phase < InstallPhase::Broadcasting {
            super::state::advance_in(home, state, InstallPhase::Broadcasting)?;
        }
        if let Err(e) = super::broadcast::broadcast_prepare_swap(home, run_dir, &live, state).await
        {
            return Err(e.context(|e| FlowIssue::Prepare { e: Box::new(e) }));
        }
        if state.phase < InstallPhase::Acked {
            super::state::advance_in(home, state, InstallPhase::Acked)?;
        }
    }

    // ---- swapping：竞态窗口防护（acked 与 swapping 之间用户新启实例 →
    // swap 前重比对快照，新增实例也要 ACK）
    let survey = crate::daemon::survey_instances_in(run_dir).await;
    let fresh: Vec<String> = survey
        .responsive
        .iter()
        .map(|info| crate::daemon::port_of(&info.instance.listen_addr).to_string())
        .filter(|p| !snapshot.contains(p))
        .collect();
    if !fresh.is_empty() {
        if let Err(e) = check_restartable(home)
            .await
            .and_then(|_| precheck_snapshot(run_dir, &fresh))
        {
            state.halted = true;
            return Err(e);
        }
        super::broadcast::broadcast_prepare_swap(home, run_dir, &fresh, state)
            .await
            .map_err(|e| e.context(|e| FlowIssue::Fresh { e: Box::new(e) }))?;
        // ACK 会让实例进入更换阶段；同一份快照须持久化给滚动、终验和可能的续作。
        state.instance_snapshot.extend(fresh);
        state.instance_snapshot.sort_unstable();
        state.instance_snapshot.dedup();
    }
    // 这次普查也记录没有应答、未被纳入滚动快照的旧进程。续作若遇到交换已做完、
    // 但 Swapped 尚未落盘的现场，保留原记录，不能把此后拉起的进程归为旧进程。
    if state.old_path.is_none() {
        state.unresponsive_instances = survey
            .unresponsive
            .into_iter()
            .filter_map(|r| {
                let port = crate::daemon::port_of(&r.listen_addr);
                if state.instance_snapshot.iter().any(|p| p == port)
                    || survey.incompatible.contains_key(port)
                {
                    return None;
                }
                Some((port.parse().ok()?, r.pid, r.start))
            })
            .collect();
    }
    super::state::advance_in(home, state, InstallPhase::Swapping)?;
    // 改 bin/ 期间持有安装锁（永久兼容契约 C4）：强制安装先结束全部安装者再拿这把锁，
    // 拿到之后才动 bin/，两边不会同时改。交换一完就放：之后的滚动重启只读 bin
    let lock = lock_install(home).await?;
    super::state::ensure_owner(home, state)?;
    // 续作时上一次尝试可能已让旧二进制让位（Windows 上 bin 此刻缺失，unix 上 bin 可能已是
    // 新二进制），它的唯一名记在状态里，是回滚要用的旧二进制：清残留时保留它，swap_in 认出
    // 这是续作重入，不再让位——否则落位之后中断的那一次，新二进制会被当成旧的记下来
    let keep = state.old_path.as_ref().map(std::path::PathBuf::from);
    let target = state.target_version.clone();
    swap::swap_for_install(home, staged_path, &target, keep.as_deref(), |old| {
        // 让位之前落盘：让位之后、写状态之前崩溃，续作就找不到回滚用的旧二进制
        state.old_path = Some(old.display().to_string());
        write_in(home, state).map_err(InstallFailure::into_cause)
    })
    .map_err(|e| e.context(|e| FileIssue::Swap { e: Box::new(e) }))?;
    drop(lock);
    super::state::advance_in(home, state, InstallPhase::Swapped)?;

    // Windows：本进程就是 staging 里那份副本（早交接的接手者）时，把剩余阶段
    // 再交给 bin 里刚落位的同一个二进制——cleaning 要删 staging，运行中的镜像
    // 删不掉。交不出去就自己做完，staging 删不掉就留着。unix 不需要：交换把
    // staged 文件 rename 进了 bin，staging 里已没有本进程的镜像
    #[cfg(windows)]
    if is_current_exe(staged_path) && successor_sees_same_home(home, run_dir) {
        match hand_over(home, &swap::bin_path_in(home)).await {
            Ok(exit) => return Ok(exit),
            Err(e) => {
                tracing::warn!(error = %e, "Post-swap handoff to the binary in bin failed; finishing in this process")
            }
        }
    }

    run_tail(home, run_dir, state, &swap::bin_path_in(home), false).await?;
    Ok(FlowExit::Completed(AgentSkills::default()))
}

/// 停掉旧看护者（换血，广播之前）。按台账找（role 为 watchdog 的条目），不读看护者记录：
/// 记录的格式随版本变，台账是永久兼容契约，所以对任何版本的看护者都有效。
/// 看护者不承载流量，零服务影响；换血窗口内实例崩溃 = 短时失去自动重拉，
/// 可接受微窗（install 结束、宣告消失后，新实例的自检用新二进制补种）。
async fn stop_old_watchdog(home: &Path) {
    let home = home.to_path_buf();
    let stopped =
        tokio::task::spawn_blocking(move || crate::watchdog::terminate_watchdogs_in(&home, None))
            .await
            .unwrap_or(0);
    if stopped > 0 {
        tracing::info!(
            stopped,
            "Stopped the old watchdog to prevent respawns from its old image"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_newer_side_drives_the_install() {
        let own = semver::Version::parse(env!("CARGO_PKG_VERSION")).unwrap();
        let newer = semver::Version::new(own.major, own.minor, own.patch + 1).to_string();
        assert!(target_drives(&newer), "升级交给目标版本");
        assert!(
            target_drives(env!("CARGO_PKG_VERSION")),
            "同版本重装也交（测试里的交棒路径靠它走到）"
        );
        assert!(!target_drives("0.0.0"), "降级由本进程驱动");
        assert!(!target_drives("not-a-version"), "解析不了不交");
    }
}
