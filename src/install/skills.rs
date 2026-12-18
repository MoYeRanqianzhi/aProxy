//! skill 更新支线（非强制）：install 在二进制落位之后才更新 `~/.aproxy/skills/aproxy-cli/`。
//!
//! 非强制语义（用户定调）：skill 不是二进制的依赖——下载失败重试后放弃，
//! **二进制安装照常成功**。未完成的下载重取；目录切换由持锁的下一次安装恢复。
//! `--continue` 续作时 failed 不再自动重试
//! （避免每次续作都拖一遍下载），`aproxy skill install` 手动重试。
//!
//! 落位 = 目录原子替换：解压到 staging 子目录 → 旧目录 rename 走 → 新目录
//! rename 进 → 删旧；Windows 上 agent 正读 skill 文件的冲突短重试。

pub mod archive;
pub mod installed;
pub mod manifest;

/// skill 文件错误保留语义类别和文件证据，验证器始终用英文，终端可自行选词。
#[path = "../i18n/skill_issue.rs"]
pub mod issue;
use issue::Issue;

use super::download::{self, Artifact, DownloadCtx};
use std::path::{Path, PathBuf};
use std::{
    fs,
    io::{self, Read, Write},
};

/// 同卷独占的临时目录。Unix 不依赖用户的 umask，Windows 继承私有 home 的 ACL。
fn workspace(parent: &Path) -> std::io::Result<tempfile::TempDir> {
    let mut builder = tempfile::Builder::new();
    builder.prefix(".staging-");
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        builder.permissions(std::fs::Permissions::from_mode(0o700));
    }
    builder.tempdir_in(parent)
}

/// 锁文件还保存工作区凭据，写入前要排除硬链接，否则空的外部文件也会被改写。
fn single_link(file: &fs::File) -> io::Result<bool> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        Ok(file.metadata()?.nlink() == 1)
    }
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            BY_HANDLE_FILE_INFORMATION, GetFileInformationByHandle,
        };
        let mut info = std::mem::MaybeUninit::<BY_HANDLE_FILE_INFORMATION>::uninit();
        // 成功返回时系统已填好整份结构，句柄在调用期间由 file 持有。
        if unsafe { GetFileInformationByHandle(file.as_raw_handle() as isize, info.as_mut_ptr()) }
            == 0
        {
            return Err(io::Error::last_os_error());
        }
        Ok(unsafe { info.assume_init() }.nNumberOfLinks == 1)
    }
}

/// 从下载开始直到发布完成一直持有独立的文件锁；进程退出后内核释放，不按 pid 猜测过期。
fn skill_lock(home: &Path) -> Result<super::InstallLock, Issue> {
    let root = home.join("skills");
    crate::fsx::create_dir_all(&root)
        .and_then(|()| installed::directory(&root))
        .map_err(|e| Issue::from_io(&e))?;
    let lock = || -> std::io::Result<Option<super::InstallLock>> {
        let mut opts = std::fs::OpenOptions::new();
        opts.read(true).write(true).create(true).truncate(false);
        #[cfg(windows)]
        {
            use std::os::windows::fs::OpenOptionsExt;
            use windows_sys::Win32::Storage::FileSystem::{FILE_SHARE_READ, FILE_SHARE_WRITE};
            opts.share_mode(FILE_SHARE_READ | FILE_SHARE_WRITE);
        }
        let file = installed::open_regular(&root.join(".lock"), &mut opts)?;
        if !single_link(&file)? {
            return Err(io::Error::other(Issue::LockLinks));
        }
        Ok(super::try_lock_exclusive(&file)?.then_some(super::InstallLock { file }))
    };
    lock()
        .map_err(|e| Issue::Locking(Box::new(Issue::from_io(&e))))?
        .ok_or(Issue::Busy)
}

/// 锁内的定长令牌指向独占创建的私有目录。另半段令牌留在目录中作凭据，
/// 不从目录名前缀猜所有权，不遍历 skills/。不确定归属（包括初始化中断）时停下而不清目录。
fn private_root(root: &Path, lock: &mut super::InstallLock) -> io::Result<PathBuf> {
    use std::hash::{BuildHasher, RandomState};
    let file = &mut lock.file;
    let mut token = String::new();
    file.take(33).read_to_string(&mut token)?;
    let invalid = || io::Error::other(Issue::WorkspaceKey);
    if token.is_empty() {
        let rng = RandomState::new();
        token = format!("{:016x}{:016x}", rng.hash_one(0u8), rng.hash_one(1u8));
        let path = root.join(format!(".staging-{}", &token[..16]));
        match fs::symlink_metadata(&path) {
            Ok(_) => return Err(invalid()),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        file.write_all(token.as_bytes())?;
        file.sync_data()?;
    }
    if token.len() != 32 || !token.bytes().all(|b| b.is_ascii_hexdigit()) {
        return Err(invalid());
    }
    let path = root.join(format!(".staging-{}", &token[..16]));
    match installed::directory(&path) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            let mut options = fs::DirBuilder::new();
            let builder = &mut options;
            #[cfg(unix)]
            {
                use std::os::unix::fs::DirBuilderExt;
                builder.mode(0o700);
            }
            builder.create(&path)?;
            fs::File::create_new(path.join("owner"))?.write_all(&token.as_bytes()[16..])?;
        }
        Err(e) => return Err(e),
    }
    let mut proof = Vec::new();
    installed::open_regular(&path.join("owner"), fs::OpenOptions::new().read(true))
        .map_err(|_| invalid())?
        .take(17)
        .read_to_end(&mut proof)?;
    if proof != token.as_bytes()[16..] {
        return Err(invalid());
    }
    Ok(path)
}

/// 私有目录里最多一份活动事务、一份待清理事务。先整体改名再删除；删除中断不再触发回滚。
fn recover(root: &Path, private: &Path) -> io::Result<()> {
    let active = private.join("active");
    let spent = private.join("spent");
    if spent.try_exists()? {
        installed::directory(&spent)?;
        fs::remove_dir_all(&spent)?;
    }
    if !active.try_exists()? {
        return Ok(());
    }
    installed::directory(&active)?;
    let mut entries = fs::read_dir(&active)?;
    if let Some(entry) = entries.next().transpose()? {
        if entries.next().is_some() || !entry.file_name().to_string_lossy().starts_with(".staging-")
        {
            return Err(io::Error::other(Issue::WorkspaceContents));
        }
        let stage = entry.path();
        installed::directory(&stage)?;
        archive::restore_interrupted(root, &stage)?;
    }
    fs::rename(active, &spent)?;
    fs::remove_dir_all(spent)
}

const POINTER_KEY: &str = "aproxy/SKILL.md";
const POINTER_LINE: &str = "This file only says where the real documentation is. The full aProxy skills are installed together";

/// 指路文件的独立结局；目录写入失败不影响已发布文档的结局。
#[derive(Debug, Default)]
pub struct AgentSkills {
    /// 找到了该版本的指路 skill，并检查了用户目录。
    pub attempted: bool,
    /// 明确跳过时才说明选项或设置，旧包不含指路 skill 时不打印这条消息。
    pub opted_out: bool,
    /// 原子写成功的文件，不包含字节相同、没有重写的副本。
    pub touched: Vec<PathBuf>,
    /// 一处失败仍会检查另一处，分别保留没有写入的原因。
    pub failed: Vec<AgentSkillFailure>,
}

/// 一个 agent 的目录不能写入，或已有并非 aProxy 管理的入口。
#[derive(Debug)]
pub struct AgentSkillFailure {
    /// 尝试写入的 aproxy skill 目录。
    pub dir: PathBuf,
    /// 文件系统原因；None 表示已有外部 skill，读者按各自语言说明。
    pub reason: Option<String>,
}

impl AgentSkills {
    fn opted_out() -> Self {
        Self {
            opted_out: true,
            ..Self::default()
        }
    }
}

/// 只认自己写出的名称和正文标识，不能用别处的同名文件推定其归属。
fn is_pointer(doc: &str) -> bool {
    let mut lines = doc.lines();
    if lines.next() != Some("---") {
        return false;
    }
    let mut names = lines
        .by_ref()
        .take_while(|line| *line != "---")
        .filter_map(|line| line.strip_prefix("name:").map(str::trim));
    names.next() == Some("aproxy")
        && names.next().is_none()
        && lines.any(|line| line == POINTER_LINE)
}

fn write_pointer(dir: &Path, doc: &str) -> io::Result<bool> {
    // Windows 上 junction 等重解析点也不能当作自己的目录；不向它们的目标写入。
    let foreign = || io::Error::from(io::ErrorKind::AlreadyExists);
    match fs::symlink_metadata(dir) {
        Ok(meta) if installed::linked(&meta) || !meta.is_dir() => return Err(foreign()),
        Ok(_) => {}
        Err(e) if e.kind() == io::ErrorKind::NotFound => fs::create_dir_all(dir)?,
        Err(e) => return Err(e),
    }
    installed::directory(dir)?;
    let file = dir.join("SKILL.md");
    match fs::symlink_metadata(&file) {
        Ok(meta) if installed::linked(&meta) || !meta.is_file() => return Err(foreign()),
        Ok(_) => {
            let mut old = Vec::new();
            installed::open_regular(&file, fs::OpenOptions::new().read(true))?
                .take(manifest::MAX_FILE + 1)
                .read_to_end(&mut old)?;
            if !std::str::from_utf8(&old).is_ok_and(is_pointer) {
                return Err(foreign());
            }
            if old == doc.as_bytes() {
                return Ok(false);
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    crate::fsx::write_atomic(&file, doc.as_bytes())?;
    Ok(true)
}

fn install_agent_skills(
    home: &Path,
    published: &manifest::Manifest,
    no_agent_skills: bool,
) -> AgentSkills {
    if no_agent_skills {
        return AgentSkills::opted_out();
    }
    // 早期版本没有 aproxy 指路 skill；不沿用另一版本留下的文件，也不自行生成一份。
    let Some(record) = published.files.get(POINTER_KEY) else {
        return AgentSkills::default();
    };
    let profile = aproxy_ipc::home::user_dir().filter(|p| p.is_absolute());
    let user = profile.as_deref().unwrap_or(Path::new("~"));
    let claude = std::env::var_os("CLAUDE_CONFIG_DIR")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| user.join(".claude"));
    let dirs = [
        user.join(".agents/skills/aproxy"),
        claude.join("skills/aproxy"),
    ];
    let doc = (|| {
        let mut doc = String::from_utf8(installed::read_verified(
            &home.join("skills"),
            POINTER_KEY,
            record,
        )?)
        .expect("verified skill is UTF-8");
        let damaged = || io::Error::other(Issue::Damaged);
        if !is_pointer(&doc) {
            return Err(damaged());
        }
        if home != user.join(".aproxy") {
            let start = doc.find("\nThe home is ").ok_or_else(damaged)? + 1;
            let end = start + doc[start..].find('\n').ok_or_else(damaged)?;
            let eol = if doc[..end].ends_with('\r') {
                "\r\n"
            } else {
                "\n"
            };
            let home = home.display();
            doc.insert_str(end + 1, &format!("On this machine aProxy was installed with APROXY_HOME set to {home}, so the skills are in {home}/skills/.{eol}"));
        }
        Ok(doc)
    })();
    let mut report = AgentSkills {
        attempted: true,
        ..AgentSkills::default()
    };
    for dir in dirs {
        let result = match &doc {
            Ok(doc) if dir.is_absolute() => write_pointer(&dir, doc),
            Ok(_) => Err(io::ErrorKind::NotFound.into()),
            Err(e) => {
                report.failed.push(AgentSkillFailure {
                    dir,
                    reason: Some(e.to_string()),
                });
                continue;
            }
        };
        match result {
            Ok(true) => report.touched.push(dir.join("SKILL.md")),
            Ok(false) => {}
            Err(e) => report.failed.push(AgentSkillFailure {
                dir,
                reason: (e.kind() != io::ErrorKind::AlreadyExists).then(|| e.to_string()),
            }),
        }
    }
    report
}

/// 引导脚本已经发布文档时，只集成与落位镜像同版本且有清单的指路 skill。
pub fn integrate_agent_skills(home: &Path, version: &str, no_agent_skills: bool) -> AgentSkills {
    if no_agent_skills {
        return AgentSkills::opted_out();
    }
    match installed::load(&home.join("skills")) {
        Ok(published) if published.version == version => {
            install_agent_skills(home, &published, false)
        }
        _ => AgentSkills::default(),
    }
}

/// 在同一把锁里恢复上一次切换，再下载、核验与发布；失败也在释放锁之前收尾。
pub async fn install(
    ctx: &DownloadCtx,
    chain: &[download::ChainStep],
    home: &Path,
    no_agent_skills: bool,
) -> Result<(usize, AgentSkills), super::InstallFailure> {
    let mut lock = skill_lock(home)?;
    let root = home.join("skills");
    let private = private_root(&root, &mut lock).map_err(|e| Issue::from_io(&e))?;
    recover(&root, &private).map_err(|e| Issue::from_io(&e))?;
    let active = private.join("active");
    fs::create_dir(&active).map_err(|e| Issue::from_io(&e))?;
    let stage = workspace(&active)
        .map_err(|e| Issue::Stage(Box::new(Issue::from_io(&e))))?
        .keep();
    let result = async {
        let fetched = download::fetch_artifact(ctx, chain, Artifact::Skills, &stage).await?;
        let (manifest, ignored) = archive::publish(&root, &stage, &fetched.path, &ctx.version)
            .map_err(|e| Issue::Install(Box::new(Issue::from_io(&e))))?;
        if ignored != 0 {
            tracing::warn!(ignored, "skipped unlisted entries in the skill package");
        }
        tracing::info!(skills=?manifest.names(),"skill documentation installed for this version");
        Ok::<_, super::InstallFailure>(manifest)
    }
    .await;
    recover(&root, &private).map_err(|e| Issue::from_io(&e))?;
    let published = result?;
    // 此时文档已经落位；仍持有文档锁，让指路副本使用同一次发布的清单与字节。
    let agents = install_agent_skills(home, &published, no_agent_skills);
    Ok((published.files.len(), agents))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 硬链接虽然是普通文件，也不能借工作区登记过程给另一处空文件写入内容。
    #[test]
    fn skill_lock_refuses_hard_link() {
        let h = tempfile::tempdir().unwrap();
        let root = h.path().join("skills");
        fs::create_dir(&root).unwrap();
        let outside = h.path().join("note");
        fs::write(&outside, b"").unwrap();
        fs::hard_link(&outside, root.join(".lock")).unwrap();
        assert!(super::skill_lock(h.path()).is_err());
        assert!(fs::read(outside).unwrap().is_empty());
    }
    /// 即使锁链接的目标尚不存在也不能在 skill 目录外建文件；已有目标也不能充当锁。
    #[test]
    fn skill_lock_refuses_link_and_non_file() {
        #[cfg(unix)]
        use std::os::unix::fs::symlink as link;
        #[cfg(windows)]
        use std::os::windows::fs::symlink_file as link;
        let h = tempfile::tempdir().unwrap();
        let lock = h.path().join("skills/.lock");
        fs::create_dir_all(&lock).unwrap();
        assert!(super::skill_lock(h.path()).is_err());
        fs::remove_dir(&lock).unwrap();
        let target = h.path().join("other");
        if let Err(e) = link(&target, &lock) {
            eprintln!("跳过符号链接检查：{e}");
            return;
        }
        assert!(super::skill_lock(h.path()).is_err());
        assert!(!target.exists());
        fs::write(&target, b"keep").unwrap();
        assert!(super::skill_lock(h.path()).is_err());
    }

    /// 随发布出去的每个 skill（仓库的 `.agents/skills/*/SKILL.md`），description 都不超过
    /// 1024 个字符：这是 Agent Skills 规范与 skill-creator 校验的上限，按上限校验的客户端
    /// 会拒收或截断，整份 skill 可能加载失败。description 只写成单行（`description: …`）。
    #[test]
    fn shipped_skill_descriptions_fit_the_1024_character_limit() {
        use yaml_rust2::{Yaml, YamlLoader};

        let skills = Path::new(env!("CARGO_MANIFEST_DIR")).join(".agents/skills");
        let mut checked = Vec::new();
        for dir in fs::read_dir(skills).unwrap() {
            let dir = dir.unwrap();
            if !dir.file_type().unwrap().is_dir() {
                continue;
            }
            let doc_path = dir.path().join("SKILL.md");
            let doc = std::fs::read_to_string(&doc_path).unwrap();
            let (front, _) = doc
                .strip_prefix("---\n")
                .and_then(|doc| doc.split_once("\n---\n"))
                .unwrap_or_else(|| panic!("{} 没有 front matter", doc_path.display()));
            let docs = YamlLoader::load_from_str(front)
                .unwrap_or_else(|e| panic!("{} 的 front matter 无效：{e}", doc_path.display()));
            let [Yaml::Hash(fields)] = docs.as_slice() else {
                panic!(
                    "{} 的 front matter 无效：必须恰好有一个 YAML 映射文档",
                    doc_path.display()
                );
            };
            let get_str = |key: &str| {
                fields
                    .get(&Yaml::String(key.to_owned()))
                    .and_then(Yaml::as_str)
                    .unwrap_or_else(|| {
                        panic!(
                            "{} 的 front matter 无效：{key} 必须是字符串",
                            doc_path.display()
                        )
                    })
            };
            let name = get_str("name");
            let description = get_str("description");
            assert_eq!(std::ffi::OsStr::new(name), dir.file_name());
            assert!(!description.trim().is_empty(), "{}", doc_path.display());
            let raw_description = front
                .lines()
                .find_map(|line| line.strip_prefix("description:"))
                .unwrap_or_else(|| panic!("{} 没有单行的 description", doc_path.display()))
                .trim();
            // 引号、转义和折叠会改变长度；原文和解码后的正文分别受限。
            for text in [raw_description, description] {
                let chars = text.chars().count();
                assert!(
                    chars <= 1024,
                    "{} 的 description 有 {chars} 个字符，超过 1024",
                    doc_path.display()
                );
            }
            checked.push(name.to_owned());
        }
        for name in ["aproxy", "aproxy-cli", "aproxy-format"] {
            assert!(checked.iter().any(|s| s == name), "{name}");
        }
    }
}

#[cfg(test)]
mod archive_tests;
