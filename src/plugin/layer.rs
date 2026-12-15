//! 交接只投影生效值；重算则从原始文件层出发。尤其不能把来自 settings 的凭据
//! 展平到文件层，否则后面的插件切换目标时会把原目标的凭据一起带过去。
use super::{BTreeMap, Failure, PluginEntry, Resolved, Value, config, json};
use config::{resolve::PluginInput, view};

type Sources = BTreeMap<String, String>;

pub(super) fn projection(resolved: &Resolved, owners: &Sources) -> (Value, Sources) {
    let cfg = &resolved.config;
    let mut values = view::effective_value(resolved, None);
    values["format"] = json!(cfg.formats);
    values["plugin"] = json!(cfg.plugins);
    let mut sources: Sources =
        serde_json::from_value(json!(resolved.sources)).expect("source names are strings");
    for key in [
        "base_url",
        "api_key",
        "proxy",
        "proxy_username",
        "proxy_password",
        "log_file",
    ] {
        if values.get(key).is_none() {
            values[key] = Value::Null;
        }
        sources
            .entry(key.to_owned())
            .or_insert_with(|| "unset".into());
    }
    for item in &cfg.formats {
        sources.insert(format!("format.{}", item.name), "toml".into());
    }
    for item in &cfg.plugins {
        sources.insert(
            format!("plugin.{}", item.name),
            if item.global { "settings" } else { "toml" }.into(),
        );
    }
    sources.extend(owners.clone());
    let mut values = view::redacted(values);
    // 在协议里只传「已设置」，不给其他程序预览用的密钥首尾提示。
    fn mask(v: &mut Value) {
        match v {
            Value::Object(m) if m.get("secret") == Some(&Value::Bool(true)) => {
                *v = json!({"secret":true})
            }
            Value::Object(m) => m.values_mut().for_each(mask),
            Value::Array(a) => a.iter_mut().for_each(mask),
            _ => {}
        }
    }
    mask(&mut values);
    for key in ["format", "plugin"] {
        for item in values[key].as_array_mut().into_iter().flatten() {
            for arg in item["args"].as_array_mut().into_iter().flatten() {
                if let Some(s) = arg.as_str() {
                    if s.split_once('=').is_some_and(|(k, _)| {
                        config::SECRET_ARG_FLAGS
                            .iter()
                            .any(|f| k.eq_ignore_ascii_case(f))
                    }) {
                        *arg = json!({"secret":true});
                    } else {
                        *arg = Value::String(aproxy_ipc::redact::url(s));
                    }
                }
            }
        }
    }
    (values, sources)
}

/// `keep` 取原始条目，不信任脱敏视图；新条目的来源由本层决定，不能靠斜杠猜。
fn formats(
    entry: &PluginEntry,
    resolved: &Resolved,
    value: &mut Value,
    owners: &mut Sources,
) -> Result<(), Failure> {
    let fail = |i| Failure::config(&entry.name, &format!("format[{i}].name"), "config_conflict");
    let Some(rows) = value.as_array_mut() else {
        return Err(Failure::config(&entry.name, "format", "config_type"));
    };
    let prefix = format!("{}/", entry.name);
    let mut used = BTreeMap::new();
    for (i, row) in rows.iter_mut().enumerate() {
        let (name, source) = if let Some(keep) = row.get("keep") {
            let key = keep
                .as_str()
                .filter(|_| row.as_object().is_some_and(|r| r.len() == 1))
                .ok_or_else(|| fail(i))?;
            let original = resolved
                .config
                .formats
                .iter()
                .find(|f| f.name == key)
                .ok_or_else(|| fail(i))?;
            let source = owners
                .get(&format!("format.{key}"))
                .cloned()
                .unwrap_or_else(|| "toml".into());
            *row = json!(original);
            (original.name.clone(), source)
        } else {
            let key = row
                .get("name")
                .and_then(Value::as_str)
                .ok_or_else(|| fail(i))?;
            if !key
                .strip_prefix(&prefix)
                .is_some_and(|s| !s.trim().is_empty() && s == s.trim())
            {
                return Err(fail(i));
            }
            (key.to_owned(), format!("plugin:{}", entry.name))
        };
        if let Some((first, prior)) = used.get(&name) {
            let mut error = fail(i);
            let safe = resolved.config.known_secrets().replace(&name);
            error.details["conflict"] = json!({"name":safe.chars().take(128).collect::<String>(),
                "first":{"index":first,"source":prior},"second":{"index":i,"source":source}});
            return Err(error);
        }
        used.insert(name, (i, source));
    }
    // 整张新列表校验完再替换来源，避免先出现的新条目覆盖后面 keep 所指的原始来源。
    owners.retain(|k, _| !k.starts_with("format."));
    for (name, (_, source)) in used {
        owners.insert(format!("format.{name}"), source);
    }
    Ok(())
}

pub(super) fn apply(
    input: &mut PluginInput,
    resolved: &mut Resolved,
    owners: &mut Sources,
    entry: &PluginEntry,
    layer: Value,
    last: bool,
) -> Result<Vec<String>, Failure> {
    let Value::Object(changes) = layer else {
        return Err(Failure::invalid(&entry.name, 2));
    };
    let mut keys = Vec::new();
    for (key, mut value) in changes {
        match key.as_str() {
            "plugin" | "listen_addr" | "log_file" => {
                return Err(Failure::config(&entry.name, &key, "config_conflict"));
            }
            "format" => formats(entry, resolved, &mut value, owners)?,
            // 命令行层只提供这三种可由插件覆盖的值。别把它写回可重用的 spec。
            "proxy" => input.overrides.proxy = None,
            "api_key" => input.overrides.api_key = None,
            "base_url" => input.overrides.base_url = None,
            "timeouts" | "retry" | "history" | "keepalive" | "extra_headers"
            | "override_headers"
                if value.is_object() =>
            {
                let headers = key.ends_with("_headers");
                for (column, v) in value.as_object().unwrap() {
                    let path = format!("{key}.{}", config::quote_key(column));
                    if headers {
                        if let Some(old) = input.file[&key].as_object_mut() {
                            old.retain(|h, _| !h.eq_ignore_ascii_case(column));
                        }
                        owners.retain(|k, _| !k.eq_ignore_ascii_case(&path));
                    }
                    input.file[&key][column] = v.clone();
                    keys.push(path);
                }
                continue;
            }
            _ => {}
        }
        input.file[&key] = value;
        keys.push(key);
    }
    let text = view::to_document(&input.file);
    let mut next = config::resolve::resolve_text(
        Some(&text),
        &input.path,
        &input.overrides,
        &input.defaults,
        input.env_proxy,
    );
    if let Some(d) = next
        .errors()
        .find(|d| last || d.code != "config_missing_key" || d.key.as_deref() != Some("base_url"))
    {
        let key = d.key.as_deref().unwrap_or("config");
        let safe = if d.code == "config_unknown_key" {
            "config"
        } else {
            key
        };
        return Err(Failure::config(&entry.name, safe, d.code));
    }
    for key in &keys {
        owners.insert(key.clone(), format!("plugin:{}", entry.name));
    }
    if let Some(s) = resolved.sources.get("plugin") {
        next.sources.insert("plugin".into(), *s);
    }
    // 自动分配的端口在重拉规格中已钉住。重新解析文件会得到原先的 :0，
    // 这里沿用已经绑定的配置值，不能让后续插件看到另一份监听配置。
    next.config
        .listen_addr
        .clone_from(&resolved.config.listen_addr);
    next.config.plugins = std::mem::take(&mut resolved.config.plugins);
    *resolved = next;
    Ok(keys)
}
