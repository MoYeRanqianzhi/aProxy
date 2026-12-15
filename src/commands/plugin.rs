//! 命令登记与终端入口分开：管理命令按正常 CLI 语义输出文档，插件本身则独占
//! 终端、参数与退出码。即使参数里写着 --help 或 --json，也不交给宿主解析。
use aproxy::{
    cli::PluginCmd,
    plugin::registry::{self, Entry},
};
use aproxy_ipc::i18n::{Lang, current};
use serde_json::json;
use std::{
    path::Path,
    process::{Command, ExitCode},
};

pub(crate) fn dispatch(tree: &mut clap::Command) -> Option<ExitCode> {
    let mut args = std::env::args_os().skip(1);
    let first = args.next()?;
    let name = first.to_str()?;
    let help = matches!(name, "--help" | "-h") || (name == "help" && args.len() == 0);
    if !help && !registry::available(tree, name) {
        return None;
    }
    let home = aproxy_ipc::home::resolve_home().ok()?;
    let mut commands = registry::read(&home).ok()?;
    if help {
        let names = commands
            .keys()
            .filter(|n| registry::available(tree, n))
            .cloned()
            .collect::<Vec<_>>();
        if !names.is_empty() {
            let title = if current() == Lang::Zh {
                "第三方插件命令"
            } else {
                "Third-party plugin commands"
            };
            let footer = tree
                .get_after_help()
                .map(ToString::to_string)
                .unwrap_or_default();
            *tree = std::mem::take(tree)
                .after_help(format!("{title}: {}\n\n{footer}", names.join(", ")));
        }
        return None;
    }
    let entry = commands.remove(name)?;
    if let Err(reason) = entry.validate() {
        eprintln!("aproxy {name}: {reason} (aproxy plugin list)");
        return Some(ExitCode::FAILURE);
    }
    let mut command = Command::new(entry.program);
    command
        .args(entry.args)
        .args(args)
        .env(aproxy_ipc::home::HOME_ENV, home);
    #[cfg(unix)]
    let error = std::os::unix::process::CommandExt::exec(&mut command);
    #[cfg(windows)]
    let error = match command.status() {
        Ok(status) => std::process::exit(status.code().unwrap_or(1)),
        Err(error) => error,
    };
    eprintln!("aproxy {name}: {error}");
    Some(ExitCode::FAILURE)
}

pub(crate) fn manage(home: &Path, cmd: PluginCmd, json: bool) {
    let fail = |reason: &str| -> ! {
        super::Failure::rendered(
            "command_failed",
            |lang| match lang {
                Lang::Zh => format!("插件命令登记失败：{reason}"),
                _ => format!("Plugin command registry: {reason}"),
            },
            json!({"reason":reason}),
        )
        .exit(json)
    };
    let (name, entry) = match cmd {
        PluginCmd::List => {
            let tree = aproxy::cli::command_tree();
            let commands = registry::read(home).unwrap_or_else(|_| fail("registry_read"));
            let mut rows = Vec::new();
            for (name, entry) in commands {
                let status = if registry::available(&tree, &name) {
                    entry.validate().err().unwrap_or("available")
                } else {
                    "builtin_command"
                };
                if !json {
                    println!(
                        "{}  {}  {}  [{}]",
                        json!(name),
                        json!(entry.plugin),
                        json!(entry.program),
                        status
                    );
                }
                rows.push(json!({"name":name,"plugin":entry.plugin,"program":entry.program,"status":status}));
            }
            if json {
                super::print_doc(json!({"commands":rows}));
            }
            return;
        }
        PluginCmd::Register {
            name,
            plugin,
            program,
            args,
        } => (
            name,
            Some(Entry {
                plugin,
                program,
                args,
            }),
        ),
        PluginCmd::Unregister { name } => (name, None),
    };
    let registered = entry.is_some();
    let changed = registry::update(home, &name, entry).unwrap_or_else(|reason| fail(reason));
    if json {
        super::print_doc(json!({"name":name,"changed":changed,"registered":registered}));
    } else {
        println!("aproxy {name}: registered={registered}");
    }
}
