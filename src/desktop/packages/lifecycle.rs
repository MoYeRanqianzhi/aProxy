//! 包目录、安装来源与窗口设置在同一把锁里一起提交。旧目录在元数据写完前保留，失败才有东西可恢复。
use super::*;
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::sync::atomic::Ordering;
#[derive(Clone, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
struct Record {
    installed_at: u64,
    source: PackageSource,
    github: Option<GithubFacts>,
    kind: Option<PackageKind>,
    // 没有内容凭据的旧记录也能读取，但不能证明磁盘上的包来自哪次安装。
    #[serde(default, skip_serializing_if = "Option::is_none")]
    version: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    tree_sha256: Option<String>,
}
#[derive(Serialize, Deserialize)]
struct Records {
    version: u8,
    packages: BTreeMap<String, Record>,
}
struct Ledger {
    path: PathBuf,
    records: Records,
}
impl Ledger {
    fn read(store: &Store) -> R<Self> {
        let path = store.dir.join("packages.json");
        safe(&path, StateFile::Packages, false)?;
        let original = match fs::File::open(&path) {
            Ok(f) => match read_bound(f, 32 << 20, "records-bytes", None) {
                Ok(bytes) => Some(bytes),
                Err(Fault::DesktopPackage(issue)) if issue.reason == "limit" => None,
                Err(e) => return Err(e),
            },
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => None,
            Err(_) => return Err(bad("io", None)),
        };
        let records = original
            .as_deref()
            .and_then(|b| serde_json::from_slice::<Records>(b).ok())
            .filter(|v| v.version == 1)
            .unwrap_or_else(|| Records {
                version: 1,
                packages: BTreeMap::new(),
            });
        Ok(Self { path, records })
    }
    // 先写至多 1 MiB 的用户文档；来源记录损坏或太大也无需读入内存备份。
    fn commit(&self, store: &Store, toml: Option<&DesktopToml>) -> R<()> {
        let bytes = serde_json::to_vec(&self.records).map_err(|_| bad("io", None))?;
        if bytes.len() > 32 << 20 {
            return Err(limit("records-bytes", 32 << 20, None));
        }
        if let Some(doc) = toml {
            doc.save(store)?;
        }
        if crate::fsx::write_atomic_private(&self.path, &bytes).is_err() {
            if let Some(doc) = toml {
                doc.restore(store).map_err(|_| bad("rollback", None))?;
            }
            return Err(bad("io", None));
        }
        Ok(())
    }
}
fn known(id: &str) -> R<()> {
    if preferences::package_id(id) {
        Ok(())
    } else {
        Err(Fault::DesktopBadInput {})
    }
}
fn data_path(store: &Store, id: &str) -> R<PathBuf> {
    known(id)?;
    let root = store.dir.join("extension-data");
    safe(&root, StateFile::Packages, true)?;
    let d = root.join(id);
    safe(&d, StateFile::Packages, true)?;
    Ok(d)
}
fn data_bytes(store: &Store, id: &str) -> R<u64> {
    let p = data_path(store, id)?;
    if !p.try_exists().map_err(|_| bad("io", None))? {
        return Ok(0);
    }
    let mut dirs = vec![Dir::open(&p).map_err(|e| file_error(e, None))?];
    let mut total = 0u64;
    while let Some(d) = dirs.pop() {
        for name in d.names().map_err(|e| file_error(e, None))? {
            match d.node(&name) {
                Ok(Some(Node::Dir(child))) => dirs.push(child),
                Ok(Some(Node::File(f))) => {
                    total = total.saturating_add(f.metadata().map_err(|_| bad("io", None))?.len())
                }
                Err(Why::Io) => return Err(bad("io", None)),
                _ => (),
            }
        }
    }
    Ok(total.min(SafeUint::MAX))
}
/// 对排序后的目录与文件做有边界的编码：名字和内容都带长度，目录边界也入摘要。
/// 用已打开的父目录逐级读，不能让安装目录里的链接把核对扩展到包外。
fn tree_sha256(dir: &Dir) -> R<String> {
    fn visit(dir: &Dir, prefix: &str, digest: &mut Sha256, total: &mut u64) -> R<()> {
        for name in dir.names().map_err(|e| file_error(e, None))? {
            let name = name.to_str().ok_or_else(|| bad("path", None))?;
            let path = format!("{prefix}{name}");
            if !valid_path(&path) {
                return Err(bad("path", Some(&path)));
            }
            let node = dir
                .node(name)
                .map_err(|e| file_error(e, Some(&path)))?
                .ok_or_else(|| bad("missing", Some(&path)))?;
            digest.update((name.len() as u64).to_le_bytes());
            digest.update(name.as_bytes());
            match node {
                Node::Dir(child) => {
                    digest.update(b"d");
                    visit(&child, &format!("{path}/"), digest, total)?;
                }
                Node::File(mut f) => {
                    digest.update(b"f");
                    let bytes = f.metadata().map_err(|_| bad("io", Some(&path)))?.len();
                    if bytes > FILE {
                        return Err(limit("file-bytes", FILE, Some(&path)));
                    }
                    *total += bytes;
                    if *total > TOTAL {
                        return Err(limit("total-bytes", TOTAL, Some(&path)));
                    }
                    digest.update(bytes.to_le_bytes());
                    let mut remaining = bytes;
                    let mut buffer = [0u8; 16 << 10];
                    while remaining != 0 {
                        let n = remaining.min(buffer.len() as u64) as usize;
                        f.read_exact(&mut buffer[..n])
                            .map_err(|_| bad("io", Some(&path)))?;
                        digest.update(&buffer[..n]);
                        remaining -= n as u64;
                    }
                    if f.read(&mut buffer[..1])
                        .map_err(|_| bad("io", Some(&path)))?
                        != 0
                    {
                        return Err(bad("changed", Some(&path)));
                    }
                }
            }
        }
        // 长度为零表示退出目录，不可能与实际名字混淆。
        digest.update(0u64.to_le_bytes());
        Ok(())
    }

    let mut digest = Sha256::new();
    visit(dir, "", &mut digest, &mut 0)?;
    Ok(digest
        .finalize()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect())
}

fn inspect(
    dir: &Dir,
    id: &str,
    record: Option<&Record>,
    enabled: &[String],
    size: u64,
) -> PackageEntry {
    let mut kind = PackageKind::Extension;
    let result = (|| {
        let m = installed_manifest(dir, id)?;
        kind = m.kind;
        let theme = match kind {
            PackageKind::Extension => {
                let f = file(dir, "main.mjs")?;
                let b = read_bound(f, FILE, "file-bytes", Some("main.mjs"))?;
                if std::str::from_utf8(&b).is_err() || b.contains(&0) {
                    return Err(bad("text", Some("main.mjs")));
                }
                None
            }
            PackageKind::Theme => Some(
                manifest::object(
                    &read_bound(
                        file(dir, "theme.json")?,
                        JSON,
                        "json-bytes",
                        Some("theme.json"),
                    )?,
                    128,
                )
                .ok_or_else(|| bad("json", Some("theme.json")))?,
            ),
        };
        Ok((m, theme))
    })();
    let (manifest, theme, issue) = match result {
        Ok((m, t)) => (Some(m), t, None),
        Err(Fault::DesktopPackage(i)) => (
            None,
            None,
            Some(EntryIssue {
                reason: if i.reason == "io" {
                    "io"
                } else if i.path.as_deref() == Some("manifest.json") {
                    "manifest"
                } else {
                    "entry"
                },
            }),
        ),
        Err(_) => unreachable!(),
    };
    let record = record.filter(|r| {
        manifest
            .as_ref()
            .is_some_and(|m| r.version.as_ref() == Some(&m.version))
            && r.tree_sha256
                .as_ref()
                .is_some_and(|expected| tree_sha256(dir).is_ok_and(|current| &current == expected))
    });
    PackageEntry {
        kind,
        id: id.into(),
        enabled: manifest.is_some()
            && kind == PackageKind::Extension
            && enabled.iter().any(|x| x == id),
        manifest,
        theme,
        issue,
        installed_at: record.map(|r| r.installed_at),
        source: record.map(|r| r.source.clone()),
        github: record.and_then(|r| r.github.clone()),
        data_bytes: size,
    }
}
/// 只打开合法且已安装的包目录，把链接与内部暂存名字挡在数据操作之外。
pub(super) fn read_dir_id(store: &Store, id: &str) -> R<Dir> {
    known(id)?;
    let base = Dir::open(&root(store)?).map_err(|e| file_error(e, None))?;
    match base.node(id).map_err(|e| file_error(e, None))? {
        Some(Node::Dir(d)) => Ok(d),
        _ => Err(bad("not-installed", None)),
    }
}
fn remove_later(p: &Path) {
    if let Err(e) = fs::remove_dir_all(p) {
        tracing::warn!(error=%e,"Could not remove retired package directory");
    }
}
fn rename(a: &Path, b: &Path) -> R<()> {
    fs::rename(a, b).map_err(|_| bad("io", None))
}
/// 首次枚举时收走进程崩溃留下的内部目录；先检查后列出的窗口仍然拥有自己的暂存令牌。
pub(super) fn list(host: &DesktopHome, store: &Store) -> R<Vec<PackageEntry>> {
    let path = root(store)?;
    let mut out = Vec::new();
    if !path.try_exists().map_err(|_| bad("io", None))? {
        host.listed.store(true, Ordering::Relaxed);
        return Ok(out);
    }
    let first = !host.listed.load(Ordering::Relaxed);
    let live = host
        .package
        .lock()
        .unwrap()
        .as_ref()
        .map(|p| p.stage.path().to_owned());
    let base = Dir::open(&path).map_err(|e| file_error(e, None))?;
    let records = Ledger::read(store)?;
    let (_, enabled, _) = DesktopToml::read(store)
        .map_err(Fault::DesktopToml)?
        .preferences();
    for n in base.names().map_err(|e| file_error(e, None))? {
        let Some(id) = n.to_str() else { continue };
        if first && (id.starts_with(".staging-") || id.starts_with(".old-")) {
            let p = path.join(id);
            if Some(&p) != live.as_ref() && safe(&p, StateFile::Packages, true).is_ok() {
                remove_later(&p)
            }
            continue;
        }
        if !preferences::package_id(id) {
            continue;
        }
        if let Some(Node::Dir(d)) = match base.node(id) {
            Ok(n) => n,
            Err(Why::Link | Why::FileType) => None,
            Err(e) => return Err(file_error(e, None)),
        } {
            out.push(inspect(
                &d,
                id,
                records.records.packages.get(id),
                &enabled,
                data_bytes(store, id)?,
            ));
        }
    }
    host.listed.store(true, Ordering::Relaxed);
    out.sort_by(|a, b| a.id.cmp(&b.id));
    Ok(out)
}
/// 只交付检查时那份副本；任意失败不会把别的待安装操作当作同一次确认。
pub(super) fn install(
    host: &DesktopHome,
    store: &Store,
    token: &str,
    enable: bool,
) -> R<PackageEntry> {
    let mut guard = host.package.lock().unwrap();
    current(&mut guard, token, Instant::now())?;
    let pending = guard.take().unwrap();
    let c = pending.check;
    let id = &c.manifest.id;
    let kind = c.manifest.kind;
    let path = root(store)?;
    let dest = path.join(id);
    safe(&dest, StateFile::Packages, true)?;
    let old = path.join(format!(".old-{token}"));
    let upgrade = dest.try_exists().map_err(|_| bad("io", None))?;
    if upgrade {
        let m = installed_manifest(&read_dir_id(store, id)?, id)?;
        if m.kind != kind {
            return Err(bad("kind-change", None));
        }
        if c.installed.as_ref().is_none_or(|i| i.version != m.version) {
            return Err(bad("changed", None));
        }
    } else if c.installed.is_some() {
        return Err(bad("changed", None));
    }
    let mut doc = DesktopToml::read(store).map_err(Fault::DesktopToml)?;
    let changed = !upgrade && kind == PackageKind::Extension && doc.enable(id, enable)?;
    let (_, enabled, _) = doc.preferences();
    let size = data_bytes(store, id)?;
    let mut ledger = Ledger::read(store)?;
    let when = crate::watchdog::now_millis();
    let digest = tree_sha256(&Dir::open(pending.stage.path()).map_err(|e| file_error(e, None))?)?;
    ledger.records.packages.insert(
        id.clone(),
        Record {
            kind: Some(kind),
            installed_at: when,
            source: c.source.clone(),
            github: pending.github.clone(),
            version: Some(c.manifest.version.clone()),
            tree_sha256: Some(digest),
        },
    );
    if upgrade {
        rename(&dest, &old)?
    }
    let result = rename(pending.stage.path(), &dest).and_then(|()| {
        if let Err(e) = ledger.commit(store, changed.then_some(&doc)) {
            fs::rename(&dest, pending.stage.path()).map_err(|_| bad("rollback", None))?;
            return Err(e);
        }
        Ok(())
    });
    if let Err(e) = result {
        if upgrade {
            fs::rename(&old, &dest).map_err(|_| bad("rollback", None))?
        }
        return Err(e);
    }
    if upgrade {
        remove_later(&old)
    }
    Ok(PackageEntry {
        id: id.clone(),
        kind,
        enabled: kind == PackageKind::Extension && enabled.contains(id),
        manifest: Some(c.manifest),
        theme: c.theme,
        source: Some(c.source),
        github: pending.github,
        installed_at: Some(when),
        data_bytes: size,
        issue: None,
    })
}
/// 即使包被手改坏了也能停用；启用必须先确认种类与入口仍有效。
pub(super) fn set_enabled(store: &Store, id: &str, on: bool) -> R<PackageEntry> {
    let d = read_dir_id(store, id)?;
    let mut doc = DesktopToml::read(store).map_err(Fault::DesktopToml)?;
    let ledger = Ledger::read(store)?;
    let mut entry = inspect(
        &d,
        id,
        ledger.records.packages.get(id),
        &doc.preferences().1,
        data_bytes(store, id)?,
    );
    if on && let Some(e) = entry.issue.clone() {
        return Err(bad(e.reason, None));
    }
    if entry.kind != PackageKind::Extension {
        return Err(bad("not-extension", None));
    }
    if doc.enable(id, on)? {
        doc.save(store)?
    }
    entry.enabled = on;
    Ok(entry)
}
/// 暂存旧数据直到包记录与 TOML 都提交；取消保留数据的选择不能误删相邻扩展。
pub(super) fn uninstall(store: &Store, id: &str, remove_data: bool) -> R<()> {
    drop(read_dir_id(store, id)?);
    let path = root(store)?;
    let dest = path.join(id);
    let data = data_path(store, id)?;
    let mut doc = DesktopToml::read(store).map_err(Fault::DesktopToml)?;
    let changed = doc.uninstall(id, remove_data)?;
    let mut ledger = Ledger::read(store)?;
    ledger.records.packages.remove(id);
    let backup = tempfile::Builder::new()
        .prefix(".old-")
        .tempdir_in(path)
        .map_err(|_| bad("io", None))?
        .keep();
    let pack = backup.join("package");
    let trash = backup.join("data");
    let purge = remove_data && data.try_exists().map_err(|_| bad("io", None))?;
    rename(&dest, &pack)?;
    let result = (|| {
        if purge {
            rename(&data, &trash)?;
        }
        if let Err(e) = ledger.commit(store, changed.then_some(&doc)) {
            if purge {
                fs::rename(&trash, &data).map_err(|_| bad("rollback", None))?
            }
            return Err(e);
        }
        Ok(())
    })();
    if let Err(e) = result {
        fs::rename(&pack, &dest).map_err(|_| bad("rollback", None))?;
        return Err(e);
    }
    remove_later(&backup);
    Ok(())
}
