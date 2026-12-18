//! 安装状态文件 `<home>/install/state.json`（代码与文档里习称 install.state）：
//! 安装的真相源 + 安装锁。位置见 [`super::install_dir_in`]。
//!
//! 分工原则（用户定调）：状态文件**只有 install 自己读**——残留 ≠ 在安装，
//! 看护者/守护绝不解读它的语义（它们只认共享内存宣告节）；处于哪一步、
//! 续跑还是清理，全部由 install 进程自己判断。
//!
//! 关键性质：
//! - **create_new = 安装锁**：已存在且新鲜 → 并发安装拒绝；stale（updated_at
//!   超时且原安装进程已死）→ 视为残留，不询问直接接管续跑。
//! - **原子重写**：每次阶段推进整文件重写（tmp + rename），updated_at 自动
//!   刷新（stale 判定的基准）。
//! - **旧版本也要读得懂**：交棒之后，等待结局的是交出安装的那个（往往更旧的）
//!   二进制，它读接手者写下的状态来报告结局。所以阶段词表与字段名冻结，新字段
//!   一律可选。
//! - 状态文件删除 = 安装完成。任何非终态残留都意味着未完成（恢复机制的
//!   触发依据）。

use super::{files::FileIssue, flow_issue::FlowIssue};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// 阶段状态机。线性主线 + failed/aborted 旁路，合法迁移见 [`can_transition`]。
///
/// ```text
/// marking → downloading → downloaded → broadcasting → acked
///         → swapping → swapped → restarting → verifying → cleaning → done
/// 失败/中止：failed（保留现场，续跑重试）| aborted（干净回滚，终态）
/// ```
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum InstallPhase {
    Marking,
    Downloading,
    Downloaded,
    Broadcasting,
    Acked,
    Swapping,
    Swapped,
    Restarting,
    Verifying,
    Cleaning,
    Done,
    Failed,
    Aborted,
}

impl InstallPhase {
    /// 线性主线的运行阶段（不含终态 failed/aborted 与 done）。
    pub const RUN_ORDER: &'static [InstallPhase] = &[
        InstallPhase::Marking,
        InstallPhase::Downloading,
        InstallPhase::Downloaded,
        InstallPhase::Broadcasting,
        InstallPhase::Acked,
        InstallPhase::Swapping,
        InstallPhase::Swapped,
        InstallPhase::Restarting,
        InstallPhase::Verifying,
        InstallPhase::Cleaning,
    ];

    fn run_index(self) -> Option<usize> {
        Self::RUN_ORDER.iter().position(|p| *p == self)
    }

    /// 终态：done（成功清场）/ aborted（显式回滚）。failed 可续跑，非终态。
    pub fn is_terminal(self) -> bool {
        matches!(self, InstallPhase::Done | InstallPhase::Aborted)
    }
}

/// 迁移合法性：线性主线只允许前进一格；两条**快路径跨段**显式白名单
/// （无实例时 broadcasting/restarting 为空操作，跳过的是空操作段而非逻辑）；
/// 任意运行阶段可转 failed（保留现场）；
/// --abort 仅 swapping 前可完全回滚（ack 及之前）——此后只进不退；
/// failed 续跑从 downloading 重来（幂等重下）。终态无出边（重装 = 删状态
/// 文件重新 create_new）。
pub fn can_transition(from: InstallPhase, to: InstallPhase) -> bool {
    use InstallPhase::*;
    if let (Some(i), Some(j)) = (from.run_index(), to.run_index()) {
        return i == j  // 重入（恢复矩阵的幂等续作：中断后从同阶段重做）
            || j == i + 1
            || matches!(
                (from, to),
                // 无实例快路径：广播空集合是 no-op，跳过 Broadcasting/Acked；
                // 滚动空集合同理，跳过 Restarting
                (Downloaded, Swapping)
                | (Swapped, Verifying)
            );
    }
    // Cleaning → Done：done 不在 RUN_ORDER（终态刻意不入运行序列），
    // run_index 双 Some 分支覆盖不到——主线的终点在此显式放行
    if from == InstallPhase::Cleaning && to == InstallPhase::Done {
        return true;
    }
    match (from, to) {
        (Failed, Downloading) => true,
        (_, Failed) if from.run_index().is_some() => true,
        (_, Aborted) if from.run_index().is_some() => {
            // swapping 及之后只进不退：ack 及之前才允许 abort
            matches!(from.run_index(), Some(i) if i <= InstallPhase::Acked.run_index().unwrap())
        }
        _ => false,
    }
}

/// 安装来源（获取通道）。`--from` 是本地路径源，其余为网络渠道。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum InstallSource {
    /// GitHub Releases 直下
    #[default]
    Github,
    /// 本地路径（`--from <路径>`；--adopt 复用同一流水线）
    From,
    /// crates.io（cargo build 本地编译）
    Cargo,
    /// npm registry（平台包 tgz）
    Npm,
    /// cargo-binstall（模板指向的预编译产物）
    Binstall,
    /// url 模板通道（用户自指定源，弱校验档）
    Url,
}

/// skill 支线子状态（单独可观察；下载幂等，不建断电恢复状态机）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum SkillPhase {
    Pending,
    Downloading,
    Done,
    Failed,
    Skipped,
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct SkillState {
    pub status: SkillPhase,
    #[serde(default)]
    pub attempt: u32,
    #[serde(default)]
    pub version: String,
}

/// 被 install 停止、但尚未确认已在新进程上就绪的实例（滚动重启的「在途」
/// 记录）。**本版本不再写、也不再读它**：滚动重启用带 `keep_restore` 的 shutdown 停止实例，
/// 期望状态记录一直在，续作靠它与端口快照就能把实例拉回，安装状态文件因此不含启动参数
/// （其中可能有密钥）。类型与字段留着，只为早先的版本读这份文件时形状不变；写出的
/// `pending_restores` 恒为空数组。下面是它当初的用途：
///
/// **停止之前**落盘：守护优雅退出会删掉自己的恢复记录，若安装
/// 进程恰在「旧实例已停、新实例未就绪」的窗口崩溃/断电，这里是该实例启动
/// 参数的唯一留存——续作据此把它拉回，重算实例快照时也据此把它并回去
/// （它已不在跑，IPC 枚举看不到它）。实例就绪（或被旧二进制拉回）后移除。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct PendingRestore {
    pub port: String,
    /// 启动参数（不含内部的守护标记）
    #[serde(default)]
    pub args: Vec<String>,
    /// 停止前那次启动的守护日志路径
    #[serde(default)]
    pub log_path: String,
}

/// 滚动到一个端口后已经确认的结局；等待交棒的进程无需再查询已被换掉的实例。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct InstanceOutcome {
    /// 实例在安装快照中的端口。
    pub port: u16,
    /// 新版本就绪、旧版本拉回、两者都没拉起，分别记为 restarted、rolled_back、failed；用户停掉的端口记 skipped。
    pub outcome: String,
}

/// 本次命令在安装任务的上下文里接收进度。分离的接手进程没有这些函数，只负责写状态。
pub struct Observer {
    /// 用户进程与调用时间，限定终态副本只能交给这一轮的等待者。
    pub id: (u32, u64),
    /// 本进程成功落盘之后立即通知，不依赖轮询的采样频率。
    pub state: fn(&InstallState),
    /// 二进制下载的字节数；未提供 Content-Length 时总量未知。
    pub progress: fn(u64, Option<u64>),
}

tokio::task_local! {
    /// 只属于运行普通安装的任务，不传给并行下载 skill 的支线。
    pub static OBSERVER: Observer;
}

/// 等待者专属的终态文件；只用数字构造路径，不采信现场里可指向 home 外的路径。
pub fn outcome_path(home: &Path, (pid, at): (u32, u64)) -> PathBuf {
    super::install_dir_in(home).join(format!("result-{pid}-{at}.json"))
}

/// install.state 全量 schema。全部字段 serde default——旧版本状态文件缺
/// 字段可读，新字段加入不破坏旧二进制续跑（恢复矩阵「状态文件损坏」之外
/// 的兼容底线）。
#[derive(Debug, Clone, Serialize, Deserialize, PartialEq)]
pub struct InstallState {
    pub phase: InstallPhase,
    /// 目标版本（如 "0.1.0-alpha.9"）
    #[serde(default)]
    pub target_version: String,
    #[serde(default)]
    pub source: InstallSource,
    /// staging 里的新二进制绝对路径（swapping 的恢复源）
    #[serde(default)]
    pub staged_path: Option<String>,
    /// --from 渠道的源二进制路径（downloading 中断后续作重新备料的依据；
    /// 网络渠道续作按渠道语义重新获取，不用此字段）
    #[serde(default)]
    pub from_path: Option<String>,
    /// 新二进制 sha256（github 渠道强校验值；--from 为计算值）
    #[serde(default)]
    pub sha256: Option<String>,
    /// 交换时旧二进制让位到的唯一名 `<home>/bin/aproxy.old-<纳秒>-<pid>[.exe]`（Windows 是
    /// 改名让位的原文件，unix 是交换前留的硬链接或副本），实例回滚用、cleaning 删。让位
    /// **之前**写入（见 swap::swap_in 的 before_retire）：让位之后崩溃，续作照样知道它在哪。
    /// bin 里原本没有二进制时不填
    #[serde(default)]
    pub old_path: Option<String>,
    /// ACK 阶段的实例清单（swapping 前快照 diff 比对 + restarting 进度记录）
    #[serde(default)]
    pub instance_snapshot: Vec<String>,
    /// skill 支线（默认 Some；--no-skills/skill_auto_update=false 时不建）
    #[serde(default)]
    pub skill: Option<SkillState>,
    /// 保留发起者的指路 skill 选择，让中断后的接管者也遵守它。
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub no_agent_skills: bool,
    #[serde(default)]
    pub started_at: u64,
    /// 每次保存自动刷新（stale 判定的基准）
    #[serde(default)]
    pub updated_at: u64,
    #[serde(default)]
    pub installer_pid: u32,
    /// 已停止、未确认恢复的实例（见 [`PendingRestore`]）
    #[serde(default)]
    pub pending_restores: Vec<PendingRestore>,
    /// 实例级失败后的「中止」标记：某实例在新二进制下起不来，已用旧二进制
    /// 拉回（或拉回也失败、只保住了期望状态记录），滚动就此停止。置位后
    /// **自动续作不再重试**——原因（多为新版本不接受现有配置）不会自己消失，
    /// 每次续作都会让该实例再经历一次「停止 → 起不来 → 拉回」的服务中断。
    /// 由用户排除原因后显式重新执行 install 收尾（新安装接管残留状态）。
    #[serde(default)]
    pub halted: bool,
    /// 最近一次失败的原因（与 phase=failed 同次落盘）。交棒之后，等待结局
    /// 的安装者靠它把接手者的失败原因转告用户。
    #[serde(default)]
    pub last_error: Option<String>,
    /// 私有的排版参数与公开详情分开保存；未来版本的 id 无需可反序列化也能读主状态。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_render: Option<serde_json::Value>,
    /// 进入 failed 前的阶段，便于区分备料、交换与实例滚动的故障。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub failed_at: Option<InstallPhase>,
    /// 当前持有现场的安装者版本；交棒时随 pid 一起更新。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub installer_version: Option<String>,
    /// 失败的安装码，等待者按自己的码表决定退出码。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_code: Option<String>,
    /// 码表声明的详情对象，不把结构化诊断塞进给旧安装者的文字。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub error_details: Option<serde_json::Value>,
    /// 需要读取完整结局的等待者；不输出事件的安装仍然就地清场。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub report_to: Option<(u32, u64)>,
    /// 已经落盘的相位及其首次进入的毫秒时间，让交棒后两次读取之间的快相位也能报告。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub phase_times: Vec<(InstallPhase, u64)>,
    /// 已完成的实例结局，交棒或进程中断后仍可观察。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub instance_outcomes: Vec<InstanceOutcome>,
    /// 未应答、落在滚动快照之外的实例（端口、pid、启动标记）。接棒者核验进程仍在后，
    /// 由发起者从终态读取并报告，避免分离进程把告警写进看不到的标准流。
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub unresponsive_instances: Vec<(u16, u32, String)>,
}

impl InstallState {
    /// 全新安装的初始状态（phase = marking）。
    pub fn new_marking(target_version: impl Into<String>, source: InstallSource) -> Self {
        let now = now_secs();
        Self {
            phase: InstallPhase::Marking,
            target_version: target_version.into(),
            source,
            staged_path: None,
            from_path: None,
            sha256: None,
            old_path: None,
            instance_snapshot: Vec::new(),
            skill: None,
            no_agent_skills: false,
            started_at: now,
            updated_at: now,
            installer_pid: std::process::id(),
            pending_restores: Vec::new(),
            halted: false,
            last_error: None,
            error_render: None,
            failed_at: None,
            installer_version: Some(env!("CARGO_PKG_VERSION").into()),
            error_code: None,
            error_details: None,
            report_to: OBSERVER.try_with(|o| o.id).ok(),
            phase_times: Vec::new(),
            instance_outcomes: Vec::new(),
            unresponsive_instances: Vec::new(),
        }
    }
}

/// 锁 stale 判定时长：updated_at 超此时长**且** installer_pid 不存活才视为
/// 残留（双条件——长阶段本身不慢到 10 分钟，pid 判活兜住误判）。
pub const STALE_AFTER_SECS: u64 = 600;

/// 状态文件路径：`<home>/install/state.json`。它属于 home，不在 run/
/// 搬走——安装者的一切状态都收在 `<home>/install/` 下（见 [`super::install_dir_in`]）。
pub fn state_path() -> PathBuf {
    state_path_in(&aproxy_ipc::home::home())
}

/// 同上，home 可指定（测试注入用）。
pub fn state_path_in(home: &Path) -> PathBuf {
    super::install_dir_in(home).join("state.json")
}

fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// 读取状态文件。不存在 → None（无安装）；损坏 → None（调用方按恢复矩阵
/// 「状态文件损坏」处置：按 aborted 处理 + 审计日志）。
pub fn load_in(home: &Path) -> Option<InstallState> {
    read_in(home).ok()
}

fn read_in(home: &Path) -> std::io::Result<InstallState> {
    let content = std::fs::read_to_string(state_path_in(home))?;
    Ok(serde_json::from_str(&content)?)
}

/// 同上，真实位置。
pub fn load() -> Option<InstallState> {
    load_in(&aproxy_ipc::home::home())
}

/// stale 判定（锁失效 = 可接管）：**原安装进程已死即残留**（进程死亡后
/// 现场不再变化，接管安全——不必等超时；典型场景：交棒的接手者失败退出后
/// 留下的 failed 现场）；进程存活则 updated_at 超时（卡死兜底——活着的
/// 挂死另有宣告心跳过期判据，见 is_takeable）。pid = 0（未填/损坏）直接
/// 视为死；pid 为当前进程（同一进程重入）视为活。
pub fn is_stale(state: &InstallState, now_secs: u64) -> bool {
    match state.installer_pid {
        0 => true,
        pid if pid == std::process::id() => false,
        // 查不到启动时刻不等于进程已死；只有确认退出才提前接管，否则等更新超时。
        pid => {
            crate::process::process_exited(pid) == Some(true)
                || state.updated_at.saturating_add(STALE_AFTER_SECS) <= now_secs
        }
    }
}

/// 续作接管判定（--continue 入口用）：常规 stale，或「宣告节心跳过期且
/// 宣告 pid 与状态文件 installer_pid 一致」。后者是 install runtime 挂死的
/// 即时证据——挂死进程 pid 仍存活，常规 stale 判定（10 分钟 + pid 死亡）
/// 抓不住它；宣告心跳停摆（独立 ticker 停止）与 runtime 死锁等价，接管
/// 无需等满 10 分钟。接管后原挂死进程若恢复，写状态文件前的归属校验
/// （refresh 同款）会让它让位退出。
pub fn is_takeable(home: &Path, run_dir: &Path, state: &InstallState, now_secs: u64) -> bool {
    if is_stale(state, now_secs) {
        return true;
    }
    match crate::install::announce::read(home, run_dir) {
        Some(ann) if ann.installer_pid == state.installer_pid => {
            crate::watchdog::now_millis().saturating_sub(ann.heartbeat_ms)
                > crate::install::announce::FRESH_MS
        }
        _ => false,
    }
}

/// 安装锁下的新建：状态文件不存在或已 stale 才成功（stale 即接管续跑），
/// 存在且新鲜 → Err（并发安装拒绝）。成功返回带锁信息（pid/时间戳）的状态。
pub fn create_new_in(
    home: &Path,
    mut state: InstallState,
) -> Result<InstallState, super::InstallFailure> {
    let lock = claim_lock(home)?;
    if let Some(existing) = load_in(home)
        && !is_stale(&existing, now_secs())
    {
        return Err(super::InstallFailure::because(
            "install_in_progress",
            FlowIssue::Concurrent {
                target: existing.target_version.to_string(),
                phase: existing.phase,
                pid: existing.installer_pid,
                secs: STALE_AFTER_SECS,
            }
            .into(),
        ));
    }
    // 走到这里的残留（stale/不存在）即接管：不询问直接续跑（用户调 install
    // 的期望就是装完）
    save_in(home, &mut state, lock)?;
    Ok(state)
}

// 这里只保护状态的读、比较和写回，不跨 await 持有，也不替代修改 bin 的 C4 锁。
fn claim_lock(home: &Path) -> Result<super::InstallLock, super::InstallFailure> {
    super::wait_lock_path(
        &super::install_dir_in(home).join("state.lock"),
        std::time::Duration::from_secs(2),
    )
    .map_err(write_failure)
}

fn write_failure(e: std::io::Error) -> super::InstallFailure {
    FileIssue::WriteState { e: e.to_string() }.into()
}

fn in_progress(current: &InstallState) -> super::InstallFailure {
    super::InstallFailure::because(
        "install_in_progress",
        FlowIssue::InProgress {
            phase: current.phase,
            pid: current.installer_pid,
        }
        .into(),
    )
}

/// 接手之前再看一次完整现场：旧进程可能刚更新心跳或写完一个阶段。
pub(super) fn take_over_in(
    home: &Path,
    run_dir: &Path,
    state: &mut InstallState,
    named: bool,
    no_agent_skills: bool,
) -> Result<(), super::InstallFailure> {
    let lock = claim_lock(home)?;
    let current = read_in(home).map_err(write_failure)?;
    if current != *state || (!named && !is_takeable(home, run_dir, &current, now_secs())) {
        return Err(in_progress(&current));
    }
    state.installer_pid = std::process::id();
    state.installer_version = Some(env!("CARGO_PKG_VERSION").into());
    if !named {
        state.no_agent_skills |= no_agent_skills;
        if let Ok(id) = OBSERVER.try_with(|o| o.id) {
            state.report_to = Some(id);
        }
    }
    save_in(home, state, lock)
}

pub(super) fn ensure_owner(home: &Path, state: &InstallState) -> Result<(), super::InstallFailure> {
    let current = read_in(home).map_err(write_failure)?;
    if (current.installer_pid, current.started_at) != (state.installer_pid, state.started_at) {
        return Err(in_progress(&current));
    }
    Ok(())
}

/// 只有仍持有该事务的安装者才能推进状态或刷新时间戳。
pub fn write_in(home: &Path, state: &mut InstallState) -> Result<(), super::InstallFailure> {
    let lock = claim_lock(home)?;
    ensure_owner(home, state)?;
    save_in(home, state, lock)
}

fn save_in(
    home: &Path,
    state: &mut InstallState,
    lock: super::InstallLock,
) -> Result<(), super::InstallFailure> {
    persist_in(home, state).map_err(write_failure)?;
    // 外部观察者可据此启动另一个命令，此时状态已经发布且不应再占用 claim 锁。
    drop(lock);
    let _ = OBSERVER.try_with(|o| (o.state)(state));
    Ok(())
}

fn persist_in(home: &Path, state: &mut InstallState) -> std::io::Result<()> {
    state.updated_at = now_secs();
    let record =
        state.report_to.is_some() && !state.phase_times.iter().any(|(p, _)| *p == state.phase);
    if record {
        state
            .phase_times
            .push((state.phase, crate::watchdog::now_millis()));
    }
    let json = serde_json::to_string_pretty(state).expect("installation state must serialize");
    crate::fsx::write_atomic(&state_path_in(home), json.as_bytes()).inspect_err(|_| {
        if record {
            state.phase_times.pop();
        }
    })
}

/// 阶段推进：校验迁移合法性后原子落盘。非法迁移是编程错误（状态机被绕过
/// 的信号），返回 Err 拒绝落盘。
pub fn advance_in(
    home: &Path,
    state: &mut InstallState,
    to: InstallPhase,
) -> Result<(), super::InstallFailure> {
    if !can_transition(state.phase, to) {
        return Err(FlowIssue::Transition {
            from: state.phase,
            to,
        }
        .into());
    }
    // 结局文件由 done 状态改名而来，不应携带上次失败的私有排版上下文。
    if to == InstallPhase::Done {
        state.error_render = None;
    }
    let previous = std::mem::replace(&mut state.phase, to);
    write_in(home, state).inspect_err(|_| {
        // 写不成就没有推进；随后记 failed_at 要用上一个成功落盘的相位。
        state.phase = previous;
    })
}

/// 私有的退出凭据：状态文件本身写坏时，等待者仍能读到原因。不参与判活、加锁或续作。
#[derive(Serialize, Deserialize)]
pub struct ExitEvidence {
    /// 产生或观察到故障的安装事务属主。
    pub pid: u32,
    /// 标记这一次安装，避免旧诊断串到后一次操作。
    pub started_at: u64,
    /// 最后确认的阶段，区别于尝试写入但未成功的终态。
    pub phase: InstallPhase,
    /// 只留有界的失败原因，不复制可能含密钥的恢复规格。
    pub reason: String,
    /// 退出凭据只作诊断，不把内层故障码改作等待者的退出码。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub code: Option<String>,
    /// 不识别私有原因的读者仍可使用 reason。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    render: Option<serde_json::Value>,
}

impl ExitEvidence {
    /// 只返回当前事务和属主的凭据；历史故障不能解释这一次退出。
    pub fn read(home: &Path, state: &InstallState) -> Option<Self> {
        use std::io::Read;
        let mut bytes = Vec::new();
        std::fs::File::open(super::install_dir_in(home).join("last-exit.json"))
            .ok()?
            .take(32 * 1024 + 1)
            .read_to_end(&mut bytes)
            .ok()?;
        let item: Self = serde_json::from_slice(&bytes).ok()?;
        (item.pid == state.installer_pid && item.started_at == state.started_at).then_some(item)
    }

    /// 不从未识别、缺失或截断的文字猜测协议分类。
    pub fn cause(self) -> super::reason::Cause {
        self.render
            .and_then(|v| serde_json::from_value::<super::reason::Cause>(v).ok())
            .filter(|r| r.render(aproxy_ipc::i18n::Lang::En) == self.reason)
            .unwrap_or(super::reason::Cause::Evidence(self.reason))
    }

    /// 原子替换同一份有限大小的报告，不让多次失败无限占用空间。
    pub fn record(
        home: &Path,
        state: &InstallState,
        code: &str,
        cause: &super::reason::Cause,
    ) -> std::io::Result<()> {
        let reason = cause.render(aproxy_ipc::i18n::Lang::En);
        let mut item = Self {
            code: (code.len() <= 256).then(|| code.to_owned()),
            render: None,
            pid: state.installer_pid,
            started_at: state.started_at,
            phase: state.failed_at.unwrap_or(state.phase),
            reason: reason.chars().take(4096).collect(),
        };
        // 超过旧读者上限的上下文不给它；保留原来的有限摘录，不在私有参数里绕过截断。
        if item.reason == reason {
            item.render = serde_json::to_value(cause).ok();
        }
        let mut bytes = serde_json::to_vec(&item)?;
        if bytes.len() > 32 * 1024 {
            item.render = None;
            bytes = serde_json::to_vec(&item)?;
        }
        crate::fsx::write_atomic_private(
            &super::install_dir_in(home).join("last-exit.json"),
            &bytes,
        )
    }
}

/// 失败落盘：记录原因并置 failed（保留现场）。已是 failed（续作重跑再次
/// 失败）时只刷新原因——failed → failed 不是合法迁移，但原因必须是最新的。
/// 写状态本身失败时另存原因；等待方不必猜测接手进程为什么退出。
pub fn fail_in(home: &Path, state: &mut InstallState, error: &super::InstallFailure) {
    if state.phase != InstallPhase::Failed || state.failed_at.is_none() {
        state.failed_at = Some(state.phase);
    }
    state.last_error = Some(error.message.clone());
    state.error_render = error
        .cause
        .as_ref()
        .and_then(|r| serde_json::to_value(r).ok());
    state.error_code = Some(error.code.clone());
    state.error_details = Some((*error.details).clone());
    state.phase = InstallPhase::Failed;
    let Ok(lock) = claim_lock(home) else { return };
    let io = match ensure_owner(home, state) {
        Ok(()) => match persist_in(home, state) {
            Ok(()) => {
                drop(lock);
                let _ = OBSERVER.try_with(|o| (o.state)(state));
                return;
            }
            Err(e) => e.to_string(),
        },
        // 归属变化不是 I/O 故障，旧安装者也不能替新安装者留下退出证据。
        Err(e) if e.code == "install_in_progress" => return,
        Err(e) => e.message,
    };
    let reason = super::reason::Cause::Saving {
        code: error.code.clone(),
        cause: error
            .cause
            .clone()
            .unwrap_or_else(|| Box::new(super::reason::Cause::Evidence(error.message.clone()))),
        error: io.clone(),
    };
    if let Err(other) = ExitEvidence::record(home, state, &error.code, &reason) {
        tracing::error!(%io, %other, "cannot persist installer failure");
    }
}

/// 清理观察到的现场，不能删掉在读取之后被接管或新建的事务。
pub fn remove_in(home: &Path, state: &InstallState) -> Result<(), super::InstallFailure> {
    finish_in(home, state, None)
}

pub(super) fn finish_in(
    home: &Path,
    state: &InstallState,
    outcome: Option<(u32, u64)>,
) -> Result<(), super::InstallFailure> {
    let _lock = claim_lock(home)?;
    let current = match read_in(home) {
        Ok(current) => current,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound && outcome.is_none() => return Ok(()),
        Err(e) => return Err(write_failure(e)),
    };
    if current != *state {
        return Err(in_progress(&current));
    }
    let path = state_path_in(home);
    match outcome {
        Some(id) => std::fs::rename(path, outcome_path(home, id)),
        None => std::fs::remove_file(path),
    }
    .map_err(write_failure)
}

/// 仅在交换前允许中止。在清 staging 和状态期间不让新事务接管同一目录。
pub fn abort_in(home: &Path) -> Result<bool, super::InstallFailure> {
    let _lock = claim_lock(home)?;
    let Some(state) = load_in(home) else {
        return Ok(false);
    };
    if state.phase >= InstallPhase::Swapping {
        return Err(super::InstallFailure::because(
            "install_failed",
            super::reason::Cause::CannotAbort(state.phase),
        ));
    }
    if let Some(staged) = &state.staged_path {
        let _ = std::fs::remove_file(staged);
    }
    let _ = std::fs::remove_dir_all(super::staging::staging_dir_in(home, &state.target_version));
    std::fs::remove_file(state_path_in(home)).map_err(write_failure)?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn failed_state_write_preserves_the_cause_separately() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let mut st = InstallState::new_marking("x", InstallSource::From);
        st.phase = InstallPhase::Verifying;
        // 目录不能被临时文件 rename 替换，但同目录下的诊断文件仍可正常写入。
        std::fs::create_dir_all(state_path_in(home)).unwrap();
        fail_in(
            home,
            &mut st,
            &super::super::InstallFailure::new("install_failed", "verification rejected"),
        );
        let evidence = ExitEvidence::read(home, &st).unwrap();
        assert_eq!(evidence.phase, InstallPhase::Verifying);
        assert!(evidence.reason.contains("verification rejected"));
        assert!(evidence.reason.contains("state.json"));
        st.started_at += 1;
        assert!(ExitEvidence::read(home, &st).is_none());
    }

    fn all_run_phases() -> impl Iterator<Item = InstallPhase> {
        InstallPhase::RUN_ORDER.iter().copied()
    }

    #[test]
    fn linear_transitions_advance_one_step() {
        // 线性主线：每阶段只能到下一格
        for pair in InstallPhase::RUN_ORDER.windows(2) {
            assert!(
                can_transition(pair[0], pair[1]),
                "{:?} → {:?} 应合法",
                pair[0],
                pair[1]
            );
        }
        // 隔行跳跃全部拒绝（快路径白名单对与重入对角线除外）
        let skips = [
            (InstallPhase::Downloaded, InstallPhase::Swapping),
            (InstallPhase::Swapped, InstallPhase::Verifying),
        ];
        for i in 0..InstallPhase::RUN_ORDER.len() {
            for j in 0..InstallPhase::RUN_ORDER.len() {
                if j != i + 1 {
                    let (from, to) = (InstallPhase::RUN_ORDER[i], InstallPhase::RUN_ORDER[j]);
                    let expected = i == j || skips.contains(&(from, to));
                    assert_eq!(
                        can_transition(from, to),
                        expected,
                        "{from:?} → {to:?} 合法性应与白名单/重入语义一致"
                    );
                }
            }
        }
        // 主线终点：Cleaning → Done（done 不在 RUN_ORDER，单独放行）
        assert!(can_transition(InstallPhase::Cleaning, InstallPhase::Done));
    }

    #[test]
    fn failed_and_abort_sidelines() {
        use InstallPhase::*;
        // 任意运行阶段 → failed 合法（保留现场）
        for p in all_run_phases() {
            assert!(can_transition(p, Failed), "{p:?} → failed 应合法");
        }
        // abort 只在 ack 及之前（swapping 前可完全回滚），之后只进不退
        for p in [Marking, Downloading, Downloaded, Broadcasting, Acked] {
            assert!(can_transition(p, Aborted), "{p:?} → aborted 应合法");
        }
        for p in [Swapping, Swapped, Restarting, Verifying, Cleaning] {
            assert!(!can_transition(p, Aborted), "{p:?} → aborted 应非法");
        }
        // failed 续跑从 downloading 重来
        assert!(can_transition(Failed, Downloading));
        // failed 不能跳到其他运行阶段
        for p in [Marking, Swapping, Restarting, Cleaning] {
            assert!(!can_transition(Failed, p), "failed → {p:?} 应非法");
        }
        // 终态无出边
        for to in all_run_phases().chain([Failed, Aborted, Done]) {
            assert!(!can_transition(Done, to), "done → {to:?} 应非法");
            assert!(!can_transition(Aborted, to), "aborted → {to:?} 应非法");
        }
        // done/failed 不是运行阶段（run_index 为 None）
        assert!(Done.run_index().is_none() && Failed.run_index().is_none());
    }

    #[test]
    fn create_new_lock_and_stale_takeover() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();

        // 空目录：创建成功，写入 marking 初始态
        let s = create_new_in(
            home,
            InstallState::new_marking("0.1.0-alpha.9", InstallSource::Github),
        )
        .unwrap();
        assert_eq!(s.phase, InstallPhase::Marking);
        assert_eq!(s.installer_pid, std::process::id());
        assert_eq!(
            s.installer_version.as_deref(),
            Some(env!("CARGO_PKG_VERSION"))
        );

        // 新鲜锁：并发安装拒绝
        let err = create_new_in(
            home,
            InstallState::new_marking("0.1.0-alpha.8", InstallSource::From),
        )
        .unwrap_err();
        assert_eq!(err.code, "install_in_progress");
        assert!(matches!(
            err.into_cause(),
            super::super::reason::Cause::Flow(FlowIssue::Concurrent { .. })
        ));

        // 残留接管：updated_at 过期 + pid 已死。直接写文件构造（write_in 会
        // 刷新 updated_at，无法用它伪造过期的锁——这正是它自动刷新的意义）
        let write_raw = |s: &InstallState| {
            std::fs::write(state_path_in(home), serde_json::to_string(s).unwrap()).unwrap();
        };
        let mut stale = load_in(home).unwrap();
        stale.updated_at = now_secs().saturating_sub(STALE_AFTER_SECS + 60);
        // 双条件验证一：时间过期但 pid 存活（本进程）→ 不算 stale，仍拒
        let mut fresh_alive = stale.clone();
        fresh_alive.installer_pid = std::process::id();
        write_raw(&fresh_alive);
        assert!(
            create_new_in(home, InstallState::new_marking("x", InstallSource::Github)).is_err(),
            "时间过期但 pid 存活 → 仍是有效锁"
        );
        // 双条件验证二：pid 为确定不存在的值（watchdog 同款哨兵，已验证
        // process_start_time 对其返回 None）→ 接管成功，锁归当前进程
        stale.installer_pid = u32::MAX - 7;
        write_raw(&stale);
        let taken = create_new_in(
            home,
            InstallState::new_marking("0.1.0-alpha.9", InstallSource::Github),
        )
        .unwrap();
        assert_eq!(
            taken.installer_pid,
            std::process::id(),
            "接管后锁归当前进程"
        );
    }

    #[test]
    fn save_refreshes_updated_at_and_roundtrips() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let mut s = InstallState::new_marking("0.1.0-alpha.9", InstallSource::Npm);
        s.updated_at = 0;
        let s = create_new_in(home, s).unwrap();
        assert!(s.updated_at > 0, "每次写入应自动刷新 updated_at");

        let loaded = load_in(home).unwrap();
        assert_eq!(loaded.phase, InstallPhase::Marking);
        assert_eq!(loaded.target_version, "0.1.0-alpha.9");
        assert_eq!(loaded.source, InstallSource::Npm);
        assert_eq!(loaded.updated_at, s.updated_at);
    }

    #[test]
    fn advance_validates_and_persists() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let mut s =
            create_new_in(home, InstallState::new_marking("v", InstallSource::Github)).unwrap();

        // 非法迁移被拒且不落盘
        assert!(advance_in(home, &mut s, InstallPhase::Swapping).is_err());
        assert_eq!(load_in(home).unwrap().phase, InstallPhase::Marking);

        // 合法迁移落盘
        advance_in(home, &mut s, InstallPhase::Downloading).unwrap();
        assert_eq!(load_in(home).unwrap().phase, InstallPhase::Downloading);
    }

    #[test]
    fn corrupted_state_file_loads_none() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        std::fs::create_dir_all(state_path_in(home).parent().unwrap()).unwrap();
        std::fs::write(state_path_in(home), "{corrupted").unwrap();
        assert!(
            load_in(home).is_none(),
            "损坏状态按无/失效处理（调用方走恢复矩阵）"
        );
    }

    #[test]
    fn state_file_roundtrips_full_schema_and_defaults() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        // 全字段状态落盘往返
        let mut s = InstallState::new_marking("0.1.0-alpha.9", InstallSource::From);
        s.phase = InstallPhase::Swapped;
        s.staged_path = Some("C:/h/install/staging/0.1.0-alpha.9/aproxy.exe".into());
        s.sha256 = Some("abc123".into());
        s.old_path = Some("C:/h/bin/aproxy.old-1760256000123456789-4242.exe".into());
        s.instance_snapshot = vec!["12345".into(), "12349".into()];
        s.skill = Some(SkillState {
            status: SkillPhase::Downloading,
            attempt: 2,
            version: "0.1.0-alpha.9".into(),
        });
        s.pending_restores = vec![PendingRestore {
            port: "12345".into(),
            args: vec!["--config".into(), "C:/h/a.toml".into()],
            log_path: "C:/h/logs/x.log".into(),
        }];
        s.halted = true;
        s.last_error = Some("实例 12345 滚动重启失败".into());
        let s = create_new_in(home, s).unwrap();
        assert_eq!(load_in(home).unwrap(), s);

        // 旧版本状态文件（缺新字段）serde default 兼容
        std::fs::write(
            state_path_in(home),
            r#"{"phase":"restarting","target_version":"0.1.0-alpha.8"}"#,
        )
        .unwrap();
        let old = load_in(home).unwrap();
        assert_eq!(old.phase, InstallPhase::Restarting);
        assert!(old.instance_snapshot.is_empty() && old.skill.is_none());
        // 新字段缺省：无在途实例、未中止、无失败原因（旧版本写的现场照常续作）
        assert!(old.pending_restores.is_empty() && !old.halted && old.last_error.is_none());
    }

    #[test]
    fn fail_records_reason_and_refreshes_on_repeat() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let mut s =
            create_new_in(home, InstallState::new_marking("v", InstallSource::From)).unwrap();
        advance_in(home, &mut s, InstallPhase::Downloading).unwrap();
        fail_in(
            home,
            &mut s,
            &super::super::InstallFailure::new("install_download_failed", "第一次"),
        );
        let loaded = load_in(home).unwrap();
        assert_eq!(loaded.phase, InstallPhase::Failed);
        assert_eq!(loaded.last_error.as_deref(), Some("第一次"));
        // 已 failed 再失败：phase 不变、原因刷新为最新
        fail_in(
            home,
            &mut s,
            &super::super::InstallFailure::new("install_failed", "第二次"),
        );
        let loaded = load_in(home).unwrap();
        assert_eq!(loaded.phase, InstallPhase::Failed);
        assert_eq!(loaded.last_error.as_deref(), Some("第二次"));
    }

    /// 老安装者没有写过扩展字段；重写空字段不改变它认识的形状，带值则保留所有结局。
    #[test]
    fn optional_failure_record_roundtrips() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let state = serde_json::from_str(r#"{"phase":"downloaded"}"#).unwrap();
        let mut state = create_new_in(home, state).unwrap();
        let doc: serde_json::Value =
            serde_json::from_slice(&std::fs::read(state_path_in(home)).unwrap()).unwrap();
        for key in [
            "failed_at",
            "installer_version",
            "error_code",
            "error_details",
            "instance_outcomes",
        ] {
            assert!(doc.get(key).is_none(), "{key}");
        }
        state.installer_version = Some(env!("CARGO_PKG_VERSION").into());
        state.instance_outcomes.push(InstanceOutcome {
            port: 90,
            outcome: "rolled_back".into(),
        });
        let mut error = super::super::InstallFailure::new("install_restart_failed", "not ready");
        *error.details = serde_json::json!({"port": 90});
        fail_in(home, &mut state, &error);
        assert_eq!(load_in(home).unwrap(), state);
        assert_eq!(state.failed_at, Some(InstallPhase::Downloaded));
        assert_eq!(state.error_details, Some(*error.details));
        assert_eq!(state.error_code.as_deref(), Some("install_restart_failed"));
    }

    #[test]
    fn private_records_keep_only_recognized_refusal_arguments() {
        use super::super::{InstallFailure, reason::Cause};
        let home = tempfile::tempdir().unwrap();
        for (code, known) in [("invalid_state", true), ("future", false)] {
            let mut state = InstallState::new_marking("v", InstallSource::Github);
            let cause = Cause::Halted(Box::new(Cause::Control(Box::new(
                aproxy_ipc::client::IpcError::Remote {
                    code: code.into(),
                    message: "received".into(),
                    details: serde_json::json!({"state":"stopping","token":"private-extra"}),
                },
            ))));
            let failure = InstallFailure::because("install_failed", cause.clone());
            fail_in(home.path(), &mut state, &failure);
            ExitEvidence::record(home.path(), &state, "install_failed", &cause).unwrap();
            let exit = ExitEvidence::read(home.path(), &state).unwrap();
            for render in [&state.error_render, &exit.render] {
                assert_eq!(render.is_some(), known);
                if let Some(r) = render {
                    assert!(!r.to_string().contains("private-extra"));
                    assert!(r.to_string().contains("stopping"));
                }
            }
        }
    }

    #[test]
    fn precheck_preserves_the_first_cause_and_matches_each_recorded_diagnostic() {
        use super::super::{InstallFailure, reason::Cause};
        use aproxy_ipc::i18n::{Lang, diagnostic::Reason};
        let reasons = vec![
            Reason::InstallMissing,
            Reason::InstallRead {
                error: "denied".into(),
            },
        ];
        let failure = InstallFailure::because(
            "install_precheck_failed",
            Cause::Precheck {
                port: 92,
                issues: reasons.clone(),
            },
        );
        assert!(failure.message.contains(&reasons[0].render(Lang::En)));
        let mut state = InstallState::new_marking("v", InstallSource::Github);
        state.error_details = Some(
            serde_json::json!({"diagnostics":reasons.iter().map(|r|serde_json::json!({"message":r.render(Lang::En)})).collect::<Vec<_>>() }),
        );
        for issues in [vec![reasons[1].clone(), reasons[0].clone()], vec![]] {
            state.error_render =
                Some(serde_json::to_value(Cause::Precheck { port: 92, issues }).unwrap());
            let saved = InstallFailure::recorded(&state, failure.message.clone());
            let Some(Cause::Precheck { issues, .. }) = saved.cause.as_deref() else {
                panic!("missing reconciled precheck")
            };
            for (r, actual) in reasons.iter().zip(issues) {
                assert_eq!(actual.render(Lang::Zh), r.render(Lang::En));
            }
        }
    }

    #[test]
    fn remove_clears_lock() {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path();
        let state =
            create_new_in(home, InstallState::new_marking("v", InstallSource::Github)).unwrap();
        remove_in(home, &state).unwrap();
        assert!(load_in(home).is_none());
        // 幂等：不存在再删不报错
        remove_in(home, &state).unwrap();
    }
}
