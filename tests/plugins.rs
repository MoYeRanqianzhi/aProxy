//! 插件协议通过真实命令行、子进程、控制端点与独立 home 验证，不接触用户实例。
mod common;
use common::{APROXY, TestHome};
use serde_json::{Value, json};
use std::{fs, path::Path};

fn entry(name: &str, mode: &str, layer: Value) -> Value {
    let path = Path::new(APROXY)
        .with_file_name("examples")
        .join(format!("plugin-probe{}", std::env::consts::EXE_SUFFIX));
    assert!(path.is_file(), "cargo build --example plugin-probe");
    json!({"name":name,"command":path,"args":[mode],"env":{"LAYER":layer.to_string()},"timeout_secs":if mode == "hang" {1} else {10}})
}

fn config(h: &TestHome, value: Value) {
    fs::write(
        h.path().join("config.toml"),
        aproxy::config::view::to_document(&value),
    )
    .unwrap();
}

fn run(h: &TestHome, args: &[&str], code: i32) -> Value {
    let out = h.cmd().args(args).arg("--json").output().unwrap();
    assert_eq!(
        out.status.code(),
        Some(code),
        "{args:?}: {} {}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    serde_json::from_slice(&out.stdout)
        .unwrap_or_else(|_| panic!("{args:?}: {}", String::from_utf8_lossy(&out.stdout)))
}

#[test]
fn declared_plugins_are_sequential_and_only_the_instance_runs_the_real_handoff() {
    let h = TestHome::new();
    let first = entry(
        "shared",
        "",
        json!({"base_url":"https://first.test","retry":{"max_backoff_secs":7}}),
    );
    h.settings(&json!({"watchdog":{"enabled":false},"plugins":[first]}).to_string());
    let local = entry(
        "local",
        "resident",
        json!({"base_url":"https://second.test","retry":{"max_backoff_secs":4},"history":{"body_budget_mb":11}}),
    );
    config(
        &h,
        json!({"listen_addr":"127.0.0.1:0","api_key":"private-example-key","plugin":[local]}),
    );
    let original = fs::read(h.path().join("config.toml")).unwrap();
    let preview = run(&h, &["config", "show", "--preview"], 0);
    assert_eq!(preview["values"]["base_url"], "https://second.test");
    assert_eq!(preview["sources"]["retry.max_backoff_secs"], "plugin:local");
    assert_eq!(preview["plugins"][0]["source"], "settings");
    assert_eq!(
        run(&h, &["config", "check"], 0)["plugins"][1]["name"],
        "local"
    );
    assert!(!h.path().join("data/plugins").exists());
    let doc = run(
        &h,
        &[
            "start",
            "--base-url",
            "https://cli.test",
            "--reason",
            "plugin",
            "--note",
            "TUI",
        ],
        0,
    );
    let port = doc["port"].to_string();
    let current = run(&h, &["status"], 0);
    let live = run(&h, &["status", &port, "--chain"], 0);
    assert_eq!(live["instances"][0]["plugins"][1]["name"], "local");
    let edited = run(&h, &["settings", "unset", "plugins"], 0);
    assert_eq!(edited["instances_to_restart"], json!([doc["port"]]));
    run(&h, &["stop", &port], 0);
    assert_eq!(
        doc["instance"]["instance"]["base_url"],
        "https://second.test"
    );
    assert_eq!(doc["instance"]["behavior"]["history"]["body_budget_mb"], 11);
    assert_eq!(
        current["instances"][0]["status"]["plugins"][1]["program"],
        "probe"
    );
    let dir = h.path().join("data/plugins/local");
    let raw = fs::read_to_string(dir.join("observed.json")).unwrap();
    assert!(!raw.contains("private-example-key"));
    let r: Value = serde_json::from_str(&raw).unwrap();
    assert_eq!(r["protocols"], json!([1]));
    assert_eq!(r["note"], "TUI");
    assert_eq!(r["reason"], "plugin");
    assert_eq!(r["config"]["values"]["base_url"], "https://first.test");
    assert_eq!(r["config"]["values"]["api_key"], json!({"secret":true}));
    assert_eq!(r["config"]["sources"]["base_url"], "plugin:shared");
    assert_eq!(fs::read(h.path().join("config.toml")).unwrap(), original);
    for _ in 0..100 {
        if dir.join("eof").is_file() {
            return;
        }
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    panic!("plugin did not receive EOF");
}

#[test]
fn mandatory_reply_errors_are_bounded_and_do_not_publish_a_ready_instance() {
    let h = TestHome::new();
    h.settings(r#"{"watchdog":{"enabled":false}}"#);
    for (mode, kind, code) in [
        ("short", "exited", 1),
        ("missing", "exited", 1),
        ("large", "invalid_reply", 3),
        ("invalid", "invalid_reply", 3),
        ("reject", "failure", 1),
        ("hang", "timeout", 1),
    ] {
        config(
            &h,
            json!({"base_url":"https://a.test","listen_addr":"127.0.0.1:0","plugin":[entry("probe",mode,json!({}))]}),
        );
        let d = run(&h, &["start"], code);
        assert_eq!(d["error"]["code"], "plugin_failed", "{d}");
        assert_eq!(d["error"]["details"]["kind"], kind, "{d}");
        assert!(!d.to_string().contains("DO-NOT-ECHO"));
    }
    assert_eq!(run(&h, &["status"], 0)["instances"], json!([]));
}

#[test]
fn format_keep_retains_hidden_values_and_target_changes_recheck_global_credentials() {
    let h = TestHome::new();
    h.settings(r#"{"watchdog":{"enabled":false},"defaults":{"base_url":"https://old.test","api_key":"old-example-key"}}"#);
    let entry = entry(
        "preset",
        "",
        json!({"base_url":"https://new.test","format":[{"name":"preset/b","command":"b","stages":["request"]},{"keep":"user/a"}]}),
    );
    config(
        &h,
        json!({"format":[{"name":"user/a","command":"a","args":["--key","private-args"],"env":{"K":"private-env"},"stages":["request"]}],"plugin":[entry]}),
    );
    let d = run(&h, &["config", "show", "--preview"], 0);
    assert_eq!(d["sources"]["format.preset/b"], "plugin:preset");
    assert_eq!(d["stages"]["request"], json!(["preset/b", "user/a"]));
    assert_eq!(d["sources"]["format.user/a"], "toml");
    assert_eq!(d["values"]["format"][1]["env"]["K"]["secret"], true);
    assert_eq!(d["withheld"][0]["key"], "api_key");
    assert!(d["values"].get("api_key").is_none());
    assert!(!d.to_string().contains("private-"));
}

#[test]
fn invalid_layers_stop_before_any_later_plugin() {
    let h = TestHome::new();
    for layer in [
        json!({"listen_addr":"0.0.0.0:12"}),
        json!({"log_file":"file"}),
        json!({"plugin":[]}),
        json!({"format":[{"keep":"gone"}]}),
        json!({"format":[{"name":"other/f","command":"f","stages":["request"]}]}),
        json!({"retry":{"rules":[{"max_attempts":null}]}}),
        json!({"no_such_option":1}),
    ] {
        config(
            &h,
            json!({"base_url":"https://a.test","plugin":[entry("first","",layer),entry("never","reject",json!({}))]}),
        );
        let d = run(&h, &["config", "check"], 3);
        assert_eq!(d["error"]["details"]["plugin"], "first", "{d}");
    }
}

#[test]
fn conflicting_presets_identify_the_original_entry_in_either_order() {
    let h = TestHome::new();
    let new = json!({"name":"suite/one","command":"preset","stages":["request"]});
    let keep = json!({"keep":"suite/one"});
    for (rows, first, second) in [
        (json!([new, keep]), "plugin:suite", "toml"),
        (json!([keep, new]), "toml", "plugin:suite"),
    ] {
        config(
            &h,
            json!({"base_url":"https://a.test", "format":[new], "plugin":[entry("suite", "", json!({"format":rows}))]}),
        );
        let doc = run(&h, &["config", "check"], 3);
        let conflict = &doc["error"]["details"]["conflict"];
        assert_eq!(conflict["name"], "suite/one");
        assert_eq!(conflict["first"]["source"], first);
        assert_eq!(conflict["second"]["source"], second);
    }
}

#[test]
fn preset_is_probed_on_request_and_live_chain_is_not_rebuilt_from_disk() {
    let h = TestHome::new();
    h.settings(r#"{"watchdog":{"enabled":false}}"#);
    let preset = entry(
        "suite",
        "",
        json!({"format":[{"keep":"first"},{"name":"suite/second","command":common::format_echo_path(),"stages":["request","response"]}]}),
    );
    config(
        &h,
        json!({"listen_addr":"127.0.0.1:0","base_url":"https://a.test","plugin":[preset],"format":[{"name":"first","command":common::format_echo_path(),"stages":["request","response"]}]}),
    );
    let checked = run(&h, &["config", "check", "--formats"], 0);
    assert_eq!(checked["formats"][1]["program"], "format-echo");
    let plain = h
        .cmd()
        .args(["config", "check", "--formats"])
        .output()
        .unwrap();
    assert!(plain.status.success());
    assert!(
        String::from_utf8_lossy(&plain.stdout).contains("Plugin dry runs: 1; format handshakes: 2")
    );
    let static_doc = run(&h, &["config", "show", "--chain", "programs"], 0);
    assert_eq!(static_doc["programs"].as_array().unwrap().len(), 1);
    assert_eq!(static_doc["plugins"][0]["name"], "suite");
    assert!(!h.path().join("data/plugins").exists());
    let port = run(&h, &["start"], 0)["port"].to_string();
    h.stop_on_drop(port.parse().unwrap());
    config(&h, json!({"base_url":"https://later.test"}));
    let doc = run(&h, &["status", "default", "--chain"], 0);
    let live = &doc["instances"][0];
    assert_eq!(live["formats"][1]["plugin"], "suite");
    assert_eq!(live["stages"]["request"], json!(["first", "suite/second"]));
    assert_eq!(live["stages"]["response"], json!(["suite/second", "first"]));
}

#[test]
fn settings_are_additive_and_secret_placeholders_survive_reordering() {
    let h = TestHome::new();
    let mut global = entry("shared", "", json!({"base_url":"https://secret.test"}));
    let url = "https://user:private-password@a.test/?key=hidden-url-key";
    global["args"] = json!(["", url]);
    let local = entry("local", "", json!({"history":{"body_budget_mb":9}}));
    h.settings(&json!({"plugins":[global,local]}).to_string());
    let mut shown = run(&h, &["settings", "get", "plugins"], 0);
    assert!(!shown.to_string().contains("secret.test"));
    assert_eq!(
        shown["value"][0]["args"][1],
        json!({"secret":true,"url":"https://***@a.test/?key=***"})
    );
    let entries = shown["value"].as_array_mut().unwrap();
    entries.reverse();
    run(
        &h,
        &["settings", "set", "plugins", &json!(entries).to_string()],
        0,
    );
    config(&h, json!({"listen_addr":"127.0.0.1:0"}));
    let stored: Value =
        serde_json::from_slice(&fs::read(h.path().join("settings.json")).unwrap()).unwrap();
    assert_eq!(stored["plugins"][1]["args"][1], url);
    let result = run(&h, &["config", "show", "--preview"], 0);
    assert_eq!(result["values"]["history"]["body_budget_mb"], 9);
    assert_eq!(result["values"]["base_url"], "https://secret.test");
    config(&h, json!({"plugin":[global]}));
    let disk = run(&h, &["config", "show"], 3);
    assert!(!disk.to_string().contains("private-password"));
    assert!(!disk.to_string().contains("hidden-url-key"));
    let bad = run(&h, &["config", "show", "--preview"], 3);
    assert_eq!(bad["diagnostics"][0]["key"], "plugin[0].name");
}

#[test]
fn check_is_explicit_and_names_the_skipped_check() {
    let h = TestHome::new();
    let mut probe = entry("probe", "", json!({}));
    let copy = h.path().join(format!("sh{}", std::env::consts::EXE_SUFFIX));
    fs::copy(probe["command"].as_str().unwrap(), &copy).unwrap();
    probe["command"] = json!(copy);
    probe["args"] = json!(["-c"]);
    config(&h, json!({"base_url":"https://a.test","plugin":[probe]}));
    run(&h, &["config", "show", "--effective"], 0);
    assert_eq!(
        run(&h, &["config", "check"], 3)["error"]["details"]["kind"],
        "blocked"
    );
    h.settings(r#"{"plugin_skip_checks":["probe"]}"#);
    assert_eq!(
        run(&h, &["config", "check"], 0)["plugins"][0]["check"],
        "skipped"
    );
}

#[test]
fn registered_commands_are_home_scoped_and_cannot_shadow_builtins() {
    let h = TestHome::new();
    let probe = entry("probe", "", json!({}));
    let exe = probe["command"].as_str().unwrap();
    for name in ["install", "upgrade", "help", "status", "__serve", "plugin"] {
        let result = run(
            &h,
            &["plugin", "register", name, "--plugin", "probe", exe],
            1,
        );
        assert_eq!(result["error"]["code"], "command_failed");
    }
    let args = [
        "plugin", "register", "sample", "--plugin", "probe", exe, "--json", "--", "command",
    ];
    for changed in [true, false] {
        let out = h.cmd().args(args).output().unwrap();
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
        assert_eq!(
            serde_json::from_slice::<Value>(&out.stdout).unwrap()["changed"],
            changed
        );
    }
    assert_eq!(
        run(&h, &["plugin", "list"], 0)["commands"][0]["name"],
        "sample"
    );
    let out = h.cmd().arg("--help").output().unwrap();
    assert!(String::from_utf8_lossy(&out.stdout).contains("Third-party plugin commands: sample"));
    let doc = run(&h, &["sample", "--help", "one two"], 19);
    assert_eq!(doc["args"], json!(["--help", "one two", "--json"]));
    assert_eq!(doc["home"], json!(h.path()));
    let other = TestHome::new();
    assert_eq!(run(&other, &["plugin", "list"], 0)["commands"], json!([]));
    assert_eq!(
        run(
            &h,
            &["plugin", "register", "sample", "--plugin", "other", exe],
            1
        )["error"]["details"]["reason"],
        "already_registered"
    );
    assert_eq!(
        run(&h, &["plugin", "unregister", "sample"], 0)["changed"],
        true
    );
    assert_eq!(
        h.cmd().arg("sample").output().unwrap().status.code(),
        Some(2)
    );
    let moved = h
        .path()
        .join(format!("other{}", std::env::consts::EXE_SUFFIX));
    fs::copy(exe, &moved).unwrap();
    run(
        &h,
        &[
            "plugin",
            "register",
            "gone",
            "--plugin",
            "probe",
            moved.to_str().unwrap(),
        ],
        0,
    );
    fs::remove_file(&moved).unwrap();
    let report = run(&h, &["doctor"], 0);
    let file = report["files"]
        .as_array()
        .unwrap()
        .iter()
        .find(|f| f["kind"] == "plugin_commands")
        .unwrap();
    assert_eq!(
        file["diagnostics"][0]["details"]["kind"],
        "program_not_found"
    );
}

/// 独立插件不属于 aproxy 的构建依赖。显式构建之后在同一目标目录跑这条测试。
#[test]
#[ignore = "cargo build -p aproxy-tui, then cargo test --test plugins -- --ignored"]
fn tui_only_shows_registered_runs_even_when_a_port_is_reused() {
    let h = TestHome::new();
    h.settings(r#"{"watchdog":{"enabled":false}}"#);
    let tui =
        Path::new(APROXY).with_file_name(format!("aproxy-tui{}", std::env::consts::EXE_SUFFIX));
    assert!(tui.is_file());
    config(
        &h,
        json!({"base_url":"https://visible.test","listen_addr":"127.0.0.1:0","plugin":[{"name":"aproxy-tui","command":tui,"args":["start"]}]}),
    );
    run(&h, &["config", "check"], 0);
    assert_eq!(run(&h, &["plugin", "list"], 0)["commands"], json!([]));
    let first = run(&h, &["start"], 0)["port"].to_string();
    h.stop_on_drop(first.parse().unwrap());
    // tui 与宿主独立发版，注册后也要透传 --version，不能误报宿主的版本。
    let direct = h.cmd_with(&tui).arg("--version").output().unwrap();
    let registered = h.cmd().args(["tui", "--version"]).output().unwrap();
    assert!(direct.status.success() && registered.status.success());
    assert!(direct.stdout.starts_with(b"aproxy-tui v"));
    assert_eq!(registered.stdout, direct.stdout);
    let second = run(&h, &["start"], 0)["port"].to_string();
    h.stop_on_drop(second.parse().unwrap());
    assert_eq!(
        run(&h, &["tui"], 0)["instances"].as_array().unwrap().len(),
        2
    );
    run(&h, &["stop", &first], 0);
    config(
        &h,
        json!({"base_url":"https://unrelated.test","listen_addr":format!("127.0.0.1:{first}")}),
    );
    run(&h, &["start"], 0);
    let visible = run(&h, &["tui"], 0);
    assert_eq!(visible["instances"].as_array().unwrap().len(), 1);
    assert_eq!(
        visible["instances"][0]["instance"]["listen_addr"],
        format!("127.0.0.1:{second}")
    );
    run(&h, &["stop", &second], 0);
    assert_eq!(run(&h, &["tui"], 0)["instances"], json!([]));
}
