//! 在隔离 home 用环回镜像运行真正的 CLI，验证文档的原始字节、退出码与安装支线。
mod common;
use common::ReportExit as _;
use common::TestHome;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};
use std::{
    fs,
    io::{Cursor, Write},
    path::Path,
    process::Output,
};

/// 预发布测试也必须向镜像请求自身的版本而非 latest。
const VERSION: &str = env!("CARGO_PKG_VERSION");
/// 主版本与正在运行的二进制不同，不预留某个未来版本号。
const OTHER_VERSION: &str = if env!("CARGO_PKG_VERSION_MAJOR").as_bytes()[0] == b'0' {
    "1.0.0"
} else {
    "0.0.0"
};
/// 刻意混用有无尾换行、CRLF 和 UTF-8，输出不能做文本规范化。
const DOCS: [(&str, &str); 3] = [
    ("a/SKILL.md", "# 一"),
    ("a/refs/b.md", "\r\nB\r\n"),
    ("b/SKILL.md", "# b\n"),
];
/// 独立组包，既能正常回包，也能在发送正文之前暂停镜像请求。
fn archive(version: &str, docs: &[(&str, &str)]) -> Vec<u8> {
    let mut w = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let opts =
        zip::write::SimpleFileOptions::default().compression_method(zip::CompressionMethod::Stored);
    let mut files = json!({});
    for &(key, text) in docs {
        w.start_file(key, opts).unwrap();
        w.write_all(text.as_bytes()).unwrap();
        files[key] = json!({"size":text.len(),"sha256":Sha256::digest(text.as_bytes()).iter().map(|b|format!("{b:02x}")).collect::<String>()});
    }
    w.start_file("manifest.json", opts).unwrap();
    w.write_all(&serde_json::to_vec(&json!({"schema":1,"version":version,"files":files})).unwrap())
        .unwrap();
    w.finish().unwrap().into_inner()
}
/// 只有精确版本和总包路径返回文档，其他请求均在本机立即返回 404。
async fn mirror(h: &TestHome, version: &str, docs: &[(&str, &str)]) {
    let bytes = archive(version, docs);
    let app = axum::Router::new().route(
        &format!("/{VERSION}/aproxy-skills.zip"),
        axum::routing::get(move || async move { bytes }),
    );
    serve(h, app).await;
}
/// 每个 home 使用自己的环回镜像，不回退到外网的下载链。
async fn serve(h: &TestHome, app: axum::Router) {
    let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        axum::serve(listener, app).await.unwrap();
    });
    h.settings(&json!({"watchdog":{"enabled":false},"update":{"download_chain":[{"url":format!("http://127.0.0.1:{port}/{{version}}/{{asset}}")}]}}).to_string());
}
/// 对 stdout 与 stderr 分别断言，避免看似正确的输出夹带诊断。
fn run(h: &TestHome, args: &[&str], code: i32) -> Output {
    let o = h.cmd().args(args).output().report_exit().unwrap();
    assert_eq!(
        o.status.code(),
        Some(code),
        "{args:?}: {} {}",
        String::from_utf8_lossy(&o.stdout),
        String::from_utf8_lossy(&o.stderr)
    );
    o
}
/// 安装、别名、同版本旧写法与读取结果均经过子进程与下载链，不直接预置安装目录。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn roundtrip_and_aliases() {
    let h = TestHome::new();
    mirror(&h, VERSION, &DOCS).await;
    let install = run(&h, &["skill", "install", "--json"], 0).stdout;
    let doc: Value = serde_json::from_slice(&install).unwrap();
    assert_eq!(doc["schema"], 1);
    assert_eq!(
        std::fs::canonicalize(doc["location"].as_str().unwrap()).unwrap(),
        std::fs::canonicalize(h.path().join("skills")).unwrap()
    );
    assert_eq!(doc["version"], VERSION);
    assert_eq!(doc["file_count"], DOCS.len());
    assert_eq!(doc["result"], "installed");
    assert_eq!(run(&h, &["skill", "upgrade", "--json"], 0).stdout, install);
    let plain = run(&h, &["skill", "install"], 0).stdout;
    assert_eq!(
        run(&h, &["install", VERSION, "--skills-only"], 0).stdout,
        plain
    );
    assert!(
        !String::from_utf8(run(&h, &["install", "--help"], 0).stdout)
            .unwrap()
            .contains("--skills-only")
    );
    let bad = run(&h, &["install", OTHER_VERSION, "--skills-only"], 2);
    assert!(
        String::from_utf8(bad.stderr)
            .unwrap()
            .contains("Upgrade aProxy before installing newer documentation")
    );
    run(&h, &["skill", "install", VERSION], 2);
    let list: Value =
        serde_json::from_slice(&run(&h, &["skill", "list", "--json"], 0).stdout).unwrap();
    assert_eq!(list["schema"], 1);
    assert_eq!(list["state"], "installed");
    let mut count = 0;
    for skill in list["skills"].as_array().unwrap() {
        let name = skill["name"].as_str().unwrap();
        assert_eq!(
            fs::canonicalize(skill["location"].as_str().unwrap()).unwrap(),
            fs::canonicalize(h.path().join("skills").join(name)).unwrap()
        );
        assert_eq!(skill["version"], VERSION);
        assert_eq!(skill["matches_binary"], true);
        let results =
            String::from_utf8(run(&h, &["skill", "show", name, "--files"], 0).stdout).unwrap();
        let listed: Vec<_> = skill["files"]
            .as_array()
            .unwrap()
            .iter()
            .map(|v| v.as_str().unwrap())
            .collect();
        assert_eq!(results.lines().collect::<Vec<_>>(), listed);
        for file in listed {
            let key = format!("{name}/{file}");
            let expected = DOCS.iter().find(|(k, _)| *k == key).unwrap().1;
            assert_eq!(
                run(&h, &["skill", "show", name, file], 0).stdout,
                expected.as_bytes()
            );
            if file == "SKILL.md" {
                assert_eq!(
                    run(&h, &["skill", "show", name], 0).stdout,
                    expected.as_bytes()
                );
            }
            count += 1;
        }
    }
    assert_eq!(count, DOCS.len());
    fs::write(h.path().join("skills/a/SKILL.md"), "SECRET").unwrap();
    for (args, code) in [
        (&["skill", "show", "a"][..], 1),
        (&["skill", "show", "a", "MISSING"], 4),
        (&["skill", "show", "unknown", "--files"], 4),
    ] {
        let o = run(&h, args, code);
        assert!(
            o.stdout.is_empty()
                && !o.stderr.is_empty()
                && !String::from_utf8(o.stderr).unwrap().contains("SECRET")
        );
    }
}
/// 空安装与旧安装有各自的可执行提示；坏包不发布标记，主程序的安装不因此失败。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn missing_legacy_and_version_mismatch() {
    let h = TestHome::new();
    mirror(&h, OTHER_VERSION, &DOCS).await;
    for (code, state) in [(4, "not_installed"), (1, "without_manifest")] {
        if code == 1 {
            fs::create_dir_all(h.path().join("skills/old")).unwrap();
            fs::write(h.path().join("skills/old/SKILL.md"), b"old").unwrap();
        }
        let doc: Value =
            serde_json::from_slice(&run(&h, &["skill", "list", "--json"], code).stdout).unwrap();
        assert_eq!(doc["state"], state);
        assert!(
            String::from_utf8(run(&h, &["skill", "list"], code).stdout)
                .unwrap()
                .contains("aproxy skill install")
        );
        let o = run(&h, &["skill", "show", "old"], code);
        assert!(
            o.stdout.is_empty()
                && String::from_utf8(o.stderr)
                    .unwrap()
                    .contains("aproxy skill install")
        );
    }
    let fail = run(&h, &["skill", "install", "--json"], 1);
    let doc: Value = serde_json::from_slice(&fail.stdout).unwrap();
    assert_eq!(doc["schema"], 1);
    assert_eq!(doc["result"], "failed");
    assert_eq!(doc["version"], VERSION);
    assert_eq!(doc["file_count"], 0);
    assert_eq!(doc["error"]["code"], "install_failed");
    assert!(doc["error"]["message"].is_string() && doc["error"]["details"].is_object());
    assert_eq!(
        fs::canonicalize(doc["location"].as_str().unwrap()).unwrap(),
        fs::canonicalize(h.path().join("skills")).unwrap()
    );
    assert!(String::from_utf8(fail.stderr).unwrap().contains("version"));
    let o = run(&h, &["install", "--from", common::APROXY], 0);
    assert!(String::from_utf8_lossy(&o.stderr).contains("aproxy skill install"));
    assert!(!h.path().join("skills/manifest.json").exists());
}
const POINTER: &str = include_str!("../.agents/skills/aproxy/SKILL.md");
const POINTER_DOCS: [(&str, &str); 2] = [DOCS[0], ("aproxy/SKILL.md", POINTER)];
const AGENTS: &str = "profile/.agents/skills/aproxy";
const CLAUDE: &str = "profile/.claude/skills/aproxy";

/// 常规二进制安装的目标进程交棒后仍发布文档，指路文件结局随安装最后一行返回。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn binary_install_also_refreshes_skills() {
    for opted_out in [false, true] {
        let h = TestHome::new();
        mirror(&h, VERSION, &POINTER_DOCS).await;
        let mut args = vec!["install", "--from", common::APROXY, "--json"];
        if opted_out {
            args.push("--no-agent-skills");
        }
        let out = run(&h, &args, 0);
        let events: Vec<Value> = String::from_utf8(out.stdout)
            .unwrap()
            .lines()
            .map(|line| serde_json::from_str(line).unwrap())
            .collect();
        let result = events.last().unwrap();
        assert_eq!(result["event"], "result");
        assert_eq!(result["outcome"], "installed");
        assert_eq!(
            result["agent_skills"]["status"],
            if opted_out { "skipped" } else { "changed" }
        );
        assert_eq!(h.path().join(AGENTS).join("SKILL.md").is_file(), !opted_out);
        assert_eq!(h.path().join(CLAUDE).join("SKILL.md").is_file(), !opted_out);
        assert_eq!(
            run(&h, &["skill", "show", "a"], 0).stdout,
            DOCS[0].1.as_bytes()
        );
    }
}

/// 无指名的接管者按落盘的单次选择继续，即使它没有收到原命令行的参数。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn resumed_skill_publication_honors_the_saved_pointer_choice() {
    use aproxy::install::state::{self, InstallSource, InstallState, STALE_AFTER_SECS};
    for opted_out in [false, true] {
        let h = TestHome::new();
        mirror(&h, VERSION, &POINTER_DOCS).await;
        let state_file = state::state_path_in(h.path());
        fs::create_dir_all(state_file.parent().unwrap()).unwrap();
        let mut interrupted = InstallState::new_marking(VERSION, InstallSource::From);
        interrupted.installer_pid = 0;
        interrupted.updated_at = aproxy::watchdog::now_secs().saturating_sub(STALE_AFTER_SECS + 1);
        interrupted.from_path = Some(common::APROXY.into());
        interrupted.no_agent_skills = opted_out;
        fs::write(&state_file, serde_json::to_vec(&interrupted).unwrap()).unwrap();
        run(&h, &["install", "--continue"], 0);
        assert_eq!(
            fs::read_to_string(h.path().join("skills/aproxy/SKILL.md")).unwrap(),
            POINTER
        );
        assert_eq!(h.path().join(AGENTS).join("SKILL.md").is_file(), !opted_out);
        assert_eq!(h.path().join(CLAUDE).join("SKILL.md").is_file(), !opted_out);
    }
}

/// 指路只复制一个文件，目标与配置目录一致；第二次成功不会重写两个副本。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn agent_skill_destinations_and_idempotence() {
    for config in [
        None,
        Some(Path::new("relative")),
        Some(Path::new("absolute")),
    ] {
        let h = TestHome::new();
        mirror(&h, VERSION, &POINTER_DOCS).await;
        let override_dir = h.path().join("claude config");
        let use_override = config == Some(Path::new("absolute"));
        let agent = h.path().join(AGENTS).join("SKILL.md");
        let claude = if use_override {
            override_dir.join("skills/aproxy/SKILL.md")
        } else {
            h.path().join(CLAUDE).join("SKILL.md")
        };
        let run_install = || {
            let mut cmd = h.cmd();
            cmd.current_dir(h.path());
            if let Some(config) = config {
                cmd.env(
                    "CLAUDE_CONFIG_DIR",
                    if use_override { &override_dir } else { config },
                );
            }
            let out = cmd
                .args(["skill", "install", "--json"])
                .output()
                .report_exit()
                .unwrap();
            assert!(out.status.success(), "{out:?}");
            out
        };
        let result = run_install();
        let report = &common::output_document(&result)["agent_skills"];
        assert_eq!(report["status"], "changed");
        assert_eq!(report["failed"], json!([]));
        let touched = report["touched"].as_array().unwrap();
        assert_eq!(touched.len(), 2);
        assert_eq!(Path::new(touched[0].as_str().unwrap()), agent);
        assert_eq!(Path::new(touched[1].as_str().unwrap()), claude);
        assert_eq!(
            fs::read_to_string(h.path().join("skills/aproxy/SKILL.md")).unwrap(),
            POINTER
        );
        assert!(!h.path().join("relative/skills/aproxy").exists());
        assert_eq!(h.path().join(CLAUDE).exists(), !use_override);
        assert!(
            String::from_utf8_lossy(&result.stderr)
                .contains("Pointed agents to the aProxy skills:")
        );
        let stamp = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_000_000_000);
        let mut recorded = Vec::new();
        for path in [&agent, &claude] {
            assert_eq!(fs::read_dir(path.parent().unwrap()).unwrap().count(), 1);
            let contents = fs::read_to_string(path).unwrap();
            let lines: Vec<_> = contents.lines().collect();
            let i = lines
                .iter()
                .position(|line| line.starts_with("The home is "))
                .unwrap();
            let annotation = lines[i + 1]
                .strip_prefix("On this machine aProxy was installed with APROXY_HOME set to ")
                .unwrap();
            let (home, skills) = annotation.split_once(", so the skills are in ").unwrap();
            assert_eq!(Path::new(home), h.path());
            assert_eq!(
                Path::new(skills.strip_suffix("/.").unwrap()),
                h.path().join("skills")
            );
            assert_eq!(
                lines
                    .into_iter()
                    .enumerate()
                    .filter_map(|(j, line)| (j != i + 1).then_some(line))
                    .collect::<Vec<_>>(),
                POINTER.lines().collect::<Vec<_>>()
            );
            fs::OpenOptions::new()
                .write(true)
                .open(path)
                .unwrap()
                .set_modified(stamp)
                .unwrap();
            recorded.push(fs::metadata(path).unwrap().modified().unwrap());
        }
        let result = run_install();
        assert_eq!(
            common::output_document(&result)["agent_skills"],
            json!({"status":"unchanged","touched":[],"failed":[]})
        );
        assert!(
            String::from_utf8_lossy(&result.stderr)
                .contains("Agents can already find the aProxy skills; nothing changed.")
        );
        for (path, modified) in [&agent, &claude].into_iter().zip(recorded) {
            assert_eq!(fs::metadata(path).unwrap().modified().unwrap(), modified);
        }
        // 自己写过、但没有该 home 说明的副本可以更新，额外文件仍原样保留。
        let note = agent.with_file_name("note");
        fs::write(&note, b"keep").unwrap();
        fs::write(&agent, POINTER).unwrap();
        let result = run_install();
        let report = &common::output_document(&result)["agent_skills"];
        assert_eq!(report["status"], "changed");
        assert_eq!(report["touched"].as_array().unwrap().len(), 1);
        assert_eq!(Path::new(report["touched"][0].as_str().unwrap()), agent);
        assert_eq!(fs::read(note).unwrap(), b"keep");
    }
}

/// 普通外部文档和目录链接各自告警，已发布的完整文档不受影响。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn foreign_agent_skills_are_not_replaced() {
    let h = TestHome::new();
    mirror(&h, VERSION, &POINTER_DOCS).await;
    let agent = h.path().join(AGENTS);
    let claude = h.path().join(CLAUDE);
    let external = h.path().join("external");
    for dir in [&agent, claude.parent().unwrap(), &external] {
        fs::create_dir_all(dir).unwrap();
    }
    let foreign = b"---\nname: aproxy\n---\nAn unrelated skill.\n";
    fs::write(agent.join("SKILL.md"), foreign).unwrap();
    fs::write(external.join("SKILL.md"), POINTER).unwrap();
    #[cfg(unix)]
    std::os::unix::fs::symlink(&external, &claude).unwrap();
    #[cfg(windows)]
    if let Err(e) = std::os::windows::fs::symlink_dir(&external, &claude) {
        // 未开启开发者模式时仍能用 junction 检查重解析点，不跳过 Windows 上的保护。
        assert_eq!(e.raw_os_error(), Some(1314), "{e}");
        let junction = h.cmd_with("powershell.exe").env("LINK", &claude).env("TARGET", &external)
            .args(["-NoProfile", "-NonInteractive", "-Command", "New-Item -ItemType Junction -Path $env:LINK -Target $env:TARGET -ErrorAction Stop | Out-Null"])
            .output().report_exit().unwrap();
        assert!(junction.status.success(), "{junction:?}");
        eprintln!("{e}; used a Windows junction");
    }
    let out = run(&h, &["skill", "install", "--json"], 0);
    let report = &common::output_document(&out)["agent_skills"];
    assert_eq!(report["status"], "failed");
    assert_eq!(report["touched"], json!([]));
    let failed = report["failed"].as_array().unwrap();
    assert_eq!(failed.len(), 2);
    let reason = "it already holds an aproxy skill that aProxy did not write";
    for (failure, dir) in failed.iter().zip([&agent, &claude]) {
        assert_eq!(Path::new(failure["dir"].as_str().unwrap()), dir);
        assert_eq!(failure["reason"], reason);
    }
    assert_eq!(
        String::from_utf8_lossy(&out.stderr).matches(reason).count(),
        2
    );
    assert_eq!(fs::read(agent.join("SKILL.md")).unwrap(), foreign);
    assert_eq!(
        claude.canonicalize().unwrap(),
        external.canonicalize().unwrap()
    );
    assert_eq!(
        fs::read_to_string(external.join("SKILL.md")).unwrap(),
        POINTER
    );
    assert_eq!(
        run(&h, &["skill", "show", "a"], 0).stdout,
        DOCS[0].1.as_bytes()
    );
}

/// 两种 opt-out 都只跳过指路文件。设置是严格布尔值，unset 后恢复默认行为。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn agent_skill_opt_out_keeps_the_published_docs() {
    let h = TestHome::new();
    mirror(&h, VERSION, &POINTER_DOCS).await;
    let key = "update.agent_skills";
    let setting = || {
        common::output_document(&run(&h, &["settings", "show", "--json"], 0))["values"]["update"]["agent_skills"].clone()
    };
    assert_eq!(setting(), true);
    let flag = run(&h, &["skill", "install", "--json", "--no-agent-skills"], 0);
    assert_eq!(
        common::output_document(&flag)["agent_skills"],
        json!({"status":"skipped","touched":[],"failed":[]})
    );
    assert!(
        String::from_utf8_lossy(&flag.stderr)
            .contains("Skipped pointing agents to the aProxy skills")
    );
    run(&h, &["install", "--skills-only", "--no-agent-skills"], 0);
    run(&h, &["settings", "set", key, "false"], 0);
    assert_eq!(setting(), false);
    let from_settings = run(&h, &["skill", "install", "--json"], 0);
    assert_eq!(
        common::output_document(&from_settings)["agent_skills"]["status"],
        "skipped"
    );
    for dir in [AGENTS, CLAUDE] {
        assert!(!h.path().join(dir).exists());
    }
    assert_eq!(
        fs::read_to_string(h.path().join("skills/aproxy/SKILL.md")).unwrap(),
        POINTER
    );
    let invalid = h
        .cmd()
        .args(["settings", "set", key, "\"false\""])
        .output()
        .report_exit()
        .unwrap();
    assert!(!invalid.status.success(), "{invalid:?}");
    assert_eq!(setting(), false);
    run(&h, &["settings", "unset", key], 0);
    assert_eq!(setting(), true);
    run(&h, &["install", "--skills-only"], 0);
    assert!(h.path().join(AGENTS).join("SKILL.md").is_file());
    assert!(h.path().join(CLAUDE).join("SKILL.md").is_file());
}

/// 引导脚本的收编入口不重下文档，只在本次成功发布后用同版本文档的指路文件。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bootstrap_integration_uses_the_published_pointer() {
    let h = TestHome::new();
    mirror(&h, VERSION, &POINTER_DOCS).await;
    run(&h, &["skill", "install", "--no-agent-skills"], 0);
    let bin = aproxy::install::swap::bin_path_in(h.path());
    fs::create_dir_all(bin.parent().unwrap()).unwrap();
    fs::copy(common::APROXY, &bin).unwrap();
    let integrate = |extra: &[&str]| {
        use common::CopiedExecutable;
        let out = h
            .cmd_with(&bin)
            .args([
                "install",
                "--adopt",
                "--integrate-only",
                "--no-path",
                "--no-shortcut",
                "--json",
            ])
            .args(extra)
            .output_ready()
            .unwrap();
        assert!(out.status.success(), "{out:?}");
        common::output_document(&out)
    };
    for opts in ["--no-skills", "--no-agent-skills"] {
        assert_eq!(integrate(&[opts])["agent_skills"]["status"], "skipped");
        assert!(!h.path().join(AGENTS).exists());
        assert!(!h.path().join(CLAUDE).exists());
    }
    let report = integrate(&[]);
    assert_eq!(report["integration"]["path"]["status"], "skipped");
    assert_eq!(report["agent_skills"]["status"], "changed");
    assert!(h.path().join(AGENTS).join("SKILL.md").is_file());
    assert!(h.path().join(CLAUDE).join("SKILL.md").is_file());
}

/// 下载完全失败时不在用户目录留下指路文件，也不把二进制结果判为失败。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn agent_skills_are_skipped_if_the_download_fails() {
    let h = TestHome::new();
    serve(&h, axum::Router::new()).await;
    let out = run(&h, &["skill", "install", "--json"], 1);
    assert_eq!(
        common::output_document(&out)["agent_skills"]["status"],
        "skipped"
    );
    run(&h, &["install", "--from", common::APROXY], 0);
    assert!(!h.path().join("skills/manifest.json").exists());
    assert!(!h.path().join(AGENTS).exists());
    assert!(!h.path().join(CLAUDE).exists());
}

/// 既检查整棵实际命令树（含隐藏入口与 help），也检查进程实际用这棵树输出帮助。
#[test]
fn every_help_ends_in_the_skill_pointer() {
    const LINE: &str =
        "Agents: run 'aproxy skill list' and 'aproxy skill show <name>' for full docs.";
    /// 逐层查长帮助，避免只改根命令却漏掉孙命令。
    fn walk(c: &mut clap::Command) {
        let help = c.render_long_help().to_string();
        assert!(help.trim_end().ends_with(LINE), "{}: {help}", c.get_name());
        for child in c.get_subcommands_mut() {
            walk(child);
        }
    }
    walk(&mut aproxy::cli::command_tree());
    let h = TestHome::new();
    for args in [
        &["--help"][..],
        &["skill", "upgrade", "--help"],
        &["help", "skill", "show"],
        &["__serve", "--help"],
        &["restore-at-login", "--help"],
    ] {
        assert!(
            String::from_utf8(run(&h, args, 0).stdout)
                .unwrap()
                .trim_end()
                .ends_with(LINE)
        );
    }
}

/// 让普通安装的支线停在下载中，再从另一个进程尝试单独更新：锁必须在首次请求之前就持有。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn binary_and_standalone_install_share_the_download_lock() {
    use std::{
        sync::{
            Arc,
            atomic::{AtomicUsize, Ordering},
        },
        time::Duration,
    };
    let h = TestHome::new();
    let count = Arc::new(AtomicUsize::new(0));
    let arrived = Arc::new(tokio::sync::Notify::new());
    let release = Arc::new(tokio::sync::Notify::new());
    let app = axum::Router::new().route(
        &format!("/{VERSION}/aproxy-skills.zip"),
        axum::routing::get({
            let count = count.clone();
            let arrived = arrived.clone();
            let release = release.clone();
            move || {
                let count = count.clone();
                let arrived = arrived.clone();
                let release = release.clone();
                async move {
                    if count.fetch_add(1, Ordering::SeqCst) == 0 {
                        arrived.notify_one();
                        release.notified().await;
                    }
                    archive(VERSION, &DOCS)
                }
            }
        }),
    );
    serve(&h, app).await;
    let first = tokio::process::Command::from(h.cmd())
        .kill_on_drop(true)
        .args(["install", "--from", common::APROXY])
        .stderr(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .spawn()
        .unwrap();
    tokio::time::timeout(Duration::from_secs(120), arrived.notified())
        .await
        .unwrap();
    let contender = tokio::time::timeout(
        Duration::from_secs(120),
        tokio::process::Command::from(h.cmd())
            .kill_on_drop(true)
            .args(["skill", "upgrade", "--json"])
            .output(),
    )
    .await
    .expect("文档安装竞争者未退出")
    .report_exit()
    .unwrap();
    release.notify_one();
    let first = first.wait_with_output().await.report_exit().unwrap();
    assert!(
        first.status.success(),
        "{}",
        String::from_utf8_lossy(&first.stderr)
    );
    assert_eq!(contender.status.code(), Some(1));
    assert_eq!(
        common::output_document(&contender)["error"]["code"],
        "install_failed"
    );
    assert_eq!(count.load(Ordering::SeqCst), 1);
    assert_eq!(
        run(&h, &["skill", "show", "a"], 0).stdout,
        DOCS[0].1.as_bytes()
    );
}

/// 文档别名不能进入二进制续作流程，即使完整提供了交接参数也在解析时拒绝。
#[test]
fn alias_conflicts_with_binary_continuation() {
    for extra in [
        vec!["--continue"],
        vec!["--continue", "--handover-from", "42"],
        vec!["--handover-from", "42"],
    ] {
        let err = aproxy::cli::command_tree()
            .try_get_matches_from(
                ["aproxy", "install", "--skills-only"]
                    .into_iter()
                    .chain(extra),
            )
            .unwrap_err();
        assert_eq!(err.kind(), clap::error::ErrorKind::ArgumentConflict);
    }
}

/// 非 Unicode home 的成功、列表和失败也必须各交付一份 JSON，而非在安装完成后 panic。
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn non_unicode_home_has_display_locations() {
    let Some(h) = TestHome::non_unicode() else {
        eprintln!("temporary filesystem does not support non-UTF-8 names (EILSEQ)");
        return;
    };
    mirror(&h, VERSION, &DOCS).await;
    let document =
        |args: &[&str], code| serde_json::from_slice::<Value>(&run(&h, args, code).stdout).unwrap();
    let root = h.path().join("skills");
    assert_eq!(
        document(&["skill", "install", "--json"], 0)["location"],
        root.display().to_string()
    );
    assert_eq!(
        document(&["skill", "list", "--json"], 0)["skills"][0]["location"],
        root.join("a").display().to_string()
    );
    fs::write(root.join("manifest.json"), b"bad").unwrap();
    assert_eq!(
        document(&["skill", "install", "--json"], 1)["location"],
        root.display().to_string()
    );
}

/// 镜像能提供校验文件时必须完整且有界；即使其首行正确，过大的尾部也不能被忽略。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn checksum_response_is_bounded() {
    let h = TestHome::new();
    let zip = archive(VERSION, &DOCS);
    let mut sum = format!(
        "{}  aproxy-skills.zip\n",
        aproxy::install::download::sha256_bytes(&zip)
    );
    sum.push_str(&" ".repeat(4096));
    let path = format!("/{VERSION}/aproxy-skills.zip");
    serve(
        &h,
        axum::Router::new()
            .route(&path, axum::routing::get(move || async move { zip }))
            .route(
                &format!("{path}.sha256"),
                axum::routing::get(move || async move { sum }),
            ),
    )
    .await;
    let mut documents = Vec::new();
    for (lang, expected) in [("en", "size limit"), ("zh-CN", "超限")] {
        let out = h
            .cmd()
            .env("APROXY_LANG", lang)
            .args(["skill", "install", "--json"])
            .output()
            .report_exit()
            .unwrap();
        assert_eq!(out.status.code(), Some(1));
        let stderr = String::from_utf8(out.stderr).unwrap();
        assert!(stderr.contains(expected), "{stderr}");
        let document: Value = serde_json::from_slice(&out.stdout).unwrap();
        assert!(
            document["error"]["message"]
                .as_str()
                .unwrap()
                .contains("size limit")
        );
        documents.push(out.stdout);
    }
    assert_eq!(documents[0], documents[1]);
    assert!(!h.path().join("skills/manifest.json").exists());
}

/// 镜像传输失败时，普通错误与 JSON 模式的诊断都不能带出用户信息或签名值。
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn download_errors_do_not_echo_urls() {
    let h = TestHome::new();
    let listener = tokio::net::TcpListener::bind((std::net::Ipv4Addr::LOCALHOST, 0))
        .await
        .unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((s, _)) = listener.accept().await {
            drop(s);
        }
    });
    h.settings(&json!({"update":{"download_chain":[{"url":format!("http://private-user:private-pass@127.0.0.1:{port}/{{asset}}?sig=private-signature")}]}}).to_string());
    for args in [&["skill", "install"][..], &["skill", "install", "--json"]] {
        let o = run(&h, args, 1);
        for out in [&o.stdout, &o.stderr] {
            assert!(!String::from_utf8_lossy(out).contains("private-"));
        }
        let msg = String::from_utf8_lossy(&o.stderr);
        assert!(msg.contains("[url]") && msg.contains("Request failed"));
    }
}

/// 无清单的失败由终端按同一类别解释；查看文档失败不往 stdout 写提示。
#[test]
fn absent_skills_follow_the_readers_language() {
    let home = TestHome::new();
    for (lang, wording) in [
        ("en", "Skills are not installed."),
        ("zh-CN", "未安装 skill"),
    ] {
        let show = home
            .cmd()
            .env("APROXY_LANG", lang)
            .args(["skill", "show", "missing"])
            .output()
            .report_exit()
            .unwrap();
        assert_eq!(show.status.code(), Some(4));
        assert!(show.stdout.is_empty());
        assert!(String::from_utf8(show.stderr).unwrap().contains(wording));
    }
}
