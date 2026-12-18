//! 看门狗（G2）核心原语：看护者记录与选举、实例心跳（进程探活与身份等平台原语在 crate::process）。
//!
//! 架构（见 .agents/plan/watchdog-v1.md）：
//! - **全局单看护进程**（同二进制以内部入口 `aproxy __watchdog --home <dir>` 分离启动）看护全部实例，
//!   内存 ~2-3MB 与实例数无关；等待全部下沉内核（线程池等进程句柄 +
//!   周期扫描共享内存心跳表），自身零轮询线程。
//! - **选举规范**：排序定发起者（发现看护者缺席时，存活实例中 PID 最小者
//!   才有权 spawn）+ 原子建出看护者记录 `run/watchdog.json` 定在任者（`CREATE_NEW` 语义，
//!   并发 spawn 收敛到恰好一个在任看护者）。
//! - **在任判定**（任何进程独立判定，结果必然一致）：记录存在 && 属主进程还在 && 启动标记
//!   匹配（防 PID 复用冒名）&& 最近一次扫描新鲜（兼测假死）。
//! - 看护者结束了谁、重拉了谁、为什么，写在 `logs/watchdog.log`。
//!
//! 看护主循环入口是本模块的 [`serve`]，由 main.rs 在 `__watchdog` 入口下调用
//! （没有公开的 `aproxy watchdog` 子命令）。

use crate::process::{RecordIdentity, record_identity};
use crate::settings;
use aproxy_ipc::registry::PendingRetryRecord;
pub use aproxy_ipc::registry::{
    FRESH_FLOOR_SECS, KIND_CRASH, KIND_HANG, RECORD_SCHEMA, RESTARTS_KEPT, RestartEvent,
    WatchdogRecord, record_path_in,
};
use std::path::{Path, PathBuf};
use std::time::Duration;

// ---------------------------------------------------------------------------
// 看护者记录：看护者在任的真相源
// ---------------------------------------------------------------------------

/// 结束这份记录的属主要用的台账条目：结束进程一律走台账的「核验 pid + 启动标记之后
/// 结束」（[`aproxy_ipc::ledger::terminate`]），这里只是把记录里的身份填进它要的形状。
fn as_ledger_entry(record: &WatchdogRecord) -> aproxy_ipc::ledger::LedgerEntry {
    aproxy_ipc::ledger::LedgerEntry {
        ledger: aproxy_ipc::ledger::LEDGER_FORMAT,
        pid: record.pid,
        start: record.start.clone(),
        role: aproxy_ipc::ledger::ROLE_WATCHDOG.to_string(),
        version: record.version.clone(),
        port: None,
        label: None,
        exe: None,
        config: None,
    }
}

/// 读看护者记录的结果。
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RecordRead {
    /// 没有记录
    Absent,
    /// 读得懂
    Readable(WatchdogRecord),
    /// 文件在，却读不懂：schema 比本版本高（更新的看护者写的）、内容损坏，或正好读到另一个
    /// 进程刚建出、还没写完的文件。读不懂就不解读、也不覆盖，只按文件的修改时间判断它
    /// 新不新鲜。`age_secs` 是文件距上次修改的秒数，读不到修改时间为 None
    Unreadable { age_secs: Option<u64> },
}

/// 读看护者记录。
pub fn read_record_in(run_dir: &Path) -> RecordRead {
    let path = record_path_in(run_dir);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return RecordRead::Absent,
        Err(_) => String::new(),
    };
    match serde_json::from_str::<WatchdogRecord>(&text) {
        Ok(record) if record.schema <= RECORD_SCHEMA => RecordRead::Readable(record),
        _ => RecordRead::Unreadable {
            age_secs: std::fs::metadata(&path)
                .and_then(|meta| meta.modified())
                .ok()
                .and_then(|modified| modified.elapsed().ok())
                .map(|age| age.as_secs()),
        },
    }
}

/// 原子接管：只有成功建出新文件才返回 true——这是「并发拉起的看护者收敛到恰好一个在任」
/// 的落点（`create_new` 在两个竞争者之间至多让一个成功）。已有记录时返回 false，由调用方
/// 判断它是否还有效；无效的先删掉再来一次。删旧建新之间的竞态窗由每个步进周期的归属
/// 校验补齐（见 `WatchdogState::refresh_record`）：发现记录不是自己的就让位退出。
pub fn acquire_record_in(run_dir: &Path, record: &WatchdogRecord) -> bool {
    if crate::fsx::create_dir_all(run_dir).is_err() {
        return false;
    }
    let Ok(json) = serde_json::to_string(record) else {
        return false;
    };
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(record_path_in(run_dir))
    {
        Ok(mut f) => {
            use std::io::Write;
            f.write_all((json + "\n").as_bytes()).is_ok()
        }
        Err(_) => false,
    }
}

/// 删除看护者记录（看护者自己退出时调用）
pub fn remove_record_in(run_dir: &Path) {
    let _ = std::fs::remove_file(record_path_in(run_dir));
}

/// 有没有看护者在任：记录读得懂时，要求属主进程还在、最近一次扫描还新鲜（假死的看护者
/// 不再重写记录，进程活着也判不在任）；读不懂时按文件的修改时间判断，窗口取
/// `fallback_fresh_secs`（读者按自己的 settings 算出的三个扫描周期）与
/// [`FRESH_FLOOR_SECS`] 中较大的一个。`now_ms` 注入（测试可拨时钟）。
pub fn watchdog_in_effect_in(run_dir: &Path, fallback_fresh_secs: u64, now_ms: u64) -> bool {
    match read_record_in(run_dir) {
        RecordRead::Absent => false,
        RecordRead::Readable(record) => record.is_fresh(now_ms) && record.owner_alive(),
        RecordRead::Unreadable { age_secs } => {
            age_secs.is_some_and(|age| age <= fallback_fresh_secs.max(FRESH_FLOOR_SECS))
        }
    }
}

/// 按台账结束本 home 里别的看护者，返回结束了几个。`older_than` 给了版本时只结束版本比它
/// 低的，None 时全部结束。阻塞调用（每个进程最多等 5 秒）。
///
/// 找看护者靠台账（role 为 watchdog）而不是看护者记录：记录的格式会随版本变，台账的格式
/// 是永久兼容契约，任何版本的看护者都在那里登记过；结束进程也走台账的「核验 pid + 启动
/// 标记之后结束」，与进程叫什么无关。被结束的看护者来不及收拾的东西替它收掉：它的台账
/// 条目，以及属主已不在且无待重试实例的看护者记录。
pub fn terminate_watchdogs_in(home: &Path, older_than: Option<&semver::Version>) -> usize {
    use aproxy_ipc::ledger;
    let me = std::process::id();
    let mut terminated = 0;
    for found in ledger::read_all_in(home) {
        let entry = &found.entry;
        if entry.role != ledger::ROLE_WATCHDOG || entry.pid == me {
            continue;
        }
        // 版本解析不了的不算「更旧」：宁可留着一个说不清版本的看护者，不可误伤
        if let Some(ours) = older_than
            && !semver::Version::parse(&entry.version).is_ok_and(|theirs| &theirs < ours)
        {
            continue;
        }
        match ledger::terminate(entry, Duration::from_secs(5)) {
            ledger::Termination::Terminated => {
                ledger::remove_if_unchanged(&found);
                tracing::info!(pid = entry.pid, version = %entry.version, "Watchdog terminated");
                terminated += 1;
            }
            ledger::Termination::AlreadyGone => {}
            ledger::Termination::NotOwned(owner) => {
                tracing::warn!(pid = entry.pid, owner = %owner, "Watchdog belongs to another user; left it running");
            }
            ledger::Termination::Failed(why) => {
                tracing::warn!(pid = entry.pid, error = %why, "Could not terminate watchdog");
            }
        }
    }
    let run_dir = home.join("run");
    if terminated > 0
        && let RecordRead::Readable(record) = read_record_in(&run_dir)
        && !record.owner_alive()
        && record.pending_retries.is_empty()
    {
        remove_record_in(&run_dir);
    }
    terminated
}

/// 实例启动时（创建控制端点之前）退役比自己旧的看护者，补种交给实例的自检。为什么要
/// 这样：换了二进制之后旧看护者可能还在任，它会继续看护新实例——用旧的或已被替换的
/// 二进制重拉崩溃实例（Linux 上 current_exe 指向 `(deleted)`，重拉必然失败），处理死亡
/// 事件时还会删掉新实例的控制 socket。「新版本胜出」：同版本或更新的看护者不动，混版本的
/// home 不会来回拉锯。返回是否退役了至少一个。
pub async fn retire_older_watchdogs_in(home: &Path) -> bool {
    let Ok(ours) = semver::Version::parse(env!("CARGO_PKG_VERSION")) else {
        return false;
    };
    let home = home.to_path_buf();
    tokio::task::spawn_blocking(move || terminate_watchdogs_in(&home, Some(&ours)))
        .await
        .is_ok_and(|terminated| terminated > 0)
}

/// 向 `<home>/logs/watchdog.log` 追加一行（带 unix 时间戳前缀，格式同 startup.log）。
/// 看护者是脱离终端的后台进程，它结束了谁、重拉了谁、为什么，只有写在这里用户才看得到。
/// 固定名的日志，内容用英文。文件达到 `rotate_bytes` 时先清空再写（0 = 不限）。
pub fn append_watchdog_log(home: &Path, rotate_bytes: u64, line: &str) {
    let dir = home.join("logs");
    let _ = crate::fsx::create_dir_all(&dir);
    let path = dir.join("watchdog.log");
    let oversized =
        rotate_bytes > 0 && std::fs::metadata(&path).is_ok_and(|meta| meta.len() >= rotate_bytes);
    let mut options = std::fs::OpenOptions::new();
    options.create(true);
    if oversized {
        options.write(true).truncate(true);
    } else {
        options.append(true);
    }
    if let Ok(mut f) = options.open(path) {
        use std::io::Write;
        let _ = writeln!(f, "[unix+{}s] {line}", now_secs());
    }
}

/// 收养/回归时的注册表记录核验：「该 pid 当前就是写下这条记录的守护」。
/// 启动标记比对即身份证明，**不要求实例应答**——挂死实例恰恰最需要被收养
/// （随后由健康扫描判挂死处决重拉）。通过返回记录里的启动标记（作为
/// Watched.start，后续处决关卡与句柄补挂的比对基准），不通过返回 None。
fn confirm_registered_instance(info: &crate::daemon::InstanceRecord) -> Option<String> {
    match record_identity(info.pid, &info.start) {
        RecordIdentity::Alive => Some(info.start.clone()),
        RecordIdentity::Reused | RecordIdentity::Gone => None,
    }
}

// ---------------------------------------------------------------------------
// 看护者拉起：排序定发起者
// ---------------------------------------------------------------------------

/// 选举：本进程是否有权发起 spawn 看护者。
/// 规范：枚举 run/ 注册表得存活实例集合，本进程 PID 是集合最小者
/// 才有权（N 个守护同时发现缺席时收敛到 1 个发起者）。无存活实例
/// （或本进程不在注册表）时视为有权——孤守护（注册表丢失）也要能自保，
/// `aproxy start` 的 CLI 父进程也据此总能在实例就绪后立即补上看护者。
pub fn this_process_may_spawn_watchdog_in(run_dir: &Path) -> bool {
    may_spawn_watchdog(
        std::process::id(),
        &crate::daemon::registry_instances_in(run_dir),
        |info| record_identity(info.pid, &info.start),
    )
}

/// 选举的纯判定核（身份核验注入，单测可构造任意进程状态）。
///
/// 存活集合只收 `Alive`（pid + 登记创建时间核验通过）。不用 IPC ping 判
/// 存活：挂死实例不应答，却仍是需要看护的在世实例。两个误判方向代价不对称：
/// - 把死记录/复用 pid 误算「活」：若它的 pid 更小，所有人都让位给一个不
///   存在的发起者，看护者永远没人拉起——不可接受；
/// - 把活实例漏算：可能多个守护同时自认最小而并发 spawn，看护者记录的原子接管
///   保证最终只有一个在任，代价只是几个短命进程。
///
/// 所以 Reused/Gone 一律不计入，宁可多发起、不可无人发起。
///
/// 本进程不在在世集合里（`aproxy start` 的 CLI 父进程；注册表丢失的孤守护）
/// 视为有权：排序只用来收敛「多个在册守护的周期自检同时发现缺席」，CLI 的
/// pid 与守护 pid 之间的大小毫无意义——若按它让位，start 时有更早启动的
/// 实例就拉不起看护者，只能干等守护最长 5 分钟一次的自检。多发起的代价由
/// 看护者记录的原子接管兜住。
fn may_spawn_watchdog(
    my_pid: u32,
    records: &[crate::daemon::InstanceRecord],
    identity: impl Fn(&crate::daemon::InstanceRecord) -> RecordIdentity,
) -> bool {
    let alive: Vec<u32> = records
        .iter()
        .filter(|info| identity(info) == RecordIdentity::Alive)
        .map(|info| info.pid)
        .collect();
    if !alive.contains(&my_pid) {
        return true;
    }
    alive.iter().all(|&pid| my_pid <= pid)
}

/// 用 `exe` 拉起 `home` 的看护者，返回它的 pid。命令行只有 `__watchdog --home <dir>`：
/// 看护者要的一切都从 home 里读（settings.json、期望状态记录），启动者的参数与它无关，
/// 其中的密钥更不该出现在一个常驻进程的命令行上。工作目录固定为 home。
/// Unix 启动者在 Tokio 运行时中等待子进程退出，以免常驻实例留下僵尸。
pub fn spawn_watchdog(exe: &Path, home: &Path) -> std::io::Result<u32> {
    let args = [
        "__watchdog".to_string(),
        "--home".to_string(),
        home.display().to_string(),
    ];
    let env = [("APROXY_HOME".to_string(), Some(home.display().to_string()))];
    let launch = crate::daemon::Launch {
        env: &env,
        cwd: Some(home),
    };
    #[cfg(windows)]
    {
        crate::daemon::spawn_detached_with(exe, &args, &launch)
    }
    #[cfg(unix)]
    {
        let mut child =
            tokio::process::Command::from(crate::daemon::detached_command(exe, &args, &launch))
                .spawn()?;
        let pid = child.id().expect("刚拉起、尚未收割的子进程有 pid");
        // 拉起者走自己的启动路径，不等看护者结束；运行时退出也不会杀掉分离的子进程。
        tokio::spawn(async move {
            let _ = child.wait().await;
        });
        Ok(pid)
    }
}

/// 看护者的心跳续写间隔（读取 settings，可注入覆盖供测试）。
pub fn heartbeat_period(settings: &settings::Settings) -> Duration {
    Duration::from_secs(settings.watchdog_heartbeat_secs.max(1))
}

/// 心跳新鲜阈值：3×周期（连续 3 个周期没续写 = 假死/死亡）。
pub fn heartbeat_fresh_secs(settings: &settings::Settings) -> u64 {
    settings.watchdog_heartbeat_secs.max(1) * 3
}

// ---------------------------------------------------------------------------
// 看护者主循环状态：全部步进函数可测（serve() 只是 tick 循环壳）
// ---------------------------------------------------------------------------

/// 看护者配置（测试注入友好——settings 只在 CLI 层读取一次转成本结构）
#[derive(Debug, Clone)]
pub struct WatchdogConfig {
    /// aProxy 主目录（读安装宣告用；测试注入 tempdir，绝不触碰真实 home）
    pub home: PathBuf,
    /// 实例注册表/run 目录（测试注入 tempdir，绝不触碰真实 run/）
    pub run_dir: PathBuf,
    /// 心跳扫描周期（秒）：每此间隔执行一次 adopt/health/看护者记录重写
    pub scan_secs: u64,
    /// 挂死容忍周期数：连续 N 轮心跳过期 + ping 失败才判挂死
    pub stale_after_cycles: u64,
    /// 同一实例连续重拉失败上限（crashloop 防护）
    pub max_restarts: u32,
    /// 全部实例清零后的闲置自灭等待（秒）；0 = 永不自灭
    pub idle_exit_secs: u64,
    /// 每个步进周期重读的 settings.json。Some 时：开关（`watchdog.enabled`）被关掉，看护者
    /// 就退出；`max_restarts` 与 `idle_exit_secs` 跟着文件变。文件无效时沿用上一次读到的
    /// 有效值（见 [`settings::load_from`]）。None = 不重读（测试注入的配置）
    pub settings_path: Option<PathBuf>,
}

/// 连续重拉失败达到 `max_restarts` 之后的重试间隔（秒）。不放弃：期望状态记录还在，
/// 就说明用户仍然要这个实例在运行；让它失败的原因（配置文件所在的网络盘没挂上、端口被
/// 别的程序暂时占着）多半会自己消失。
pub const SLOW_RETRY_SECS: u64 = 300;

/// 重拉出来的实例要存活这么久（秒），之前的连续失败才一笔勾销。起得来、几秒后又崩的
/// 实例不算恢复：不这样的话它每次都被立即重拉，退避永远不生效。
pub const HEALTHY_AFTER_SECS: u64 = 60;

impl WatchdogConfig {
    /// 从 settings 组装（生产路径）。
    /// `APROXY_WATCHDOG_SCAN_SECS` 可覆盖扫描周期——集成测试以秒级周期驱动
    /// 真实看护进程；也可作为高级用户临时调频入口（正式调优走 settings）。
    pub fn from_settings() -> Self {
        let s = settings::load();
        let scan_secs = std::env::var("APROXY_WATCHDOG_SCAN_SECS")
            .ok()
            .and_then(|v| v.parse::<u64>().ok())
            .filter(|v| *v > 0)
            .unwrap_or_else(|| s.watchdog_heartbeat_secs.max(1));
        Self {
            home: aproxy_ipc::home::home(),
            run_dir: crate::daemon::run_dir(),
            scan_secs,
            stale_after_cycles: s.watchdog_stale_after_cycles.max(1),
            max_restarts: s.watchdog_max_restarts,
            idle_exit_secs: s.watchdog_idle_exit_secs,
            settings_path: Some(settings::settings_path()),
        }
    }
}

/// 被看护实例的跟踪状态
struct Watched {
    port: String,
    pid: u32,
    /// 进程句柄（SYNCHRONIZE|TERMINATE）：挂死杀进程与死亡等待都用它——
    /// 句柄绑定原进程对象，PID 复用不影响其语义。unix 无句柄对象恒为 0
    /// （死亡检测退化为轮询，未实测分支）。0 = 暂无句柄（open 失败，
    /// adopt_scan 会补挂），绝不能复用已 close 的旧值——close 后的句柄号
    /// 可能被内核分配给无关对象，复用即误杀。
    handle: isize,
    /// 这个实例若在存活满 [`HEALTHY_AFTER_SECS`] 之前死亡，按已经连续失败这么多次处理
    /// （决定退避多久）。收养来的实例为 0；看护者重拉出来的，是重拉之前的失败次数加一
    consecutive_failures: u32,
    /// 纳入看护的时刻：判断它活了多久
    since: std::time::Instant,
    /// 收养/重拉收编时的启动标记：处决关卡与句柄补挂据此确认
    /// 「pid 仍是当初收编的那个进程」（pid 复用后必然不符）。空串 = 收编时
    /// 已算不出（进程刚死），此后任何核验都不会通过——宁可不杀不挂。
    start: String,
}

/// 保留最初的死亡证据；退避后不能用一次拉起失败的结果冒充原实例的退出码。
#[derive(Debug, Clone, Copy)]
enum DeathCause {
    Exited(Option<u32>),
    Hung,
}

impl DeathCause {
    fn kind(self) -> &'static str {
        match self {
            Self::Exited(_) => KIND_CRASH,
            Self::Hung => KIND_HANG,
        }
    }

    fn launch(self) -> crate::spec::Launch {
        let note = match self {
            Self::Exited(Some(code)) => format!("previous process exited with code {code}"),
            Self::Exited(None) => "previous process exited".into(),
            Self::Hung => "previous process stopped responding".into(),
        };
        let mut launch = crate::spec::Launch::new("watchdog");
        launch.note = Some(note);
        launch
    }
}

/// 待重试的崩溃实例（重拉失败后的退避队列条目）。
/// 实例从 watched 摘除后进队列——失败期间不存在可等待的进程句柄，
/// 死亡事件不会再来，「下轮重试」只能由时间驱动。
#[derive(Debug)]
struct PendingRetry {
    port: String,
    /// 这个实例当初为什么没了（[`KIND_CRASH`] 或 [`KIND_HANG`]），记进重拉记录
    cause: DeathCause,
    /// 连续重拉失败次数（crashloop 计数挂在队列条目上，跨收养周期累计）
    failures: u32,
    /// 下次重试时刻（退避序列 1s→2s→4s…封顶 300s）
    next_retry: std::time::Instant,
}

/// 一个步进周期之后，看护者是否继续。
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Tick {
    /// 继续看护
    Continue,
    /// 本看护者到此为止：主循环返回，由调用方结束进程
    Retire,
}

/// 一个步进周期的完整看护状态
pub struct WatchdogState {
    pub cfg: WatchdogConfig,
    /// 被收养的实例（端口 → 状态）
    watched: Vec<Watched>,
    /// 重拉失败的退避队列：实例崩溃 → 立即重拉失败 → 摘除进队列，到期由
    /// tick 重试。等待发生在 tick 之间（主循环按 next_pending_deadline 竞速
    /// 提前唤醒），绝不阻塞 tick 本身——否则一次 300s 的退避 sleep 就能让
    /// 看护者记录停止更新超过 90s 新鲜窗口，现任被「假死夺权」误杀（M2 实审）。
    pending: Vec<PendingRetry>,
    /// 死亡事件接收端（等待任务 → 主循环）
    deaths: tokio::sync::mpsc::UnboundedReceiver<(String, u32)>,
    #[allow(dead_code)] // 发送端由等待任务持有（字段仅生命周期管理需要）
    death_tx: tokio::sync::mpsc::UnboundedSender<(String, u32)>,
    /// 全部实例清零的起始时刻（None = 非空）；闲置自灭计时
    empty_since: Option<std::time::Instant>,
    /// 「旧日志的清理因读不懂的记录而暂停」已经告过警：每个周期都会遇到同一批记录，
    /// 只在进入这个状态时说一次
    gc_pause_reported: bool,
    /// 本看护者的记录：每个步进周期带着新的 `last_scan_at`、重拉历史与退避队列整份写回
    record: WatchdogRecord,
    /// 因挂死被本看护者结束、死亡事件还没到的实例端口：死亡事件到来时据此把起因记成挂死
    hung_ports: Vec<String>,
    /// watchdog.log 的大小上限（字节，0 = 不限），跟着 settings 的 `logs.rotate_mb`
    log_rotate_bytes: u64,
}

impl WatchdogState {
    pub fn new(cfg: WatchdogConfig) -> Self {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        Self {
            record: WatchdogRecord::for_current_process(cfg.scan_secs),
            hung_ports: Vec::new(),
            log_rotate_bytes: 0,
            cfg,
            watched: Vec::new(),
            pending: Vec::new(),
            deaths: rx,
            death_tx: tx,
            empty_since: None,
            gc_pause_reported: false,
        }
    }

    /// 把一次处置写进 watchdog.log（见 [`append_watchdog_log`]）
    fn log(&self, line: &str) {
        append_watchdog_log(&self.cfg.home, self.log_rotate_bytes, line);
    }

    /// 记下一次重拉的结果：写进 watchdog.log，并追加到记录的 `restarts`（只留最近
    /// [`RESTARTS_KEPT`] 次，下一次重写记录时落盘）。
    fn note_restart(&mut self, port: &str, kind: &'static str, outcome: Result<u32, &str>) {
        match outcome {
            Ok(pid) => self.log(&format!(
                "respawned the instance on port {port} after a {kind} (new pid {pid})"
            )),
            Err(why) => self.log(&format!(
                "respawning the instance on port {port} after a {kind} failed: {why}"
            )),
        }
        let Ok(port) = port.parse::<u16>() else {
            return;
        };
        self.record.restarts.push(RestartEvent {
            port,
            at: now_millis(),
            kind: kind.to_string(),
            ok: outcome.is_ok(),
        });
        let extra = self.record.restarts.len().saturating_sub(RESTARTS_KEPT);
        self.record.restarts.drain(..extra);
    }

    /// 当前在册（收养中）实例端口
    pub fn watched_ports(&self) -> Vec<String> {
        self.watched.iter().map(|w| w.port.clone()).collect()
    }

    /// 收养扫描：注册表 diff——新出现的 aProxy 实例开句柄纳入看护；
    /// 死亡事件里已摘除的不在此重复纳入（除非注册表又有它的记录 = 手工重启）。
    /// 返回本次新收养的端口（日志/测试断言用）。
    pub async fn adopt_scan(&mut self) -> Vec<String> {
        let mut adopted = Vec::new();
        for entry in crate::spec::list_restore_in(&self.cfg.run_dir).entries {
            // 已在看护的端口：只处理句柄缺失的条目（respawn 成功但 open 句柄
            // 失败的兜底——原注释「下轮补挂」曾因端口去重永远走不到，H1）。
            // 句柄有效则跳过（死亡 watcher 已挂，重复挂会双发死亡事件）。
            if let Some(idx) = self.watched.iter().position(|w| w.port == entry.port) {
                let (port, pid, handle, start) = {
                    let w = &self.watched[idx];
                    (w.port.clone(), w.pid, w.handle, w.start.clone())
                };
                if handle == 0 {
                    // 补挂前先核验身份：句柄缺失期间进程可能已死、pid 被复用，
                    // 对复用后的 pid 开句柄等于把无关进程纳入看护（之后还可能
                    // 被当挂死处决）。核验不过 = 收编的那个进程已不在：没有句柄
                    // 就永远等不到它的死亡事件，在这里补发一个，让它走常规死亡
                    // 处置（期望状态记录在则重拉）而不是悬空占位。
                    if record_identity(pid, &start) == RecordIdentity::Alive {
                        if let Some(h) = crate::process::open_sync_handle(pid) {
                            self.watched[idx].handle = h;
                            self.spawn_death_watcher(port, pid, h);
                        }
                    } else {
                        let _ = self.death_tx.send((port, pid));
                    }
                }
                continue;
            }
            // 实例身份建立（与二进制名称无关）：注册表记录按「pid + 登记的启动
            // 标记」核验为「仍是写下它的那个守护」才收养（见
            // confirm_registered_instance）。不通过（刚死/pid 被复用）→ 跳过，
            // 下轮再看（期望状态记录仍在，等 respawn 路径或真实实例出现）
            let Some(info) = read_registry_info(&self.cfg.run_dir, &entry.port) else {
                continue;
            };
            let Some(start) = confirm_registered_instance(&info) else {
                continue;
            };
            let Some(handle) = crate::process::open_sync_handle(info.pid) else {
                continue;
            };
            // 开句柄后复核：核验与开句柄之间进程若恰好退出、pid 被复用，句柄
            // 指向的就是无关进程。Windows 句柄此刻已钉住进程对象，复核通过
            // 即此后再无复用可能；unix 句柄即 pid，复核把窗口收窄到微秒级
            if aproxy_ipc::ledger::start_marker(info.pid).as_deref() != Some(start.as_str()) {
                crate::process::close_handle(handle);
                continue;
            }
            tracing::info!(port = %entry.port, pid = info.pid, "Watchdog adopted instance");
            self.watched.push(Watched {
                port: entry.port.clone(),
                pid: info.pid,
                handle,
                consecutive_failures: 0,
                since: std::time::Instant::now(),
                start,
            });
            self.spawn_death_watcher(entry.port.clone(), info.pid, handle);
            self.pending.retain(|p| p.port != entry.port);
            adopted.push(entry.port);
        }
        adopted
    }

    /// 为实例挂等待任务：进程死亡（句柄 signaled）即发死亡事件。
    /// 阻塞在内核 WaitForSingleObject——无轮询，无 CPU 占用。
    fn spawn_death_watcher(&self, port: String, pid: u32, handle: isize) {
        let tx = self.death_tx.clone();
        tokio::task::spawn_blocking(move || {
            crate::process::wait_blocking(handle);
            let _ = tx.send((port, pid));
        });
    }

    /// 健康扫描：心跳过期者走 IPC ping 二意见，都失败判挂死 → 杀 → 死亡事件
    /// 走统一 respawn 路径。杀的边界按平台：Windows 句柄绑定原进程，无 PID
    /// 复用风险；unix 是裸 SIGKILL(pid)，处决前以「pid + 收编时实测的创建
    /// 时间」做防误杀关卡（见下）——句柄语义差异由该关卡收敛到等效安全性。
    /// 返回被判挂死的端口（测试断言用）。
    pub async fn health_scan(&mut self) -> Vec<String> {
        let stale_ms = self.cfg.scan_secs * 1000 * (self.cfg.stale_after_cycles.max(1) + 1);
        let now_ms = now_millis();
        let mut hung = Vec::new();
        for w in &self.watched {
            match read_heartbeat(&self.cfg.run_dir, &w.port) {
                // 无心跳数据（心跳节创建失败）：退化为纯死亡检测
                None => continue,
                Some(ts) if now_ms.saturating_sub(ts) <= stale_ms => continue,
                Some(_) => {}
            }
            // 心跳过期：IPC ping 二意见（3s 超时 ×1——已在 3× 周期容忍之后，
            // ping 内部还有 3 次重试判死语义）
            if crate::daemon::ipc_ping_in(&self.cfg.run_dir, &w.port)
                .await
                .is_ok()
            {
                continue; // runtime 活着（可能调度延迟），下轮再看
            }
            // 防误杀关卡：「主动杀」前的既定验证。pid 若被复用给无关进程，
            // 心跳/IPC 失效的表现与「实例挂死」不可区分，但那个进程是无辜的。
            // 判据是收编时的启动标记（与二进制名无关：改名部署的守护
            // 时间戳不变照常处决，复用 pid 的进程时间戳必然不同）。unix 的
            // 裸 SIGKILL 尤其依赖此关（Windows 侧为冗余的第二道验证）。
            // 候选已死（zombie/reaped）时判 Gone → 跳过处决，死亡事件由
            // watcher 兜底
            if record_identity(w.pid, &w.start) != RecordIdentity::Alive {
                tracing::warn!(port = %w.port, pid = w.pid, "Hang candidate is no longer the adopted process (exited or pid reused); skipping termination");
                continue;
            }
            tracing::error!(port = %w.port, pid = w.pid, "Instance heartbeat expired and IPC did not respond; terminating hung process");
            self.log(&format!(
                "the instance on port {} (pid {}) is hung: its heartbeat is stale and its control endpoint does not answer; terminating it",
                w.port, w.pid
            ));
            hung.push(w.port.clone());
            crate::process::terminate_handle(w.handle);
        }
        self.hung_ports.extend(hung.iter().cloned());
        hung
    }

    /// 处理死亡事件：期望状态记录不在 = 用户 stop 了它 → 摘除看护；记录在 = 它应当在
    /// 运行（崩溃、被信号结束、restart 途中）→ 立即重拉（注册表 .pid 是否在不是判据——
    /// 其他实例 respawn 的验活清理会顺带删掉本实例的死注册记录，混合态若据此判「已停止」
    /// 会让崩溃实例静默失去自动恢复，P6 死亡风暴实测）。stop 在实例退出之前就删掉记录
    /// （shutdown 的应答发出之前、强制终止之前），所以死亡事件到来时判据已经就位。
    /// 重拉失败进退避队列（不 sleep——阻塞主循环会让看护者记录停止更新、被竞争者
    /// 按「假死」夺权，M2），由 tick 的时间驱动重试。
    /// 返回处置结果（测试断言用）。
    pub async fn handle_death(&mut self, port: &str) -> DeathOutcome {
        let Some(idx) = self.watched.iter().position(|w| w.port == port) else {
            return DeathOutcome::Unknown;
        };
        let w = self.watched.swap_remove(idx);
        // 起因：被本看护者按挂死结束的，死亡事件到这里才来；其余都算崩溃
        let cause = match self.hung_ports.iter().position(|p| p == port) {
            Some(i) => {
                self.hung_ports.swap_remove(i);
                DeathCause::Hung
            }
            None => DeathCause::Exited(crate::process::handle_exit_code(w.handle)),
        };
        crate::process::close_handle(w.handle);
        let kind = cause.kind();
        // 看护关系终止即清理心跳残留：优雅退出路径守护会自清，崩溃/强杀路径
        // 靠这里兜底（Windows 节对象由内核回收，这里是 no-op；unix 上是 run 目录里
        // 的心跳文件）。删到同端口刚起来的新实例也只丢一拍，它的
        // 下一拍会重建文件。控制 socket 不在这里删：此刻端口上可能已有新实例，
        // 删掉就是抢走它的控制通道；残留 socket 由下一个实例 bind 前探测清理
        remove_heartbeat_file(&self.cfg.run_dir, port);

        // 安装态差异化（宣告有效时）：死亡事件可能是 install 滚动重启的
        // 预期内 stop（stop→新 exe spawn→IPC 就绪通常 2-3s、上限 10s）——
        // 复查 5×3s 等实例以新 pid 回归，回归即重新收养（新 pid 挂死亡
        // watcher，不动作）；复查耗尽仍死 → 落回常规路径照常重拉（短窗口
        // 不拖长——真崩溃不悬置）。与 install 的竞争收敛：看护者重拉成功
        // = install 的就绪判定（IPC ping）直接通过，两者收敛到同一目标态
        // （新版本实例就绪），worst case 双 spawn 端口冲突后者退出，无死锁。
        if self.install_announcement_active()
            && let Some(new_pid) = self.wait_for_install_restart(port, w.pid).await
        {
            self.admit_respawned(port, new_pid, 0);
            return DeathOutcome::Reclaimed(new_pid);
        }

        let restore_path = crate::spec::restore_path_in(&self.cfg.run_dir, port);
        if !restore_path.is_file() {
            tracing::info!(port = %port, "Instance stopped and has no desired-state record; removing it from supervision");
            self.log(&format!(
                "the instance on port {port} was stopped; no longer watching it"
            ));
            self.after_watch_removal();
            return DeathOutcome::GracefulExit;
        }

        // 活够了时间的实例，之前的失败一笔勾销；没活够的，这次死亡接着之前的失败往下数。
        // 首次崩溃（failures=0）退避为 0 → 立即重拉；失败后进队列按指数退避
        let failures = if w.since.elapsed().as_secs() >= HEALTHY_AFTER_SECS {
            0
        } else {
            w.consecutive_failures
        };
        if failures >= self.cfg.max_restarts {
            return self.slow_retry(port, failures, cause);
        }
        let delay = backoff_delay_secs(failures);
        if delay > 0 {
            tracing::warn!(port = %port, delay_secs = delay, "Instance crashed; queued for backoff");
            self.log(&format!(
                "the instance on port {port} went down again ({kind}) soon after a respawn; next attempt in {delay} s"
            ));
            self.enqueue_retry(port, failures, cause, delay);
            return DeathOutcome::RespawnFailed;
        }

        tracing::warn!(port = %port, "Instance crashed; respawning immediately");
        match respawn_instance(&self.cfg.home, &self.cfg.run_dir, port, cause).await {
            Ok((pid, actual_port)) => {
                self.note_restart(port, kind, Ok(pid));
                self.admit_respawned_at(port, &actual_port, pid, failures);
                DeathOutcome::Respawned(pid)
            }
            Err(e) => {
                let why = e.to_string();
                self.note_restart(port, kind, Err(&why));
                self.queue_retry(port, failures, cause, why)
            }
        }
    }

    fn enqueue_retry(&mut self, port: &str, failures: u32, cause: DeathCause, delay: u64) {
        self.pending.push(PendingRetry {
            port: port.to_owned(),
            cause,
            failures,
            next_retry: std::time::Instant::now() + Duration::from_secs(delay),
        });
        // 入队就写，不等下一次扫描：本进程可能在下一次扫描前退出或被替换。
        self.refresh_record();
        self.after_watch_removal();
    }

    /// 处理退避队列：到期的条目逐个重拉。成功 → 重新收养；失败 → 计数+1
    /// 重新排期，达上限放弃。
    pub async fn process_pending_retries(&mut self) {
        // 收集到期条目后逐个处理（处理中可能再 push，用索引推进避免乱序）
        let now = std::time::Instant::now();
        let due: Vec<usize> = self
            .pending
            .iter()
            .enumerate()
            .filter(|(_, p)| p.next_retry <= now)
            .map(|(i, _)| i)
            .collect();
        // 从大到小摘除，保证索引在多次 remove 中保持有效
        for i in due.into_iter().rev() {
            let p = self.pending.remove(i);
            tracing::info!(port = %p.port, attempt = p.failures.saturating_add(1), "Backoff elapsed; retrying respawn");
            match respawn_instance(&self.cfg.home, &self.cfg.run_dir, &p.port, p.cause).await {
                Ok((pid, actual_port)) => {
                    self.note_restart(&p.port, p.cause.kind(), Ok(pid));
                    self.admit_respawned_at(&p.port, &actual_port, pid, p.failures)
                }
                // 记录没了 = 用户在退避期间 stop 了它：不再是要恢复的实例，出队
                Err(RespawnError::NoRecord) => {
                    tracing::info!(port = %p.port, "Desired-state record was removed; stopped instance will not be respawned");
                    self.log(&format!(
                        "the instance on port {} was stopped while waiting for a retry; no longer watching it",
                        p.port
                    ));
                    self.after_watch_removal();
                }
                Err(e) => {
                    let why = e.to_string();
                    self.note_restart(&p.port, p.cause.kind(), Err(&why));
                    self.queue_retry(&p.port, p.failures, p.cause, why);
                }
            }
        }
    }

    /// 退避队列中最早的重试时刻（None = 队列空）。主循环据此提前唤醒 tick，
    /// 让重试时刻精确到秒而非受扫描周期（默认 30s）拖累。
    pub fn next_pending_deadline(&self) -> Option<std::time::Instant> {
        self.pending.iter().map(|p| p.next_retry).min()
    }

    /// 重拉成功后按**实际端口**收编（watchdog-01）：重拉用的是期望状态记录里
    /// 的拉起规格，但新实例监听哪个端口由它此刻读到的配置决定——用户改了
    /// config.toml 端口却没 restart、或 listen 端口为 0，新实例都会落在别的
    /// 端口。看护键必须是实际端口：若沿用死亡端口，同一 pid 会被死亡端口
    /// 与（下轮 adopt_scan 收养的）实际端口双重看护；旧端口的期望状态记录也残留，
    /// 用户 stop 新端口后看护者凭它把实例无限复活。实际端口与死亡端口不同
    /// 时，退役死亡端口的记录（旧进程已确认死亡，记录已被新实例取代）。
    fn admit_respawned_at(
        &mut self,
        dead_port: &str,
        actual_port: &str,
        pid: u32,
        prior_failures: u32,
    ) {
        if crate::daemon::retire_moved_port_records_in(&self.cfg.run_dir, dead_port, actual_port) {
            tracing::warn!(
                old_port = %dead_port,
                new_port = %actual_port,
                pid,
                "Instance respawned on a different port; removed the old port's restore record"
            );
        }
        self.admit_respawned(actual_port, pid, prior_failures);
    }

    /// 重拉/回归成功后的重新收养：开句柄挂死亡 watcher；开不出则 handle=0
    /// 留给 adopt_scan 补挂（见 adopt_scan 开头分支）。pid 来自 spawn 链（看护
    /// 者亲手拉起并等到就绪）或已核验的回归记录，直接可信——此刻实测的创建
    /// 时间作为它后续处决/补挂的身份基准。
    ///
    /// `prior_failures` 是这次重拉之前已经连续失败的次数：实例若没活够
    /// [`HEALTHY_AFTER_SECS`] 就又死了，这次重拉也算失败，从 `prior_failures + 1` 接着数。
    fn admit_respawned(&mut self, port: &str, pid: u32, prior_failures: u32) {
        tracing::info!(port = %port, new_pid = pid, "Respawned instance is ready");
        // 先开句柄再算启动标记：Windows 句柄一旦打开就钉住进程对象，随后按
        // pid 算得的必是同一对象的标记（反序则两次调用之间进程若恰好退出、
        // pid 被复用，基准与句柄会分属两个进程）
        let handle = crate::process::open_sync_handle(pid).unwrap_or(0);
        let start = aproxy_ipc::ledger::start_marker(pid).unwrap_or_default();
        self.watched.push(Watched {
            port: port.to_string(),
            pid,
            handle,
            consecutive_failures: prior_failures.saturating_add(1),
            since: std::time::Instant::now(),
            start,
        });
        if handle != 0 {
            self.spawn_death_watcher(port.to_string(), pid, handle);
        }
        self.empty_since = None;
    }

    /// 重拉失败：计数+1，达上限转入慢速重试，否则入队按指数退避。
    /// 崩溃实例从 watched 消失（死亡 watcher 已消费，句柄已关——留着的都是
    /// 悬空条目，曾导致一次失败后永久失去看护，H1）。
    fn queue_retry(
        &mut self,
        port: &str,
        failures: u32,
        cause: DeathCause,
        err: String,
    ) -> DeathOutcome {
        let failures = failures.saturating_add(1);
        tracing::error!(port = %port, error = %err, attempt = failures, "Respawn failed");
        if failures >= self.cfg.max_restarts {
            return self.slow_retry(port, failures, cause);
        }
        let delay = backoff_delay_secs(failures);
        self.enqueue_retry(port, failures, cause, delay);
        DeathOutcome::RespawnFailed
    }

    /// 连续失败达到上限：不再按指数退避紧追，改为每 [`SLOW_RETRY_SECS`] 试一次，直到
    /// 拉起来、或它的期望状态记录被 stop 删掉。刚越过上限的那一次在 startup.log 里大声
    /// 说一遍（用户排查「实例为什么没回来」的第一个入口），之后的重试只进日志。
    ///
    /// `max_restarts = 0` 的含义是「只看不拉」：一次都不重拉，记录留着等人工 restore。
    fn slow_retry(&mut self, port: &str, failures: u32, cause: DeathCause) -> DeathOutcome {
        let kind = cause.kind();
        if self.cfg.max_restarts == 0 {
            self.log(&format!(
                "the instance on port {port} is down ({kind}); watchdog.max_restarts is 0, so it is not respawned (run `aproxy restore` to bring it back)"
            ));
            tracing::warn!(
                port = %port,
                "Instance is not running and watchdog.max_restarts is zero; not restarting automatically. Its desired-state record remains available for aproxy restore."
            );
            self.after_watch_removal();
            return DeathOutcome::GaveUp;
        }
        if failures == self.cfg.max_restarts {
            tracing::error!(
                port = %port,
                attempts = failures,
                retry_every_secs = SLOW_RETRY_SECS,
                "Consecutive respawn failures reached the limit; switching to slow retries. The desired-state record is retained; aproxy restore can also recover the instance."
            );
            crate::daemon::append_startup_log(&format!(
                "[watchdog] the instance on port {port} failed to come back {failures} times in a row; retrying every {SLOW_RETRY_SECS} seconds until it starts or `aproxy stop {port}` is run"
            ));
            self.log(&format!(
                "the instance on port {port} failed to come back {failures} times in a row; retrying every {SLOW_RETRY_SECS} s until it starts or `aproxy stop {port}` is run"
            ));
        }
        self.enqueue_retry(port, failures, cause, SLOW_RETRY_SECS);
        DeathOutcome::SlowRetry
    }

    /// 一个完整步进周期：看护者记录重写 + 收养 + 健康 + 挂死事件处理 + 退避重试
    /// + 闲置自灭判定 + install 保活。
    ///
    /// 返回 [`Tick::Retire`] 表示本看护者到此为止（看护者记录已易主，或闲置自灭的条件满足）：
    /// 主循环随即返回，进程由二进制一侧结束。库里不调用 `process::exit`。
    pub async fn tick(&mut self) -> Tick {
        // 消化本周期内累积的死亡事件
        let mut deaths = Vec::new();
        while let Ok((port, _pid)) = self.deaths.try_recv() {
            deaths.push(port);
        }
        for port in deaths {
            self.handle_death(&port).await;
        }
        if self.reload_settings() == Tick::Retire {
            return Tick::Retire;
        }
        self.process_pending_retries().await;
        self.adopt_scan().await;
        self.health_scan().await;
        self.collect_garbage();
        if self.refresh_record() == Tick::Retire || self.maybe_idle_exit().await == Tick::Retire {
            return Tick::Retire;
        }
        self.check_install_keepalive();
        Tick::Continue
    }

    /// 重读 settings.json：开关被关掉就退出。无待重试任务时删除记录，否则留给下一个看护者；
    /// 期望状态记录不动，其余可调项跟着文件变。
    /// 扫描周期不在这里改：它决定心跳多久算新鲜，别的进程是按启动时的值判断本看护者
    /// 在不在任的。
    fn reload_settings(&mut self) -> Tick {
        let Some(path) = &self.cfg.settings_path else {
            return Tick::Continue;
        };
        let s = settings::load_from(path);
        if !s.watchdog {
            tracing::info!("watchdog.enabled was turned off in settings.json; watchdog exiting");
            self.log("watchdog.enabled was turned off in settings.json; exiting");
            if self.pending.is_empty() {
                remove_record_in(&self.cfg.run_dir);
            } else {
                self.refresh_record();
            }
            return Tick::Retire;
        }
        self.log_rotate_bytes = s.log_rotate_mb.saturating_mul(1024 * 1024);
        self.cfg.max_restarts = s.watchdog_max_restarts;
        self.cfg.idle_exit_secs = s.watchdog_idle_exit_secs;
        Tick::Continue
    }

    /// 清理死实例留下的记录、残留的交接文件与没人引用的旧日志（规则见
    /// [`crate::daemon::collect_garbage_in`]）。放在死亡处置与收养之后：崩溃实例的记录在
    /// 它被重拉、新实例覆盖之前是「写者已不在」的，但它的期望状态记录不归清理管，重拉
    /// 靠的是那一份，所以这里删掉旧的实例记录不影响恢复。
    fn collect_garbage(&mut self) {
        let logs_dir = self.cfg.home.join("logs");
        let report = crate::daemon::collect_garbage_in(&self.cfg.run_dir, &logs_dir);
        if !report.removed.is_empty() {
            tracing::info!(
                removed = report.removed.len(),
                "Cleaned up leftover runtime files and old logs"
            );
        }
        // spool 里是请求与响应的全文：实例崩溃之后即使迟迟拉不回来，也不该一直留在盘上
        let spool = crate::daemon::collect_stale_spool_in(&self.cfg.home.join("spool"));
        if !spool.is_empty() {
            tracing::info!(
                removed = spool.len(),
                "Cleaned up spool directories left by exited processes"
            );
        }
        if report.logs_paused && !self.gc_pause_reported {
            tracing::warn!(
                "The run directory contains unreadable records, possibly from a newer version; old-log cleanup is paused"
            );
        }
        self.gc_pause_reported = report.logs_paused;
    }

    /// 重写看护者记录：带上新的 `last_scan_at` 与最近的重拉（别的进程据此判断本看护者是否
    /// 在任、有没有假死）。
    ///
    /// 写之前先校验归属。记录已经是别的看护者的（被接管了），或读不懂（多半是更新版本的
    /// 看护者写的），就让位退出，记录原样留给它：还继续写的话两个看护者会同时重拉同一个
    /// 实例，记录的内容在两个 pid 之间来回翻。正常情况下接管者已经把前任结束掉，这里是
    /// 结束失败与竞态窗口的确定性收尾。记录不在了（被人删掉）就照常重写。
    fn refresh_record(&mut self) -> Tick {
        match read_record_in(&self.cfg.run_dir) {
            RecordRead::Readable(existing) if !existing.same_owner(&self.record) => {
                tracing::warn!(
                    record_pid = existing.pid,
                    "Another watchdog owns the record; this process is stepping down"
                );
                self.log(&format!(
                    "the watchdog record now belongs to pid {}; exiting",
                    existing.pid
                ));
                return Tick::Retire;
            }
            RecordRead::Unreadable { .. } => {
                tracing::warn!(
                    "Watchdog record is unreadable, possibly from a newer version; this process is stepping down"
                );
                self.log("the watchdog record is not readable by this version (a newer watchdog probably wrote it); exiting");
                return Tick::Retire;
            }
            _ => {}
        }
        let wall = now_millis();
        let now = std::time::Instant::now();
        self.record.last_scan_at = wall;
        self.record.pending_retries = self
            .pending
            .iter()
            .filter_map(|p| {
                Some(PendingRetryRecord {
                    port: p.port.parse().ok()?,
                    kind: p.cause.kind().into(),
                    exit_code: match p.cause {
                        DeathCause::Exited(code) => code,
                        DeathCause::Hung => None,
                    },
                    failures: p.failures,
                    retry_at: wall.saturating_add(
                        p.next_retry.saturating_duration_since(now).as_millis() as u64,
                    ),
                })
            })
            .collect();
        // 原子写：原地写时，并发的读者可能读到截断到一半的记录
        let Ok(json) = serde_json::to_string(&self.record) else {
            return Tick::Continue;
        };
        let path = record_path_in(&self.cfg.run_dir);
        if let Err(e) = crate::fsx::write_atomic_private(&path, (json + "\n").as_bytes()) {
            tracing::warn!(error = %e, "Could not rewrite the watchdog record");
        }
        Tick::Continue
    }

    /// 闲置自灭：全部实例清零（收养表空、退避队列空且注册表空）持续
    /// idle_exit_secs 后删除看护者记录退出，系统回到零常驻。pending 非空 = 还有
    /// 待重试的崩溃实例（期望状态记录在，期望恢复）——不算空闲，否则看护者会在
    /// 长退避中自灭、崩溃实例失去重试（历史上 respawn 失败路径曾造成此态）。
    async fn maybe_idle_exit(&mut self) -> Tick {
        if self.cfg.idle_exit_secs == 0 {
            return Tick::Continue;
        }
        let registry_empty = crate::daemon::registry_pids_in(&self.cfg.run_dir).is_empty();
        if self.watched.is_empty() && self.pending.is_empty() && registry_empty {
            let since = *self.empty_since.get_or_insert_with(std::time::Instant::now);
            if since.elapsed().as_secs() >= self.cfg.idle_exit_secs {
                tracing::info!("No instances need supervision; idle watchdog exiting");
                self.log("no instance left to watch; exiting");
                remove_record_in(&self.cfg.run_dir);
                return Tick::Retire;
            }
        } else {
            self.empty_since = None;
        }
        Tick::Continue
    }

    fn after_watch_removal(&mut self) {
        if self.watched.is_empty() {
            self.empty_since = Some(std::time::Instant::now());
        }
    }

    /// 安装态宣告是否有效（看护者只认易失介质的显式宣告，绝不解读
    /// install.state 残留——分工原则）。无效/无宣告 → false，常态零改变。
    fn install_announcement_active(&self) -> bool {
        crate::install::announce::read(&self.cfg.home, &self.cfg.run_dir)
            .is_some_and(|a| crate::install::announce::is_active(&a, now_millis()) != Some(false))
    }

    /// 安装态死亡复查：等 install 以新 exe 重新拉起实例（注册表记录重新
    /// 出现——优雅退出会删文件，回归 = 记录带着新 pid 重现）且新记录通过
    /// 身份核验（与 adopt 同关：pid + 登记创建时间；与新旧二进制叫什么、是否
    /// 刚被换掉无关）。5×3s 覆盖
    /// stop+spawn+ready 通常 2-3s、上限 10s 的窗口。
    async fn wait_for_install_restart(&self, port: &str, old_pid: u32) -> Option<u32> {
        for _ in 0..5 {
            tokio::time::sleep(Duration::from_secs(3)).await;
            if let Some(info) = read_registry_info(&self.cfg.run_dir, port)
                && info.pid != old_pid
                && confirm_registered_instance(&info).is_some()
            {
                tracing::info!(port = %port, new_pid = info.pid, "Installation recheck: instance returned with a different pid and was readopted");
                return Some(info.pid);
            }
        }
        None
    }

    /// install 保活（仅安装态）：宣告节在但心跳过期（install 挂死——
    /// Windows 节随进程死消失，此态即挂死；unix 崩溃残留文件同判定路径）
    /// → 拉起 `install --continue` 续作。常态无宣告 = 零成本跳过。重复拉起
    /// 由 --continue 的接管判定收敛（未 stale 即退出；接管后宣告刷新），
    /// 最坏情况是每周期一个短命进程直到 updated_at 过 stale 阈值。没有状态
    /// 文件可续时，续作删掉过期的宣告（unix），下一轮就不再拉起。
    fn check_install_keepalive(&self) {
        let Some(ann) = crate::install::announce::read(&self.cfg.home, &self.cfg.run_dir) else {
            return;
        };
        if crate::install::announce::is_active(&ann, now_millis()) != Some(false) {
            return;
        }
        tracing::warn!(
            installer_pid = ann.installer_pid,
            "Installation announcement heartbeat expired; starting install --continue to resume"
        );
        if let Ok(exe) = std::env::current_exe() {
            let _ = crate::daemon::spawn_detached(
                &exe,
                &["install".to_string(), "--continue".to_string()],
            );
        }
    }
}

/// 死亡事件处置结果（handle_death 返回，测试断言用）
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum DeathOutcome {
    /// 崩溃并成功重拉（携带新 PID）
    Respawned(u32),
    /// 安装态复查：实例以新 pid 回归（install 滚动重启），重新收养
    Reclaimed(u32),
    /// 重拉失败（退避计数 +1，未达上限）
    RespawnFailed,
    /// 连续失败达上限，转入慢速重试（每 [`SLOW_RETRY_SECS`] 一次）
    SlowRetry,
    /// `max_restarts` 为 0：不自动重拉
    GaveUp,
    /// 优雅退出（无 .restore），正常摘除
    GracefulExit,
    /// 端口不在看护表中（重复事件等）
    Unknown,
}

/// 重拉退避：`consecutive_failures` 为已连续失败次数。首次崩溃（0）立即重拉；
/// 失败 1 次后等 1s、2 次后 2s、3 次后 4s……封顶 300s。
pub fn backoff_delay_secs(consecutive_failures: u32) -> u64 {
    if consecutive_failures == 0 {
        return 0;
    }
    // 移位上限 30 防 u32::MAX 溢出（1<<30 已远超 300s 封顶）
    (1u64 << (consecutive_failures - 1).min(30)).min(300)
}

/// 读注册表文件获取实例信息（收养时的身份基线）
fn read_registry_info(run_dir: &Path, port: &str) -> Option<crate::daemon::InstanceRecord> {
    crate::daemon::read_instance_file_in(run_dir, port)
}

/// 当前 Unix 秒
pub fn now_secs() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

/// 重拉没有成功的原因。
#[derive(Debug)]
enum RespawnError {
    /// 这个端口没有期望状态记录：实例已被 stop
    NoRecord,
    /// 其余原因（记录读不懂、配置文件暂时不在、拉起失败或没等到就绪），文字给日志
    Other(String),
}

impl std::fmt::Display for RespawnError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::NoRecord => f.write_str("desired-state record does not exist"),
            Self::Other(reason) => f.write_str(reason),
        }
    }
}

/// 按期望状态记录重拉实例并等待就绪。成功返回 (新 PID, 新实例实际监听的端口)——后者
/// 取自新 pid 的注册表记录（实例按 bind 后的实际地址自写），可能与 `port`（死亡端口）
/// 不同，调用方据此决定看护键并退役旧端口记录（见 admit_respawned_at）。
///
/// 配置文件暂时找不到时不删记录，只报失败：网络盘挂载得晚、移动硬盘还没插上都是这种
/// 情形，调用方照常排进退避队列，文件回来之后的那次重试就能拉起来。
async fn respawn_instance(
    home: &Path,
    run_dir: &Path,
    port: &str,
    cause: DeathCause,
) -> Result<(u32, String), RespawnError> {
    let entry = match crate::spec::read_restore_in(run_dir, port) {
        Ok(Some(entry)) => entry,
        Ok(None) => return Err(RespawnError::NoRecord),
        Err(reason) => {
            return Err(RespawnError::Other(format!(
                "cannot read the desired-state record ({reason})"
            )));
        }
    };
    if let Some(cfg) = entry.spec.config_file()
        && !cfg.exists()
    {
        return Err(RespawnError::Other(format!(
            "configuration file is temporarily unavailable: {}",
            cfg.display()
        )));
    }
    let exe = std::env::current_exe().map_err(|e| {
        RespawnError::Other(crate::install::reason::self_exe(
            aproxy_ipc::i18n::Lang::En,
            &e.to_string(),
        ))
    })?;
    // 就绪的判定按新 pid 在注册表里定位（见 crate::spawn）：重拉用的是记录里的规格，但配置
    // 可能已被用户改动（换端口）——新实例监听新端口时 ping 旧端口永远不通（与 restart 同款
    // 实测坑）。spawn_from_spec 只读注册表、不做 list_instances_in 那种验活清理：后者的副作用
    // 会在轮询里顺带删掉同注册表其他死实例的记录，其死亡事件随后被混合态误判为优雅退出、静默
    // 失去自动恢复（P6 死亡风暴实测）。新实例启动即死时立即返回，不空等到时限，退避照常推进。
    let Some(launch) = cause.launch().restoring(&entry) else {
        return Err(RespawnError::NoRecord);
    };
    if !matches!(crate::spec::read_restore_in(run_dir, port), Ok(Some(current)) if current == entry)
    {
        return Err(RespawnError::NoRecord);
    }
    match crate::spawn::spawn_from_spec(
        home,
        &exe,
        &entry.spec,
        &launch,
        crate::spawn::READY_TIMEOUT,
    )
    .await
    {
        Ok(live) => Ok((
            live.instance.pid,
            crate::daemon::port_of(&live.instance.listen_addr).to_string(),
        )),
        Err(e) => Err(RespawnError::Other(format!(
            "{e}{}",
            e.startup_log().map(|l| l.excerpt()).unwrap_or_default()
        ))),
    }
}

/// 看护者主循环（CLI 入口调用）：接管看护者记录 → tick 循环。
/// 记录被另一个在任的看护者持有时安静退出（唯一性落点）。
pub async fn serve(cfg: WatchdogConfig) {
    let mut mine = WatchdogRecord::for_current_process(cfg.scan_secs);
    if !acquire_record_in(&cfg.run_dir, &mine) {
        // 已有记录：有效 = 另一个看护者在任，让位退出
        let fallback = heartbeat_fresh_secs(&settings::load());
        if watchdog_in_effect_in(&cfg.run_dir, fallback, now_millis()) {
            tracing::info!("Another watchdog is active; leaving it in charge");
            return;
        }
        // 无效的记录：前任已经不在，或者还活着却不再扫描（假死）。假死的先结束掉再接管，
        // 身份是记录里前任自己写下的 pid 与启动标记（与二进制叫什么无关；pid 被复用给
        // 无关进程时标记必然对不上，不会误杀）。读不懂的记录不知道属主是谁，只删不杀
        let stale = read_record_in(&cfg.run_dir);
        if let RecordRead::Readable(old) = &stale
            && old.owner_alive()
        {
            tracing::error!(
                pid = old.pid,
                "Previous watchdog is still running but has stopped scanning; terminating it before taking over"
            );
            append_watchdog_log(
                &cfg.home,
                0,
                &format!(
                    "the previous watchdog (pid {}) is alive but stopped scanning; terminating it and taking over",
                    old.pid
                ),
            );
            let entry = as_ledger_entry(old);
            let outcome = tokio::task::spawn_blocking(move || {
                aproxy_ipc::ledger::terminate(&entry, Duration::from_secs(5))
            })
            .await;
            if let Ok(
                aproxy_ipc::ledger::Termination::Failed(why)
                | aproxy_ipc::ledger::Termination::NotOwned(why),
            ) = outcome
            {
                tracing::warn!(pid = old.pid, error = %why, "Could not terminate the unresponsive previous watchdog");
            }
        }
        // 只删刚才判为无效的那一份：这期间另一个竞争者可能已经删掉它、写下了自己的
        if read_record_in(&cfg.run_dir) == stale {
            if let RecordRead::Readable(old) = stale {
                mine.pending_retries = old.pending_retries;
            }
            remove_record_in(&cfg.run_dir);
        }
        if !acquire_record_in(&cfg.run_dir, &mine) {
            tracing::info!(
                "Another candidate wrote the watchdog record first; this process is exiting"
            );
            return;
        }
    }
    tracing::info!(pid = std::process::id(), "Watchdog ready");
    append_watchdog_log(
        &cfg.home,
        0,
        &format!(
            "watchdog started (pid {}, version {}, scanning every {} s)",
            mine.pid, mine.version, mine.heartbeat_secs
        ),
    );

    // 启动全量检查：本地状态文件残留 → 拉起对应处理者（恢复机制的主责入口，
    // 用户定调）。检查对象是各类本地状态文件（当前只有 install.state，后续
    // 扩展更多）；职责仅为「发现残留 → spawn」，处于哪一步、续跑还是清理
    // 全部由处理者自己判断——看护者绝不解读状态文件语义（分工原则）。
    // 启动时一次 + 运行中每日一次（防常态浪费）。
    sweep_local_states(&aproxy_ipc::home::home());

    let mut state = WatchdogState::new(cfg);
    // 记录的属主身份与开始时刻以刚才接管时写下的那一份为准
    if state.cfg.max_restarts != 0 {
        let wall = now_millis();
        let now = std::time::Instant::now();
        state.pending = mine
            .pending_retries
            .iter()
            .filter_map(|p| {
                let port = p.port.to_string();
                if !crate::spec::restore_path_in(&state.cfg.run_dir, &port).is_file() {
                    return None;
                }
                let cause = match p.kind.as_str() {
                    KIND_CRASH => DeathCause::Exited(p.exit_code),
                    KIND_HANG => DeathCause::Hung,
                    _ => return None,
                };
                // 时钟拨回也不能让已有的慢速重试多等一个任意长的窗口。
                let remaining = p.retry_at.saturating_sub(wall).min(SLOW_RETRY_SECS * 1000);
                Some(PendingRetry {
                    port,
                    cause,
                    failures: p.failures,
                    next_retry: now + Duration::from_millis(remaining),
                })
            })
            .collect();
    }
    state.record = mine;
    state.adopt_scan().await;
    let scan = Duration::from_secs(state.cfg.scan_secs.max(1));
    let mut last_sweep = std::time::Instant::now();
    loop {
        // 三源竞速唤醒：常规扫描周期、退避队列的最早到期时刻（重试时刻精确
        // 到秒而非被扫描周期拖累），或死亡事件到达（崩溃实例立即进入重拉，
        // 不再等满一个扫描周期——默认 30s 的断流对正在等回复的客户端太长）。
        // 主循环单步耗时预算：handle_death/process 的 respawn 至多 8s +
        // health_scan 的 ipc_ping 至多 ~9.6s，远小于看护者记录的 90s 新鲜窗口——
        // 把退避 sleep 放进 tick 会击穿这个预算（M2），故等待一律发生在 tick
        // 之间。
        //
        // 即时处理的前提：主动终止实例的一方（`stop --force` / `restart
        // --force`）在终止**之前**摘掉 .restore，否则这里会先于它的收尾读到
        // 「记录在 = 崩溃」，把刚被强停的实例拉回来（见 stop_instance）。
        let next_retry = state.next_pending_deadline();
        tokio::select! {
            _ = tokio::time::sleep(scan) => {},
            _ = async {
                match next_retry {
                    Some(d) => tokio::time::sleep_until(tokio::time::Instant::from_std(d)).await,
                    None => std::future::pending::<()>().await,
                }
            } => {},
            // 发送端由 state 自身持有，通道永不关闭，recv 不会返回 None
            Some((port, _pid)) = state.deaths.recv() => {
                state.handle_death(&port).await;
            },
        }
        if state.tick().await == Tick::Retire {
            return;
        }
        // 每日一次的残留状态文件复查（安装中断后看护者长期存活的场景）
        if last_sweep.elapsed() >= Duration::from_secs(24 * 3600) {
            last_sweep = std::time::Instant::now();
            sweep_local_states(&aproxy_ipc::home::home());
        }
    }
}

/// 本地状态文件残留全量检查（当前只有 install.state）：存在即拉起
/// `install --continue`（detached，短命进程——已正常结束的场景由续作进程
/// 自行清文件退出，幂等收敛）。安装状态属于 home 而不是 run 目录（见
/// install::install_dir_in），续作也按继承来的环境找 home，所以这里查的是
/// 进程的 home。
fn sweep_local_states(home: &Path) {
    if crate::install::state::load_in(home).is_some() {
        tracing::info!("Found an interrupted installation; starting install --continue to resume");
        if let Ok(exe) = std::env::current_exe() {
            let _ = crate::daemon::spawn_detached(
                &exe,
                &["install".to_string(), "--continue".to_string()],
            );
        }
    }
}

// ---------------------------------------------------------------------------
// 心跳：实例每周期写毫秒时间戳，看护者扫描判定挂死
// ---------------------------------------------------------------------------
//
// 设计要点：
// - Windows 上是共享内存节 `aproxy-<home_id>-heart-<端口>`（与控制管道同一套命名空间
//   规则：一个 run 目录内端口唯一区分实例，home_id 把不同 home 隔开，见
//   aproxy_ipc::endpoint::home_id）；unix 上是文件 `<run 目录>/<端口>.heart`——在 home 里，
//   不在 /dev/shm：macOS 没有 /dev/shm，容器里它往往很小，而且 home 是唯一的根。
// - 开头 8 字节 = 小端的毫秒级 Unix 时间戳。
// - **守护侧由独立 ticker 任务每 10s 写一次，不经请求热路径**：挂死的定义是
//   「tokio runtime 无法调度」，ticker 停摆与 runtime 死锁等价；零热路径成本
//   是它优于请求内 store 的地方（计划偏差：热路径 store 改 ticker，W7 记录）。
// - 心跳新鲜阈值（3×看护扫描周期）远大于 10s 写入间隔，时钟毛刺无影响。

/// 守护侧心跳写入间隔（秒）。远小于看护扫描周期（默认 30s），
/// 保证任何一次扫描都能读到新鲜值。
pub const HEARTBEAT_WRITE_INTERVAL_SECS: u64 = 10;

/// 心跳的存放处：Windows 上是共享内存节的名字（与控制端点同一套命名空间规则），unix 上
/// 是 run 目录里的文件路径 `<端口>.heart`。
pub fn heartbeat_location(run_dir: &Path, port: &str) -> String {
    #[cfg(windows)]
    {
        aproxy_ipc::endpoint::heartbeat(run_dir, port)
    }
    #[cfg(unix)]
    {
        run_dir.join(format!("{port}.heart")).display().to_string()
    }
}

/// 守护侧心跳句柄：持有映射视图，Drop 时 UnmapViewOfFile（句柄随进程退出
/// 由系统回收，测试中显式 Drop 防泄漏）。
pub struct HeartbeatWriter {
    /// 节句柄：映射期间必须保持打开——关闭节句柄后 OpenFileMappingW 将找不到
    /// 该节（内核对象仅剩视图弱引用，名字空间注册随之消失）
    #[cfg(windows)]
    mapping: isize,
    #[cfg(windows)]
    view: *mut std::ffi::c_void,
    /// unix 实现按路径写心跳文件，beat() 需要知道写入目标
    #[cfg(unix)]
    path: String,
    #[cfg(unix)]
    _file: std::fs::File,
}

// 视图指针跨线程使用（写操作是原子 store）；Windows 句柄本身线程无关
#[cfg(windows)]
unsafe impl Send for HeartbeatWriter {}
#[cfg(windows)]
unsafe impl Sync for HeartbeatWriter {}

impl HeartbeatWriter {
    /// 创建/打开本实例的心跳节并写入初始时间戳。实例 bind 成功后调用；
    /// 失败只降级（看护者对该实例退化为纯进程死亡检测），绝不能阻断启动。
    pub fn create(run_dir: &Path, port: &str) -> Option<Self> {
        imp_heart::create_heartbeat(&heartbeat_location(run_dir, port))
    }

    /// 写入当前毫秒时间戳（原子 store，无锁）
    pub fn beat(&self) {
        imp_heart::heartbeat_store(self, now_millis());
    }
}

impl Drop for HeartbeatWriter {
    fn drop(&mut self) {
        imp_heart::unmap_heartbeat(self);
    }
}

/// 看护侧读取：实例最近一次心跳的毫秒时间戳；节不存在 = 实例无心跳
/// （心跳节创建失败）→ None，看护者按「无心跳数据」处理（只做
/// 进程死亡检测，不做挂死判定）。
pub fn read_heartbeat(run_dir: &Path, port: &str) -> Option<u64> {
    imp_heart::heartbeat_load(&heartbeat_location(run_dir, port))
}

/// 清理实例的心跳文件（守护优雅退出/看护摘除时调用）。
/// Windows 节对象由内核回收（no-op）；unix 删除 run 目录里的心跳文件。
pub fn remove_heartbeat_file(run_dir: &Path, port: &str) {
    imp_heart::remove_heartbeat_file(&heartbeat_location(run_dir, port))
}

/// 当前 Unix 毫秒（系统时钟早于 epoch 回退 0——仅用于新鲜度比较，
/// 看护侧同时校验非 0）
pub fn now_millis() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_millis() as u64)
        .unwrap_or(0)
}

// ---------------------------------------------------------------------------
// 平台实现
// ---------------------------------------------------------------------------

#[cfg(windows)]
mod imp_heart {
    /// 创建命名节并映射视图（守护侧）
    pub fn create_heartbeat(name: &str) -> Option<super::HeartbeatWriter> {
        use windows_sys::Win32::System::Memory::{
            CreateFileMappingW, FILE_MAP_WRITE, MapViewOfFile, PAGE_READWRITE,
        };
        let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        unsafe {
            // 8 字节节：一个 u64 毫秒时间戳。INVALID_HANDLE_VALUE = 由页面
            // 文件支撑的共享节（不落盘、随最后一个句柄关闭消失）
            let mapping = CreateFileMappingW(
                windows_sys::Win32::Foundation::INVALID_HANDLE_VALUE,
                std::ptr::null(),
                PAGE_READWRITE,
                0,
                8,
                wide.as_ptr(),
            );
            if mapping == 0 {
                return None;
            }
            let view = MapViewOfFile(mapping, FILE_MAP_WRITE, 0, 0, 8);
            if view.Value.is_null() {
                let _ = windows_sys::Win32::Foundation::CloseHandle(mapping);
                return None;
            }
            let writer = super::HeartbeatWriter {
                mapping,
                view: view.Value,
            };
            writer.beat();
            Some(writer)
        }
    }

    /// 原子写毫秒时间戳到视图首 8 字节（writer 持有写视图）
    pub fn heartbeat_store(writer: &super::HeartbeatWriter, millis: u64) {
        let ptr = writer.view as *mut std::sync::atomic::AtomicU64;
        unsafe {
            (*ptr).store(millis, std::sync::atomic::Ordering::Release);
        }
    }

    /// 读侧：打开命名节映射只读视图并读首 8 字节
    pub fn heartbeat_load(name: &str) -> Option<u64> {
        use windows_sys::Win32::System::Memory::{FILE_MAP_READ, MapViewOfFile, OpenFileMappingW};
        let wide: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
        unsafe {
            let mapping = OpenFileMappingW(FILE_MAP_READ, 0, wide.as_ptr());
            if mapping == 0 {
                return None;
            }
            let view = MapViewOfFile(mapping, FILE_MAP_READ, 0, 0, 8);
            let _ = windows_sys::Win32::Foundation::CloseHandle(mapping);
            if view.Value.is_null() {
                return None;
            }
            let ptr = view.Value as *const std::sync::atomic::AtomicU64;
            let val = (*ptr).load(std::sync::atomic::Ordering::Acquire);
            let _ = windows_sys::Win32::System::Memory::UnmapViewOfFile(view);
            Some(val)
        }
    }

    pub fn unmap_heartbeat(writer: &super::HeartbeatWriter) {
        // MEMORY_MAPPED_VIEW_ADDRESS 结构体重组（0.52 的 MapViewOfFile 返回形状）
        let view =
            windows_sys::Win32::System::Memory::MEMORY_MAPPED_VIEW_ADDRESS { Value: writer.view };
        unsafe {
            let _ = windows_sys::Win32::System::Memory::UnmapViewOfFile(view);
            let _ = windows_sys::Win32::Foundation::CloseHandle(writer.mapping);
        }
    }

    /// 节对象由内核在最后一个句柄关闭时回收，无文件系统残留可清
    pub fn remove_heartbeat_file(_name: &str) {}
}

#[cfg(unix)]
mod imp_heart {
    /// `path` 是心跳文件的完整路径（见 [`super::heartbeat_location`]）。
    pub fn create_heartbeat(path: &str) -> Option<super::HeartbeatWriter> {
        if let Some(parent) = std::path::Path::new(path).parent() {
            let _ = crate::fsx::create_dir_all(parent);
        }
        let mut f = std::fs::OpenOptions::new()
            .create(true)
            .write(true)
            .truncate(true)
            .open(path)
            .ok()?;
        use std::io::Write;
        f.write_all(&super::now_millis().to_le_bytes()).ok()?;
        Some(super::HeartbeatWriter {
            path: path.to_string(),
            _file: f,
        })
    }

    pub fn heartbeat_store(writer: &super::HeartbeatWriter, millis: u64) {
        // 按路径打开、不存在就重建：文件被删（看护者清理崩溃残留时恰好删到
        // 同端口刚起来的新实例）也只丢一拍，下一拍就恢复
        if let Ok(mut f) = std::fs::OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&writer.path)
        {
            use std::io::{Seek, SeekFrom, Write};
            let _ = f.seek(SeekFrom::Start(0));
            let _ = f.write_all(&millis.to_le_bytes());
        }
    }

    pub fn heartbeat_load(path: &str) -> Option<u64> {
        let data = std::fs::read(path).ok()?;
        if data.len() < 8 {
            return None;
        }
        let mut b = [0u8; 8];
        b.copy_from_slice(&data[..8]);
        Some(u64::from_le_bytes(b))
    }

    pub fn unmap_heartbeat(_writer: &super::HeartbeatWriter) {}

    /// 删除心跳文件。实例正常退出、看护者摘除看护时清掉；崩溃残留由下次同端口启动的
    /// truncate 覆盖，或由清理（daemon::collect_garbage_in）收走
    pub fn remove_heartbeat_file(path: &str) {
        // 写侧仍持有打开句柄时 unlink 合法（句柄继续可写直至关闭）
        let _ = std::fs::remove_file(path);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
    use crate::process::tests::{spawn_unrelated_child, wait_child_exit};

    /// 给 `port` 写一份期望状态记录；规格指向一个不存在的配置文件（这些测试都不会
    /// 真的拉起进程）。
    fn write_restore(run_dir: &Path, port: &str) {
        let spec = crate::spec::InstanceSpec {
            schema: crate::spec::SCHEMA,
            config_path: Some(run_dir.join("no-such-config.toml").display().to_string()),
            overrides: Default::default(),
            pinned_port: None,
            env: Default::default(),
            log_path: String::new(),
        };
        crate::spec::write_restore_in(run_dir, port, &spec).unwrap();
    }

    /// 一份测试用的实例记录：给定 pid、端口与登记的启动标记，其余字段随意。
    fn sample_record(pid: u32, port: &str, start: &str) -> crate::daemon::InstanceRecord {
        crate::daemon::InstanceRecord {
            launch_reason: "unknown".into(),
            launch_note: String::new(),
            pid,
            start: start.to_string(),
            instance_id: "19ac3f2e8b5d1a2b".into(),
            version: "0.0.0-test".into(),
            listen_addr: format!("127.0.0.1:{port}"),
            config_path: Some("C:/tmp/no-such-config.toml".into()),
            base_url: "https://x".into(),
            started_at: now_millis(),
            log_path: None,
            foreground: false,
        }
    }

    fn test_cfg(dir: &Path) -> WatchdogConfig {
        WatchdogConfig {
            home: dir.to_path_buf(),
            run_dir: dir.to_path_buf(),
            scan_secs: 1,
            stale_after_cycles: 1,
            max_restarts: 2,
            idle_exit_secs: 0,   // 测试不自灭（退出会杀测试进程！）
            settings_path: None, // 不读任何 settings.json
        }
    }

    #[test]
    fn record_roundtrip_and_exclusive_acquire() {
        let dir = tempfile::tempdir().unwrap();
        assert_eq!(read_record_in(dir.path()), RecordRead::Absent);
        let mut record = WatchdogRecord::for_current_process(30);
        record.restarts.push(RestartEvent {
            port: 59830,
            at: 1_760_190_100_000,
            kind: KIND_CRASH.into(),
            ok: true,
        });
        assert!(
            acquire_record_in(dir.path(), &record),
            "空目录首次接管应成功"
        );
        assert_eq!(
            read_record_in(dir.path()),
            RecordRead::Readable(record.clone())
        );
        // 已存在：再次接管失败（原子性——并发拉起只有一个赢）
        let rival = WatchdogRecord {
            pid: 99,
            ..record.clone()
        };
        assert!(
            !acquire_record_in(dir.path(), &rival),
            "已有记录时接管必须失败"
        );
        // 删除后可重新接管
        remove_record_in(dir.path());
        assert!(acquire_record_in(dir.path(), &rival));
    }

    /// 记录的形状是跨版本读的：字段名、顺序与类型钉在这里。
    #[test]
    fn record_shape_is_pinned() {
        let record = WatchdogRecord {
            schema: 1,
            pid: 5555,
            start: "w:133712345000000000".into(),
            version: "0.2.0".into(),
            heartbeat_secs: 30,
            created_at: 1_760_190_000_000,
            last_scan_at: 1_760_190_123_456,
            restarts: vec![RestartEvent {
                port: 12345,
                at: 1_760_190_100_000,
                kind: "crash".into(),
                ok: true,
            }],
            pending_retries: Vec::new(),
        };
        assert_eq!(
            serde_json::to_string(&record).unwrap(),
            r#"{"schema":1,"pid":5555,"start":"w:133712345000000000","version":"0.2.0","heartbeat_secs":30,"created_at":1760190000000,"last_scan_at":1760190123456,"restarts":[{"port":12345,"at":1760190100000,"kind":"crash","ok":true}]}"#
        );
        // 以后追加的字段读得过去；没有 restarts 的也读得出
        let read: WatchdogRecord = serde_json::from_str(
            r#"{"schema":1,"pid":1,"start":"","version":"0.2.0","heartbeat_secs":30,"created_at":1,"last_scan_at":2,"later":true}"#,
        )
        .unwrap();
        assert!(read.restarts.is_empty());
    }

    #[test]
    fn unreadable_record_is_judged_by_file_age_and_never_parsed() {
        let dir = tempfile::tempdir().unwrap();
        let path = record_path_in(dir.path());
        for text in [
            "{corrupted",
            r#"{"schema":2,"pid":1,"start":"","version":"9.0.0","heartbeat_secs":30,"created_at":1,"last_scan_at":2}"#,
        ] {
            std::fs::write(&path, text).unwrap();
            assert!(
                matches!(read_record_in(dir.path()), RecordRead::Unreadable { age_secs: Some(age) } if age < 60),
                "{text}"
            );
            // 刚写下的：按修改时间算新鲜，视为有看护者在任；已有记录时接管必须失败
            assert!(
                watchdog_in_effect_in(dir.path(), 90, now_millis()),
                "{text}"
            );
            assert!(!acquire_record_in(
                dir.path(),
                &WatchdogRecord::for_current_process(30)
            ));
            // 修改时间拨到窗口之外：不再算在任
            let file = std::fs::OpenOptions::new().write(true).open(&path).unwrap();
            file.set_modified(std::time::SystemTime::now() - Duration::from_secs(600))
                .unwrap();
            drop(file);
            assert!(
                !watchdog_in_effect_in(dir.path(), 90, now_millis()),
                "{text}"
            );
        }
    }

    #[test]
    fn in_effect_needs_a_live_owner_and_a_fresh_scan() {
        let dir = tempfile::tempdir().unwrap();
        let put = |record: &WatchdogRecord| {
            remove_record_in(dir.path());
            assert!(acquire_record_in(dir.path(), record));
        };
        let now = now_millis();
        assert!(!watchdog_in_effect_in(dir.path(), 90, now), "没有记录");

        // 本进程写的、刚扫描过：在任
        let mine = WatchdogRecord::for_current_process(30);
        put(&mine);
        assert!(mine.owner_alive());
        assert!(watchdog_in_effect_in(dir.path(), 90, now));
        // 最近一次扫描在三个周期之外：假死，不在任（窗口按记录自己的周期算）
        assert!(watchdog_in_effect_in(dir.path(), 90, now + 90_000));
        assert!(!watchdog_in_effect_in(dir.path(), 90, now + 91_000));
        put(&WatchdogRecord {
            heartbeat_secs: 100,
            ..mine.clone()
        });
        assert!(watchdog_in_effect_in(dir.path(), 90, now + 300_000));
        assert!(!watchdog_in_effect_in(dir.path(), 90, now + 301_000));
        // 周期设得再短，窗口也不短于下限
        put(&WatchdogRecord {
            heartbeat_secs: 1,
            ..mine.clone()
        });
        assert!(watchdog_in_effect_in(
            dir.path(),
            3,
            now + FRESH_FLOOR_SECS * 1000
        ));

        // pid 上已经没有进程：不在任
        let gone = WatchdogRecord {
            pid: u32::MAX - 7,
            ..mine.clone()
        };
        assert!(!gone.owner_alive());
        put(&gone);
        assert!(!watchdog_in_effect_in(dir.path(), 90, now));
        // pid 还在而启动标记对不上（pid 被复用）：不在任。读不到标记的平台判不出，跳过
        if !mine.start.is_empty() {
            let reused = WatchdogRecord {
                start: format!("{}0", mine.start),
                ..mine.clone()
            };
            assert!(!reused.owner_alive());
            assert!(!reused.same_owner(&mine));
        }
    }

    #[test]
    fn watchdog_log_appends_and_truncates_at_the_limit() {
        let home = tempfile::tempdir().unwrap();
        let path = home.path().join("logs").join("watchdog.log");
        append_watchdog_log(home.path(), 0, "first");
        append_watchdog_log(home.path(), 0, "second");
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            text.contains("] first\n") && text.contains("] second\n"),
            "{text}"
        );
        assert!(text.starts_with("[unix+"), "{text}");
        // 达到上限：清空之后再写
        append_watchdog_log(home.path(), 8, "third");
        let text = std::fs::read_to_string(&path).unwrap();
        assert!(
            text.contains("] third\n") && !text.contains("first"),
            "{text}"
        );
    }

    #[test]
    fn heartbeat_freshness_math() {
        // 3×周期新鲜阈值：周期 30s → 90s 内算新鲜
        assert_eq!(heartbeat_fresh_secs(&settings::Settings::default()), 90);
        // 周期 0 防御为 1（doctor 拦 0，这里双保险）
        let s = settings::Settings {
            watchdog_heartbeat_secs: 0,
            ..Default::default()
        };
        assert_eq!(heartbeat_period(&s), Duration::from_secs(1));
        assert_eq!(heartbeat_fresh_secs(&s), 3);
    }

    /// 比本版本旧的看护者被实例启动时退役；同版本、更新版本、版本说不清的不动，别的角色
    /// 不动。找它们靠台账，被测进程的名字与 aProxy 无关——身份只认 pid + 启动标记
    #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
    #[tokio::test]
    async fn instance_startup_retires_only_older_watchdogs() {
        use aproxy_ipc::ledger;
        let home = tempfile::tempdir().unwrap();
        let run = home.path().join("run");
        let entry_for =
            |child: &std::process::Child, role: &str, version: &str| ledger::LedgerEntry {
                ledger: ledger::LEDGER_FORMAT,
                pid: child.id(),
                start: ledger::start_marker(child.id()).expect("子进程的启动标记可查"),
                role: role.to_string(),
                version: version.to_string(),
                port: None,
                label: None,
                exe: None,
                config: None,
            };

        // 同版本、更新版本、版本解析不了的看护者，以及更旧版本的实例：都不动
        let mut keeper = spawn_unrelated_child();
        for (role, version) in [
            (ledger::ROLE_WATCHDOG, env!("CARGO_PKG_VERSION")),
            (ledger::ROLE_WATCHDOG, "999.0.0"),
            (ledger::ROLE_WATCHDOG, "not-a-version"),
            (ledger::ROLE_INSTANCE, "0.0.1"),
        ] {
            let path =
                ledger::write_entry_in(home.path(), &entry_for(&keeper, role, version)).unwrap();
            assert!(
                !retire_older_watchdogs_in(home.path()).await,
                "{role} {version}"
            );
            assert!(
                keeper.try_wait().unwrap().is_none(),
                "{role} {version} 不得被结束"
            );
            assert!(path.exists(), "没被结束的进程的台账条目不动");
        }
        let _ = keeper.kill();
        let _ = keeper.wait();
        for found in ledger::read_all_in(home.path()) {
            let _ = std::fs::remove_file(found.path);
        }

        // 更旧的版本：结束它，收掉它的台账条目与属主已不在的看护者记录
        let mut old = spawn_unrelated_child();
        let entry = entry_for(&old, ledger::ROLE_WATCHDOG, "0.0.1");
        let path = ledger::write_entry_in(home.path(), &entry).unwrap();
        let record = WatchdogRecord {
            pid: entry.pid,
            start: entry.start.clone(),
            version: entry.version.clone(),
            ..WatchdogRecord::for_current_process(30)
        };
        assert!(acquire_record_in(&run, &record));
        assert!(retire_older_watchdogs_in(home.path()).await);
        assert!(wait_child_exit(&mut old), "更旧的看护者应被退役");
        assert!(!path.exists(), "被结束的看护者的台账条目应收掉");
        assert_eq!(read_record_in(&run), RecordRead::Absent);
    }

    /// 选举纯判定核：用 pid → 身份状态的映射注入，覆盖全部进程状态组合
    #[test]
    fn election_counts_only_verified_live_records() {
        let rec = |pid: u32| sample_record(pid, &(50000 + pid).to_string(), &format!("w:{pid}"));
        let records = vec![rec(10), rec(20), rec(30)];
        let with = |map: Vec<(u32, RecordIdentity)>| {
            move |info: &crate::daemon::InstanceRecord| {
                map.iter()
                    .find(|(p, _)| *p == info.pid)
                    .map(|(_, s)| *s)
                    .unwrap_or(RecordIdentity::Gone)
            }
        };
        // 本守护（20）在世，更小 pid 的实例（10）也核验在世 → 让位
        assert!(!may_spawn_watchdog(
            20,
            &records,
            with(vec![
                (10, RecordIdentity::Alive),
                (20, RecordIdentity::Alive)
            ])
        ));
        // 更小 pid 的记录是死记录/复用 pid/旧版本无从核验 → 一律不计入，
        // 不能让位给不存在（或无法证明存在）的发起者
        for stale in [RecordIdentity::Gone, RecordIdentity::Reused] {
            assert!(
                may_spawn_watchdog(
                    20,
                    &records,
                    with(vec![(10, stale), (20, RecordIdentity::Alive)])
                ),
                "{stale:?} 的更小 pid 不得让本守护让位"
            );
        }
        // 本进程不在在世集合（CLI 父进程 25 / 孤守护）→ 有权，即使有更小 pid
        // 的在世实例（pid 大小在守护与 CLI 之间无意义，多发起由看护者记录的原子接管兜底）
        assert!(may_spawn_watchdog(
            25,
            &records,
            with(vec![(10, RecordIdentity::Alive)])
        ));
        // 无任何在世记录 → 有权
        assert!(may_spawn_watchdog(20, &records, with(vec![])));
        // 并发场景唯一性：同一注册表视图下，只有在世集合的最小者有权
        let all_alive = || {
            with(vec![
                (10, RecordIdentity::Alive),
                (20, RecordIdentity::Alive),
                (30, RecordIdentity::Alive),
            ])
        };
        let initiators: Vec<u32> = [10, 20, 30]
            .into_iter()
            .filter(|me| may_spawn_watchdog(*me, &records, all_alive()))
            .collect();
        assert_eq!(initiators, vec![10], "并发发现缺席时恰好一个发起者");
    }

    /// 收养按「pid + 登记的启动标记」核验：名字与 aProxy 无关的进程只要记录里的
    /// 标记一致即被收养（改名二进制的单元级等价物）；标记不符（pid 复用）
    /// 与未登记标记的一律不收养；收养后死亡 watcher 挂在正确的进程上
    #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
    #[tokio::test]
    async fn adopt_scan_uses_start_time_identity_not_name() {
        let dir = tempfile::tempdir().unwrap();
        let mut child = spawn_unrelated_child();
        let pid = child.id();
        let start = aproxy_ipc::ledger::start_marker(pid).expect("子进程的启动标记可查");
        let write = |port: &str, recorded: &str| {
            let info = sample_record(pid, port, recorded);
            crate::daemon::write_instance_file_in(dir.path(), &info).unwrap();
            write_restore(dir.path(), port);
        };
        write("59911", &start); // 身份一致
        write("59912", &format!("{start}0")); // pid 复用模拟
        write("59913", ""); // 未登记启动标记：证明不了身份
        let mut st = WatchdogState::new(test_cfg(dir.path()));
        let adopted = st.adopt_scan().await;
        assert_eq!(
            adopted,
            vec!["59911".to_string()],
            "只收养身份核验通过的记录"
        );
        let w = st.watched.iter().find(|w| w.port == "59911").unwrap();
        assert_eq!(w.start, start, "收养时应记下启动标记作为处决基准");

        // 死亡 watcher 挂在被收养的进程上：杀掉它即收到该端口的死亡事件
        child.kill().unwrap();
        let ev = tokio::time::timeout(Duration::from_secs(5), st.deaths.recv())
            .await
            .expect("应在 5s 内收到死亡事件")
            .unwrap();
        assert_eq!(ev, ("59911".to_string(), pid));
        child.wait().unwrap();
        for w in &st.watched {
            crate::process::close_handle(w.handle);
        }
    }

    /// 处决关卡按收编时的启动标记：不符（pid 已被复用）不杀，一致即杀——
    /// 被测进程名字与 aProxy 无关，旧名称关卡会一律跳过处决
    #[cfg(any(windows, target_os = "linux", target_os = "macos"))]
    #[tokio::test]
    async fn health_scan_execution_guard_uses_start_time() {
        let dir = tempfile::tempdir().unwrap();
        let port = format!("599{:02}", 20 + std::process::id() % 50);
        let mut child = spawn_unrelated_child();
        let pid = child.id();
        let start = aproxy_ipc::ledger::start_marker(pid).expect("子进程的启动标记可查");
        let handle = crate::process::open_sync_handle(pid).expect("子进程句柄");
        // 心跳停在远古时刻（判过期），端点无人应答（ping 二意见也失败）
        let writer = HeartbeatWriter::create(dir.path(), &port).expect("心跳节创建");
        imp_heart::heartbeat_store(&writer, 1);
        let mut st = WatchdogState::new(test_cfg(dir.path()));
        st.watched.push(Watched {
            port: port.clone(),
            pid,
            handle,
            consecutive_failures: 0,
            since: std::time::Instant::now(),
            start: format!("{start}0"),
        });
        assert!(st.health_scan().await.is_empty(), "身份不符不得处决");
        assert!(child.try_wait().unwrap().is_none(), "无辜进程必须仍在运行");

        st.watched[0].start = start;
        assert_eq!(st.health_scan().await, vec![port.clone()]);
        assert!(wait_child_exit(&mut child), "身份一致的挂死候选应被处决");
        crate::process::close_handle(handle);
        drop(writer);
        remove_heartbeat_file(dir.path(), &port);
    }

    #[test]
    fn heartbeat_location_carries_home_and_port() {
        // 存放处含端口（一个 home 内唯一区分实例），并且随 home 不同而不同（不同 home
        // 同端口的实例互不相干，同控制端点的命名空间规则）
        let a = tempfile::tempdir().unwrap();
        let b = tempfile::tempdir().unwrap();
        let n = heartbeat_location(a.path(), "12345");
        assert!(n.contains("12345") && n.contains("heart"), "{n}");
        assert_ne!(n, heartbeat_location(b.path(), "12345"));
        // unix 上心跳是 run 目录里的文件，不落在 home 之外
        #[cfg(unix)]
        assert_eq!(std::path::Path::new(&n), a.path().join("12345.heart"));
    }

    #[test]
    fn heartbeat_write_and_read_same_process() {
        // 同进程内写读往返：节创建 → beat → 读取值非 0 且随时间推进增长。
        // （跨进程读由集成测试覆盖——看护进程场景）
        let dir = tempfile::tempdir().unwrap();
        let run = dir.path();
        let port = format!("598{:02}", std::process::id() % 100);
        let writer = HeartbeatWriter::create(run, &port).expect("心跳节创建");
        let first = read_heartbeat(run, &port).expect("写入后立即可读");
        assert!(first > 0, "初始时间戳应为正毫秒值");
        std::thread::sleep(std::time::Duration::from_millis(15));
        writer.beat();
        let second = read_heartbeat(run, &port).expect("二次读取");
        assert!(second >= first, "时间戳应单调不减");
        // 另一个端口没有节：读 None（看护者按「无心跳数据」处理）
        assert!(read_heartbeat(run, &format!("{port}-absent")).is_none());
        // 心跳文件被删（看护者清理崩溃残留时删到了它）：下一拍重建
        remove_heartbeat_file(run, &port);
        writer.beat();
        #[cfg(unix)]
        assert!(
            read_heartbeat(run, &port).is_some(),
            "被删的心跳文件应在下一拍重建"
        );
        drop(writer);
        remove_heartbeat_file(run, &port);
    }

    // ---------------- 看护主循环状态机（纯逻辑，tempdir 注入） ----------------

    /// 构造一个伪实例环境：注册表 + 恢复记录齐全（进程身份不真存在——
    /// adopt_scan 的身份核验会判 Gone 拒绝它，测试直接操纵 watched）
    fn write_crashed_instance(dir: &Path, port: &str) {
        // 不会存活也不易复用的 PID
        let info = sample_record(u32::MAX - 777, port, "");
        crate::daemon::write_instance_file_in(dir, &info).unwrap();
        // restore 记录（崩溃信号）
        write_restore(dir, port);
    }

    #[tokio::test]
    async fn watchdog_state_death_outcomes() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = test_cfg(dir.path());
        let mut st = WatchdogState::new(cfg);
        assert!(st.watched_ports().is_empty());

        // 已被停止：没有期望状态记录 → GracefulExit（不在看护表也返回 Unknown 先验证）
        assert_eq!(st.handle_death("59901").await, DeathOutcome::Unknown);

        // 把伪实例直接塞进看护表（绕过 adopt 的真实进程探活）
        st.watched.push(Watched {
            port: "59901".into(),
            pid: u32::MAX - 777,
            handle: 0,
            consecutive_failures: 0,
            since: std::time::Instant::now(),
            start: String::new(),
        });
        // 有注册表、没有期望状态记录 → 已被停止
        let info = sample_record(u32::MAX - 777, "59901", "");
        crate::daemon::write_instance_file_in(dir.path(), &info).unwrap();
        assert_eq!(st.handle_death("59901").await, DeathOutcome::GracefulExit);
        assert!(st.watched_ports().is_empty(), "优雅退出后应摘除看护");
    }

    /// 连续失败达到上限：不放弃，转入慢速重试；记录留着。`max_restarts = 0` 才是不重拉。
    #[tokio::test]
    async fn watchdog_state_crashloop_slows_down_instead_of_giving_up() {
        let dir = tempfile::tempdir().unwrap();
        let port = "59902";
        write_crashed_instance(dir.path(), port);
        let cfg = test_cfg(dir.path());
        let mut st = WatchdogState::new(cfg);
        let young = |failures: u32| Watched {
            port: port.into(),
            pid: u32::MAX - 777,
            handle: 0,
            consecutive_failures: failures,
            since: std::time::Instant::now(),
            start: String::new(),
        };
        st.watched.push(young(st.cfg.max_restarts)); // 已达上限
        assert_eq!(st.handle_death(port).await, DeathOutcome::SlowRetry);
        assert!(st.watched_ports().is_empty(), "死掉的实例应摘出看护表");
        assert_eq!(st.pending.len(), 1, "应排进慢速重试");
        let wait = st.pending[0]
            .next_retry
            .saturating_duration_since(std::time::Instant::now());
        assert!(
            wait > Duration::from_secs(SLOW_RETRY_SECS - 5),
            "慢速重试的间隔应是 {SLOW_RETRY_SECS} 秒，实际还要等 {wait:?}"
        );
        assert!(
            crate::spec::restore_path_in(dir.path(), port).is_file(),
            "期望状态记录必须保留"
        );

        // 到期重试仍失败（配置文件不在）：继续慢速重试，不出队、不加速
        st.pending[0].next_retry = std::time::Instant::now() - Duration::from_secs(1);
        st.process_pending_retries().await;
        assert_eq!(st.pending.len(), 1);
        assert!(
            st.pending[0]
                .next_retry
                .saturating_duration_since(std::time::Instant::now())
                > Duration::from_secs(SLOW_RETRY_SECS - 5)
        );

        // 活够了时间的实例再死：之前的失败一笔勾销，按首次崩溃处理（立即重拉；这里重拉
        // 因配置文件不在而失败，于是是「失败 1 次」的普通退避，不是慢速重试）
        st.pending.clear();
        let mut old = young(st.cfg.max_restarts);
        old.since = std::time::Instant::now() - Duration::from_secs(HEALTHY_AFTER_SECS + 1);
        st.watched.push(old);
        assert_eq!(st.handle_death(port).await, DeathOutcome::RespawnFailed);
        assert_eq!(st.pending[0].failures, 1);

        // max_restarts = 0：只看不拉
        st.pending.clear();
        st.cfg.max_restarts = 0;
        st.watched.push(young(0));
        assert_eq!(st.handle_death(port).await, DeathOutcome::GaveUp);
        assert!(st.pending.is_empty());
        assert!(crate::spec::restore_path_in(dir.path(), port).is_file());
    }

    /// settings.json 里把看护者关掉：下一个步进周期退出，看护者记录删掉，期望状态记录不动；
    /// 可调项跟着文件变；文件改坏了就沿用上一次的有效值。
    #[tokio::test]
    async fn watchdog_follows_settings_and_exits_when_disabled() {
        let dir = tempfile::tempdir().unwrap();
        let settings_path = dir.path().join("settings.json");
        let write = |json: &str| std::fs::write(&settings_path, json).unwrap();
        write(r#"{"watchdog": {"enabled": true, "max_restarts": 9, "idle_exit_secs": 0}}"#);
        let cfg = WatchdogConfig {
            settings_path: Some(settings_path.clone()),
            ..test_cfg(dir.path())
        };
        let mut st = WatchdogState::new(cfg);
        write_restore(dir.path(), "59921");

        assert_eq!(st.tick().await, Tick::Continue);
        assert_eq!(st.cfg.max_restarts, 9, "可调项应跟着文件变");
        assert!(
            matches!(read_record_in(dir.path()), RecordRead::Readable(r) if r.same_owner(&st.record)),
            "在任期间重写看护者记录"
        );

        // 改坏文件：沿用上一次的有效值，继续看护
        write(r#"{"watchdog": "off"}"#);
        assert_eq!(st.tick().await, Tick::Continue);
        assert_eq!(st.cfg.max_restarts, 9);

        write(r#"{"watchdog": {"enabled": false}}"#);
        assert_eq!(st.tick().await, Tick::Retire, "开关关掉应退出");
        assert_eq!(
            read_record_in(dir.path()),
            RecordRead::Absent,
            "退出时删掉看护者记录"
        );
        assert!(
            crate::spec::restore_path_in(dir.path(), "59921").is_file(),
            "期望状态记录不归看护者删"
        );
    }

    #[tokio::test]
    async fn watchdog_state_respawn_failure_goes_to_pending_queue() {
        // H1 回归：respawn 失败（配置文件已不存在 → respawn_instance Err）后
        // 实例必须从 watched 摘除（不留悬空句柄条目）、进退避队列、计数跨周期累计
        let dir = tempfile::tempdir().unwrap();
        let port = "59903";
        write_crashed_instance(dir.path(), port); // config 指向 C:/tmp/no-such-config.toml
        // max_restarts=5：给累计留空间（test_cfg 的 2 会让第二次重试直接 GaveUp，
        // 测不到「未达上限继续入队」）
        let cfg = WatchdogConfig {
            max_restarts: 5,
            ..test_cfg(dir.path())
        };
        let mut st = WatchdogState::new(cfg);
        st.watched.push(Watched {
            port: port.into(),
            pid: u32::MAX - 777,
            handle: 0,
            consecutive_failures: 0,
            since: std::time::Instant::now(),
            start: String::new(),
        });
        // 首次崩溃：立即重拉 → 失败（配置不存在）→ 入队，failures=1
        assert_eq!(st.handle_death(port).await, DeathOutcome::RespawnFailed);
        assert!(
            !st.watched_ports().contains(&port.to_string()),
            "失败实例必须摘出 watched（H1：留条目会让 adopt_scan 永远跳过）"
        );
        assert_eq!(st.pending.len(), 1, "失败后应进退避队列");
        assert_eq!(st.pending[0].failures, 1);
        assert!(
            st.pending[0].next_retry > std::time::Instant::now(),
            "退避 1s：next_retry 应在未来"
        );
        // 配置文件找不到时记录留着：文件可能只是暂时不在（网络盘挂载得晚），回来之后的
        // 那次重试要靠它
        assert!(
            crate::spec::restore_path_in(dir.path(), port).is_file(),
            "配置文件暂时不在时不得删除期望状态记录"
        );

        // 拨快到期重试：再次失败（配置仍不在）→ failures=2 继续入队
        st.pending[0].next_retry = std::time::Instant::now() - Duration::from_secs(1);
        st.process_pending_retries().await;
        assert_eq!(st.pending.len(), 1, "未达上限应继续入队");
        assert_eq!(st.pending[0].failures, 2, "失败计数跨重试周期累计");

        // 退避期间用户 stop 了它（记录被删）：到期后直接出队，不再计失败、不再重拉
        crate::spec::remove_restore_in(dir.path(), port);
        st.pending[0].next_retry = std::time::Instant::now() - Duration::from_secs(1);
        st.process_pending_retries().await;
        assert!(st.pending.is_empty(), "记录已删的条目应出队");

        // 两次失败的重拉都进了记录（下一次重写时落盘）与 watchdog.log；被 stop 的那次不算重拉
        let events: Vec<(u16, &str, bool)> = st
            .record
            .restarts
            .iter()
            .map(|e| (e.port, e.kind.as_str(), e.ok))
            .collect();
        assert_eq!(
            events,
            [(59903, KIND_CRASH, false), (59903, KIND_CRASH, false)]
        );
        assert_eq!(st.refresh_record(), Tick::Continue);
        assert!(
            matches!(read_record_in(dir.path()), RecordRead::Readable(r) if r.restarts == st.record.restarts)
        );
        let log = std::fs::read_to_string(dir.path().join("logs").join("watchdog.log")).unwrap();
        assert_eq!(
            log.matches("respawning the instance on port 59903 after a crash failed")
                .count(),
            2,
            "{log}"
        );
        assert!(
            log.contains("was stopped while waiting for a retry"),
            "{log}"
        );
    }

    /// 被看护者按挂死结束的实例，死亡事件到来时起因记成 hang；记录只留最近 20 次重拉。
    #[tokio::test]
    async fn restart_events_carry_the_kind_and_keep_only_the_latest() {
        let dir = tempfile::tempdir().unwrap();
        let port = "59904";
        write_crashed_instance(dir.path(), port);
        let mut st = WatchdogState::new(test_cfg(dir.path()));
        st.watched.push(Watched {
            port: port.into(),
            pid: u32::MAX - 776,
            handle: 0,
            consecutive_failures: 0,
            since: std::time::Instant::now(),
            start: String::new(),
        });
        st.hung_ports.push(port.into());
        assert_eq!(st.handle_death(port).await, DeathOutcome::RespawnFailed);
        assert!(st.hung_ports.is_empty(), "起因用过一次就清掉");
        assert_eq!(st.record.restarts.len(), 1);
        assert_eq!(st.record.restarts[0].kind, KIND_HANG);
        let launch = st.pending[0].cause.launch();
        assert_eq!(launch.reason, "watchdog");
        assert_eq!(
            launch.note.as_deref(),
            Some("previous process stopped responding")
        );
        assert_eq!(
            st.pending[0].cause.kind(),
            KIND_HANG,
            "之后的重试沿用同一个起因"
        );

        for i in 0..(RESTARTS_KEPT as u32 + 5) {
            st.note_restart("59905", KIND_CRASH, Ok(i));
        }
        assert_eq!(st.record.restarts.len(), RESTARTS_KEPT);
        assert!(
            st.record.restarts.iter().all(|e| e.port == 59905 && e.ok),
            "最早的那次应已被挤掉"
        );
    }

    /// 记录已经是别的看护者的，或读不懂：让位退出，不覆盖它。
    #[test]
    fn refresh_yields_to_another_owner_and_to_an_unreadable_record() {
        let dir = tempfile::tempdir().unwrap();
        let mut st = WatchdogState::new(test_cfg(dir.path()));
        // 没有记录：照常写下自己的
        assert_eq!(st.refresh_record(), Tick::Continue);
        assert!(
            matches!(read_record_in(dir.path()), RecordRead::Readable(r) if r.same_owner(&st.record))
        );

        let other = WatchdogRecord {
            pid: st.record.pid.wrapping_add(1),
            ..st.record.clone()
        };
        remove_record_in(dir.path());
        assert!(acquire_record_in(dir.path(), &other));
        assert_eq!(st.refresh_record(), Tick::Retire);
        assert_eq!(read_record_in(dir.path()), RecordRead::Readable(other));

        let newer = r#"{"schema":2,"pid":1,"owner":"someone"}"#;
        std::fs::write(record_path_in(dir.path()), newer).unwrap();
        assert_eq!(st.refresh_record(), Tick::Retire);
        assert_eq!(
            std::fs::read_to_string(record_path_in(dir.path())).unwrap(),
            newer,
            "读不懂的记录不得被覆盖"
        );
    }

    #[tokio::test]
    async fn watchdog_state_pending_reaches_the_limit_and_keeps_retrying_slowly() {
        // 退避队列中累计到 max_restarts → 转入慢速重试，条目还在、期望状态记录保留
        let dir = tempfile::tempdir().unwrap();
        let port = "59904";
        write_crashed_instance(dir.path(), port);
        let cfg = test_cfg(dir.path()); // max_restarts = 2
        let mut st = WatchdogState::new(cfg);
        st.pending.push(PendingRetry {
            cause: DeathCause::Exited(None),
            port: port.to_string(),
            failures: 1, // 再失败一次即达上限
            next_retry: std::time::Instant::now() - Duration::from_secs(1),
        });
        st.process_pending_retries().await;
        assert_eq!(st.pending.len(), 1, "达上限后应留在队列里慢速重试");
        assert_eq!(st.pending[0].failures, 2);
        assert!(
            st.pending[0]
                .next_retry
                .saturating_duration_since(std::time::Instant::now())
                > Duration::from_secs(SLOW_RETRY_SECS - 5)
        );
        assert!(
            crate::spec::restore_path_in(dir.path(), port).is_file(),
            "慢速重试不删记录"
        );
    }

    #[tokio::test]
    async fn watchdog_state_handle_death_does_not_block() {
        // M2 回归：handle_death 不得内嵌退避 sleep——首次崩溃路径（respawn
        // 失败进队列）应立即返回
        let dir = tempfile::tempdir().unwrap();
        let port = "59905";
        write_crashed_instance(dir.path(), port);
        let cfg = test_cfg(dir.path());
        let mut st = WatchdogState::new(cfg);
        st.watched.push(Watched {
            port: port.into(),
            pid: u32::MAX - 777,
            handle: 0,
            consecutive_failures: 0,
            since: std::time::Instant::now(),
            start: String::new(),
        });
        let start = std::time::Instant::now();
        let _ = st.handle_death(port).await;
        assert!(
            start.elapsed() < Duration::from_secs(1),
            "handle_death 必须立即返回（退避等待移到 tick 之间，M2）"
        );
    }

    #[tokio::test]
    async fn watchdog_state_pending_blocks_idle_exit() {
        // 退避队列非空 = 还有待恢复的崩溃实例，不得自灭（idle_exit_secs 拨小验证）
        let dir = tempfile::tempdir().unwrap();
        let port = "59906";
        write_crashed_instance(dir.path(), port);
        let cfg = WatchdogConfig {
            idle_exit_secs: 1, // 1s 即自灭（测试专用；0 = 禁用不能测出「被 pending 拦住」）
            ..test_cfg(dir.path())
        };
        let mut st = WatchdogState::new(cfg);
        st.pending.push(PendingRetry {
            cause: DeathCause::Exited(None),
            port: port.to_string(),
            failures: 1,
            next_retry: std::time::Instant::now() + Duration::from_secs(3600), // 远期
        });
        // 队列非空：即使空置超过 idle_exit_secs 也不自灭
        assert_eq!(st.maybe_idle_exit().await, Tick::Continue);
        tokio::time::sleep(Duration::from_millis(1100)).await;
        assert_eq!(st.maybe_idle_exit().await, Tick::Continue);
        assert!(!st.pending.is_empty(), "pending 应保持");
    }

    #[test]
    fn watchdog_next_pending_deadline() {
        let dir = tempfile::tempdir().unwrap();
        let st = WatchdogState::new(test_cfg(dir.path()));
        assert_eq!(st.next_pending_deadline(), None, "空队列无期限");
    }

    #[test]
    fn watchdog_backoff_progression() {
        // 1→2→4→8 指数增长，封顶 300
        assert_eq!(backoff_delay_secs(0), 0, "首次崩溃立即重拉");
        assert_eq!(backoff_delay_secs(1), 1);
        assert_eq!(backoff_delay_secs(2), 2);
        assert_eq!(backoff_delay_secs(3), 4);
        assert_eq!(backoff_delay_secs(4), 8);
        assert_eq!(backoff_delay_secs(20), 300, "封顶 300s");
        assert_eq!(backoff_delay_secs(u32::MAX), 300, "不溢出");
    }

    #[test]
    fn watchdog_config_from_settings_defaults() {
        // 生产路径组装：字段对齐 settings 语义
        let s = settings::Settings::default();
        assert_eq!(s.watchdog_heartbeat_secs.max(1), 30);
        assert_eq!(s.watchdog_max_restarts, 5);
        assert_eq!(s.watchdog_idle_exit_secs, 300);
    }
}
