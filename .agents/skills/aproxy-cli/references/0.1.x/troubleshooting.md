# aProxy 0.1.x troubleshooting

Symptoms seen with aProxy 0.1.0, their causes, and what to do. Part of the 0.1.x references;
[overview.md](overview.md) lists the other parts. Messages are quoted in Chinese as 0.1.0 prints
them.

## Starting and stopping

| Symptom | Cause and fix |
|---|---|
| `端口 <addr> 被其他程序占用，无法启动` ("port in use by another program") | Another program listens there. Find it with `netstat -ano \| findstr <port>` (Windows) or `ss -ltnp` (Linux), or choose another port. |
| `端口 <addr> 无法绑定：无权限或端口被系统保留（如 Hyper-V/WinNAT 排除区间…）` ("cannot bind: no permission, or a port reserved by the system") | Not a port in use. On Windows the port is usually in a range Hyper-V/WinNAT reserves: `netsh interface ipv4 show excludedportrange protocol=tcp` lists them; choose a port outside. |
| `start` reports the instance as not ready | Read `<home>/logs/startup.log` for config and bind errors. Ask the instance for its log path with `aproxy status`; never construct it from the port. |
| Every command exits 1 with `settings.json 指定的默认配置文件不存在: <path>` | `default_config` names a missing file. Add `--config <any path>` to the command to get past the check (this works for `config --clear-default` too), then clear or fix the key. |
| `status` lists an instance, but `stop` gets no answer | The instance died or hung and its record remains. Use `aproxy stop --force <port>` before running `status` again: `status` deletes the record of an instance that does not answer even if its process is alive, and `--force` cannot find it afterwards. If the record is already gone, end the process by its pid after checking it is that instance. |
| `stop` exited 0 but the instance still runs | 0.1.0 exits 0 even when it could not confirm the stop. Check with `aproxy status`; use `stop --force <port>`. |
| `stop` or `logs` asks for a port | Several instances run. Run `aproxy status`, then give a port, an alias, or `all` (`stop` only). |
| `restart` says `端口 <port> 上没有运行中的 aProxy 实例。` | `restart` does not start anything. Use `aproxy start <alias or path>`. |
| `restart` or `restore` cannot find the config, or `restore` dropped an instance | The instance was started with a relative `--config`, recorded as given. Start it again with an absolute path. |
| An instance proxies, but `stop` and `status` cannot reach it | Its control channel failed to start: the log has `IPC 控制通道启动失败（aproxy stop/status 将不可用）`. Stop it with `stop --force <port>` or by its pid, then start it again. |
| `start` says an instance already runs on a port where this home has none (Windows) | The Windows control pipe is named after the port only, so another home's instance on that port answers. Use another port for this home. |
| After a crash the watchdog brought the instance back with the old config | The watchdog respawns from the `.restore` record. After changing a config, run `aproxy restart <port>`, which rewrites the record. |
| A crashed instance came back only after up to half a minute | Expected: the watchdog acts at its next scan, every `watchdog_heartbeat_secs` (30 s). |
| Is the watchdog running? | `status` does not show it. Check that `<home>/run/watchdog.claim` exists and that the pid in it is alive. An instance starts a missing watchdog within 5 minutes (log: `看护者缺席，已由守护补种（选举胜出者）`), and so does `aproxy start`. |
| Leftover `.spooltmp` files in `<home>/spool/<port>/` | Left by an abnormal exit; the instance removes them when it starts on that port again. |

## Requests

| Symptom | Cause and fix |
|---|---|
| The client waits a long time before an answer | Normal: the upstream fails and aProxy retries while heartbeats hold the connection. `aproxy logs <port or alias>` shows why each attempt failed. |
| A non-streaming request times out in the client | Requests with `"stream": false` have no heartbeats. Raise the client's HTTP timeout, or lower `max_retry_backoff_secs`. |
| Claude Code drops and resends a request after about 10 minutes; the log has `客户端在已提交的响应上等待约 <n> 秒后断开…` | `CLAUDE_STREAM_IDLE_TIMEOUT_MS` is not set: Claude Code's event-level idle timeout (600 s) ignores comment heartbeats. Set it to `86400000` in the shell or in the `env` of `~/.claude/settings.json` ([behaviors.md](behaviors.md#connecting-claude-code)). `API_TIMEOUT_MS` does not control it. |
| A streaming request gets no heartbeats, or its first byte takes long | Check `keepalive_trigger`: with `"accept"`, streaming requests whose `Accept` lacks `text/event-stream` (Claude Code's) get none. The default `"any"` also counts `"stream": true` in the body. `aproxy config --show` prints the effective value. |
| A slow transformer leaves the client without bytes | 0.1.0 sends no heartbeats while a transformer runs. Make the program faster, or keep `timeout_secs` below the client's timeout. |
| Claude Code on an unofficial API hangs on `/compact` and finally times out | The upstream lacks `POST /v1/messages/count_tokens`; its 404 is retried forever. Add `'/v1/messages/count_tokens\?.*'` (or the exact path the client uses) to `bounded_retry_paths` in that instance's config and restart it. The failure then reaches the client after 3 attempts. Other clients and endpoints: the same, with their path. |
| The log repeats `受限重试路径达到尝试上限，透传最后一次上游响应` | The request matches `bounded_retry_paths`, and its failure was passed through after 3 attempts, as configured. Remove the pattern and restart if that is not wanted. |
| The client gets 403 naming `allowed_origins` or `allowed_hosts` | The inbound check refused the request; it never reached the upstream. Browser and Electron clients send an `Origin`, refused by default. Add the origin (or host) the message names to that key in the config and restart. Where every local page is trusted, `["*"]` turns that check off. The log has `入站请求被拒绝：…`. |
| 413 with `请求体超出上限…` | The body is over `max_body_mb`. Raise it in the config or settings.json, or set 0. |
| A 502 that names a format program | A request transformation failed; the text says why ([behaviors.md, "Transformers"](behaviors.md#transformers)). The aproxy-format skill's `references/0.1.x/troubleshooting.md` goes through each message. |
| Transformers are set, but responses come back unconverted | `response_transform` is separate from `request_transform` and may be missing. Or the response transformation failed and the original was passed through (log: `响应转换失败，透传上游原始响应`). A failure passed through by `bounded_retry_paths` never reaches the transformer. |
| The start fails with `forward_only 与外部转换器互斥…` | `forward_only` and a transformer cannot be combined: forward-only does not buffer the body, and a transformer needs all of it. Keep one. |
| Retries are not wanted; the client wants true streaming | Set `forward_only = true` in that config (or settings.json) and restart. That gives up retries, buffering and heartbeats; use it only with a reliable upstream. |
| With `forward_only`, upstream errors come back as 502 and cut streams stay cut | Expected: forward-only mode does not retry and adds nothing the upstream did not send. |
| The error preview in the log is a run of hex | The body is binary, or its `content-encoding` could not be decoded (unknown, corrupt, or over 8 MiB decoded). The same line shows the encoding. |

## Files and display

| Symptom | Cause and fix |
|---|---|
| `警告: settings.json 解析失败（…），别名等内部配置已回退为空` | settings.json is not valid JSON. Repair it **before** `alias add` or `config --set-default/--clear-default`, which would save the empty defaults over it. If it cannot be repaired, note the aliases from the broken text, delete the file, and add them again. |
| A key in config.toml or settings.json seems to have no effect | 0.1.0 ignores keys it does not know, misspellings included. Compare with [config-toml.md](config-toml.md) or [settings-json.md](settings-json.md), and check `aproxy config --show`. |
| An instance's log file vanished | `status` deletes logs that no running instance and no `.restore` record refers to. Copy a log away before `status` if it must be kept. |
| Garbled Chinese in the console | A console code page problem. The process switches to 65001 itself; if it is still garbled, check the terminal's own settings. Log files are UTF-8 without BOM. |
| Disk spooling should be off | Set `disk_cache = false` in the config or settings.json and restart the instance. |
