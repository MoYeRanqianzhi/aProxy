//! 每个 home 一张独立的命令表。注册不改实例配置，也不靠 PATH 隐式发现第三方程序。
//! 每次调用重新检查内置名字，让升级后新增的内置命令立即取得优先权。
use super::{BTreeMap, Path};
use crate::config::file::valid_plugin_name;
use serde::{Deserialize, Serialize};
use std::{fs, io, path::PathBuf};

#[derive(Clone, Debug, Serialize, Deserialize, PartialEq, Eq)]
#[serde(deny_unknown_fields)]
pub struct Entry {
    pub plugin: String,
    pub program: PathBuf,
    pub args: Vec<String>,
}

pub fn path(home: &Path) -> PathBuf {
    home.join("data").join("plugin-commands.json")
}

pub fn read(home: &Path) -> io::Result<BTreeMap<String, Entry>> {
    match fs::read(path(home)) {
        Ok(bytes) => Ok(serde_json::from_slice(&bytes)?),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(BTreeMap::new()),
        Err(e) => Err(e),
    }
}

/// 显式包括别名、隐藏入口以及 clap 生成的 help，不能只检查用户看得到的命令。
pub fn available(tree: &clap::Command, name: &str) -> bool {
    valid_plugin_name(name) && tree.find_subcommand(name).is_none()
}

impl Entry {
    pub fn validate(&self) -> Result<(), &'static str> {
        if !valid_plugin_name(&self.plugin)
            || !self.program.is_absolute()
            || self.args.iter().any(|s| s.contains('\0'))
        {
            return Err("invalid_registration");
        }
        if !self.program.is_file() {
            return Err("program_not_found");
        }
        // 注册命令的参数在运行时还会追加用户输入，不允许宿主替插件启动 shell。
        let stem = self
            .program
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .to_ascii_lowercase();
        if matches!(
            stem.as_str(),
            "sh" | "bash" | "zsh" | "dash" | "fish" | "cmd" | "powershell" | "pwsh"
        ) || (cfg!(windows)
            && !self
                .program
                .extension()
                .is_some_and(|e| e.eq_ignore_ascii_case("exe")))
            || std::env::current_exe()
                .and_then(fs::canonicalize)
                .is_ok_and(|exe| fs::canonicalize(&self.program).is_ok_and(|p| p == exe))
        {
            return Err("invalid_program");
        }
        Ok(())
    }
}

/// 注册完全相同的命令是幂等操作。并发启动不会相互覆盖；更换程序须先显式注销。
pub fn update(home: &Path, name: &str, new: Option<Entry>) -> Result<bool, &'static str> {
    if !valid_plugin_name(name) {
        return Err("invalid_name");
    }
    if let Some(entry) = &new {
        if !available(&crate::cli::command_tree(), name) {
            return Err("builtin_command");
        }
        entry.validate()?;
    }
    let target = path(home);
    fs::create_dir_all(target.parent().unwrap()).map_err(|_| "registry_write")?;
    let _lock = crate::config::edit::lock(home).map_err(|_| "registry_lock")?;
    let mut commands = read(home).map_err(|_| "registry_read")?;
    if commands.get(name) == new.as_ref() {
        return Ok(false);
    }
    if let Some(entry) = new {
        if commands.insert(name.to_owned(), entry).is_some() {
            return Err("already_registered");
        }
    } else {
        commands.remove(name);
    }
    let bytes = serde_json::to_vec_pretty(&commands).map_err(|_| "invalid_registration")?;
    crate::fsx::write_atomic_private(&target, &bytes).map_err(|_| "registry_write")?;
    Ok(true)
}
