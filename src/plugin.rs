//! 外部插件协议 1：启动时依次交换配置。插件不进入请求路径，不加入看门狗或安装台账。
//! 整次交接共用一次配置读取；后一个插件只看到上一层的脱敏投影。
mod layer;
mod protocol;
pub mod registry;

use crate::{
    config::{self, Resolved, file::PluginEntry},
    daemon::InstanceRecord,
    transform::{Fault, StartupError},
};
use aproxy_ipc::i18n::Lang;
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::Path};

/// 启动进程与发起者之间只传分类和安全的定位信息，绝不拼接原始回复。
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub(crate) struct Failure {
    pub details: Value,
}

impl Failure {
    fn new(name: &str, kind: &str) -> Self {
        Self {
            details: json!({"plugin":name,"kind":kind}),
        }
    }
    fn invalid(name: &str, line: usize) -> Self {
        let mut e = Self::new(name, "invalid_reply");
        e.details["line"] = json!(line);
        e
    }
    fn config(name: &str, key: &str, code: &str) -> Self {
        let mut e = Self::new(name, "config");
        e.details["key"] = json!(format!("plugin.{name}.{key}"));
        e.details["code"] = json!(code);
        e
    }
    pub(crate) fn render(&self, lang: Lang) -> String {
        let name = self.details["plugin"].as_str().unwrap_or_default();
        let kind = self.details["kind"].as_str().unwrap_or_default();
        let mut s = match lang {
            Lang::Zh => format!("插件 {name} 交接失败：{kind}"),
            _ => format!("Plugin {name} handoff failed: {kind}"),
        };
        for key in ["line", "key", "code", "reason", "conflict"] {
            if let Some(v) = self.details.get(key) {
                s.push_str(&format!("; {key}={v}"));
            }
        }
        s
    }
    pub(crate) fn code(&self) -> &'static str {
        if self.details["kind"] != "config" {
            return "plugin_failed";
        }
        match self.details["code"].as_str() {
            Some("config_unknown_key") => "config_unknown_key",
            Some("config_missing_key") => "config_missing_key",
            Some("config_conflict") => "config_conflict",
            Some("config_type") => "config_type",
            _ => "config_invalid_value",
        }
    }
    pub(crate) fn exit_code(&self) -> u8 {
        match self.details["kind"].as_str() {
            Some("config" | "blocked" | "invalid_reply") => 3,
            _ => 1,
        }
    }
}

impl From<Failure> for StartupError {
    fn from(e: Failure) -> Self {
        Self {
            name: e.details["plugin"].as_str().unwrap_or_default().to_owned(),
            fault: Fault::Plugin(Box::new(e)),
        }
    }
}

/// 交接成功后仅保留对外可见的身份与来源。stdin 的所有权留在服务主循环，
/// 它关闭就是常驻插件的退出通知；一次性插件则由独立的 wait 任务回收。
#[derive(Default)]
pub struct Session {
    pub plugins: Vec<Value>,
    pub sources: BTreeMap<String, String>,
    pipes: Vec<tokio::sync::oneshot::Sender<()>>,
}

pub fn source(entry: &PluginEntry) -> &'static str {
    if entry.global { "settings" } else { "config" }
}

/// 插件是受信任的本机程序，不是沙箱。允许显式脚本路径，但内联命令容易在
/// 查看配置时被忽略；只有单独的 home 设置可以按插件名跳过这一项检查。
pub(crate) fn program(
    entry: &PluginEntry,
    home: &Path,
    skip: bool,
) -> Result<std::path::PathBuf, Failure> {
    let path = aproxy_ipc::program::resolve(&entry.command, home, &entry.env)
        .filter(|p| p.is_file())
        .ok_or_else(|| Failure::new(&entry.name, "spawn"))?;
    let mut reason = None;
    if entry.args.iter().any(|s| s.contains('\0'))
        || entry
            .env
            .iter()
            .any(|(key, v)| key.is_empty() || key.contains(['=', '\0']) || v.contains('\0'))
    {
        reason = Some("invalid_argument");
    } else if !skip && inline_command(&path, &entry.args) {
        reason = Some("inline_command");
    }
    if let Some(reason) = reason {
        let mut e = Failure::new(&entry.name, "blocked");
        e.details["reason"] = json!(reason);
        return Err(e);
    }
    Ok(path)
}

fn inline_command(path: &Path, args: &[String]) -> bool {
    let stem = path
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase();
    args.iter().any(|arg| match stem.as_str() {
        "sh" | "bash" | "zsh" | "dash" | "fish" => {
            arg.starts_with('-') && !arg.starts_with("--") && arg.contains('c')
        }
        "powershell" | "pwsh" => matches!(
            arg.to_ascii_lowercase().as_str(),
            "-c" | "-command" | "-enc" | "-encodedcommand"
        ),
        "cmd" => arg.eq_ignore_ascii_case("/c") || arg.eq_ignore_ascii_case("/k"),
        _ => false,
    })
}

/// 手动检查时可选程序也必须答复。只做 hello，不向上游发送请求，不留驻 worker。
pub async fn probe_formats(config: &config::Config) -> Result<Vec<Value>, StartupError> {
    let state = crate::proxy::AppState::new(config.clone());
    let mut snapshots = Vec::new();
    for pool in state.formats.iter() {
        if let Err(fault) = pool.probe().await {
            let name = state.history.secrets().replace(&pool.entry.name);
            state.retire_formats().await;
            return Err(StartupError { name, fault });
        }
        snapshots.push(pool.snapshot().1);
    }
    state.retire_formats().await;
    Ok(snapshots)
}

/// 检查和预览使用空的实例标识、空的控制端点，不能误连上实际占有该端口的实例。
pub async fn preview(
    resolved: &mut Resolved,
    path: &Path,
    reason: &str,
) -> Result<Session, StartupError> {
    let record = InstanceRecord {
        pid: std::process::id(),
        start: aproxy_ipc::ledger::start_marker(std::process::id()).unwrap_or_default(),
        instance_id: String::new(),
        version: env!("CARGO_PKG_VERSION").into(),
        listen_addr: resolved.config.listen_addr.clone(),
        config_path: path.exists().then(|| path.display().to_string()),
        base_url: aproxy_ipc::redact::url(&resolved.config.base_url),
        started_at: crate::daemon::now_millis(),
        log_path: None,
        foreground: false,
        launch_reason: reason.into(),
        launch_note: String::new(),
    };
    handoff(resolved, &record, "").await
}

/// 只在服务进程占住端口之后调用；父进程的预检和静态配置读取不得触发插件。
pub async fn handoff(
    resolved: &mut Resolved,
    record: &InstanceRecord,
    endpoint: &str,
) -> Result<Session, StartupError> {
    let mut session = Session::default();
    let Some(mut input) = resolved.plugin_input.take() else {
        return Ok(session);
    };
    let home = aproxy_ipc::home::home();
    let entries = resolved.config.plugins.clone();
    let mut owners = BTreeMap::new();
    for (index, entry) in entries.iter().enumerate() {
        let skip = input.defaults.plugin_skip_checks.contains(&entry.name);
        let path = program(entry, &home, skip)?;
        let data = home.join("data").join("plugins").join(&entry.name);
        let dry = endpoint.is_empty();
        if !dry {
            std::fs::create_dir_all(&data).map_err(|_| Failure::new(&entry.name, "spawn"))?;
        }
        let (values, sources) = layer::projection(resolved, &owners);
        let exe = std::env::current_exe().map_err(|_| Failure::new(&entry.name, "spawn"))?;
        let request = json!({
            "v":1, "protocols":[1], "features":[], "mode":if dry {"dry_run"} else {"start"},
            "reason":record.launch_reason, "note":record.launch_note, "home":home.to_string_lossy(), "aproxy_exe":exe.to_string_lossy(),
            "plugin":{"name":entry.name, "source":source(entry), "data_dir":data.to_string_lossy()},
            "instance":record, "ipc":{"endpoint":endpoint, "protocols":[1]},
            "config":{"values":values, "sources":sources, "withheld":resolved.withheld},
        });
        let mut reply = protocol::exchange(
            entry,
            &path,
            &home,
            &request,
            resolved.config.known_secrets(),
            dry,
        )
        .await?;
        let keys = layer::apply(
            &mut input,
            resolved,
            &mut owners,
            entry,
            reply.layer,
            index + 1 == entries.len(),
        )?;
        if let Some((child, stdin)) = reply.pending.take() {
            session.pipes.push(child.accept(stdin));
        }
        tracing::info!(plugin=%entry.name, program=%reply.program, version=%reply.version, "Plugin handoff completed");
        session.plugins.push(json!({"name":entry.name,"source":source(entry),"program":reply.program,"version":reply.version,
            "status":"success","check":if skip {"skipped"} else {"passed"},"overrides":keys}));
    }
    session.sources = layer::projection(resolved, &owners).1;
    Ok(session)
}
