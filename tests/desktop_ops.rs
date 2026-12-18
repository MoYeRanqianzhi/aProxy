//! 桌面宿主的测试只观察自己的临时主目录，不启动 Tauri，也不依赖当前用户配置。
mod common;
use aproxy::{desktop::DesktopHome, spec};
use aproxy_ipc::enumerate::{Enumerated, Liveness};
use common::ReportExit as _;
use common::{TestHome, free_port};
use serde_json::json;

#[test]
fn discovery_secrets_and_desire_tokens_are_bound_to_the_home_and_window() {
    let home = TestHome::new();
    let host = DesktopHome::new(home.path().into(), env!("CARGO_BIN_EXE_aproxy").into()).unwrap();
    let port = free_port();
    let file = home.path().join("test.toml");
    std::fs::write(&file,"base_url='https://api.invalid'\nproxy='http://user:pa%22ssword-long@proxy.invalid/?q=query-credential'\napi_key='file-credential'\n[extra_headers]\nx-safe-name='header-credential'\n").unwrap();
    std::fs::write(
        home.path().join("settings.json"),
        serde_json::to_vec(&json!({"defaults":{"base_url":"https://other.invalid", "api_key":"withheld-credential"},"update":{"download_proxy":"http://user:update-proxy-secret@localhost","download_chain":[{"url":"https://example.invalid/{asset}?key=chain-credential"}]}})).unwrap(),
    )
    .unwrap();
    let mut desired = spec::InstanceSpec {
        schema: spec::SCHEMA,
        config_path: Some(file.display().to_string()),
        overrides: Default::default(),
        pinned_port: None,
        env: Default::default(),
        log_path: home.path().join("logs/test").display().to_string(),
    };
    desired.overrides.api_key = Some(r#"private-"\credential"#.into());
    let run = home.path().join("run");
    spec::write_restore_in(&run, &port.to_string(), &desired).unwrap();
    let sample = [Enumerated {
        port,
        liveness: Liveness::Down,
        instance: None,
        status: None,
        reason: None,
        restore_pending: true,
        restore_reason: None,
    }];
    let observe = |host: &DesktopHome| host.inspect(&sample).remove(&port).unwrap();
    let f = observe(&host);
    for secret in [
        "query-credential",
        "pa\"ssword-long",
        "file-credential",
        "header-credential",
        "withheld-credential",
        "update-proxy-secret",
        "chain-credential",
        r#"private-"\credential"#,
    ] {
        assert!(!f.secrets.replace(secret).contains(secret));
    }
    let token = f.restore.unwrap();
    assert_eq!(Some(token.clone()), observe(&host).restore);
    let other = DesktopHome::new(home.path().into(), env!("CARGO_BIN_EXE_aproxy").into()).unwrap();
    assert_ne!(Some(token.clone()), observe(&other).restore);
    desired.overrides.api_key = Some("different-credential".into());
    spec::write_restore_in(&run, &port.to_string(), &desired).unwrap();
    assert_ne!(Some(token), observe(&host).restore);
    std::fs::write(&file, "api_key={ secret='private-credential' }").unwrap();
    assert!(!host.inspect(&sample).contains_key(&port));
}

#[tokio::test]
async fn explicit_home_control_keeps_the_selected_process_alive_on_identity_mismatch() {
    use aproxy::{config::Overrides, ops::start};
    use aproxy_ipc::client::shutdown_for_run_in;
    let home = TestHome::new();
    home.settings(r#"{"watchdog":{"enabled":false},"defaults":{"base_url":"http://127.0.0.1:9"}}"#);
    let file = home.path().join("config.toml");
    std::fs::write(&file, "listen_addr='127.0.0.1:0'\n").unwrap();
    let cfg =
        start::resolve_runtime_config_in(home.path(), &Overrides::default(), Some(&file)).unwrap();
    let log = start::daemon_log_path_in(home.path(), Some("logs/own.log"));
    assert!(log.starts_with(home.path()));
    let spec = spec::capture(Some(&file), Default::default(), &log);
    let exe = std::path::Path::new(env!("CARGO_BIN_EXE_aproxy"));
    assert!(matches!(
        start::preflight_in(home.path(), &cfg.listen_addr)
            .await
            .unwrap(),
        start::Preflight::Clear
    ));
    let live = start::launch_in(home.path(), exe, &spec, &spec::Launch::new("start"))
        .await
        .unwrap()
        .instance;
    let port = aproxy::daemon::port_of(&live.listen_addr);
    home.stop_on_drop(port.parse().unwrap());
    let dir = home.path().join("run");
    let mut old = live.clone();
    old.instance_id.push('x');
    assert!(matches!(
        shutdown_for_run_in(&dir, port, &old, false).await,
        Err(aproxy_ipc::client::IpcError::RunChanged)
    ));
    let mut recycled = live.clone();
    recycled.start.push('x');
    assert!(matches!(
        shutdown_for_run_in(&dir, port, &recycled, false).await,
        Err(aproxy_ipc::client::IpcError::RunChanged)
    ));
    assert_eq!(
        aproxy::daemon::ipc_ping_in(&dir, port)
            .await
            .unwrap()
            .instance,
        live
    );
    shutdown_for_run_in(&dir, port, &live, false).await.unwrap();
    assert!(
        aproxy::daemon::wait_until_gone_in(&dir, port, std::time::Duration::from_secs(12)).await
    );
}

#[tokio::test]
async fn window_operations_refuse_stale_choices_replaced_runs_and_responsive_force() {
    use aproxy_ipc::desktop::{ChoiceKind, Fault};
    let home = TestHome::new();
    home.settings(r#"{"watchdog":{"enabled":false},"aliases":{"primary":"unused"}}"#);
    let file = home.path().join("config.toml");
    std::fs::write(
        &file,
        "base_url='http://127.0.0.1:9'\nlisten_addr='127.0.0.1:0'\napi_key='test-private-key'\n",
    )
    .unwrap();
    let host = DesktopHome::new(home.path().into(), env!("CARGO_BIN_EXE_aproxy").into()).unwrap();
    let ops: &dyn aproxy_ipc::desktop::DesktopOps = &host;
    let first = ops.list_configs().await.unwrap();
    let stale = first[0].target.clone();
    let fresh = ops.list_configs().await.unwrap();
    assert!(matches!(
        ops.start_instance(stale).await,
        Err(Fault::DesktopChanged {})
    ));
    let start = fresh
        .iter()
        .find(|o| o.target.kind == ChoiceKind::Default)
        .unwrap();
    let one = ops.start_instance(start.target.clone()).await.unwrap();
    home.stop_on_drop(one.port);
    assert_eq!(
        aproxy::daemon::ipc_ping_in(&home.path().join("run"), &one.port.to_string())
            .await
            .unwrap()
            .instance
            .launch_reason,
        "start"
    );
    assert!(matches!(
        ops.force_stop_instance(one.clone()).await,
        Err(Fault::DesktopForceRefused { .. })
    ));
    let two = ops.restart_instance(one.clone()).await.unwrap();
    home.stop_on_drop(two.port);
    assert_eq!(
        aproxy::daemon::ipc_ping_in(&home.path().join("run"), &two.port.to_string())
            .await
            .unwrap()
            .instance
            .launch_reason,
        "restart"
    );
    assert_ne!(one.instance_id, two.instance_id);
    assert!(matches!(
        ops.stop_instance(one.clone()).await,
        Err(Fault::DesktopChanged {})
    ));
    assert!(matches!(
        ops.restart_instance(one.clone()).await,
        Err(Fault::DesktopChanged {})
    ));
    assert!(matches!(
        ops.force_stop_instance(one).await,
        Err(Fault::DesktopChanged {})
    ));
    let dir = home.path().join("run");
    let p = two.port.to_string();
    let saved = spec::read_restore_in(&dir, &p).unwrap().unwrap().spec;
    assert_eq!(
        aproxy::daemon::ipc_ping_in(&dir, &p)
            .await
            .unwrap()
            .instance
            .instance_id,
        two.instance_id
    );
    ops.stop_instance(two.clone()).await.unwrap();
    assert!(matches!(
        ops.forget_restore(two.port, String::new()).await,
        Err(Fault::DesktopTarget {})
    ));
    spec::write_restore_in(&dir, &p, &saved).unwrap();
    let sample = aproxy_ipc::enumerate::enumerate_in(home.path())
        .await
        .instances;
    let observe = || {
        host.inspect(&sample)
            .remove(&two.port)
            .unwrap()
            .restore
            .unwrap()
    };
    let token = observe();
    let mut other = saved.clone();
    other.overrides.api_key = Some("replaced-private-key".into());
    spec::write_restore_in(&dir, &p, &other).unwrap();
    assert!(matches!(
        ops.forget_restore(two.port, token.clone()).await,
        Err(Fault::DesktopChanged {})
    ));
    assert!(matches!(
        ops.restore_instance(two.port, token).await,
        Err(Fault::DesktopChanged {})
    ));
    let three = ops.restore_instance(two.port, observe()).await.unwrap();
    home.stop_on_drop(three.port);
    ops.stop_instance(three).await.unwrap();
    spec::write_restore_in(&dir, &p, &saved).unwrap();
    ops.forget_restore(two.port, observe()).await.unwrap();
    assert!(spec::read_restore_in(&dir, &p).unwrap().is_none());
}

#[test]
fn unresponsive_test_child() {
    if std::env::var_os("APROXY_TEST_SLEEP_FOR_PARENT").is_some() {
        std::thread::sleep(std::time::Duration::from_secs(60));
    }
}

#[tokio::test]
async fn force_targets_only_the_owned_unresponsive_test_process() {
    use aproxy_ipc::desktop::{InstanceOps, Run};
    let home = TestHome::new();
    let port = free_port();
    let dir = home.path().join("run");
    let mut child = home
        .cmd_with(std::env::current_exe().unwrap())
        .args(["--exact", "unresponsive_test_child"])
        .env("APROXY_TEST_SLEEP_FOR_PARENT", "1")
        .spawn()
        .unwrap();
    let pid = child.id();
    let start = aproxy_ipc::ledger::start_marker(pid).unwrap();
    let id = "aced000000000001".to_owned();
    let rec = aproxy::daemon::InstanceRecord {
        launch_reason: "unknown".into(),
        launch_note: String::new(),
        pid,
        start,
        instance_id: id.clone(),
        version: "0.2.0".into(),
        listen_addr: format!("127.0.0.1:{port}"),
        config_path: None,
        base_url: "http://127.0.0.1:9".into(),
        started_at: 1,
        log_path: None,
        foreground: false,
    };
    aproxy::daemon::write_instance_file_in(&dir, &rec).unwrap();
    let host = DesktopHome::new(home.path().into(), env!("CARGO_BIN_EXE_aproxy").into()).unwrap();
    let result = host
        .force_stop_instance(Run {
            port,
            instance_id: id,
        })
        .await;
    if result.is_err() {
        let _ = child.kill();
    }
    child.wait().report_exit().unwrap();
    result.unwrap();
    assert!(aproxy::daemon::read_instance_file_in(&dir, &port.to_string()).is_none());
}

#[tokio::test]
async fn file_form_preserves_unedited_text_and_never_echoes_credentials() {
    use aproxy_ipc::desktop::{ConfigOps, ConfigTarget, Edit, Fault, InstanceOps};
    let home = TestHome::new();
    let host = DesktopHome::new(home.path().into(), env!("CARGO_BIN_EXE_aproxy").into()).unwrap();
    let p = home.path().join("config.toml");
    let old = r#"# keep this comment
base_url = 'https://example.invalid/v1?token=private-query'
api_key = 'private-"\long-key' # private
proxy = 'http://proxy-user:private-password@localhost:8080'
[extra_headers]
'x.team' = 'private-header' # keep header comment
[[retry.rules]]
body = 'model unavailable|private-header'
max_attempts = 1
"#;
    std::fs::write(&p, old).unwrap();
    home.settings(r#"{"ui":{"raw":"ui-private-text"},"watchdog":{"enabled":false}}"#);
    let target = ConfigTarget::Default {
        id: host.list_configs().await.unwrap()[0].target.id.clone(),
    };
    let read = host.read_config(target.clone()).await.unwrap();
    assert!(!read.external_acl);
    let assert_safe = |v: serde_json::Value| {
        let raw = v.to_string();
        for secret in [
            r#"private-\"\\long-key"#,
            "private-query",
            "proxy-user",
            "private-password",
            "private-header",
            "private-new-header",
            "ui-private-text",
        ] {
            assert!(!raw.contains(secret), "secret escaped projection");
        }
    };
    assert!(read.fields.iter().any(|f| f.key == "api_key"
        && matches!(
            f.value,
            aproxy_ipc::desktop::Cell::Secret {
                set: true,
                flag: None
            }
        )));
    // 规则要显示完整的匹配条件，同时不能把规则里出现的已知凭据送到窗口。
    let rule = read.fields.iter().find(|f| f.key == "retry.rules").unwrap();
    assert!(rule.editable && rule.revision.is_some());
    assert!(json!(rule.value).to_string().contains("model unavailable|"));
    assert_safe(json!(read));
    assert_safe(json!(host.read_settings().await.unwrap()));
    let patch = || -> Vec<Edit> {
        serde_json::from_value(json!([{ "op":"set-header","key":"extra_headers","name":"x.team","value":"private-new-header"},{"op":"set","key":"timeouts.connect_secs","value":19}])).unwrap()
    };
    let validation = host.validate_config(target.clone(), patch()).await.unwrap();
    assert!(validation.can_save);
    assert_safe(json!(validation));
    assert_eq!(std::fs::read_to_string(&p).unwrap(), old);
    let saved = host
        .write_config(target.clone(), patch(), false)
        .await
        .unwrap();
    assert!(saved.changed && saved.instances_to_restart.is_empty());
    let updated = std::fs::read_to_string(&p).unwrap();
    assert!(updated.starts_with(old.split("'x.team'").next().unwrap()));
    assert!(updated.contains("# keep header comment") && updated.contains("private-new-header"));
    assert!(
        !host
            .write_config(target.clone(), patch(), false)
            .await
            .unwrap()
            .changed
    );
    let invalid: Vec<Edit> = serde_json::from_value(
        json!([{"op":"set","key":"listen_addr","value":"private-new-header"}]),
    )
    .unwrap();
    let fault = host.write_config(target, invalid, false).await.unwrap_err();
    assert!(matches!(fault, Fault::DesktopConfig { .. }));
    assert_safe(json!(fault));
    assert_eq!(std::fs::read_to_string(&p).unwrap(), updated);
    assert!(host.set_watchdog(true).await.unwrap());
    assert!(host.read_settings().await.unwrap().watchdog_enabled);
    assert!(
        std::fs::read_to_string(home.path().join("settings.json"))
            .unwrap()
            .contains("ui-private-text")
    );
}

#[tokio::test]
async fn instance_form_edits_limits_lists_and_inherited_rules_without_changing_defaults() {
    use aproxy_ipc::desktop::{ConfigOps, ConfigTarget, Edit, Fault, InstanceOps};
    let home = TestHome::new();
    let host = DesktopHome::new(home.path().into(), env!("CARGO_BIN_EXE_aproxy").into()).unwrap();
    let path = home.path().join("config.toml");
    let original = "base_url = 'https://example.invalid' # keep\napi_key = 'protected-value'\n";
    std::fs::write(&path, original).unwrap();
    let defaults = r#"{"defaults":{"allowed_hosts":["example.org"],"retry":{"rules":[{"body":"blocked|protected-value","max_attempts":3},{"status":[429],"max_attempts":0}]}}}"#;
    home.settings(defaults);
    let target = ConfigTarget::Default {
        id: host.list_configs().await.unwrap()[0].target.id.clone(),
    };
    let view = host.read_config(target.clone()).await.unwrap();
    assert!(
        view.fields
            .iter()
            .all(|f| f.editable || matches!(f.key.as_str(), "extra_headers" | "override_headers"))
    );
    let rules = view.fields.iter().find(|f| f.key == "retry.rules").unwrap();
    assert!(!json!(view).to_string().contains("protected-value"));
    let edits = || -> Vec<Edit> {
        serde_json::from_value(json!([
            {"op":"set", "key":"delivery", "value":"forward"},
            {"op":"set", "key":"disk_cache", "value":false},
            {"op":"set", "key":"max_request_mb", "value":0},
            {"op":"set", "key":"max_response_mb", "value":73},
            {"op":"set", "key":"history.body_budget_mb", "value":0},
            {"op":"set", "key":"retry.max_backoff_secs", "value":0},
            {"op":"set", "key":"allowed_hosts", "value":[]},
            {"op":"set", "key":"allowed_origins", "value":["https://app.example.org"]},
            {"op":"set", "key":"log_file", "value":"example.log"},
            {"op":"rows", "key":"retry.rules", "revision":rules.revision, "rows":[
                {"from":1, "fields":{"path":"/fast", "status":null}},
                {"from":0, "fields":{"max_attempts":4}},
                {"fields":{"body":"quota", "status":[400,401], "max_attempts":1}}
            ]}
        ]))
        .unwrap()
    };
    let validation = host.validate_config(target.clone(), edits()).await.unwrap();
    assert!(validation.can_save, "{:?}", validation.diagnostics);
    assert_eq!(std::fs::read_to_string(&path).unwrap(), original);
    // 同一表里的全局默认在预览之后变了，旧下标不能套到新规则上。
    home.settings(&defaults.replace("blocked", "wait"));
    assert!(matches!(
        host.write_config(target.clone(), edits(), false).await,
        Err(Fault::DesktopChanged {})
    ));
    home.settings(defaults);
    host.write_config(target.clone(), edits(), false)
        .await
        .unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(text.starts_with(original));
    let file = aproxy::config::view::file_value(&text).unwrap();
    assert_eq!(
        file["retry"]["rules"],
        json!([
            {"path":"/fast", "max_attempts":0}, {"body":"blocked|protected-value", "max_attempts":4},
            {"body":"quota", "status":[400,401], "max_attempts":1}
        ])
    );
    assert_eq!(file["retry"]["max_backoff_secs"], 0);
    assert_eq!(file["history"]["body_budget_mb"], 0);
    assert_eq!(file["max_request_mb"], 0);
    assert_eq!(file["max_response_mb"], 73);
    assert_eq!(file["delivery"], "forward");
    assert_eq!(file["disk_cache"], false);
    assert_eq!(file["allowed_hosts"], json!([]));
    assert_eq!(file["allowed_origins"], json!(["https://app.example.org"]));
    assert_eq!(file["log_file"], "example.log");

    let view = host.read_config(target.clone()).await.unwrap();
    let rev = &view
        .fields
        .iter()
        .find(|f| f.key == "retry.rules")
        .unwrap()
        .revision;
    for change in [
        json!({"body":"["}),
        json!({"status":[700]}),
        json!({"max_attempts":null}),
    ] {
        let bad = serde_json::from_value(json!([{"op":"rows","key":"retry.rules","revision":rev,"rows":[{"from":0,"fields":change}]}])).unwrap();
        let Err(Fault::DesktopConfig { diagnostics }) =
            host.write_config(target.clone(), bad, false).await
        else {
            panic!("invalid retry rule accepted or returned the wrong error");
        };
        let key = format!(
            "retry.rules[0].{}",
            change.as_object().unwrap().keys().next().unwrap()
        );
        assert_eq!(diagnostics[0].key.as_deref(), Some(key.as_str()));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), text);
    }
    let clear =
        serde_json::from_value(json!([{"op":"rows","key":"retry.rules","revision":rev,"rows":[]}]))
            .unwrap();
    host.write_config(target.clone(), clear, false)
        .await
        .unwrap();
    let view = host.read_config(target.clone()).await.unwrap();
    let rules = view.fields.iter().find(|f| f.key == "retry.rules").unwrap();
    assert_eq!(json!(rules.value)["items"], json!([]));
    let unset = serde_json::from_value(json!([{"op":"unset","key":"retry.rules"},{"op":"unset","key":"history.body_budget_mb"},{"op":"unset","key":"delivery"}])).unwrap();
    host.write_config(target.clone(), unset, false)
        .await
        .unwrap();
    let view = host.read_config(target).await.unwrap();
    let field = |key| view.fields.iter().find(|f| f.key == key).unwrap();
    assert_eq!(
        json!(field("retry.rules").value)["items"]
            .as_array()
            .unwrap()
            .len(),
        2
    );
    assert_eq!(
        json!(field("history.body_budget_mb").value)["decimal"],
        "64"
    );
    assert_eq!(json!(field("delivery").value)["text"], "retry");
    assert_eq!(
        std::fs::read_to_string(home.path().join("settings.json")).unwrap(),
        defaults
    );
}

#[tokio::test]
async fn instance_form_can_create_both_chains_and_edit_inline_or_dotted_rules() {
    use aproxy_ipc::desktop::{ConfigOps, ConfigTarget, InstanceOps};
    let home = TestHome::new();
    let path = home.path().join("config.toml");
    let host = DesktopHome::new(home.path().into(), env!("CARGO_BIN_EXE_aproxy").into()).unwrap();
    for original in [
        "",
        "retry = { rules = [{ max_attempts = 1 }] }",
        "retry.rules = [{ max_attempts = 1 }]",
        "[[retry.rules]]\nmax_attempts = 1 # attempt count",
    ] {
        std::fs::write(
            &path,
            format!("base_url = 'https://example.invalid'\n{original}\n"),
        )
        .unwrap();
        let target = ConfigTarget::Default {
            id: host.list_configs().await.unwrap()[0].target.id.clone(),
        };
        let view = host.read_config(target.clone()).await.unwrap();
        let revision = |key| &view.fields.iter().find(|f| f.key == key).unwrap().revision;
        let source = (!original.is_empty()).then_some(0);
        let patch = serde_json::from_value(json!([
            {"op":"rows", "key":"retry.rules", "revision":revision("retry.rules"), "rows":[
                {"from":source,"fields":{"path":"/v1/.*", "max_attempts":2}},
                {"fields":{"body":"busy", "max_attempts":0}}
            ]},
            {"op":"rows", "key":"format", "revision":revision("format"), "rows":[
                {"fields":{"command":"program", "args":["one argument", ""], "stages":["request"], "env":{"X.Y":"test-value"}}}
            ]},
            {"op":"set","key":"retry.max_backoff_secs","value":12}
        ])).unwrap();
        host.write_config(target, patch, false).await.unwrap();
        let text = std::fs::read_to_string(&path).unwrap();
        let file = aproxy::config::view::file_value(&text).unwrap();
        assert_eq!(
            file["retry"],
            json!({"max_backoff_secs":12,"rules":[
                {"path":"/v1/.*","max_attempts":2},{"body":"busy","max_attempts":0}
            ]}),
            "{text}"
        );
        assert_eq!(file["format"][0]["args"], json!(["one argument", ""]));
        assert_eq!(file["format"][0]["env"], json!({"X.Y":"test-value"}));
        if original.contains('#') {
            assert!(text.contains("# attempt count"));
        }
    }
}

#[tokio::test]
async fn plugin_check_edits_change_only_one_name_in_current_settings() {
    use aproxy_ipc::desktop::{ConfigOps, Fault};
    let home = TestHome::new();
    let host = DesktopHome::new(home.path().into(), env!("CARGO_BIN_EXE_aproxy").into()).unwrap();
    let path = home.path().join("settings.json");
    assert!(
        host.read_settings()
            .await
            .unwrap()
            .plugin_skip_checks
            .is_empty()
    );
    home.settings(r#"{"plugin_skip_checks":["external"],"ui":{"custom":true}}"#);
    for _ in 0..2 {
        assert_eq!(
            host.set_plugin_check("local".into(), true).await.unwrap(),
            ["external", "local"]
        );
    }
    assert!(matches!(
        host.set_plugin_check("bad.name".into(), true).await,
        Err(Fault::DesktopBadInput {})
    ));
    assert_eq!(
        host.set_plugin_check("local".into(), false).await.unwrap(),
        ["external"]
    );
    assert!(
        host.set_plugin_check("external".into(), false)
            .await
            .unwrap()
            .is_empty()
    );
    let stored: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    assert_eq!(stored, json!({"schema":1,"ui":{"custom":true}}));
    let broken = r#"{"plugin_skip_checks":["external",null]}"#;
    home.settings(broken);
    assert!(matches!(
        host.set_plugin_check("local".into(), true).await,
        Err(Fault::DesktopConfig { .. })
    ));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), broken);
}

#[tokio::test]
async fn plugin_rows_do_not_copy_global_entries_or_replace_private_operands() {
    use aproxy_ipc::desktop::{ConfigOps, ConfigTarget, Edit, InstanceOps};
    let home = TestHome::new();
    home.settings(
        r#"{"plugins":[{"name":"shared","command":"global","env":{"TOKEN":"global-secret"}}]}"#,
    );
    let host = DesktopHome::new(home.path().into(), env!("CARGO_BIN_EXE_aproxy").into()).unwrap();
    let path = home.path().join("config.toml");
    std::fs::write(&path, "base_url='https://example.invalid'\n[[plugin]]\nname='local'\ncommand='exec'\nargs=['--key','original-secret']\n[plugin.env]\nKEY='hidden-value'\n").unwrap();
    let target = ConfigTarget::Default {
        id: host.list_configs().await.unwrap()[0].target.id.clone(),
    };
    let view = host.read_config(target.clone()).await.unwrap();
    let field = view.fields.iter().find(|f| f.key == "plugin").unwrap();
    let shown = json!(field).to_string();
    for hidden in ["shared", "original-secret", "hidden-value", "global-secret"] {
        assert!(!shown.contains(hidden));
    }
    let patch = |name: &str| -> Vec<Edit> {
        serde_json::from_value(
            json!([{"op":"rows","key":"plugin","revision":field.revision,"rows":[
                {"fields":{"name":name,"command":"aproxy-tui","args":["start"]}},
                {"from":0,"fields":{"timeout_secs":12}}
            ]}]),
        )
        .unwrap()
    };
    let bad = host
        .validate_config(target.clone(), patch("shared"))
        .await
        .unwrap();
    assert!(!bad.can_save);
    assert!(
        bad.diagnostics
            .iter()
            .any(|i| i.key.as_deref() == Some("plugin[0].name"))
    );
    host.write_config(target, patch("aproxy-tui"), false)
        .await
        .unwrap();
    let text = std::fs::read_to_string(path).unwrap();
    let file = aproxy::config::view::file_value(&text).unwrap();
    assert_eq!(file["plugin"].as_array().unwrap().len(), 2);
    assert_eq!(file["plugin"][0]["name"], "aproxy-tui");
    assert_eq!(file["plugin"][1]["env"]["KEY"], "hidden-value");
    assert_eq!(file["plugin"][1]["args"][1], "original-secret");
    assert_eq!(file["plugin"][1]["timeout_secs"], 12);
    assert!(!home.path().join("data/plugins").exists());
}

#[tokio::test]
async fn ordered_format_edits_keep_hidden_arguments_comments_and_env_with_their_program() {
    use aproxy_ipc::desktop::{ConfigOps, ConfigTarget, Edit, Fault, InstanceOps};
    let home = TestHome::new();
    let host = DesktopHome::new(home.path().into(), env!("CARGO_BIN_EXE_aproxy").into()).unwrap();
    let path = home.path().join("config.toml");
    let original = r#"base_url = 'https://example.invalid'
[[format]]
command = 'first'
stages = ['request']
args = ['--token', 'original-secret', '--key=inline-secret', 'tail']
timeout_secs = 20 # keep timeout
[format.env]
KEEP = 'private-env' # keep env
DROP = 'discarded'
[[format]]
command = 'second'
stages = ['retry']
env = { OTHER = 'other-secret' }
"#;
    std::fs::write(&path, original).unwrap();
    let target = ConfigTarget::Default {
        id: host.list_configs().await.unwrap()[0].target.id.clone(),
    };
    let view = host.read_config(target.clone()).await.unwrap();
    let rev = &view
        .fields
        .iter()
        .find(|f| f.key == "format")
        .unwrap()
        .revision;
    let patch = |rows| -> Vec<Edit> {
        serde_json::from_value(json!([{"op":"rows","key":"format","revision":rev,"rows":rows}]))
            .unwrap()
    };
    // retry 阶段之后的 request 层也要能重做。排序后先验证整条链，而不是单看每行。
    let reordered = patch(json!([{"from":1,"fields":{}},{"from":0,"fields":{}}]));
    assert!(
        !host
            .validate_config(target.clone(), reordered)
            .await
            .unwrap()
            .can_save
    );
    let edits = || {
        patch(json!([
            {"from":1,"fields":{"name":"renamed"}},
            {"fields":{"command":"third","process":"persistent","stages":["notify"],"required":false,"pool_max":2}},
            {"from":0,"fields":{"stages":["request","retry"],"timeout_secs":7,"env":{"DROP":null,"A.B":"replacement-secret"},"args":["prefix",{"keep":0},{"keep":1},{"keep":2},"new"]}}
        ]))
    };
    let check = host.validate_config(target.clone(), edits()).await.unwrap();
    assert!(check.can_save, "{:?}", check.diagnostics);
    for illegal in [
        json!([{"from":0,"fields":{}},{"from":0,"fields":{}}]),
        json!([{"from":0,"fields":{"args":[{"keep":1}]}}]),
        json!([{"from":0,"fields":{"command":"***"}}]),
        json!([{"from":0,"fields":{"a.b":true}}]),
    ] {
        assert!(matches!(
            host.write_config(target.clone(), patch(illegal), false)
                .await,
            Err(Fault::DesktopBadInput {})
        ));
    }
    // 只改隐藏值，投影不变，下标仍应失效；改无关字段则可以继续保存。
    std::fs::write(&path, original.replace("private-env", "different-secret")).unwrap();
    assert!(matches!(
        host.write_config(target.clone(), edits(), false).await,
        Err(Fault::DesktopChanged {})
    ));
    std::fs::write(&path, format!("disk_cache = false\n{original}")).unwrap();
    host.write_config(target.clone(), edits(), false)
        .await
        .unwrap();
    let text = std::fs::read_to_string(&path).unwrap();
    assert!(
        text.contains("timeout_secs = 7 # keep timeout") && text.contains("# keep env"),
        "{text}"
    );
    let file = aproxy::config::view::file_value(&text).unwrap();
    assert_eq!(file["disk_cache"], false);
    let programs = &file["format"];
    assert_eq!(programs[0]["name"], "renamed");
    assert_eq!(programs[0]["env"], json!({"OTHER":"other-secret"}));
    assert_eq!(programs[1]["command"], "third");
    assert_eq!(programs[1]["required"], false);
    assert_eq!(programs[2]["command"], "first");
    assert_eq!(
        programs[2]["env"],
        json!({"KEEP":"private-env", "A.B":"replacement-secret"})
    );
    assert_eq!(
        programs[2]["args"],
        json!([
            "prefix",
            "--token",
            "original-secret",
            "--key=inline-secret",
            "new"
        ])
    );
    let projection = json!([view, check, host.read_config(target).await.unwrap()]).to_string();
    assert!(projection.contains(r#""flag":"--key""#));
    for secret in [
        "original-secret",
        "inline-secret",
        "private-env",
        "other-secret",
        "replacement-secret",
    ] {
        assert!(!projection.contains(secret));
    }
}

#[tokio::test]
async fn implicit_default_can_be_created_but_external_target_needs_windows_acknowledgement() {
    use aproxy_ipc::desktop::{ConfigOps, ConfigTarget, Edit, Fault, InstanceOps};
    let home = TestHome::new();
    let elsewhere = TestHome::unborn();
    // 由创建时就受保护的父目录继承，不依赖测试机临时目录的 DACL。
    aproxy::fsx::secure_home_in(elsewhere.path()).unwrap();
    let host = DesktopHome::new(home.path().into(), env!("CARGO_BIN_EXE_aproxy").into()).unwrap();
    let patch = || -> Vec<Edit> {
        serde_json::from_value(json!([{"op":"set","key":"base_url","value":"http://127.0.0.1:9"}]))
            .unwrap()
    };
    let target = ConfigTarget::Default {
        id: host.list_configs().await.unwrap()[0].target.id.clone(),
    };
    assert!(
        host.read_config(target.clone())
            .await
            .unwrap()
            .fields
            .iter()
            .any(|f| f.key == "base_url" && f.editable)
    );
    assert!(
        host.write_config(target, patch(), false)
            .await
            .unwrap()
            .changed
    );
    let external = elsewhere.path().join("outside.toml");
    std::fs::write(&external, "# external\n").unwrap();
    home.settings(&json!({"aliases":{"outside":external}}).to_string());
    let alias = host
        .list_configs()
        .await
        .unwrap()
        .into_iter()
        .find(|c| c.label == "outside")
        .unwrap();
    let t = ConfigTarget::Alias {
        id: alias.target.id,
    };
    #[cfg(windows)]
    let inherited = {
        let dacl = aproxy::fsx::dacl_sddl(&external).unwrap();
        assert!(dacl.starts_with("D:(A;ID;"), "{dacl}");
        assert!(
            dacl.split('(').skip(1).all(|ace| ace.starts_with("A;ID;")),
            "{dacl}"
        );
        dacl
    };
    let v = host.validate_config(t.clone(), patch()).await.unwrap();
    assert_eq!(v.external_acl, cfg!(windows));
    assert_eq!(
        host.read_config(t.clone()).await.unwrap().external_acl,
        cfg!(windows)
    );
    if cfg!(windows) {
        assert!(matches!(
            host.write_config(t.clone(), patch(), false).await,
            Err(Fault::DesktopExternalAcl {})
        ));
        assert_eq!(std::fs::read_to_string(&external).unwrap(), "# external\n");
    }
    assert!(
        host.write_config(t.clone(), patch(), true)
            .await
            .unwrap()
            .changed
    );
    #[cfg(windows)]
    assert_eq!(aproxy::fsx::dacl_sddl(&external).unwrap(), inherited);
    home.settings(&json!({"aliases":{"outside":home.path().join("config.toml")}}).to_string());
    assert!(matches!(
        host.write_config(t, patch(), true).await,
        Err(Fault::DesktopChanged {})
    ));
}

#[tokio::test]
async fn private_window_state_is_bounded_resettable_and_write_only_for_secrets() {
    use aproxy_ipc::desktop::{Bookmark, Fault, PinChange, PreferencesPatch, StateFile, StateOps};
    let home = TestHome::new();
    home.settings(
        r#"{"defaults":{"base_url":"http://127.0.0.1:9","api_key":"private-state-key"}}"#,
    );
    let host = DesktopHome::new(home.path().into(), env!("CARGO_BIN_EXE_aproxy").into()).unwrap();
    assert_eq!(
        host.about().unwrap().variant,
        if cfg!(feature = "desktop") {
            aproxy_ipc::desktop::Variant::Desktop
        } else {
            aproxy_ipc::desktop::Variant::Headless
        }
    );
    let initial = host.read_desktop_state().await.unwrap();
    assert!(initial.reset.is_empty() && initial.bookmarks.is_empty());
    assert_eq!(initial.preferences.as_ref().unwrap().mascot, "tumbler");
    let patch = |v| serde_json::from_value::<PreferencesPatch>(v).unwrap();
    let p = host
        .set_preferences(patch(
            json!({"lang":"zh-Hant-TW","mascot":"future-cat","theme":"theme.sample"}),
        ))
        .await
        .unwrap();
    assert_eq!(p.lang, "zh-Hant-TW");
    assert_eq!(p.mascot, "future-cat");
    assert_eq!(p.theme, "theme.sample");
    assert!(matches!(
        host.set_preferences(patch(json!({"theme":"../not-an-id"})))
            .await,
        Err(Fault::DesktopBadInput {})
    ));
    assert!(matches!(
        host.set_preferences(patch(json!({"lang":"EN bad"}))).await,
        Err(Fault::DesktopBadInput {})
    ));
    let p = host
        .set_preferences(patch(json!({"theme":"private-state-key"})))
        .await
        .unwrap();
    assert_eq!(p.theme, "builtin");
    let item:Bookmark=serde_json::from_value(json!({"ref":{"run":{"port":free_port(),"instanceId":"000000000000ba11"},"requestId":"000000000000ba11-1"},"startedAt":1,"method":"GET","path":"/private-state-key","model":null,"outcome":"ok","attempts":1})).unwrap();
    let list = host.set_pinned(PinChange::Pin(item.clone())).await.unwrap();
    assert_eq!(list.len(), 1);
    assert!(!list[0].path.contains("private-state-key"));
    assert_eq!(
        host.set_pinned(PinChange::Pin(item.clone())).await.unwrap(),
        list
    );
    assert!(
        host.set_pinned(PinChange::Unpin(item.r#ref))
            .await
            .unwrap()
            .is_empty()
    );
    let dir = home.path().join("desktop");
    let toml = dir.join("desktop.toml");
    assert!(
        std::fs::read_to_string(&toml)
            .unwrap()
            .contains("# installed extensions to load, in this order")
    );
    let text = "# header\r\nmode  =  'dark'  # keep\r\nmascot = 42\n[extensions]\r\nenabled=['zzz','aaa']\r\n[unrelated]\r\nkey = 'strange' # leave alone";
    std::fs::write(&toml, text).unwrap();
    let state = host.read_desktop_state().await.unwrap();
    assert_eq!(state.desktop_toml.len(), 1);
    assert_eq!(state.desktop_toml[0].key.as_deref(), Some("mascot"));
    assert_eq!(state.preferences.unwrap().mascot, "tumbler");
    assert_eq!(state.enabled_extensions.unwrap(), ["zzz", "aaa"]);
    host.set_preferences(patch(json!({"mode":"light"})))
        .await
        .unwrap();
    assert_eq!(
        std::fs::read_to_string(&toml).unwrap(),
        text.replace("'dark'", "\"light\"")
    );
    std::fs::write(&toml, "# header\nkey = ?").unwrap();
    std::fs::write(dir.join("bookmarks.json"), vec![b' '; 256 * 1024 + 1]).unwrap();
    let repaired = host.read_desktop_state().await.unwrap();
    assert_eq!(repaired.reset, vec![StateFile::Bookmarks]);
    assert!(repaired.preferences.is_none() && repaired.enabled_extensions.is_none());
    let issue = &repaired.desktop_toml[0];
    assert_eq!((issue.line, issue.column), (Some(2), Some(7)));
    assert!(
        matches!(host.set_preferences(patch(json!({"mica":true}))).await,Err(Fault::DesktopToml(other)) if other == *issue)
    );
    assert_eq!(std::fs::read_to_string(&toml).unwrap(), "# header\nkey = ?");
    assert!(host.read_desktop_state().await.unwrap().reset.is_empty());
    let oversized = vec![b' '; 1024 * 1024 + 1];
    std::fs::write(&toml, &oversized).unwrap();
    let state = host.read_desktop_state().await.unwrap();
    assert!(state.preferences.is_none());
    assert_eq!(
        state.desktop_toml[0].kind,
        aproxy_ipc::desktop::TomlIssueKind::TooLarge
    );
    assert!(matches!(
        host.set_preferences(patch(json!({"mica":true}))).await,
        Err(Fault::DesktopToml(_))
    ));
    assert_eq!(std::fs::read(toml).unwrap(), oversized);
}

#[tokio::test]
async fn update_children_are_home_bound_confirmed_bounded_and_terminal_only_after_exit() {
    use aproxy_ipc::desktop::{ChannelChoice, Fault, Job, UpdateOps};
    let home = TestHome::new();
    let exe = aproxy::install::swap::bin_path_in(home.path());
    std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
    let host = DesktopHome::new(home.path().into(), env!("CARGO_BIN_EXE_aproxy").into()).unwrap();
    assert!(matches!(
        host.check_update(ChannelChoice::Auto).await,
        Err(Fault::DesktopBinary {})
    ));
    let fixture = std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/common/desktop_installer_fixture.rs");
    let built = home
        .cmd_with("rustc")
        .arg("--edition=2024")
        .arg(fixture)
        .arg("-o")
        .arg(&exe)
        .output()
        .report_exit()
        .unwrap();
    assert!(
        built.status.success(),
        "{}",
        String::from_utf8_lossy(&built.stderr)
    );
    home.settings(
        &json!({"defaults":{"base_url":"http://127.0.0.1:9","api_key":"checkCredential"}})
            .to_string(),
    );
    let mode_file = home.path().join("fixture.mode");
    for mode in ["private-current", "private-latest"] {
        std::fs::write(&mode_file, mode).unwrap();
        assert!(matches!(
            host.check_update(ChannelChoice::Auto).await,
            Err(Fault::DesktopInstallProtocol {})
        ));
    }
    // A separate window shares only this isolated home. Close must not resolve until the child is reaped.
    std::fs::write(&mode_file, "check-hold").unwrap();
    let closing =
        DesktopHome::new(home.path().into(), env!("CARGO_BIN_EXE_aproxy").into()).unwrap();
    let worker = closing.clone();
    let check = tokio::spawn(async move { worker.check_update(ChannelChoice::Auto).await });
    let pid = tokio::time::timeout(std::time::Duration::from_secs(20), async {
        loop {
            if let Some(pid) = std::fs::read_to_string(home.path().join("checking.pid"))
                .ok()
                .and_then(|s| s.parse::<u32>().ok())
            {
                break pid;
            }
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    assert!(matches!(
        closing.check_update(ChannelChoice::Auto).await,
        Err(Fault::DesktopBusy {})
    ));
    closing.close_checks();
    assert!(matches!(
        check.await.unwrap(),
        Err(Fault::DesktopCancelled {})
    ));
    assert_eq!(aproxy::process::process_exited(pid), Some(true));
    assert!(matches!(
        closing.check_update(ChannelChoice::Auto).await,
        Err(Fault::DesktopCancelled {})
    ));
    std::fs::write(&mode_file, "").unwrap();
    let one = host.check_update(ChannelChoice::Pre).await.unwrap();
    assert_eq!(one.published_at.unwrap().get(), 1767225600000);
    let token = one.check.unwrap();
    let two = host.check_update(ChannelChoice::Auto).await.unwrap();
    let jobs = std::sync::Arc::new(std::sync::Mutex::new(Vec::<Job>::new()));
    let collected = jobs.clone();
    let progress: aproxy_ipc::desktop::Progress =
        std::sync::Arc::new(move |j| collected.lock().unwrap().push(j));
    assert!(matches!(
        host.install_update(token, progress.clone()).await,
        Err(Fault::DesktopChanged {})
    ));
    let end = host
        .install_update(two.check.unwrap(), progress.clone())
        .await
        .unwrap();
    assert_eq!(end.version.as_deref(), Some("1.1.0"));
    {
        let frames = jobs.lock().unwrap();
        let last = frames.last().unwrap();
        assert_eq!(last.end.as_ref(), Some(&end));
        assert!(last.fault.is_none());
        assert_eq!(last.download.as_ref().unwrap().bytes.get(), (1 << 53) - 1);
        assert!(
            frames[..frames.len() - 1]
                .iter()
                .all(|j| j.end.is_none() && j.fault.is_none())
        );
        assert!(!json!(last).to_string().contains("private"));
    }
    for mode in [
        "oversize",
        "wrong-exit",
        "duplicate",
        "missing",
        "failed",
        "future-error",
        "private-terminal",
    ] {
        std::fs::write(home.path().join("fixture.mode"), mode).unwrap();
        let token = host
            .check_update(ChannelChoice::Auto)
            .await
            .unwrap()
            .check
            .unwrap();
        let err = host
            .install_update(token, progress.clone())
            .await
            .unwrap_err();
        if mode == "failed" {
            assert!(matches!(err, Fault::InstallRestartFailed { port: 80 }))
        } else if mode == "future-error" {
            assert_eq!(json!(&err), json!({"code":"install_failed", "details":{}}));
        } else {
            assert!(matches!(err, Fault::DesktopInstallProtocol {}))
        }
        assert_eq!(jobs.lock().unwrap().last().unwrap().fault, Some(err));
    }
    assert!(
        !serde_json::to_string(&*jobs.lock().unwrap())
            .unwrap()
            .contains("checkCredential")
    );
    // Introducing a credential after admission must still protect the terminal version.
    home.settings("{}");
    std::fs::write(&mode_file, "private-terminal").unwrap();
    let token = host
        .check_update(ChannelChoice::Auto)
        .await
        .unwrap()
        .check
        .unwrap();
    let settings = home.path().join("settings.json");
    let collect = progress.clone();
    let first = std::sync::atomic::AtomicBool::new(true);
    let update: aproxy_ipc::desktop::Progress = std::sync::Arc::new(move |job| {
        if first.swap(false, std::sync::atomic::Ordering::Relaxed) {
            std::fs::write(
                &settings,
                r#"{"defaults":{"base_url":"http://127.0.0.1:9","api_key":"checkCredential"}}"#,
            )
            .unwrap();
        }
        collect(job);
    });
    assert!(matches!(
        host.install_update(token, update).await,
        Err(Fault::DesktopInstallProtocol {})
    ));
    assert!(jobs.lock().unwrap().last().unwrap().end.is_none());
    std::fs::write(&mode_file, "inherited-writer").unwrap();
    let token = host
        .check_update(ChannelChoice::Auto)
        .await
        .unwrap()
        .check
        .unwrap();
    host.install_update(token, progress.clone()).await.unwrap();
    let done = home.path().join("writer.done");
    assert!(
        !done.exists(),
        "inherited output writer had to exit before the installer settled"
    );
    std::fs::write(home.path().join("writer.release"), "").unwrap();
    tokio::time::timeout(std::time::Duration::from_secs(20), async {
        while !done.exists() {
            tokio::time::sleep(std::time::Duration::from_millis(20)).await;
        }
    })
    .await
    .unwrap();
    let token = host
        .check_update(ChannelChoice::Auto)
        .await
        .unwrap()
        .check
        .unwrap();
    std::fs::write(&exe, "replacement, do not execute").unwrap();
    assert!(matches!(
        host.install_update(token, progress).await,
        Err(Fault::DesktopChanged {})
    ));
}

#[test]
fn hidden_login_restore_uses_the_argument_home_and_refuses_relative_paths() {
    let decoy = TestHome::new();
    let actual = TestHome::new();
    decoy.settings("{not settings");
    let restore = |args: &[&str]| decoy.cmd().args(args).output().report_exit().unwrap();
    let rel = restore(&["restore-at-login", "--home", "relative"]);
    assert_ne!(rel.status.code(), Some(0));
    let empty = restore(&[
        "restore-at-login",
        "--home",
        actual.path().to_str().unwrap(),
    ]);
    assert_eq!(empty.status.code(), Some(0));
    let port = free_port().to_string();
    let desire = spec::capture(
        Some(&actual.path().join("missing.toml")),
        Default::default(),
        &actual.path().join("logs/test.log"),
    );
    spec::write_restore_in(&actual.path().join("run"), &port, &desire).unwrap();
    let login = restore(&[
        "restore-at-login",
        "--home",
        actual.path().to_str().unwrap(),
    ]);
    let public = actual.cmd().arg("restore").output().report_exit().unwrap();
    assert_eq!(login.status.code(), public.status.code());
    assert_eq!(login.stdout, public.stdout);
    assert_eq!(login.stderr, public.stderr);
    assert_eq!(login.status.code(), Some(5));
    assert!(
        spec::read_restore_in(&actual.path().join("run"), &port)
            .unwrap()
            .is_some()
    );
}

#[tokio::test]
async fn registration_reads_actual_per_home_slot_and_never_overwrites_a_foreign_entry() {
    use aproxy_ipc::desktop::{DesktopOps, Fault, RegistrationIssue, RegistrationReason};
    let home = TestHome::new();
    let other = TestHome::new();
    let mut bytes = [0; 16];
    getrandom::fill(&mut bytes).unwrap();
    let slot = bytes.iter().map(|n| format!("{n:02x}")).collect::<String>();
    let service = |h: &TestHome| {
        DesktopHome::new(h.path().into(), env!("CARGO_BIN_EXE_aproxy").into())
            .unwrap()
            .with_isolated_login_slot(&slot)
            .unwrap()
    };
    let h = service(&home);
    let b = service(&other);
    #[cfg(windows)]
    let (key, _guard) = {
        use winreg::{RegKey, enums::HKEY_CURRENT_USER};
        struct Cleanup(String);
        impl Drop for Cleanup {
            fn drop(&mut self) {
                let result = RegKey::predef(HKEY_CURRENT_USER).delete_subkey(&self.0);
                if !std::thread::panicking() {
                    result.unwrap()
                }
            }
        }
        let sub = format!(r"Software\aProxy-test-{slot}");
        let hk = RegKey::predef(HKEY_CURRENT_USER);
        assert!(hk.open_subkey(&sub).is_err());
        let (k, _) = hk.create_subkey(&sub).unwrap();
        (k, Cleanup(sub))
    };
    assert_eq!(
        h.read_autostart().await.unwrap().issue,
        Some(RegistrationIssue::BinaryMissing)
    );
    assert!(matches!(
        h.set_autostart(true).await,
        Err(Fault::DesktopRegistration {
            reason: RegistrationReason::BinaryMissing
        })
    ));
    for t in [&home, &other] {
        let exe = aproxy::install::swap::bin_path_in(t.path());
        std::fs::create_dir_all(exe.parent().unwrap()).unwrap();
        std::fs::write(exe, "inert installed marker").unwrap();
    }
    assert!(!h.read_autostart().await.unwrap().enabled);
    assert!(h.set_autostart(true).await.unwrap().enabled);
    #[cfg(windows)]
    let (n, original) = {
        let (n, _) = key.enum_values().next().unwrap().unwrap();
        let text: String = key.get_value(&n).unwrap();
        assert!(text.contains("restore-at-login --home \""));
        assert!(!text.contains("APROXY_HOME"));
        assert!(text.contains("aproxy.exe\""));
        (n, text)
    };
    #[cfg(unix)]
    let (file, original) = {
        let d = home.path().join(format!("login-test-{slot}"));
        let f = std::fs::read_dir(d)
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        let text = std::fs::read_to_string(&f).unwrap();
        assert!(text.contains("restore-at-login") && !text.contains("APROXY_HOME"));
        (f, text)
    };
    assert!(!b.read_autostart().await.unwrap().enabled);
    assert!(b.set_autostart(true).await.unwrap().enabled);
    #[cfg(windows)]
    key.set_value(&n, &"unrelated content").unwrap();
    #[cfg(unix)]
    std::fs::write(&file, "unrelated content").unwrap();
    assert_eq!(
        h.read_autostart().await.unwrap().issue,
        Some(RegistrationIssue::EntryMismatch)
    );
    assert!(matches!(
        h.set_autostart(false).await,
        Err(Fault::DesktopRegistration {
            reason: RegistrationReason::EntryMismatch
        })
    ));
    #[cfg(windows)]
    key.set_value(&n, &original).unwrap();
    #[cfg(unix)]
    std::fs::write(&file, &original).unwrap();
    let exe = aproxy::install::swap::bin_path_in(home.path());
    std::fs::remove_file(exe).unwrap();
    assert_eq!(
        h.read_autostart().await.unwrap().issue,
        Some(RegistrationIssue::BinaryMissing)
    );
    assert!(!h.set_autostart(false).await.unwrap().enabled);
    assert!(b.read_autostart().await.unwrap().enabled);
    assert!(!b.set_autostart(false).await.unwrap().enabled);
    #[cfg(windows)]
    assert_eq!(key.enum_values().count(), 0);
}

#[tokio::test]
async fn file_and_settings_display_mask_urls_header_names_and_reject_masked_edits() {
    use aproxy_ipc::desktop::*;
    let home = TestHome::new();
    let file = home.path().join("config.toml");
    let raw = "base_url='https://example.invalid/?t=original-query'\napi_key='MiXeD-Private'\n[extra_headers]\nx-mixed-private='a'\n[[format]]\nname='demo'\ncommand='demo'\nstages=['request']\nargs=['https://me:q@example.invalid/?t=arg-credential']\n";
    std::fs::write(&file, raw).unwrap();
    home.settings(&json!({"aliases":{"z":"z.toml","a":"a.toml"},"defaults":{"base_url":"https://example.invalid","api_key":"MiXeD-Private","extra_headers":{"X-MIXED-PRIVATE":"b"}}}).to_string());
    let host = DesktopHome::new(home.path().into(), env!("CARGO_BIN_EXE_aproxy").into()).unwrap();
    let target = ConfigTarget::Default {
        id: host.list_configs().await.unwrap()[0].target.id.clone(),
    };
    let form = host.read_config(target.clone()).await.unwrap();
    let settings = host.read_settings().await.unwrap();
    for result in [json!(form), json!(settings)] {
        let txt = result.to_string().to_ascii_lowercase();
        for forbidden in ["arg-credential", "mixed-private", "me:q@"] {
            assert!(!txt.contains(forbidden), "{forbidden}");
        }
    }
    assert!(
        form.fields
            .iter()
            .any(|f| f.key.starts_with("extra_headers.") && !f.editable && f.header.is_none())
    );
    let aliases = &settings
        .read_only
        .iter()
        .find(|v| v.key == "aliases")
        .unwrap()
        .value;
    assert!(matches!(aliases,Cell::Map{entries} if entries[0].name=="a" && entries[1].name=="z"));
    let Cell::Text { text: display } = &form
        .fields
        .iter()
        .find(|f| f.key == "base_url")
        .unwrap()
        .value
    else {
        panic!()
    };
    for (key, text) in [
        ("base_url", display.as_str()),
        ("api_key", "***"),
        ("proxy_password", "<secret>"),
    ] {
        let patch =
            || serde_json::from_value(json!([{"op":"set","key":key,"value":text}])).unwrap();
        assert!(matches!(
            host.validate_config(target.clone(), patch()).await,
            Err(Fault::DesktopBadInput {})
        ));
        assert!(matches!(
            host.write_config(target.clone(), patch(), true).await,
            Err(Fault::DesktopBadInput {})
        ));
    }
    assert_eq!(std::fs::read_to_string(file).unwrap(), raw);
}

#[tokio::test]
async fn changed_privacy_applies_to_about_raw_theme_and_old_diagnostic_path() {
    use aproxy_ipc::desktop::*;
    let home = TestHome::new();
    let root = home.path().join("diagnostic-private");
    std::fs::create_dir(&root).unwrap();
    let host = DesktopHome::new(root.clone(), env!("CARGO_BIN_EXE_aproxy").into()).unwrap();
    assert!(host.about().unwrap().home.contains("diagnostic-private"));
    std::fs::write(root.join("settings.json"),r#"{"defaults":{"base_url":"https://other.invalid","extra_headers":{"authorization":"Bearer withheld-secret"}}}"#).unwrap();
    std::fs::write(root.join("config.toml"),"base_url='https://local.invalid'\napi_key='diagnostic-private'\n[extra_headers]\nx-private='123456789'\n").unwrap();
    assert!(!host.about().unwrap().home.contains("diagnostic-private"));
    let patch: PreferencesPatch = serde_json::from_value(json!({"theme":"123456789"})).unwrap();
    assert_eq!(host.set_preferences(patch).await.unwrap().theme, "builtin");
    assert_eq!(
        host.read_desktop_state()
            .await
            .unwrap()
            .preferences
            .unwrap()
            .theme,
        "builtin"
    );
    let t = ConfigTarget::Default {
        id: host.list_configs().await.unwrap()[0].target.id.clone(),
    };
    let v = host
        .validate_config(
            t,
            serde_json::from_value(
                json!([{"op":"set","key":"api_key","value":"candidate-private"}]),
            )
            .unwrap(),
        )
        .await
        .unwrap();
    assert!(!v.diagnostics.is_empty());
    assert!(!json!(v).to_string().contains("diagnostic-private"));
}

#[tokio::test]
async fn run_form_binds_the_read_destination_and_keeps_launch_overrides_private() {
    use aproxy::{config::Overrides, ops::start};
    use aproxy_ipc::desktop::*;
    let home = TestHome::new();
    let secret = "launch-only-secret";
    let dir = home.path().join(secret);
    let replacement = home.path().join("replacement");
    std::fs::create_dir(&dir).unwrap();
    std::fs::create_dir(&replacement).unwrap();
    let file = dir.join("config.toml");
    let raw = "base_url='http://127.0.0.1:9'\nlisten_addr='127.0.0.1:0'\n";
    std::fs::write(&file, raw).unwrap();
    std::fs::write(replacement.join("config.toml"), raw).unwrap();
    let exe = std::path::Path::new(env!("CARGO_BIN_EXE_aproxy"));
    let host = DesktopHome::new(home.path().into(), exe.into()).unwrap();
    let launch = spec::capture(
        Some(&file),
        Overrides {
            api_key: Some(secret.into()),
            ..Default::default()
        },
        &home.path().join("own.log"),
    );
    let live = start::launch_in(home.path(), exe, &launch, &spec::Launch::new("start"))
        .await
        .unwrap()
        .instance;
    let port = aproxy::daemon::port_of(&live.listen_addr).parse().unwrap();
    home.stop_on_drop(port);
    let run = Run {
        port,
        instance_id: live.instance_id,
    };
    let view = host
        .read_config(ConfigTarget::Run {
            run: run.clone(),
            expected_file: None,
        })
        .await
        .unwrap();
    assert!(!json!(view).to_string().contains(secret));
    assert!(view.fields.iter().any(|f| f.key == "api_key"
        && matches!(
            f.value,
            Cell::Secret {
                set: false,
                flag: None
            }
        )));
    let target = ConfigTarget::Run {
        run,
        expected_file: view.file_token,
    };
    let patch = || {
        serde_json::from_value(json!([{"op":"set","key":"timeouts.connect_secs","value":17}]))
            .unwrap()
    };
    assert!(
        host.validate_config(target.clone(), patch())
            .await
            .unwrap()
            .can_save
    );
    // 文件仍由同一个运行代引用，但读表单时看到的规范路径已经不同。
    std::fs::rename(&dir, home.path().join("old")).unwrap();
    #[cfg(windows)]
    assert!(
        home.cmd_with("cmd.exe")
            .args(["/d", "/c", "mklink", "/J"])
            .arg(&dir)
            .arg(&replacement)
            .output()
            .report_exit()
            .unwrap()
            .status
            .success()
    );
    #[cfg(unix)]
    std::os::unix::fs::symlink(&replacement, &dir).unwrap();
    assert!(matches!(
        host.write_config(target, patch(), true).await,
        Err(Fault::DesktopChanged {})
    ));
    assert_eq!(
        std::fs::read_to_string(replacement.join("config.toml")).unwrap(),
        raw
    );
}

#[test]
fn config_discovery_yields_and_private_state_waits_for_another_lock_holder() {
    use aproxy_ipc::desktop::{InstanceOps, StateOps};
    let home = TestHome::new();
    let host = DesktopHome::new(home.path().into(), env!("CARGO_BIN_EXE_aproxy").into()).unwrap();
    let rt = tokio::runtime::Builder::new_current_thread()
        .max_blocking_threads(1)
        .enable_all()
        .build()
        .unwrap();
    rt.block_on(async {
        let (release, hold) = std::sync::mpsc::channel::<()>();
        let (started, ready) = tokio::sync::oneshot::channel();
        tokio::task::spawn_blocking(move || {
            let _ = started.send(());
            let _ = hold.recv();
        });
        ready.await.unwrap();
        let mut pending = host.list_configs();
        let yielded =
            tokio::select! {biased;_= &mut pending => false, _=std::future::ready(())=>true};
        drop(release);
        assert!(yielded);
        pending.await.unwrap();
        host.read_desktop_state().await.unwrap();
        let lock = std::fs::File::options()
            .read(true)
            .write(true)
            .open(home.path().join("desktop/state.lock"))
            .unwrap();
        lock.lock().unwrap();
        let release = std::thread::spawn(move || {
            std::thread::sleep(std::time::Duration::from_millis(100));
            drop(lock)
        });
        let (a, b) = tokio::join!(host.read_desktop_state(), host.read_desktop_state());
        release.join().unwrap();
        a.unwrap();
        b.unwrap();
    });
}

#[tokio::test]
async fn restore_publication_and_conditional_forget_exclude_each_other() {
    use aproxy::ops::stop::{Forget, forget_port_in};
    let home = TestHome::new();
    let dir = home.path().join("run");
    let port = common::free_port().to_string();
    let want = spec::capture(None, Default::default(), &home.path().join("test.log"));
    spec::write_restore_in(&dir, &port, &want).unwrap();
    let observed = spec::read_restore_in(&dir, &port).unwrap().unwrap();
    let lock = std::fs::File::options()
        .read(true)
        .write(true)
        .open(dir.join(".restore.lock"))
        .unwrap();
    lock.lock().unwrap();
    assert!(matches!(
        forget_port_in(&dir, &port, Some(&observed)).await,
        Forget::Failed
    ));
    assert_eq!(
        spec::write_restore_in(&dir, &port, &want)
            .unwrap_err()
            .kind(),
        std::io::ErrorKind::WouldBlock
    );
    drop(lock);
    assert_eq!(
        spec::read_restore_in(&dir, &port).unwrap(),
        Some(observed.clone())
    );
    assert!(matches!(
        forget_port_in(&dir, &port, Some(&observed)).await,
        Forget::Removed
    ));
}

/// 使用与页面相同的宿主接口核对 DTO、作者失败与陈旧 Run；配置不必改写，实例 PID 不变。
#[tokio::test]
async fn format_window_commands_project_one_selected_run() {
    use aproxy_ipc::desktop::*;
    let h = TestHome::new();
    h.settings(r#"{"watchdog":{"enabled":false}}"#);
    let cfg = h.path().join("config.toml");
    std::fs::write(&cfg,format!("base_url='http://127.0.0.1'\nlisten_addr='127.0.0.1:0'\n[[format]]\nname='role'\ncommand={}\nargs=['control-role']\nprocess='persistent'\nstages=['request']\nrequired=true\n[[format]]\nname='observer'\ncommand='missing-notify-test-program'\nprocess='persistent'\nstages=['notify']\nrequired=false",json!(common::format_echo_path()))).unwrap();
    let host = DesktopHome::new(h.path().into(), env!("CARGO_BIN_EXE_aproxy").into()).unwrap();
    let choices = host.list_configs().await.unwrap();
    let run = host
        .start_instance(
            choices
                .into_iter()
                .find(|c| c.target.kind == ChoiceKind::Default)
                .unwrap()
                .target,
        )
        .await
        .unwrap();
    h.stop_on_drop(run.port);
    let mut list = host.format_list(run.clone()).await.unwrap();
    let observer = serde_json::to_value(list.pop().unwrap()).unwrap();
    assert_eq!(observer["name"], "observer");
    assert_eq!(observer["breaker"], "open");
    assert_eq!(
        serde_json::to_value(list).unwrap(),
        json!([{"name":"role","program":"format-echo","version":"1.0","process":"persistent","stages":["request"],"required":true,"breaker":"closed","control":true,"restartedAt":null}])
    );
    let out = h
        .cmd()
        .args(["status", "--json"])
        .output()
        .report_exit()
        .unwrap();
    let doc = common::output_document(&out);
    let entry = &doc["instances"][0]["status"]["formats"][0];
    assert_eq!(entry["program"], "format-echo");
    assert_eq!(entry["control"], true);
    let call =
        |method: &str| host.format_call(run.clone(), "role".into(), method.into(), json!({"x":1}));
    assert_eq!(call("echo").await.unwrap(), json!({"x":1}));
    assert_eq!(
        serde_json::to_value(call("fail").await.unwrap_err()).unwrap(),
        json!({"code":"desktop_format_fail","details":{"code":"refused","reason":"author declined"}})
    );
    assert_eq!(
        serde_json::to_value(
            host.format_restart(run.clone(), Some(vec!["role".into()]))
                .await
                .unwrap()
        )
        .unwrap(),
        json!([{"name":"role","outcome":"restarted","program":"format-echo","version":"1.0"}])
    );
    assert!(
        host.format_list(run.clone()).await.unwrap()[0]
            .restarted_at
            .is_some()
    );
    let missing = host
        .format_restart(run.clone(), Some(vec!["missing".into()]))
        .await
        .unwrap_err();
    assert_eq!(
        serde_json::to_value(missing).unwrap(),
        json!({"code":"desktop_format","details":{"reason":"unknown-format"}})
    );
    let stale = Run {
        instance_id: "another".into(),
        ..run
    };
    assert!(matches!(
        host.format_call(stale, "role".into(), "echo".into(), json!(null))
            .await,
        Err(Fault::DesktopChanged {})
    ));
}
