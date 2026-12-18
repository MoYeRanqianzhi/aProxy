# Startup plugins and aproxy-tui

A startup plugin is an external program declared in `[[plugin]]`. It gets one instance's
startup information and a masked configuration, answers once, and may exit. It can supply a
configuration layer, bring its own format programs, talk to local IPC, or register a terminal
command. It is **not** a `[[format]]` request handler or a [JavaScript desktop extension](extensions.md).
No plugin callback runs on the request path. Formats supplied by a plugin do run there and have
the same cost and privileges as formats declared in the file.

Use a build that has `aproxy plugin --help` and `aproxy config show --preview` (starting with
`v0.2.1-alpha.2`). Check the installed binary before editing files. Older binaries reject unknown
keys; remove the new keys before switching back, especially those in `settings.json`.

## Try the terminal dashboard

The dashboard is a separate plugin. Installing or upgrading aProxy does not install it.
See the [plugin installation guide](../aproxy-tui/README.md) for binary, Cargo and npm options.
Run `aproxy-tui --version` to check the plugin independently of the proxy.

To build both binaries from this checkout instead:

```sh
cargo build --release --locked --no-default-features -p aproxy -p aproxy-tui --bins
```

Use the newly built `target/release/aproxy` for the commands below. Put `aproxy-tui` (on Windows,
`aproxy-tui.exe`) in `<home>/bin/` or set `command` to its absolute path. Append this to the
configuration of **each instance you want to see**:

```toml
[[plugin]]
name = "aproxy-tui"
command = "aproxy-tui"
args = ["start"]
```

```sh
aproxy config check --config work
aproxy start work                  # or restart work if it is already running
aproxy plugin list
aproxy tui
aproxy tui --once
aproxy tui --json
```

`work` is an alias or path. Starting or restarting is what enrolls a run; editing or checking
does not. The dashboard uses the terminal's background and transparency settings. It refreshes every
second and shows activity, retries, rescued requests, the current upstream and the last error code.

- Click a row, scroll the mouse wheel or press ↑/↓ or `k`/`j` to select an instance.
- Click the chart or press `Tab` to switch between live request and retry rates (up to 30 intervals
  sampled while the view is open) and counts from the instance's own history buckets. The newest
  bucket is still in progress. Widen or enlarge the window to reveal more columns and panels.
- Click a footer button or press `r` to refresh and `q` or Esc to exit. Keyboard controls also work
  in terminals that do not forward mouse events.

With redirected input or output it prints one plain table;
`--json` always prints one snapshot. It never sends traffic to an upstream or stops an instance.

The [entry point](../aproxy-tui/src/main.rs) checks the handoff, registers `tui` and atomically
writes only the run ID to `<home>/data/plugins/aproxy-tui/<port>.run`. It then exits. The view
checks the recorded ID before probing that port, then checks the live ID and plugin declaration
again. A stopped, replaced, unresponsive or not-yet-enrolled run is not shown. A stale slot is
harmless and reused on the next enrollment at that port. There is no polling daemon or subscription
while the view is closed. The example uses the fixed name `aproxy-tui` across all configurations.

To remove it, remove its declarations, restart the affected instances when it is safe to do so,
then run `aproxy plugin unregister tui`. Removing a command alone does not disable a plugin:
the next real start can register it again. To move the program, unregister the old command before
starting with the new path.

## Declaration, scope and checks

| Field | Meaning |
|---|---|
| `name` | Required. Unique across global and local entries; `[a-z0-9][a-z0-9_-]{0,31}` except `con`, `prn`, `aux`, `nul`, `com1`–`com9` and `lpt1`–`lpt9`. Also selects the shared data directory and format prefix. |
| `command` | Required. A program, not a command line. Absolute or home-relative path, or a bare name looked up in `<home>/bin/` then `PATH`. Windows batch files are not executables here; specify the interpreter and script path separately. |
| `args` | Optional array of strings, passed literally, default `[]`. |
| `env` | Optional string map added to the inherited environment. The host sets `APROXY_HOME` to the actual home. |
| `timeout_secs` | Positive integer, default `10`, for the request and complete reply together. Deadlines apply separately to each entry. |

For **every** configuration, including future ones, put the same objects in the top-level
`plugins` array of `settings.json`, not `defaults`. For example, instead of the TOML above:

```json
{"plugins":[{"name":"aproxy-tui","command":"aproxy-tui","args":["start"]}]}
```

Global entries run first, then local entries, in array order. An empty local array does not
cancel global entries. Do not add the same name in both places. The desktop config editor edits
only the local rows; instance details show the observed handoffs, not process liveness.

Only configure software you trust. Plugins run with your account's privileges and inherited
environment. The program lookup and argument checks are **not a sandbox or a signature check**.
Common shell inline-command forms are blocked by default; prefer an explicit script path. The
top-level `plugin_skip_checks` array in `settings.json` opts named entries out of that check
across the home, including future replacements with the same name. It does not disable syntax,
protocol, timeout or configuration validation. In the desktop window, use **Settings → Startup
plugin exceptions** to add or remove one name at a time. This affects future checks and starts,
not existing runs. Never add an exception solely because a program asks for one. `aproxy doctor`
checks paths and registrations without executing programs.

An entry authorizes the plugin to work with the declaring configuration and its runs only. A
global command does **not** expand that scope. Never manage an unrelated run just because it is
in the same home, has the same alias, or reused a port. Do not store handoffs, keys or request
contents in a registration. Keep plugin data under `plugin.data_dir` and tolerate concurrent starts.

## Inspect without confusing disk, preview and live state

| Command | Executes configured programs? | What it shows |
|---|---|---|
| `aproxy config show --effective` | No | File, environment and global/built-in defaults, before launch overrides and plugin replies. |
| `aproxy config show --chain programs` | No | Executable lookup for formats and plugins. `--chain formats` shows the static format order. |
| `aproxy config check` | Plugins in `dry_run` | Validate each reply and the resulting configuration. Add `--formats` to probe all resulting format handshakes, including optional entries. |
| `aproxy config show --preview` | Plugins in `dry_run` | Merged values, sources, withheld credentials, plugin results and stage order. No `start` flags or saved launch overrides. |
| `aproxy status [PORT\|ALIAS] --chain` | No | The live handoffs and actual format snapshots and stage order, even if the file has since changed. |

Add `--json` for machine output, including the full source map and withheld list in a preview.
The config commands accept `--config ALIAS_OR_PATH`. A dry run
does not bind an instance port, publish a run, create plugin data directories or contact the
upstream. It **does execute native code**: the plugin is responsible for avoiding side effects.
If a plugin supplies `base_url`, the static view may have no upstream. The final merged config must
have one. A `start` failure does not silently skip a plugin or fall back to an earlier layer.

## Authoring: startup protocol 1

The host binds the listener and control endpoint and publishes a `starting` record before the
first plugin. It does not accept proxy traffic until the plugins and format startup checks finish.
The working directory is the home. Read **one** UTF-8 JSON line from stdin, not the whole stream.
Each line in either direction is limited to 1 MiB including its LF. CRLF is accepted, as is a
UTF-8 BOM at the start of the first reply line. Reserve stdout for the four protocol lines.

### Request

- `v: 1`, `protocols: [1]`, `features: []`. Negotiate a supported protocol; ignore new request fields.
- `mode` is `start` or `dry_run`. Reject unknown modes. `reason` is informational: `start`,
  `restart`, `restore`, `login`, `watchdog`, `upgrade`, `plugin` or `unknown` for real starts;
  `check` or `preview` for dry runs. Treat future reasons as ordinary starts of the given mode.
  `note` is the launch note or an empty string. Never put credentials in a note.
- `home`, `aproxy_exe`: absolute paths for this home and the invoking host. Use that executable
  for CLI operations, not another version found on PATH.
- `plugin`: `name`, `source` (`settings` or `config`), `data_dir` (`<home>/data/plugins/<name>`).
  A real start creates this directory. Do not assume it exists during a dry run.
- `instance`: the [instance record](../aproxy-ipc/src/wire.rs), including `instance_id`, `pid`,
  `start`, `version`, `listen_addr`, `config_path`, `base_url`, `started_at`, `log_path`,
  `foreground`, `launch_reason` and `launch_note`. The record describes the initial run, not a
  newly merged upstream. `ipc.endpoint` is its named pipe or Unix socket; `ipc.protocols` is `[1]`.
  During a dry run the ID and endpoint are empty; never act on a run in this mode.
- `config.values`: the current effective config using TOML field names and JSON values, including
  prior replies and the complete format entries. Unset optional scalars are `null`. API keys,
  proxy passwords, recognized credential headers, program environment values and recognized
  secret arguments are represented by `{"secret":true}`. URLs are masked. Do not echo the view
  back as a layer. `config.sources` maps keys to `default`, `env`, `settings`, `toml`, `override`,
  `unset` or `plugin:NAME`; `format.NAME` and `plugin.NAME` identify individual entries.
  `config.withheld` lists global credentials excluded because their configured target differs.

### Reply

Write and flush exactly four newline-terminated lines. Here is a complete successful reply:

```text
{"v":1,"protocol":1,"name":"my-preset","version":"1.0","features":[]}
{"retry":{"max_backoff_secs":60}}
{}
success
```

1. The five identity fields above are mandatory. The program's `name` and `version` are each
   1–64 UTF-8 bytes without control characters, not necessarily the declaration name. No features
   are defined yet.
2. One configuration layer as a JSON object; use `{}` when not overriding anything or on failure.
3. `{}` on success. To refuse, return `{"code":"not_ready","reason":"Missing preset file"}`:
   a 1–64 byte ASCII code using letters, digits, `.`, `_` or `-`, and a single-line reason up to
   1024 UTF-8 bytes. Do not include secrets.
4. Exactly `success` or `failure`. Closing stdout, exiting zero or leaving a line blank is not a reply.

The fourth line ends the handoff. Do not print banners or further output. Stderr is bounded,
rate-limited and masked for known credentials; never rely on masking for arbitrary secrets.
`plugin_failed` reports a plugin and failure kind, not raw protocol data. Blocked or invalid replies
exit 3; a missing executable, timeout, early exit or refusal exits 1. Invalid layers use config
diagnostics with a `plugin.NAME` prefix and exit 3. No subsequent plugin runs after a failure.

### Layers and format presets

Precedence, lowest first: built-in defaults, `settings.json` defaults, config file, `start` flags,
global plugin replies, then local replies. Later replies win, including over launch flags. Scalars
replace individual keys, header maps merge case-insensitively, arrays replace the whole array.
Use no `null` values. `listen_addr`, `log_file` and `plugin` cannot be changed. The host revalidates
after each reply and recomputes target-dependent global credential inheritance. Changes last for
this run only; a full restart repeats the handoff. Restarting a format alone does not.

Omit `format` to leave the chain alone. If supplied, it is the **entire** new list, in order.
Use `{"keep":"name"}` to preserve an existing entry including its hidden values. New entries
must be named `DECLARATION_NAME/suffix`. Slashes remain legal in user names. Names must be unique;
neither keeping an unknown entry nor keeping one twice is valid. For example, the second line of
an entry called `suite` can be:

```json
{"format":[{"keep":"user/convert"},{"name":"suite/route","command":"my-router","stages":["request"]}]}
```

### Process lifetime, IPC and commands

Exit after replying, stay alive until stdin EOF, or hand off the run to a shared service. In the
last case coordinate simultaneous launchers, start only one service and give it its own standard
streams. Plugins are not watchdog-managed or registered as proxy processes. For `dry_run`, do not
write files, register commands, start services or act on instances. The host closes stdin after
the reply and allows two seconds for the dry-run process to exit before terminating it.

Use [the IPC client](../aproxy-ipc/src/client.rs) or `aproxy … --json` for control. Verify the
live `instance_id` before acting, use run-specific operations where available, check `ops` and
`features`, and close subscriptions when unused. For plugin-initiated launches use `--reason plugin`
and a short `--note` naming the plugin and action. Avoid recursively restarting from the handoff.

```sh
aproxy plugin register tui --plugin aproxy-tui /absolute/path/to/aproxy-tui -- view
aproxy plugin list --json
aproxy plugin unregister tui
```

Command names follow the plugin name rules. Registration stores the owner, absolute executable
and optional fixed arguments per home. Repeating an identical registration is harmless; a different
binding needs explicit unregistration. Built-ins and aliases always win. There is no implicit
`aproxy-…` discovery on PATH. `aproxy tui --once` appends `--once` to `view`, with the terminal
and exit code belonging to the executable. Keep credentials out of fixed arguments. `--help` lists
third-party names separately; `aproxy plugin list` and `aproxy doctor` can find stale registrations.
