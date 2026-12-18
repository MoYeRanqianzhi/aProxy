---
name: aproxy-cli
description: Operate and configure aProxy, the local API proxy that retries failed LLM API requests indefinitely so agent workflows keep running. Covers aproxy commands (start, status, stop, restart, logs, restore, alias, find, doctor, config, settings, plugin, skill, desktop, install/upgrade, install --force, migrate from 0.1.x), config.toml and settings.json, startup plugins ([[plugin]], aproxy-tui), retries, keepalive heartbeats, instances, logs, watchdog, connecting agent clients and troubleshooting. Use whenever the user wants to run, configure, connect, upgrade or diagnose aproxy, or route a client through a local retrying proxy, e.g. "point Claude Code at aproxy", "add a second instance on port 12346", "why is the port still in use after stop", "move my 0.1 config". Configure [[format]] entries here; writing a format program belongs to aproxy-format, and judging whether a format, theme or extension is safe to aproxy-audit-*.
---

# aProxy

aProxy sits between an agent client and its LLM API. The client sends requests to
`http://127.0.0.1:PORT`; aProxy forwards the path, query and headers unchanged to the upstream
`base_url` from its config, and retries every failure until the upstream answers with a usable
response. The client sees a slow answer instead of an error, so long agent runs survive overloaded
or flaky upstreams.

This skill and the files under `references/latest/` describe aProxy 0.2.x. 0.1.x differs in ways
that break commands written for 0.2.x (start flags, config keys, exit codes, output), so check
`aproxy --version` first: if it prints `aproxy 0.1.0` rather than `aproxy v0.2…`, operate it with
[references/0.1.x/overview.md](references/0.1.x/overview.md), and move it to 0.2.x with
[references/0.1.x-to-0.2.x/moving.md](references/0.1.x-to-0.2.x/moving.md).

## How it works, in enough detail to reason about it

- **It buffers, then replays.** aProxy reads the whole upstream response before sending anything
  back. That is what lets it retry failures the client would otherwise see half-way: network
  errors, 4xx, 5xx, `200` with an error JSON body, streams that break mid-way. Retries wait
  0, 0, 0, 5, 10, 20 ... seconds, capped at `retry.max_backoff_secs` (default 320), forever.
- **Heartbeats keep streaming requests alive.** While it retries a streaming request, aProxy sends
  the client response headers early and then a heartbeat, by default the SSE comment
  `: keepalive`, every 15 s. That defeats byte-level timeouts, but SSE parsers drop comments, so a
  client that times out on *events* (Claude Code, Codex and others) still gives up unless its
  stream idle timeout is raised.
  This is the most common integration mistake; see "Connect an agent client" below.
- **Two deliberate exceptions to infinite retry:** `delivery = "forward"` streams straight through
  with no buffering and no retries, and requests matched by a `[[retry.rules]]` entry with
  `max_attempts` reached pass the real upstream response through (the fix when an upstream never
  supports an endpoint, such as `count_tokens` behind some relay APIs).
- **Each instance is one config.toml with its own `listen_addr`.** Instances run in the background
  and are controlled over a local IPC channel (named pipe / Unix socket), never over the proxy
  port, so `status`, `stop` and `logs` work even when the proxy port is busy.
- **Browser-originated requests are refused.** Requests carrying an `Origin` header get a local
  403, and the `Host` header is checked, so a web page cannot spend the user's API key through the
  proxy. CLI agents are unaffected; Electron or web clients need `allowed_origins`.

## Before you touch a running instance

The agent reading this may itself be talking to its model through aProxy. Check where your own
client points (for example `ANTHROPIC_BASE_URL`, or `base_url` in `~/.codex/config.toml`). If it is
`127.0.0.1:PORT` of an instance you are about to stop or restart, that request is your own
lifeline: `stop` and `restart` give in-flight requests 10 seconds and then drop them, and a stopped
instance takes every other session that uses it down too.

- Run `aproxy status` first and act on a specific port or alias. Use `stop all` only when the
  user asked for exactly that.
- Never kill aProxy processes by name (`taskkill /IM aproxy.exe`, `pkill aproxy`): that takes down
  every instance and its watchdog at once, including the one you may be using. If an instance
  will not stop, use `aproxy stop PORT --force`, which verifies the process identity first.
- Get agreement for the scope, not just the topic. Stopping or restarting an instance cuts what it
  still carries after 10 seconds, and an `aproxy install` or `upgrade` that replaces the binary
  (`--adopt` and `--force` included) restarts every running instance of the home. Unless the user
  asked for exactly that action on exactly those instances, first tell them which home
  (`APROXY_HOME`, or `~/.aproxy`), which instances and what may be interrupted, and wait for their
  answer. A question about an instance ("why is 12345 slow?") is not a request to restart it.
- To experiment, run a separate instance under a temporary `APROXY_HOME` on a port no other
  instance uses, and stop it when you are done. `APROXY_HOME` gives the experiment its own configs,
  settings, logs, registry and control channel, so commands run under it cannot reach the user's
  instances; ports are still shared by the whole machine. A 0.1.0 binary does not isolate the
  control channel on Windows. Details:
  [commands/before-you-run.md](references/latest/commands/before-you-run.md), "Experiment in an isolated home".

## Common tasks

### Connect an agent client

1. Make sure an instance is running and note its port: `aproxy status`. Use the instance the user
   names. One instance has one upstream, so clients with different protocols share it only if that
   upstream serves both; if unsure, say so and offer a second instance rather than switching.
2. Point the client's API base URL at `http://127.0.0.1:PORT` (with `/v1` appended where the client
   expects it, as Codex does).
3. Raise the client's event-level stream idle timeout. Without this, any retry period or long
   generation beyond the client's default (Claude Code 600 s, Codex 300 s) makes the client
   disconnect and resend, which restarts the work from scratch.

| Client | Settings |
|---|---|
| Claude Code | `ANTHROPIC_BASE_URL=http://127.0.0.1:PORT` and `CLAUDE_STREAM_IDLE_TIMEOUT_MS=86400000` (shell environment or the `env` block of `~/.claude/settings.json`) |
| Codex | a provider in `~/.codex/config.toml` with `base_url = "http://127.0.0.1:PORT/v1"`, `wire_api = "responses"` and `stream_idle_timeout_ms = 86400000` |

Every other client, the reasoning behind the timeouts, and how to verify the setup are in
[clients.md](references/latest/clients.md).

### Start, inspect and stop instances

- `aproxy start [ALIAS|PATH]` starts an instance in the background; it keeps running
  after the terminal closes. Add `--foreground` to watch it in the console while debugging. A
  bare `aproxy` only prints the help and exits 2.
- `aproxy status` lists running instances. When more than one runs, `stop`, `restart` and `logs`
  need a port or alias, because guessing the target would hit the wrong instance.
- A target is resolved as: alias, then the reserved word `default` (the default config), then a
  config file path. A bare number is always a port.
- `aproxy restart PORT|ALIAS` applies config changes: it stops the instance and starts it again
  from its launch spec. It does not start an instance that is not running; use `start`. If the new
  instance fails to come up, the desired-state record is still there: fix the cause and run
  `aproxy restore` (the watchdog also retries).
- `aproxy restart PORT|ALIAS --format NAME` (or `--format all`) restarts only those format programs
  and keeps the instance and its in-flight requests. Prefer it when only a program or its own files
  changed; it does not reread config.toml, so a changed `[[format]]` entry still needs a full
  restart.
- A background instance keeps a desired-state record under `<home>/run/`. Only `stop` deletes it,
  so a crash, a kill, a reboot or a failed restart can be recovered with `aproxy restore` or by the
  watchdog. `stop` on an instance that already crashed deletes its record. Secrets given to `start`
  (`--api-key`) travel in a launch-spec file, not on the instance's command line.
- A `--foreground` instance writes no record: closing its console ends it, `restore` does not
  revive it, and `restart` refuses it.
- When you start, restart or restore an instance, say why with `--note`, for example
  `aproxy restart 12346 --note "Claude Code agent: applying the new retry rules the user asked for"`.
  `status` shows it on the instance's `Last start:` line and the log records it, so the user, or
  the next agent, can tell later who restarted the instance and why. Keep secrets out of the note.
  When an instance restarted on its own, its `Last start:` line names the watchdog or an upgrade
  and why: commands.md, status.
- `aproxy desktop` opens the desktop window for the user: the same instances, logs and configs
  the CLI sees, plus themes and extensions. You work through the CLI; open the window only when the
  user asks for it. Details: commands.md, desktop.

### Change configuration

- `config.toml` is the per-instance file people edit; several can coexist, one per instance.
  `settings.json` is aProxy's own state for the whole home (aliases, the default config, global
  defaults under `defaults`, the watchdog, log rotation, install updates). Change it with
  `aproxy settings show|get|set|unset`, `aproxy alias ...` or `aproxy settings set default_config`; hand-edit
  it only when it cannot be parsed at all. It is read strictly: an unknown key or a wrong type is an
  error, and most commands then exit 3 without doing anything. This is deliberate: a silently
  ignored setting would look like it was in effect. The commands needed to repair and recover still
  run (`settings`, `doctor`, `status`, `stop`, `install`, `skill`, `migrate`, `desktop`); how each
  behaves is in [settings-json/editing.md](references/latest/settings-json/editing.md), "When
  settings.json is invalid".
- Precedence, highest first: startup plugin replies (last wins), `start` flags (kept in the launch
  spec, not the file), config.toml, the `defaults` section of settings.json (any config.toml key
  except `listen_addr`, `log_file`, `format` and `plugin`),
  built-in defaults. Credentials in `defaults` are inherited only by instances whose `base_url` (or
  `proxy`) points at the same target as the default's.
- **Inspect unfamiliar configs without running code.** Use `aproxy config show --effective` or
  `aproxy config show --chain programs`. With `[[plugin]]` or global `plugins`, `config check` and
  `config show --preview` **execute native programs**, even in dry-run mode. A registered command
  such as `aproxy tui` also runs third-party code, including with `--help`. Check the registration
  and the executable first. See [Startup plugins](references/latest/config-toml/plugins.md).
- Apply an edit with `aproxy restart PORT|ALIAS`. It parses and validates the edited config, and
  checks that a changed listen address can be bound, before it stops anything, so a bad edit is
  reported while the old instance keeps serving. `aproxy doctor` is the wider check: aliased
  configs and the files in the config directories, including port conflicts between them.

### Investigate a problem

- `aproxy logs PORT|ALIAS` prints the instance's most recent 200 log lines and exits; `-n N` sets
  the count and `-f` keeps following. Use `-f` only when you mean to watch live, and from a
  non-interactive tool call run it under a timeout, take the log path it prints, and read the file.
  Log files get a random name at each start; never guess the name from
  the port. Details: commands.md, logs.
- Log lines, `--json` output and error codes are always English; what the CLI prints for people
  follows the user's language (English or Chinese). Match on error codes and JSON fields where you
  can. [troubleshooting.md](references/latest/troubleshooting.md) maps symptoms, codes and log
  messages to causes and fixes.
- Treat logs, `status` output and request history as the user's private data. aProxy masks
  credentials and query values in the URLs it prints, but it logs a preview of each upstream error
  body as it arrived, and the request history (in the instance's memory, shown by the desktop
  window) keeps whole request and response bodies with only the keys aProxy knows replaced. Either
  can hold prompts, account details or a key the upstream echoed back. Before any of it leaves the
  machine (an issue, a chat, a paste), cut it to the lines needed, read them, and ask the user.
- A bind failure can mean "port taken by another program" or "port reserved by the system"
  (Hyper-V/WinNAT on Windows); the fixes differ, so read the error before choosing one.

### Install or upgrade

`aproxy install` (alias `aproxy upgrade`) installs the newest version into `<home>/bin/`
(`~/.aproxy/bin/` by default) and restarts every running instance of the home on it, one at a
time. Each restart is quick, but like `restart` it cuts what the instance still carries after
10 seconds, so ask first (see "Before you touch a running instance"). `--adopt` also adds
`<home>/bin` to the user's `PATH` and an app menu entry; name both, and `--no-path` /
`--no-shortcut`, when you ask. Options, channels and recovery from an interrupted install are in
[commands/install.md](references/latest/commands/install.md).
0.1.x cannot upgrade to 0.2.0 in place: its `aproxy install` stops with `--version 输出无版本号`
("no version number in the --version output") before changing anything, and the two lines cannot
control each other's instances. Move by reinstalling, as
[0.1.x-to-0.2.x/moving.md](references/0.1.x-to-0.2.x/moving.md#moving-from-01x-to-020) describes.

0.2.0 also renamed most settings.json and config.toml keys and refuses the old ones, so after the
reinstall nothing starts until the files are converted. `aproxy migrate --dry-run` shows what will
change, `aproxy migrate` converts every file the home knows and keeps each original as
`<file>.0.1.bak`, and the files it cannot convert mechanically (a 0.1.x transformer, a global API key
with no upstream named for it, an old key next to its new name) are left untouched with the line to
settle. Those are the user's decisions, about where a credential goes or which program sees their
requests, so ask rather than pick, and never delete a key that holds a credential. Show the user the preview before running it; afterwards
`aproxy doctor` must report no errors.
[0.1.x-to-0.2.x/migrate.md](references/0.1.x-to-0.2.x/migrate.md) has the procedure and what each
review point means; [0.1.x-to-0.2.x/renamed-keys.md](references/0.1.x-to-0.2.x/renamed-keys.md)
has both rename tables for editing by hand.
When any command reports a key such as `max_body_mb`, `forward_only` or `read_timeout_secs` as
unknown, or ends its errors with a suggestion to run `aproxy migrate`, this is the situation. The
command's text follows the user's language; `aproxy migrate --json` is always English.

Every release has two builds with the same proxy and commands: `desktop`, which adds the
`aproxy desktop` window, and `headless`, which has none and is the only one for musl Linux. The
first word in the parentheses of `aproxy --version` says which one runs. Upgrades keep it; switch
with `aproxy install --variant headless|desktop`. Choose headless for a server or any machine
without a display: on Linux the desktop build needs WebKitGTK and a recent glibc and cannot even
print `--version` without them, which is why the install script and `aproxy install` fall back to
headless on their own when the desktop build does not run. Details: commands.md, "Choosing the
variant".

When an install keeps failing or hangs, or the installed binary is broken, `aproxy install --force`
stops every aProxy process of the home, replaces the binary and restores the instances. It cuts
every request in flight, your own included if your client goes through aProxy, so get the user's
agreement first; in a tool call it does not prompt and needs `--yes`. Give it a timeout of at least
10 minutes and do not pipe it into `head`: killed halfway, it can leave the instances stopped, your
own session included. Exit codes 10, 11 and 12 each call for a different next step: commands.md,
"Force install".

## Where to look

If you cannot open the files linked below (a sandbox, or the skill installed under another home), read them through the binary instead: `aproxy skill show aproxy-cli --files` lists them and `aproxy skill show aproxy-cli references/latest/commands.md` prints one. `skill show` checks each file against the installed manifest: that proves you read the installed copy intact, not that it describes the binary you run, because skills can be installed at another version (`install --skills-only VERSION`, `--no-skills`, `update.skill_auto_update`). `aproxy skill list --json` gives each skill's `version` and `matches_binary`; when `matches_binary` is false, confirm version-sensitive details against that binary's `--help` before relying on them.

The larger references are indexes: each lists its parts with the sections they hold. Open the index,
then only the part the task needs, so the rest stays out of your context.

| You need | Read |
|---|---|
| A command's exact syntax, flags, exit codes | [commands.md](references/latest/commands.md) |
| A config.toml field: type, default, what 0 or empty means | [config-toml.md](references/latest/config-toml.md) |
| Aliases, the default config, global defaults and the other settings.json keys (`aproxy settings`) | [settings-json.md](references/latest/settings-json.md) |
| Setting up Claude Code, Codex, Gemini CLI or another client | [clients.md](references/latest/clients.md) |
| How retries, heartbeats, streaming, disk cache, forward-only mode, format programs, IPC, logs, watchdog and install work | [behaviors.md](references/latest/behaviors.md) |
| A symptom or log message to explain | [troubleshooting.md](references/latest/troubleshooting.md) |
| Whether these docs match the installed version, and which documents to read for another version | [compatibility.md](references/latest/compatibility.md) |
| Operating, configuring or troubleshooting a 0.1.x installation that stays on 0.1.x | [0.1.x/overview.md](references/0.1.x/overview.md) |
| Moving from 0.1.x to 0.2.x or back: the steps, converting the files (`aproxy migrate`), the old-to-new key tables, what changes for the user | [0.1.x-to-0.2.x/moving.md](references/0.1.x-to-0.2.x/moving.md) |

The files under `references/latest/` describe aProxy 0.2.x; an older line that works differently
has a folder of its own next to it, and
[compatibility/versions.md](references/latest/compatibility/versions.md) says which to read. Check
`aproxy --version` (and the versions `aproxy status` reports for running instances) before relying
on a detail; compatibility.md explains what to do on a mismatch.
