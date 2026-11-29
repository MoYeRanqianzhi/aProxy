//! 当前读者分别检查新旧写者的证据。运行 python tests/startup_compat.py 可同时编译并验证基线读者。
mod common;
use aproxy::{
    config::Overrides,
    spawn::{READY_TIMEOUT, SpawnError, spawn_from_spec},
    spec,
};
use common::ReportExit as _;
use common::TestHome;
use std::path::PathBuf;

#[tokio::test(flavor = "current_thread")]
async fn launch_slot_and_fallback_are_compatible_across_writers() {
    let current = PathBuf::from(common::APROXY);
    let legacy = std::env::var_os("APROXY_STARTUP_LEGACY_WRITER").map(PathBuf::from);
    for (writer, structured) in
        std::iter::once((current, true)).chain(legacy.map(|exe| (exe, false)))
    {
        let home = TestHome::new();
        let missing = home.path().join("missing-config.toml");
        let run = home.path().join("run");
        let spec = spec::capture(
            Some(&missing),
            Overrides::default(),
            &home.path().join("instance.log"),
        );
        // 先保留一次真实交接文件，确认失败来源：不能因为某一端完全没写结果而误判兼容。
        let path = spec::write_spec_file(&run, &spec, None).unwrap();
        let out = home
            .cmd_with(&writer)
            .env("APROXY_LANG", "zh-CN")
            .arg("__serve")
            .arg("--home")
            .arg(home.path())
            .arg("--spec")
            .arg(&path)
            .output()
            .report_exit()
            .unwrap();
        assert_eq!(out.status.code(), Some(1));
        let payload: serde_json::Value =
            serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
        let phrase = if structured {
            assert_eq!(payload["code"], "target_not_found");
            assert_eq!(payload["render"]["id"], "missing");
            assert!(payload.get("schema").is_none() && payload.get("fault").is_none());
            "Configuration file not found:"
        } else {
            assert_eq!(payload["schema"], spec.schema);
            assert!(payload.get("render").is_none());
            "配置文件不存在:"
        };
        let err = spawn_from_spec(
            home.path(),
            &writer,
            &spec,
            &spec::Launch::new("start"),
            READY_TIMEOUT,
        )
        .await
        .unwrap_err();
        let SpawnError::Exited {
            format: None,
            startup_log,
            ..
        } = &err
        else {
            panic!("{err:?}")
        };
        let SpawnError::Exited { report, .. } = &err else {
            unreachable!()
        };
        assert_eq!(report.is_some(), structured);
        let zh = err.excerpt(aproxy_ipc::i18n::Lang::Zh);
        assert!(zh.contains("配置文件不存在:"));
        if structured {
            assert!(!zh.contains(phrase));
        } else {
            assert!(zh.contains(&startup_log.lines[0]));
        }
        assert_eq!(startup_log.lines.len(), 1, "{err:?}");
        assert!(
            startup_log.lines[0].contains(phrase)
                && startup_log.lines[0].ends_with("missing-config.toml")
        );
    }
}

/// stop 落在拉起者读到记录之后时，尚未发布的子进程不得把该记录写回来。
#[tokio::test]
async fn stopped_restore_generation_cannot_be_published_by_a_late_child() {
    let home = TestHome::new();
    let port = common::free_port();
    let port_str = port.to_string();
    let run = home.path().join("run");
    let spec = spec::capture(
        None,
        Overrides {
            base_url: Some("http://localhost".into()),
            listen_addr: Some(format!("127.0.0.1:{port}")),
            ..Overrides::default()
        },
        &home.path().join("instance.log"),
    );
    spec::write_restore_in(&run, &port_str, &spec).unwrap();
    let path = spec::restore_path_in(&run, &port_str);
    let record: serde_json::Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let launch = serde_json::from_value(serde_json::json!({
        "reason":"restore", "note":null,
        "restore": {"port":port, "written_at":record["written_at"], "generation":record["generation"]}
    })).unwrap();
    let stop = home.cmd().args(["stop", &port_str]).output().unwrap();
    assert!(stop.status.success(), "{stop:?}");
    assert!(!path.exists());
    let result = spawn_from_spec(
        home.path(),
        &PathBuf::from(common::APROXY),
        &spec,
        &launch,
        READY_TIMEOUT,
    )
    .await;
    assert!(result.is_err(), "{result:?}");
    assert!(!path.exists());
}
