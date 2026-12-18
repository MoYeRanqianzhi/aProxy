# aProxy 0.1.x commands

Every command of the `aproxy` 0.1.0 binary, with its options and the behavior you need to predict
its result. Part of the 0.1.x references; [overview.md](overview.md) explains the model and lists
the other parts. 0.1.0 prints its messages in Chinese; they are quoted here as printed, with a gloss.

## Contents

- [Options for starting an instance](#options-for-starting-an-instance)
- [start](#start)
- [status](#status)
- [stop and restart](#stop-and-restart)
- [logs](#logs)
- [restore](#restore)
- [alias](#alias)
- [doctor](#doctor)
- [find](#find)
- [config](#config)
- [install / upgrade](#install--upgrade)
- [Output and exit codes](#output-and-exit-codes)

## Options for starting an instance

These options are global: they can stand anywhere on the command line, before or after the
subcommand.

| Option | Effect |
|---|---|
| `--config <path>` | The config file to use. Without it: settings.json's `default_config`, else `<home>/config.toml`. Give each instance its own. |
| `--foreground` | Run in the terminal, logging to the console; Ctrl+C stops it. Without it the instance runs in the background. |
| `--baseurl <URL>` | Replace `base_url` for this run only. |
| `--listen <addr>` | Replace `listen_addr` for this run only. |
| `--proxy <URL>` | Replace `proxy` for this run only. |
| `--api-key <key>` | Replace `api_key` for this run only. Other local processes can read a command line, so put a long-lived key in the config instead. |
| `--log-file <path>` | Replace the log file for this run only; wins over `log_file` in the config. |

None of these is written to a file, but each running instance's command line is kept in
`<home>/run/<port>.restore`, and `restart`, `restore` and the watchdog reuse it.

Give `--config` and `--log-file` absolute paths. 0.1.0 uses `--config` as given, without expanding
`~`. It records a relative path relative, so `restart` or `restore` run from another directory
cannot find the file, and `restore` then deletes the instance's record. A relative `--log-file`
resolves against the working directory of the process that started the instance.

When `--config` names a file that does not exist, starting fails rather than falling back to the
default config. When settings.json's `default_config` names a missing file, **every** command run
without `--config` exits 1 with
`settings.json 指定的默认配置文件不存在: <path>` ("the default config file named in settings.json
does not exist"). That includes `status`, `stop` and `config --clear-default`. To get past it, add
`--config <any path>` to the command, or fix `default_config`.

## start

```
aproxy                       # same as aproxy start without a target: start in the background
aproxy --foreground          # run in the terminal
aproxy start [ALIAS|PATH]    # start the config an alias or a path names
```

A target is resolved as an alias, then the reserved word `default`, then a config path. When none
matches, the command exits 1 with
`未知的别名或配置文件: <target>` ("unknown alias or config file").

What `start` does, in order:

1. It asks the port's control pipe whether an instance already runs there. If one does, with the
   same listen address, it prints `此端口已有 aProxy 在运行，无需重复启动：` ("aProxy already runs
   on this port; no need to start it again") and exits 0. If the running instance listens on a
   different address, the start is refused: instances are told apart by port, so two cannot share
   one.
2. It tries to bind the port and releases it at once. If that fails, it asks the pipe once more
   (an instance of its own may be starting at that moment). If the bind still fails, it reports
   the cause and exits 1: in use by another program, or refused by the system. See
   [troubleshooting.md](troubleshooting.md).
3. It starts the detached background process and polls the control pipe for up to 8 seconds. On
   timeout it reports that the instance is not ready and names two places to look:
   `<home>/logs/startup.log`, and the instance log, whose path the instance reports.
4. With port 0 in the listen address it does not wait; run `status` to see the port the system
   chose.

Readiness is judged through the control pipe (`aproxy-<port>`), not by connecting to the port: a
TCP connection cannot tell aProxy from another program listening there.

On Windows the control pipe is named after the port alone, not after the home. A command run under
any `APROXY_HOME` therefore reaches whatever instance listens on that port: `stop`, `restart` and
`logs` act on it, and `start` reports it as already running. Keep test homes on ports that no real
instance uses.

## status

```
aproxy status           # every running instance
aproxy status --idle    # only idle instances
aproxy status --busy    # only busy instances (cannot be combined with --idle)
```

`status` reads the registry in `<home>/run/` and asks each instance over its pipe whether it is
alive. Each line shows the port, the pid, the version (`v<version>`), uptime, idle time, listen
address, upstream (masked) and config path. The idle threshold is settings.json's
`idle_timeout_secs`, 1800 seconds by default. An instance that is in the middle of an
`aproxy install` shows `二进制更换中（install 滚动重启阶段，请勿手动干预此实例）` ("binary being
replaced: install's rolling restart, do not intervene with this instance").

`status` deletes the registry record of an instance that does not answer, even when its process is
still alive (hung). `stop --force` cannot find the instance after that. If an instance looks hung,
run `stop --force <port>` **before** `status`. If the record is already gone, end the process by
its pid with the operating system's tools, after checking that the pid is that aproxy instance.

`status` also deletes log files that no running instance and no `.restore` record refers to
([behaviors.md, "Logs"](behaviors.md#logs)).

## stop and restart

```
aproxy stop                  # allowed only when exactly one instance runs
aproxy stop <PORT>           # by port; reaches the instance through its pipe, registry or not
aproxy stop all              # every instance
aproxy stop <ALIAS>          # by alias: matches running instances by config path, so a changed port still works
aproxy stop idle             # every instance idle longer than idle_timeout_secs
aproxy stop idle <SECS>      # the same with SECS as the threshold for this run
aproxy stop --force ...      # any of the above, terminating at once instead of shutting down gracefully
```

`restart` takes exactly the same targets; replace `stop` with `restart` above.

- `stop` stops. `restart` stops and then starts the instance again with its original start
  options, from the `.restore` record (so `--api-key`, `--listen` and the other one-run options
  survive). It falls back to the registry's config path when the record is missing. It then
  waits up to 8 seconds for the new instance and reports the new pid.
- **After changing a config, restart to apply it**, a changed port included. Readiness is checked
  by the new pid, so the new address is confirmed and printed.
- **`restart` does not start anything.** A target that is not running prints
  `端口 <port> 上没有运行中的 aProxy 实例。` ("no aProxy instance running on port <port>") and exits
  1. Use `aproxy start` for an instance that is not running.
- **`restart` checks before it stops.** It first runs the new instance's configuration through
  the same loading and validation the new process would use, and probes the new address when the
  listen address changed. If that fails, the old instance keeps running and the cause is printed.
  `restart all` and `restart idle` check each instance on its own, skip those that fail, restart
  the rest and exit 1 with a summary. If the new instance exits right after the old one stopped,
  `restart` prints what it added to startup.log and the command to recover.
- Graceful stop asks the instance to shut down over its pipe and waits up to 12 seconds. The
  instance itself forces its exit after 10 seconds, cutting requests still in flight. If it has not
  exited, the command prints `pid <pid> 已收到停止请求但尚未退出，可用 aproxy status 稍后确认，或 taskkill /PID <pid> /F 强制结束`
  ("pid … got the stop request but has not exited; check later with aproxy status, or force it
  with taskkill"). The hint names `taskkill` on every platform; `aproxy stop --force <port>` works
  everywhere.
- `--force` (both commands) skips the graceful path and terminates the process at once. Before
  that, it checks the process identity by pid and process start time, regardless of the binary's
  file name, and refuses when the pid now belongs to another process. For an instance from an
  alpha build, whose record has no start time, it asks the port's pipe once more and acts only
  when the instance that answers reports the same pid. Requests in flight are cut; use it only when
  a graceful stop does not work or an instant restart is needed.
- `stop --force` removes the instance's `.restore` and registry records after the kill, so neither
  the watchdog nor `aproxy restore` brings it back. `restart --force` keeps the `.restore` record,
  so the instance can still recover if the new one fails to start.
- With several instances running and no target, both commands exit 1 and list one command per
  instance, so nothing is stopped by accident. An alias whose instance is not running prints
  `别名 <alias>（配置 <path>）当前未在运行。` ("alias … is not running") and exits 1.

`stop` exits 0 even when it could not confirm that a target stopped. Check with `aproxy status`
afterwards rather than trusting the exit code.

## logs

```
aproxy logs                   # allowed only when exactly one instance runs
aproxy logs <PORT|ALIAS>
```

`logs` follows one instance's log until the instance stops or you interrupt it. It first prints
about the last 30 lines, then new lines as they arrive. It reads the file every 200 ms and checks
about once a second that the instance is alive.

- The command asks the instance for its log path. Log files are named at random at each start
  (a hex timestamp and the pid, such as `19ac3f2e8b5d-1a2b.log`) and the name has no port in it, so
  never construct the path yourself.
- An alias is resolved as `stop` resolves it. An alias whose instance is not running exits 1; an
  unknown target exits 1 with `未知的别名或端口号: <target>` ("unknown alias or port").
- `all` is not accepted: it follows one instance at a time. With several instances and no target
  it exits 1 with `有 <n> 个实例在运行，必须指定端口号或配置别名（一次只能连接一个）：` ("<n>
  instances are running; give a port or an alias, one at a time").
- When the file is truncated by log rotation, it starts again from the top.
- An instance started with `--foreground` has no log file. `logs` says so at once:
  `该实例以前台模式运行（--foreground），日志输出在它的控制台，无日志文件可跟随。` ("this instance
  runs in the foreground; its log goes to its console").

## restore

```
aproxy restore
```

`restore` starts again every instance that was running before a crash, power loss or reboot. An
instance writes `<home>/run/<port>.restore` (its start command line) when it has bound its port,
and deletes it when it exits gracefully.

- It is idempotent: an instance already running is skipped (`端口 <port> 已在运行，跳过。`, "port
  … already running, skipped"), and a record whose config file is gone is deleted.
- It waits for each new instance by its pid and reports the port it actually listens on. When that
  differs from the record (the config changed the port, or the port is 0), the old port's record is
  removed.
- With no records it prints nothing and exits 0. That makes it suitable as a logon task (Windows
  Task Scheduler) for recovering after a reboot.

## alias

```
aproxy alias add <NAME> [PATH]   # PATH defaults to <home>/config.toml
aproxy alias remove <NAME>
aproxy alias list
```

- Aliases live in settings.json. An invalid name (empty, all digits, or `all`, `idle`, `default`,
  `defult` in any case) is refused with the reason.
- `add` needs the config file to exist (`~` is expanded) and stores its absolute path. Adding an
  existing name updates it.
- Removing a name that does not exist exits 1.
- If settings.json is corrupt, `add` saves the empty defaults over it and every other alias is
  lost. Repair the file first ([settings-json.md](settings-json.md)).

## doctor

```
aproxy doctor
```

`doctor` checks settings.json for errors: invalid JSON, invalid alias names, an alias pointing to
a file that does not exist. It then reviews the configs that aliases name and the `*.toml` files
in the config directories, and reports their problems as warnings, port conflicts included. It
prints `全部配置正常，未发现问题。` ("all configuration is fine") when it finds nothing.

It exits 0 whatever it finds, so read its output rather than the exit code. It checks the default
config only for a listen address that is not loopback, so a clean `doctor` does not prove the
default config would start. The settings.json errors are also printed by every other command, on
stderr, without stopping it.

## find

```
aproxy find [QUERY] [--aliased|--unaliased] [--port <PORT>]
```

`find` lists the `*.toml` files in the config directories, not recursively: settings.json's
`config_dirs`, plus `<home>/` and `<home>/configs/`. `QUERY` matches part of a path or an alias,
ignoring case. `--aliased` and `--unaliased` filter by whether an alias points to the file, and
`--port` by listen port.

## config

```
aproxy config --show                          # the effective config, secrets masked
aproxy config --baseurl <URL>                 # set base_url (a trailing / is removed)
aproxy config --listen <ADDR>
aproxy config --api-key <KEY> | --clear-api-key
aproxy config --extra-header K=V              # repeatable; added only when the request lacks it
aproxy config --override-header K=V           # repeatable; always replaces
aproxy config --clear-headers
aproxy config --keepalive-secs <SECS>         # 0 turns heartbeats off
aproxy config --proxy <URL> [--proxy-username U] [--proxy-password P]
aproxy config --clear-proxy                   # clears URL, user name and password together
aproxy config --set-default <PATH>            # writes settings.json's default_config
aproxy config --clear-default
```

The setters write to the config that is in effect: `--config` if given, else `default_config`,
else `<home>/config.toml`. To create a config for a new instance, give a new path:
`aproxy --config <new path> config --baseurl <URL>` writes the file.

- An existing config that does not parse is not modified, so a broken file is never replaced by
  defaults. `--show` on such a file prints
  `警告: 配置文件解析失败，以下展示的是回退默认值而非文件内容` ("warning: the config file does not
  parse; what follows are the defaults, not the file's content").
- `--show` with a `--config` that does not exist exits 1 with
  `指定的配置文件不存在: <path>` ("the given config file does not exist").
- `--set-default` and `--clear-default` cannot be combined. `api_key`, `proxy` and the proxy
  credentials cannot be set to an empty string; use the matching `--clear-…`. `base_url` is checked
  before saving: it must start with `http://` or `https://` and contain no `?` or `#`.
- **Setters do not restart a running instance.** Run `aproxy restart <port>` to apply the change.
- With a corrupt settings.json, `--set-default` and `--clear-default` save the empty defaults over
  it and every alias is lost.

Some keys have no setter: `request_transform` / `response_transform`, `allowed_hosts` /
`allowed_origins`, `forward_only`, `bounded_retry_paths`, `keepalive_trigger`, `log_file`. Write
them in the config by hand ([config-toml.md](config-toml.md)); `--show` prints their effective
values. `--show` masks the value after `--api-key`, `--token`, `--key`, `--secret` and
`--password` in a transformer's `args`, and the whole of its `extra`.

## install / upgrade

`aproxy install` (alias `upgrade`) installs or upgrades aProxy at `<home>/bin/aproxy` (`.exe` on
Windows). It restarts running instances one at a time, so clients see at most a short pause on one
instance at a time.

```
aproxy install [latest|VERSION]    # online: download chain github → npm → cargo-binstall → cargo
aproxy install --pre               # latest from the pre-release channel (alpha, beta, rc included)
aproxy install --from <binary>     # install a local file; its --version output is the target version
aproxy install --adopt             # move an aProxy installed by npm or a package manager to <home>/bin
aproxy install --abort             # abort an install in progress (rolls back only before the swap)
aproxy install --skills-only       # update only the skill documents
```

Options:

- `--variant v3|baseline`: the CPU build. By default it is detected at run time (AVX2 or not).
- `--pre`: resolve `latest` in the pre-release channel. It has no effect with an explicit version,
  and cannot be combined with `--from`, `--adopt` or `--abort`.
- `--allow-downgrade`: a version below the current one is refused unless this is given.
- `--download-proxy <URL>`: a proxy for this install's downloads only. It is separate from the
  config's `proxy`, which carries upstream API traffic.
- `--no-skills`: skip the skill documents this time. settings.json's `skill_auto_update` turns
  them off for good.
- `--skills-only` always takes the channel's latest version; `aproxy install VERSION --skills-only`
  is refused.

**Channels.** `latest` is the highest version in the channel, by version number:

- The stable channel takes only releases without a pre-release suffix that GitHub does not mark
  as pre-release. The pre channel takes the highest of all versions.
- The default channel follows the current version: a pre-release CLI uses the pre channel, a
  stable one (0.1.0) the stable channel. There is no `--stable`; to go from a pre-release back to
  a stable release, name the version (with `--allow-downgrade` if it is lower).
- Only tags `vX.Y.Z` and `vX.Y.Z-(alpha|beta|rc).N` count. `format-v*` tags, old test tags and
  drafts are ignored, and a release must already carry this platform's binary. On npm, the stable
  channel reads the `latest` dist-tag and the pre channel the higher of `latest` and `next`.
- When nothing in the channel is higher than the current version it prints
  `已是最新：当前 <current>，<channel> 通道最新为 <latest>，无需安装。` ("already up to date") and
  exits 0. An empty channel prints `<channel> 通道暂无可用版本，保持当前 <current> 不变。` ("no
  version available in this channel; keeping the current one"). It never installs a pre-release
  instead; add `--pre` for that.

The downloaded binary must report the target version in `--version` before it replaces anything.
The GitHub channel also checks the release's `.sha256`, and the npm channel the registry integrity.

**0.1.0 cannot install 0.2.0 or later.** It cannot read 0.2's `--version` line and stops with an
`[ERROR]` line containing `--version 输出无版本号` ("no version number in the --version output"),
before it changes anything. [../0.1.x-to-0.2.x/moving.md](../0.1.x-to-0.2.x/moving.md) has the way
to move.

**Download chain.** settings.json's `download_chain` replaces the built-in chain. The array is used
exactly as written: missing default entries are not added, so list every channel you want.

```json
"download_chain": ["github", "npm", {"url": "https://mirror.example/{version}/{asset}"}]
```

A URL template can use `{version}`, `{asset}`, `{target}` and `{variant}`. No CDN is built in; put
the one that is reachable from the user's network there.

**Which instances it moves.** An online install moves every running instance onto
`<home>/bin/`, including instances started from an npm, cargo or package-manager copy. Tell the
user before running it on a machine with such instances.

**When it returns.** On Unix the command does everything and returns when the install is done. On
Windows with running instances, the new binary takes over after the swap: the command prints
`交换完成，剩余阶段（滚动重启/终验）由新版本进程继续，等待其完成...` ("swap done; the new version's
process continues the rolling restart and final check; waiting for it to finish") and waits for it,
up to about 10 minutes. It then exits 0, or exits 1 with `[ERROR] 安装失败: <cause>` ("install
failed"). Any failure exits 1; there is no `--check` and no `--json`.

**Interruptions.** Each step is recorded in `<home>/run/install.state` before it runs, and
downloads go to `<home>/staging/<version>/`. After a crash, power loss or kill, the install is
resumed without asking anyone:

- The watchdog, when it starts and once a day, runs `install --continue` when it finds the file.
- Any `aproxy` command that finds the file starts the continuation in the background and then runs
  normally.
- The file is deleted when the install ends (done or aborted). A file that is still there means an
  install is unfinished. Do not delete it by hand; run `aproxy install --abort` to give up.

`--abort` rolls back fully only before the binary swap starts. After that the install only goes
forward, and an interrupted one is completed.

**When an instance fails on the new version.** When an instance does not start on the new binary
within 8 seconds, `install` writes its start options back into `.restore` and starts it again on
the old binary. It stops the rolling restart, leaves the other instances alone and exits nonzero.
The new binary stays in `bin/`, the install stage becomes `failed` (cause in `install.state`'s
`last_error`), and the automatic continuation does not retry it. Fix the cause (see startup.log),
then run `aproxy install` again. If the old binary cannot start the instance either, the instance
stays down, but `.restore` is kept: run `aproxy restore` after fixing the cause.

**Repairing by hand, as a last resort.** If the swap was cut at the worst moment, `bin/` may hold
only `aproxy.old.exe` (Windows) and no `aproxy` command works. These are plain file operations;
try them in order:

1. If `<home>/staging/<version>/aproxy.exe` exists, **copy** it to `<home>/bin/aproxy.exe`.
2. Otherwise rename `bin/aproxy.old.exe` back to `aproxy.exe` and run `aproxy install` again.
3. If neither exists, download the binary again from GitHub Releases, or use `--from` with any
   working binary.

If `install` keeps failing, the last resort costs a service interruption: `aproxy stop all`,
replace `<home>/bin/aproxy.exe`, then `aproxy restore`.

## Output and exit codes

- 0 on success, 1 on any error a user can fix (bad config, unknown alias, missing target with
  several instances, port in use, and so on). `stop` exits 0 even when a stop was not confirmed;
  `doctor` exits 0 whatever it finds.
- Messages are in Simplified Chinese. Errors go to stderr and results to stdout. Log lines, `INFO`
  included, also go to stdout, so a script that parses a command's output must skip them.
- Every output masks credentials. An API key or header value keeps its first 6 characters plus
  `***`. A URL's user information becomes `***@` and each query value `***` (`?key=***`). The same
  masking applies to logs and to the last error in `status`, so logs can be shared safely.
- On Windows the process switches the console to UTF-8 (code page 65001) itself. Instance logs are
  UTF-8 without BOM.
