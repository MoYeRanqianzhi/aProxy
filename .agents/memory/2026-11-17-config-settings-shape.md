---
name: config-settings-shape-0-2-0
description: 0.2.0 起 config.toml 与 settings.json 的形状、严格解析、分层与写回在哪里实现；读到用旧键名（max_body_mb、forward_only、bounded_retry_paths、[request_transform]、平铺的 watchdog_* 等）的旧记忆或旧代码印象时先看这里
metadata:
  type: project
  scope: aProxy 0.2.0 起的配置与设置（W2 契约块 B2、B3、B4）
  status: active
  last_verified: 2026-12-16
---

0.2.0 把两个配置文件都换了形状，并从「不认识的键静默忽略」改成「严格解析，出错指出文件、键、行列」。
2026-11-16 之前写的记忆（alias-settings、forward-only、bounded-retry-paths、transform-format 等）里的键名是 0.1.x 的叫法，
机制仍然成立，名字要按这里换。

**config.toml**（设计稿 [w2-contracts](../plan/w2-contracts.md) §7）：`max_request_mb`、`max_response_mb`、`delivery = "retry"|"forward"`、
`[timeouts]`（`connect_secs`、`first_byte_secs`、`read_idle_secs`）、`[keepalive]`（`interval_secs`、`trigger`、`heartbeat`）、
`[retry]`（`max_backoff_secs`、`[[retry.rules]]` 的 `path`、`status`、`max_attempts`；0.2.1-alpha.1 之后新增可选 `body`，
见 [w2-contracts](../plan/w2-contracts.md) §7.3）、`[[format]]`（`command`、`args`、`env`、
`process`、`stages`、`worker_idle_secs`）。旧名与新名的完整对照在技能的
`.agents/skills/aproxy-cli/references/0.1.x-to-0.2.x/renamed-keys.md` 与 CHANGELOG 的「破坏性变更」。

**settings.json**（§8）：`schema`、`language`、`aliases`、`default_config`、`config_dirs`，以及 `watchdog`、`logs`、`instances`、
`update`、`ui`（不透明）、`defaults` 各节。`defaults` 里写的就是 config.toml 的键，是全局默认那一层。

**启动插件**（0.2.1-alpha.1 之后）：`settings.json` 顶层 `plugins` 先于 `config.toml` 的 `[[plugin]]`，两列相加且不能重名。
不能把它放在 `defaults`，否则普通数组的整列覆盖会让实例移除全局声明。桌面实例编辑器只写本地行；顶层 `plugin_skip_checks`
按名字对整个 home 生效。插件回复高于启动参数，后者被覆盖不改可重放的启动规格。见[插件协议](../../docs/plugins.md)与 [[launch-provenance]]。

**代码在哪**：`src/config/{file,resolve,edit,mod}.rs` 与 `src/settings/{file,edit,mod}.rs`；诊断类型 `aproxy_ipc::diag`。
运行时结构 `Config` 与 `Settings` 的**字段名没有跟着改**（`max_body_mb`、`forward_only`、`log_rotate_mb` 等仍是旧叫法），
对应关系写在 `src/config/mod.rs` 的模块文档里——对外的只有文件里的键名。

**Why:** 旧行为下写错一个字母的键等于没写，用户看到的是一个行为不对的实例；0.2.0 是今后所有版本要面对的最老读者，
键名与严格程度要在这一版定下来（用户 2026-10-11 定调：去掉全部兼容、前瞻稳定优先，见 [[0.2.0-direction]]）。

**How to apply:**
- 加新配置键：在 `aproxy-ipc/src/config_file.rs` 加解析、`src/config/file.rs` 加测试，在 `resolve.rs` 接进分层；settings 的 `defaults` 自动跟着认识它
  （它把 JSON 转成 TOML 交给同一个解析器），只有 `listen_addr`、`log_file`、`format`、`plugin` 在 `defaults` 里被拒。
  规则字段还要对照 `src/desktop/forms.rs`、`src/desktop/forms/rows.rs`、桌面 `configRows.ts` 和 `aproxy-format/src/dryrun.rs`，否则编辑和试算会少一个条件。
- 桌面配置以本机用户能直接编辑实例配置为前提，不另设逐键授权。表单读的是脱敏投影，不能整表回写；有序表靠原行下标和版本标识保留未改列及隐藏值。
  删除全部规则写 `[]`，恢复继承则移除 `retry.rules`，两者不能合并。见 [[desktop-extension-trust]]。
- 写回一律走 `config::edit` / `settings::edit`（只改目标键、同一把 `run/config-write.lock`、拒绝引入新错误），
  不要再整份序列化重写。
- 全局默认里的凭据只随它的目标继承（D-16）：`defaults.api_key` 与密钥头只在实例的 `base_url` 与 `defaults.base_url`
  规范化后相同时继承，代理口令跟着 `defaults.proxy`；扣下的项在 `Resolved.withheld`。
  插件每次改目标都必须从保留的原始层重新合成；把上一次的生效值当文件重读会让旧目标的凭据变成显式配置，跟到新目标。
- 只想读配置时用 `config show --effective` 或 `--chain`；`config check` 和 `config show --preview` 会实际执行插件，
  `dry_run` 是交给插件遵守的约定，不是沙箱。`config check --formats` 还会执行合成后的 format 做握手。
- settings.json 无效时各命令的分工在 `src/main.rs` 开头那一段：`settings` 与 `doctor` 自己报告，`status`、`stop`、`install`
  告警后按内置默认运行，其余退出 3。新增命令时要想清楚它归哪一类。
- Only an explicit `aproxy migrate` rewrites 0.1.x files; `--dry-run` only previews. See [[migration-validation-boundary]].
- For a read-only inventory, distinguish a missing file from an empty config layer. `config::resolve` intentionally
  accepts a missing file: startup may have enough information in overrides and defaults. A successful resolve is
  therefore not evidence that an alias target exists. Likewise, inspect settings with `settings::read`; `load_from`
  can return the last good settings, which say nothing about whether the file on disk is valid now.

**Evidence:** `tests/plugins.rs` 的 `format_keep_retains_hidden_values_and_target_changes_recheck_global_credentials`、
`declared_plugins_are_sequential_and_only_the_instance_runs_the_real_handoff`，`tests/desktop_ops.rs` 的
`plugin_rows_do_not_copy_global_entries_or_replace_private_operands` 与 `plugin_check_edits_change_only_one_name_in_current_settings`。
2026-12-15 用户要求取消桌面配置只读限制；`tests/desktop_ops.rs` 的 `instance_form_edits_limits_lists_and_inherited_rules_without_changing_defaults`
与 `ordered_format_edits_keep_hidden_arguments_comments_and_env_with_their_program`。另见 `tests/json_docs.rs` 的 `retry_body_rules_round_trip_through_config_and_settings` 与 `tests/desktop_ops.rs` 的
`file_form_preserves_unedited_text_and_never_echoes_credentials`；提交 5518090（B2）、dc5ee49（B4）、26883f1（B3）；集成测试 `unknown_config_keys_fail_start_naming_file_and_key`、
`invalid_settings_block_start_but_not_stop_status_or_repair`、`settings_defaults_reach_config_and_credentials_follow_their_target`
（`tests/proxy_integration.rs`）；计划 [release-0.2.0](../plan/release-0.2.0.md) 的 B2、B3 记录列了定下的事与同设计稿的出入。

The missing-file distinction is exercised by `doctor_json_document` (`tests/json_docs.rs`) and
`instance_without_a_config_file_restarts_and_restores` (`tests/restart_integration.rs`); the settings distinction
by `an_invalid_file_falls_back_to_the_last_valid_settings` (`src/settings/mod.rs`). Migration evidence is in [[migration-validation-boundary]].

**Recheck when:** Either reader changes its missing/invalid-file policy, the runtime config or settings fields
are renamed, plugin layering or dry-run behavior changes, or the explicit migration changes how it classifies files.
