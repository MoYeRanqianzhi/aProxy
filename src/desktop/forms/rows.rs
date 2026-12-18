//! 有序配置表的局部编辑。窗口只看到脱敏投影，不能拿显示值重建整条规则或程序；
//! 下标跟着原条目走，写入时从文件（或继承的规则）取出原表，再改用户动过的列。
use super::{
    DesktopHome, FORMAT_KEYS, Fault, Layers, R, RULE_KEYS, RowPatch, SafeUint, at, config, marked,
};
use serde_json::Value;
use std::path::Path;
use toml_edit::{Array, ArrayOfTables, DocumentMut, Item, Table, TableLike, Value as Toml};

/// 只比较这个数组，不因别的键改动而覆盖或拒绝用户的编辑。即使窗口看到的两行完全一样，
/// 隐藏值变化或来源由全局变为文件也不能再用旧下标。带密钥的摘要只在本窗口内有效。
pub(super) fn revision(
    host: &DesktopHome,
    path: &Path,
    key: &str,
    resolved: &config::Resolved,
    value: &Value,
) -> String {
    host.token(
        &serde_json::to_vec(&(
            path.as_os_str().as_encoded_bytes(),
            key,
            resolved.sources.get(key),
            value,
        ))
        .expect("configuration serializes"),
    )
}

/// 错误配置里的值、路径、动态键名都不能回显。固定的表名、下标与列名不含用户输入，
/// 留下它们才能从校验对话框找到是哪条规则的正则或哪个程序的阶段有误。
pub(super) fn validation_issues(ds: &[aproxy_ipc::diag::Diagnostic]) -> Vec<super::Issue> {
    let mut result = super::issues(ds, None);
    for (issue, diagnostic) in result.iter_mut().zip(ds) {
        let Some(key) = diagnostic.key.as_deref() else {
            continue;
        };
        if super::CONFIG_KEYS.contains(&key) {
            issue.key = Some(key.to_owned());
            continue;
        }
        let Some((list, tail)) = key.split_once('[') else {
            continue;
        };
        let columns = match list {
            "format" => FORMAT_KEYS,
            "plugin" => super::PLUGIN_KEYS,
            "retry.rules" => RULE_KEYS,
            _ => continue,
        };
        if let Some((index, column)) = tail.split_once(']')
            && let Ok(index) = index.parse::<usize>()
        {
            let column = column.strip_prefix('.').filter(|c| columns.contains(c));
            let mut label = format!("{list}[{index}]");
            if let Some(name) = column {
                label.push('.');
                label.push_str(name);
            }
            issue.key = Some(label);
        }
    }
    result
}

pub(super) fn apply(
    host: &DesktopHome,
    path: &Path,
    old: Option<&str>,
    layers: &Layers,
    key: &str,
    expected: &str,
    rows: &[RowPatch],
) -> R<ArrayOfTables> {
    let resolved = layers.resolve(path, old);
    let file = old.and_then(config::view::file_value);
    let doc = super::editable_doc(&resolved, file.as_ref());
    let value = at(&doc, key);
    if revision(host, path, key, &resolved, value) != expected {
        return Err(Fault::DesktopChanged {});
    }
    // TOML 的 [[x]] 与 x = [{...}] 都能读。只有文件没写时才从生效值建表；
    // 继承的规则在用户真正编辑这份列表时才会成为本地覆盖。
    let document = old.and_then(|text| text.parse::<DocumentMut>().ok());
    let local = document.as_ref().and_then(|doc| {
        key.split('.')
            .try_fold(doc.as_item(), |item, k| item.get(k))
    });
    let original = local
        .cloned()
        .or_else(|| config::view::json_to_toml(value).map(Item::Value));
    let mut source: Vec<_> = original
        .and_then(|item| item.into_array_of_tables().ok())
        .unwrap_or_default()
        .into_iter()
        .map(Some)
        .collect();
    if value.as_array().is_none_or(|v| v.len() != source.len()) {
        return Err(Fault::DesktopChanged {});
    }
    let position = source
        .first()
        .and_then(Option::as_ref)
        .and_then(Table::position);
    let columns = match key {
        "format" => FORMAT_KEYS,
        "plugin" => super::PLUGIN_KEYS,
        _ => RULE_KEYS,
    };
    let mut result = ArrayOfTables::new();
    for patch in rows {
        let mut row = match patch.from {
            Some(index) => source
                .get_mut(index)
                .and_then(Option::take)
                .ok_or(Fault::DesktopBadInput {})?,
            None => Table::new(),
        };
        for (name, change) in &patch.fields {
            if !columns.contains(&name.as_str()) {
                return Err(Fault::DesktopBadInput {});
            }
            if change.is_null() {
                row.remove(name);
            } else if name == "env" {
                // 环境变量名是字面量（包括点号），绝不按 TOML 键路径拆分。
                let env = row
                    .entry("env")
                    .or_insert(Item::Value(Toml::InlineTable(Default::default())))
                    .as_table_like_mut()
                    .ok_or(Fault::DesktopBadInput {})?;
                for (var, value) in change.as_object().ok_or(Fault::DesktopBadInput {})? {
                    if marked(var) {
                        return Err(Fault::DesktopBadInput {});
                    }
                    if value.is_null() {
                        env.remove(var);
                    } else {
                        replace(env, var, text(value)?);
                    }
                }
            } else {
                let new = match name.as_str() {
                    "args" => arguments(row.get(name).and_then(Item::as_array), change)?,
                    "stages" | "status" => {
                        let mut array = Array::new();
                        for item in change.as_array().ok_or(Fault::DesktopBadInput {})? {
                            array.push(if name == "status" {
                                number(item)?
                            } else {
                                text(item)?
                            });
                        }
                        Toml::Array(array)
                    }
                    "required" => change.as_bool().ok_or(Fault::DesktopBadInput {})?.into(),
                    "path" | "body" | "name" | "command" | "process" => text(change)?,
                    _ => number(change)?,
                };
                replace(&mut row, name, new);
            }
        }
        // toml_edit 输出时按原文位置稳定排序。整组用同一位置，避免排序失效，或让
        // [format.env] 仍留在原位置、变成另一个程序的环境变量。
        row.set_position(position);
        if let Some(env) = row.get_mut("env").and_then(Item::as_table_mut) {
            env.set_position(position);
        }
        result.push(row);
    }
    Ok(result)
}

fn replace(table: &mut dyn TableLike, name: &str, mut new: Toml) {
    if let Some(Item::Value(old)) = table.get_mut(name) {
        *new.decor_mut() = old.decor().clone();
        *old = new;
    } else {
        table.insert(name, Item::Value(new));
    }
}

fn text(value: &Value) -> R<Toml> {
    let s = value
        .as_str()
        .filter(|s| !marked(s))
        .ok_or(Fault::DesktopBadInput {})?;
    Ok(config::edit::one_line(s.into()))
}

fn number(value: &Value) -> R<Toml> {
    let n = value
        .as_u64()
        .filter(|n| *n <= SafeUint::MAX)
        .ok_or(Fault::DesktopBadInput {})?;
    Ok((n as i64).into())
}

/// 一个参数是新字符串或 {keep: 原下标}。不能把被隐藏的旗标操作数单独移出旗标后面，
/// 否则下次打开表单时它就从密钥变成了明文。完整的旗标和值可以一起移动。
fn arguments(old: Option<&Array>, change: &Value) -> R<Toml> {
    let mut operand = false;
    let mut source: Vec<_> = old
        .into_iter()
        .flatten()
        .map(|arg| {
            let hidden = arg
                .as_str()
                .is_some_and(|s| super::secret_arg(s, &mut operand));
            Some((arg, hidden))
        })
        .collect();
    let mut result = Array::new();
    let mut operand = false;
    for item in change.as_array().ok_or(Fault::DesktopBadInput {})? {
        if let Some(reference) = item.as_object().filter(|o| o.len() == 1) {
            let index = reference
                .get("keep")
                .and_then(Value::as_u64)
                .and_then(|n| usize::try_from(n).ok())
                .ok_or(Fault::DesktopBadInput {})?;
            let (arg, hidden) = source
                .get_mut(index)
                .and_then(Option::take)
                .ok_or(Fault::DesktopBadInput {})?;
            let still_hidden = arg
                .as_str()
                .is_some_and(|s| super::secret_arg(s, &mut operand));
            if hidden && !still_hidden {
                return Err(Fault::DesktopBadInput {});
            }
            result.push(arg.clone());
        } else {
            let new = text(item)?;
            super::secret_arg(new.as_str().expect("text is a TOML string"), &mut operand);
            result.push(new);
        }
    }
    Ok(Toml::Array(result))
}
