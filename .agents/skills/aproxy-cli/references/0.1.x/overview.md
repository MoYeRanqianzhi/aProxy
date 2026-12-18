# aProxy 0.1.x

Read this folder instead of `../latest/` when the aProxy you operate is a 0.1.x release:
`aproxy --version` prints `aproxy 0.1.0` (0.1.x has no `v` before the number and nothing after
it), or `aproxy status` lists instances as `v0.1.0`. 0.1.0, released on 2026-10-04, is the only
0.1.x release. `../latest/` describes 0.2.x, whose command line, files and control protocol are
different: a 0.2 command run against a 0.1.0 installation fails or, worse, does something else.

To move an installation from 0.1.x to 0.2.x, read [../0.1.x-to-0.2.x/moving.md](../0.1.x-to-0.2.x/moving.md)
first: it cannot be done in place, and 0.1.0's own `aproxy install` refuses it.

aProxy 0.1.0 installed its own skill documents, in Chinese, under `<home>/skills/`. They describe
the same version, but a few statements in them turned out to be wrong when the 0.1.0 source was
checked later (where a relative `--log-file` resolves, when the watchdog respawns a crashed
instance, how `status` treats a hung instance, among others). Where they disagree, trust this
folder.

## How 0.1.x works

aProxy is a local HTTP proxy. A client points its API base URL at `http://127.0.0.1:<port>`;
aProxy forwards the path, query and headers unchanged to the upstream `base_url`. When a request
fails (network error, any 4xx or 5xx, or a 200 whose JSON body carries an error), aProxy retries it
with no attempt limit, backing off exponentially up to `max_retry_backoff_secs`. Meanwhile it keeps
the client's connection alive with SSE comment heartbeats, buffers the successful response, and
replays it byte for byte. The client sees a slow request, not a failure.

Two settings change that:

- `forward_only = true` gives up retries and buffering for true streaming.
- A request matching `bounded_retry_paths` passes its real failure through after 3 attempts.
  This is the fix when Claude Code on an unofficial API hangs on `/compact`: the upstream does not
  implement `count_tokens`, so the 404 would otherwise be retried forever.

The control commands (`status`, `stop`, `logs`) talk to each instance over a named pipe, never over
the proxy port.

Inbound requests are checked before anything else. A request with an `Origin` header (browsers,
Electron apps) is refused locally with 403 unless the origin is listed in `allowed_origins`. On a
loopback listen address the `Host` header is checked too, against DNS rebinding. CLI clients such as
Claude Code send no `Origin` and are not affected.

Two kinds of file, which are easy to confuse:

| File | What it is | How to change it |
|---|---|---|
| `config.toml` (default `<home>/config.toml`) | One instance's configuration. Several can exist side by side, one per instance. | By hand, or with `aproxy config --…` setters |
| `settings.json` (`<home>/settings.json`) | The one internal state file: aliases, the default config, global defaults, watchdog and install settings | Through `aproxy alias …` and `aproxy config --set-default/--clear-default`; edit the numeric fields by hand only when needed |

`<home>` is `~/.aproxy`, or the directory in `APROXY_HOME` when that is set.

Where a value comes from, highest first:

1. The start options `--baseurl`, `--listen`, `--proxy`, `--api-key`, `--log-file`, for that run
   only. They are never written to a file.
2. The value set in that instance's config.toml.
3. The global default in settings.json. Only seven keys have this layer: `max_body_mb`,
   `disk_cache`, `forward_only`, `bounded_retry_paths`, `allowed_hosts`, `allowed_origins`,
   `keepalive_trigger`.
4. The built-in default.

A target given to `start`, `stop`, `restart` or `logs` is resolved in this order:

1. an alias;
2. the reserved word `default`, meaning settings.json's `default_config` (the typo `defult` is
   accepted too);
3. a config file path.

A target made only of digits is always a port. An alias cannot be all digits, nor `all`, `idle`,
`default` or `defult`.

0.1.0 prints its messages in Chinese, whatever the system language. These documents quote them in
Chinese, as the program prints them, with an English gloss, so you can match what you see.

## The rules that matter most

- **`aproxy` with no subcommand starts an instance in the background.** It is a detached process
  that survives closing the terminal. `aproxy --foreground` runs in the terminal instead, for
  debugging. (In 0.2 a bare `aproxy` only prints the help.)
- **Run `aproxy status` before `stop`, `restart` or `logs`.** With more than one instance running,
  these commands refuse to guess and need a port or an alias. `stop all` stops every instance;
  `stop idle [secs]` stops only idle ones.
- **After changing a config, run `aproxy restart <port or alias>`.** It stops the instance,
  starts it again with its original start options and waits until it is ready, even when the port
  changed. It only restarts: a target that is not running is an error (exit 1), so use
  `aproxy start` the first time.
- **Pass absolute paths to `--config` and `--log-file`.** 0.1.0 does not expand `~` in `--config`
  and records a relative path as given. `restart` or `restore` run from another directory then
  cannot find the file, and `restore` deletes the instance's record. A relative `--log-file` or
  `log_file` resolves against the working directory of the process that started the instance.
- **Do not trust a failed bind to mean "port in use".** 0.1.0 tells two cases apart: in use by
  another program, or refused (no permission, or a port Windows reserves for Hyper-V/WinNAT). See
  [troubleshooting.md](troubleshooting.md).
- **Connecting Claude Code needs `CLAUDE_STREAM_IDLE_TIMEOUT_MS=86400000`** as well as
  `ANTHROPIC_BASE_URL=http://127.0.0.1:<port>`. Without it, Claude Code drops and resends any
  request that waits more than 10 minutes. See [behaviors.md, "Connecting Claude Code"](behaviors.md#connecting-claude-code).
- **A local 403 that names `allowed_origins` or `allowed_hosts` is not an upstream error.** It
  is the inbound check refusing the request. Add the origin or host the message names to the
  config and restart; see [config-toml.md](config-toml.md#allowed_hosts-and-allowed_origins).
- **Never guess a log file's name.** Each start writes a new, randomly named file that does not
  contain the port. Ask the instance with `aproxy status` or `aproxy logs`.
- **Garbled Chinese in a Windows console is a code page problem, not a log problem.** Logs are
  UTF-8 without BOM, and the process switches the console to code page 65001 itself.
- **Before `alias add` or `config --set-default/--clear-default`, make sure settings.json
  parses.** With a corrupt settings.json, these commands save the empty defaults over it and every
  alias is lost. Other commands only warn and run on the built-in defaults.

## Where to look

| You need | Read |
|---|---|
| Every command and option: start, status, stop, restart, logs, restore, alias, doctor, find, config, install | [commands.md](commands.md) |
| Writing or changing config.toml: every key, its type, default and what 0 means | [config-toml.md](config-toml.md) |
| settings.json: aliases, default config, global defaults, watchdog, install settings | [settings-json.md](settings-json.md) |
| Connecting Claude Code; what retries, heartbeats, spooling, forward-only mode, transformers, logs, the watchdog and install do at run time | [behaviors.md](behaviors.md) |
| A symptom and what to do about it | [troubleshooting.md](troubleshooting.md) |
| Writing or configuring a 0.1.x transformer program (`request_transform` / `response_transform`) | the aproxy-format skill, `references/0.1.x/` |
| Moving to 0.2.x, or back | [../0.1.x-to-0.2.x/moving.md](../0.1.x-to-0.2.x/moving.md) |

## Which version is running

| Command | Reports |
|---|---|
| `aproxy --version` | the binary `aproxy` resolves to, as `aproxy 0.1.0` |
| `aproxy status` | `v<version>` per running instance: the binary that instance was started from |

They can differ: an instance keeps running the binary it started from until it restarts. Judge
runtime behavior by the instance's version and command syntax by the CLI's. More than one copy may
be installed (the install script or `aproxy install` in `<home>/bin/`, npm, cargo);
`where aproxy` (Windows) or `command -v aproxy` shows which one runs.

0.1.0 runs fully on Windows and on Linux (x86_64 and aarch64, glibc and musl builds). macOS gets
prebuilt binaries but was never tested on a real machine. On macOS the watchdog, `aproxy install`
and instance management are missing or degraded, because they rely on Linux-only interfaces
(`/dev/shm`, `/proc`).

### Instances from 0.1.0 alpha builds

A machine may still run an instance from a 0.1.0 alpha (`v0.1.0-alpha.N` in `status`). 0.1.0's
`status`, `stop`, `logs` and `restore` work on such instances. They behave like 0.1.0 except for
what each alpha lacked; the differences you are most likely to notice:

| Before | Alpha builds | 0.1.0 |
|---|---|---|
| alpha.17 and earlier | No inbound check: requests with an `Origin` are forwarded | Refused with 403 unless listed in `allowed_origins` |
| alpha.17 and earlier | Heartbeats only when `Accept` contains `text/event-stream`, so Claude Code's streaming requests get none | `keepalive_trigger`, default `"any"`, also counts a body with `"stream": true` |
| alpha.17 and earlier | `restart` stops first and then validates, so a typo in the config takes the service down | Validates first and leaves the old instance running when that fails |
| alpha.17 and earlier | After `stop --force`, the watchdog or `restore` brings the instance back | `stop --force` removes the records |
| alpha.14 and earlier | Logs named after the port. A newer CLI's clean-up removes them as orphans | Random names, asked from the instance |
| alpha.16 and earlier | No `request_transform` / `response_transform` | Transformers |
| alpha.13 and earlier | No `bounded_retry_paths` | Bounded retry paths |
| alpha.10 and earlier | No `forward_only`; error checks on compressed responses silently fail | Both fixed |
| alpha.9 and earlier | No `aproxy install`, no `APROXY_HOME` | Both present |
| alpha.5 and earlier | No `restart`, no `--force`, no watchdog | All present |

An old binary ignores config keys it does not know, and a newer one reads an old file with
defaults for the missing keys. Upgrading therefore never fails on the config itself, but the new
behavior applies only after the instance restarts on the new binary.
