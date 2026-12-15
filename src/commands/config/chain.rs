//! 文件的静态链路。先得到一份脱敏事实，再选择终端排版或机器文档；不查询实例或握手。

use super::{mask_transform_args, print_doc, source_label, text};
use aproxy::cli::ConfigChain;
use aproxy::config::{
    self, Resolved, Source,
    file::*,
    resolve::{FileTrace, Layer, Withheld},
    view,
};
use aproxy_ipc::i18n::{Lang, current};
use clap::ValueEnum;
use serde::Serialize;
use serde_json::{Value, json};
use std::{collections::BTreeMap, path::Path};

/// 按 clap 接受的名字列出目录，不要求存在配置文件。
pub(crate) fn list_chains(json: bool) {
    let chains = ConfigChain::value_variants();
    if json {
        print_doc(
            json!({"chains": chains.iter().map(|c| json!({"name": c, "description": c.description(Lang::En)})).collect::<Vec<_>>() }),
        );
    } else {
        for chain in chains {
            let name = chain.to_possible_value().expect("visible chain");
            println!("{}: {}", name.get_name(), chain.description(current()));
        }
    }
}

/// 所有链与普通 show 使用相同的文件名、诊断与单文档边界。
fn document(chain: ConfigChain, path: &Path, resolved: &Resolved, mut doc: Value) {
    doc["chain"] = json!(chain);
    doc["file"] = path.display().to_string().into();
    doc["diagnostics"] = json!(resolved.diagnostics);
    print_doc(doc);
}

/// 事实中的字段名与枚举值就是配置或机器文档的拼法。把有顺序的条目逐行排版，
/// 让终端与 JSON 只消费同一份已经脱敏的内容，尤其不能在终端重读环境或规格。
fn facts(
    chain: ConfigChain,
    path: &Path,
    resolved: &Resolved,
    data: Value,
    note: &str,
    json: bool,
) {
    if json {
        return document(chain, path, resolved, data);
    }
    println!("{}", text::file(current(), path.display()));
    println!("{}", chain.description(current()));
    for (key, value) in data.as_object().expect("chain document") {
        if let Some(rows) = value
            .as_array()
            .filter(|a| a.first().is_some_and(Value::is_object))
        {
            println!("{key}:");
            for (i, row) in rows.iter().enumerate() {
                println!("  {}. {row}", i + 1);
            }
        } else {
            println!("{key} = {value}");
        }
    }
    println!("{note}");
}

/// 记录实际走过的分支，而不是拿最终文件名反推：别名、显式路径和默认值可能全指向同一文件。
#[derive(Clone, Copy, Serialize)]
#[serde(tag = "source", content = "alias", rename_all = "snake_case")]
pub(super) enum Selection<'a> {
    Alias(&'a str),
    Path,
    DefaultConfig,
    Home,
}

pub(super) fn source(
    path: &Path,
    resolved: &Resolved,
    selection: Selection<'_>,
    present: bool,
    json: bool,
) {
    let mut data = json!(selection);
    data["file_present"] = present.into();
    data["settings_file"] = aproxy::settings::settings_path()
        .display()
        .to_string()
        .into();
    facts(
        ConfigChain::Source,
        path,
        resolved,
        data,
        text::selection_order(current()),
        json,
    );
}

/// 只列实际解析命中的路径。不列整个 PATH、参数或环境值；显式路径尚不存在时也保留原解析结果。
pub(super) fn programs(path: &Path, resolved: &Resolved, json: bool) {
    let home = config::config_dir();
    let program = |name: &str, command: &str, env: &BTreeMap<String, String>| {
        let (chosen, shadowed) = aproxy_ipc::program::resolve_with_shadowed(command, &home, env);
        let display = |p: &std::path::PathBuf| p.display().to_string();
        json!({"name":name, "command":command, "resolved":chosen.as_ref().map(display),
            "is_file":chosen.is_some_and(|p|p.is_file()), "shadowed":shadowed.iter().map(display).collect::<Vec<_>>()})
    };
    let entries = resolved
        .config
        .formats
        .iter()
        .map(|e| program(&e.name, &e.command, &e.env))
        .collect::<Vec<_>>();
    let mut data = json!({"programs":entries});
    if !resolved.config.plugins.is_empty() {
        data["plugins"] = resolved
            .config
            .plugins
            .iter()
            .map(|e| {
                let mut item = program(&e.name, &e.command, &e.env);
                item["source"] = aproxy::plugin::source(e).into();
                item
            })
            .collect();
    }
    facts(
        ConfigChain::Programs,
        path,
        resolved,
        data,
        text::program_search(current()),
        json,
    );
}

/// 重启、restore 与看护者以每个端口的期望记录为准。同一文件可能有多份规格；
/// 不能用端口猜它们属于哪个文件，也不能把没有配置文件的规格挂到后来新建的默认文件上。
pub(super) fn spec(path: &Path, resolved: &Resolved, present: bool, json: bool) {
    use aproxy::{daemon, settings::path_match_key, spec};
    let key = path_match_key(&path.display().to_string());
    let listing = spec::list_restore_in(&daemon::run_dir());
    let mut records = Vec::new();
    for entry in listing.entries {
        let saved = entry.spec;
        let selected = match &saved.config_path {
            Some(file) => path_match_key(file) == key,
            None => !present,
        };
        if !selected {
            continue;
        }
        let cfg = &resolved.config;
        let overrides = &saved.overrides;
        let addr = overrides.listen_addr.as_deref().unwrap_or(&cfg.listen_addr);
        let pinned = saved.pinned_port.filter(|_| daemon::port_of(addr) == "0");
        let listen = pinned.map_or_else(
            || addr.to_owned(),
            |port| super::super::start::replace_port(addr, port),
        );
        let log_path = match overrides.log_file.as_ref().or(cfg.log_file.as_ref()) {
            Some(file) => crate::server::resolve_daemon_log_path(Some(file))
                .display()
                .to_string(),
            None => saved.log_path,
        };
        // 可复用的环境快照还包含 PATH 和带口令的代理地址，只展示设定或清除的变量名。
        let env = saved
            .env
            .iter()
            .map(|(k, v)| (k, v.is_some()))
            .collect::<BTreeMap<_, _>>();
        records.push(json!({"port":entry.port, "config_path":saved.config_path, "pinned_port":saved.pinned_port,
            "pinned_port_applied":pinned.is_some(), "listen_addr":listen, "log_path":log_path,
            "overrides":view::redacted(json!(overrides)), "environment_set":env}));
    }
    facts(
        ConfigChain::Spec,
        path,
        resolved,
        json!({"records":records, "unreadable_records_in_home":listing.unreadable.len(),
        "live_state_checked":false}),
        text::saved_specs(current()),
        json,
    );
}

/// 所有面向上游的阶段都按配置顺序执行。这里只能知道谁有机会改写，不能预测改写结果。
fn participants(resolved: &Resolved, stage: Stage) -> Vec<&str> {
    resolved
        .config
        .formats
        .iter()
        .filter(|e| e.has_stage(stage))
        .map(|e| e.name.as_str())
        .collect()
}

pub(super) fn network(path: &Path, resolved: &Resolved, trace: FileTrace, json: bool) {
    use aproxy_ipc::redact::url;
    let cfg = &resolved.config;
    let proxy_source = resolved.sources.get("proxy");
    let mut runtime = vec!["path_and_query", "final_url"];
    if aproxy::daemon::port_of(&cfg.listen_addr) == "0" {
        runtime.push("assigned_port");
    }
    if cfg.proxy.is_none() {
        runtime.push("proxy_selection");
    }
    // 显式代理会接管全部请求。环境模式下 URL 的选择和 NO_PROXY 绕行由 HTTP 客户端逐请求决定。
    let data = json!({
        "listen_addr":cfg.listen_addr,
        "allowed_hosts":cfg.allowed_hosts().iter().map(|v|url(v)).collect::<Vec<_>>(),
        "allowed_origins":cfg.allowed_origins().iter().map(|v|url(v)).collect::<Vec<_>>(),
        "request":participants(resolved,Stage::Request), "retry":participants(resolved,Stage::Retry),
        "proxy_source":proxy_source, "proxy":cfg.proxy.as_deref().map(url),
        "proxy_environment_names":trace.proxy_environment.keys().collect::<Vec<_>>(),
        "base_url":url(&cfg.base_url), "runtime":runtime,
    });
    facts(
        ConfigChain::Network,
        path,
        resolved,
        data,
        text::network_runtime(current()),
        json,
    );
}

/// 只记录头名和写入者。即使用户把凭据放进自定义的普通头名，也没有头值可回显。
/// “补缺”不能标成必然使用：还要看客户端是否已带上同名头，且程序随后可能再次改写。
pub(super) fn headers(path: &Path, resolved: &Resolved, json: bool) {
    let cfg = &resolved.config;
    let mut writes = BTreeMap::new();
    if cfg.api_key.is_some() {
        for name in ["authorization", "x-api-key"] {
            writes.insert(name.to_owned(), "api_key");
        }
    }
    for name in cfg.override_headers.keys() {
        writes.insert(name.to_ascii_lowercase(), "override_headers");
    }
    for name in cfg.extra_headers.keys() {
        writes
            .entry(name.to_ascii_lowercase())
            .or_insert("extra_headers");
    }
    let rows = writes
        .into_iter()
        .map(|(name, source)| {
            let action = if aproxy_ipc::redact::is_managed_request_header(&name) {
                "transport_managed"
            } else if source == "extra_headers" {
                "if_missing"
            } else {
                "replace"
            };
            json!({"name":name, "source":source, "action":action})
        })
        .collect::<Vec<_>>();
    let data = json!({"headers":rows,"request":participants(resolved,Stage::Request),
        "retry":participants(resolved,Stage::Retry), "keepalive_interval_secs":cfg.keepalive_interval_secs,
        "keepalive_trigger":cfg.keepalive_trigger().as_str(),
        "runtime":["client_headers","program_changes","accept_encoding","final_headers"]});
    facts(
        ConfigChain::Headers,
        path,
        resolved,
        data,
        text::headers_runtime(current()),
        json,
    );
}

/// 规则序号由原数组的位置决定，与日志里的 rule:N 对齐。退避样例调用运行时的计算，
/// 包括封顶为 0 和低于首段延迟的情况，不在展示端再写一份公式。
pub(super) fn retry(path: &Path, resolved: &Resolved, json: bool) {
    let cfg = &resolved.config;
    let cap = cfg.max_retry_backoff_secs;
    let delays = (1..=8)
        .map(|n| delay_for_attempt(n, cap).as_secs())
        .collect::<Vec<_>>();
    let data = json!({
        "delivery":if cfg.forward_only_enabled(){"forward"}else{"retry"},
        "delivery_programs":participants(resolved,Stage::Request), "decide":participants(resolved,Stage::Decide),
        "priority":["decide","retry.max_attempts","retry.rules","unlimited"],
        "rules":cfg.retry_rules, "first_match_wins":true, "rules_require_upstream_failure_response":true,
        "max_backoff_secs":cap,"first_delays_secs":delays,"builtin_retry_after":false,
    });
    facts(
        ConfigChain::Retry,
        path,
        resolved,
        data,
        text::retry_order(current()),
        json,
    );
}

#[derive(Serialize)]
struct KeyRow<'a> {
    key: String,
    value: Value,
    source: Option<Source>,
    shadowed: Vec<Layer>,
    instance_only: bool,
    withheld: Vec<&'a Withheld>,
    #[serde(skip_serializing_if = "Option::is_none")]
    environment: Option<&'a BTreeMap<String, String>>,
}

/// 标量与数组沿用 --effective 的阅读顺序；两张头表各自按头名展开，包括只出现在 withheld 的头。
fn key_order(values: &Value, resolved: &Resolved) -> Vec<String> {
    let mut keys: Vec<String> = [
        "base_url",
        "listen_addr",
        "api_key",
        "delivery",
        "max_request_mb",
        "max_response_mb",
        "disk_cache",
        "allowed_hosts",
        "allowed_origins",
        "log_file",
        "timeouts.connect_secs",
        "timeouts.first_byte_secs",
        "timeouts.read_idle_secs",
        "history.body_budget_mb",
        "keepalive.interval_secs",
        "keepalive.trigger",
        "keepalive.heartbeat",
        "retry.max_backoff_secs",
        "retry.rules",
        "format",
        "proxy",
        "proxy_username",
        "proxy_password",
    ]
    .into_iter()
    .map(str::to_owned)
    .collect();
    for table in ["extra_headers", "override_headers"] {
        let mut names: Vec<String> = values[table].as_object().unwrap().keys().cloned().collect();
        for item in &resolved.withheld {
            if let Some(parts) = config::parse_key_path(&item.key)
                && let [parent, header] = parts.as_slice()
                && parent.name == table
                && !names.iter().any(|n| n.eq_ignore_ascii_case(&header.name))
            {
                names.push(header.name.clone());
            }
        }
        names.sort();
        if names.is_empty() {
            keys.push(table.into());
        }
        keys.extend(
            names
                .into_iter()
                .map(|n| format!("{table}.{}", config::quote_key(&n))),
        );
    }
    if values.get("plugin").is_some() {
        keys.push("plugin".into());
    }
    keys
}

/// 首行是生效值；只有较低层实际设了该键时才有缩进的后续行。
pub(super) fn overrides(
    path: &Path,
    resolved: &Resolved,
    mut trace: FileTrace,
    file: Option<&Value>,
    json: bool,
) {
    let values = view::override_values(resolved, file);
    let rows: Vec<_> = key_order(&values, resolved)
        .into_iter()
        .map(|key| {
            let source = resolved.sources.get(&key).copied();
            let instance_only = matches!(key.as_str(), "listen_addr" | "log_file" | "format");
            KeyRow {
                value: view::get(&values, &key)
                    .expect("resolver key")
                    .cloned()
                    .unwrap_or_default(),
                instance_only,
                shadowed: if instance_only {
                    Vec::new()
                } else {
                    trace.shadowed.remove(&key).unwrap_or_default()
                },
                withheld: resolved
                    .withheld
                    .iter()
                    .filter(|w| w.key.eq_ignore_ascii_case(&key))
                    .collect(),
                environment: (source == Some(Source::Env)).then_some(&trace.proxy_environment),
                key,
                source,
            }
        })
        .collect();
    if json {
        document(
            ConfigChain::Overrides,
            path,
            resolved,
            json!({"start_options_included": false, "keys": rows}),
        );
        return;
    }
    let lang = current();
    println!("{}", text::file(lang, path.display()));
    println!("{}", text::chain_precedence(lang));
    for row in rows {
        let shown = if let Some(vars) = row.environment {
            json!(vars).to_string()
        } else if row.value.is_null() {
            text::unset(lang).into()
        } else {
            view::for_display(row.value).to_string()
        };
        let line = text::value(lang, &row.key, &shown, source_label(row.source));
        println!(
            "{line}{}",
            if row.instance_only {
                text::instance_only(lang)
            } else {
                ""
            }
        );
        for layer in row.shadowed {
            println!(
                "{}",
                text::lower_layer(
                    lang,
                    source_label(Some(layer.source)),
                    &view::for_display(layer.value).to_string()
                )
            );
        }
        for item in row.withheld {
            println!("  {}", text::withheld(lang));
            println!(
                "{}",
                text::targets(
                    lang,
                    &item.key,
                    &item.default_target,
                    if item.target.is_empty() {
                        text::unset(lang)
                    } else {
                        &item.target
                    }
                )
            );
        }
    }
}

/// 环境只暴露名字；只列偏离解析器默认值的超时与熔断参数。
fn entry_view(entry: &FormatEntry) -> Value {
    let mut out = json!({
        "name": entry.name, "command": entry.command, "args": mask_transform_args(&entry.args),
        "env_names": entry.env.keys().collect::<Vec<_>>(), "process": entry.process,
        "required": entry.required, "stages": entry.stages
    });
    for (key, value, default) in [
        (
            "worker_idle_secs",
            entry.worker_idle_secs,
            DEFAULT_FORMAT_WORKER_IDLE_SECS,
        ),
        (
            "timeout_secs",
            entry.timeout_secs,
            DEFAULT_FORMAT_TIMEOUT_SECS,
        ),
        (
            "decide_timeout_secs",
            entry.decide_timeout_secs,
            DEFAULT_FORMAT_DECIDE_TIMEOUT_SECS,
        ),
        (
            "breaker_failures",
            entry.breaker_failures.into(),
            DEFAULT_FORMAT_BREAKER_FAILURES.into(),
        ),
        (
            "breaker_cooldown_secs",
            entry.breaker_cooldown_secs,
            DEFAULT_FORMAT_BREAKER_COOLDOWN_SECS,
        ),
    ] {
        if value != default {
            out[key] = value.into();
        }
    }
    out
}

/// 配置文档、试运行和在线 IPC 已经各自提供了有序的 name 与 stages；三种出口
/// 共用方向规则，不靠重新读磁盘猜在线实例用的是哪份格式链。
pub(crate) fn stage_order(entries: &[Value]) -> BTreeMap<&'static str, Vec<&str>> {
    use Stage::*;
    [Request, Retry, Decide, Response, Stream, Heartbeat, Notify]
        .into_iter()
        .map(|stage| {
            let mut names = entries
                .iter()
                .filter(|e| {
                    e["stages"]
                        .as_array()
                        .is_some_and(|a| a.iter().any(|s| s == stage.as_str()))
                })
                .filter_map(|e| e["name"].as_str())
                .collect::<Vec<_>>();
            if matches!(stage, Response | Stream | Heartbeat) {
                names.reverse();
            }
            (stage.as_str(), names)
        })
        .collect()
}

pub(crate) fn print_stages(stages: &BTreeMap<&str, Vec<&str>>) {
    use Stage::*;
    let lang = current();
    let order = [Request, Retry, Decide, Response, Stream, Heartbeat, Notify];
    println!("{}", text::stage_order(lang));
    let mut idle = Vec::new();
    for stage in order.map(|s| s.as_str()) {
        let names = &stages[stage];
        if names.is_empty() {
            idle.push(stage);
        } else if stage == "notify" {
            println!("{}", text::observers(lang, &names.join(", ")));
        } else {
            println!("{stage}: {}", names.join(" → "));
        }
    }
    if !idle.is_empty() {
        println!("{}", text::no_stage_program(lang, &idle.join(", ")));
    }
}

/// 顺序和协议事实只算一次。notify 列的是观察者，不是一串传递内容的变换。
pub(super) fn formats(path: &Path, resolved: &Resolved, json: bool) {
    use Stage::*;
    let formats = &resolved.config.formats;
    let lang = current();
    if !json && formats.is_empty() {
        println!("{}", text::no_formats(lang));
        return;
    }
    let entries: Vec<_> = formats.iter().map(entry_view).collect();
    let stages = stage_order(&entries);
    let mut before_retry = Vec::new();
    let mut first_only = Vec::new();
    for entry in formats.iter().filter(|e| e.has_stage(Request)) {
        if entry.has_stage(Retry) {
            before_retry.push(entry.name.as_str());
        } else {
            first_only.push(entry.name.as_str());
        }
    }
    let optional: Vec<_> = formats
        .iter()
        .filter(|e| !e.required)
        .map(|e| e.name.as_str())
        .collect();
    let decisions = [
        ("delivery", &stages["request"]),
        ("decision", &stages["decide"]),
        ("reroute", &stages["decide"]),
    ];
    let last = ["request", "response", "stream"].map(|s| (s, stages[s].last().copied()));
    if json {
        document(
            ConfigChain::Formats,
            path,
            resolved,
            json!({
                "entries": entries, "stages": stages,
                "facts": {
                    "first_answer": decisions.into_iter().collect::<BTreeMap<_,_>>(),
                    "last_content": last.into_iter().collect::<BTreeMap<_,_>>(),
                    "request_on_retry": before_retry, "first_attempt_only": first_only,
                    "skip_on_failure_or_open_breaker": optional, "notify_observes_only": true
                },
                "not_known": ["content_effects", "final_protocol"],
                "observe_at": ["desktop_request_detail.protocol_path", "aproxy logs"]
            }),
        );
        return;
    }
    println!("{}", text::file(lang, path.display()));
    for entry in &entries {
        println!("{}", text::format_entry(lang, &entry["name"].to_string()));
        for (key, value) in entry.as_object().unwrap() {
            if key != "name" {
                println!("  {key} = {value}");
            }
        }
    }
    print_stages(&stages);
    let list = |names: &[&str]| {
        if names.is_empty() {
            "—".into()
        } else {
            names.join(" → ")
        }
    };
    for (field, names) in decisions {
        println!("{}", text::first_answer(lang, field, &list(names)));
    }
    for (stage, name) in last {
        if let Some(name) = name {
            println!(
                "{}",
                if stage == "request" {
                    text::last_upstream(lang, name)
                } else {
                    text::last_client(lang, stage, name)
                }
            );
        }
    }
    println!(
        "{}",
        text::retry_entries(lang, &list(&before_retry), &list(&first_only))
    );
    println!("{}", text::optional_entries(lang, &list(&optional)));
    println!("{}", text::format_limits(lang));
}
