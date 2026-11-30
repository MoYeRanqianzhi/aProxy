# Installing / Upgrading aProxy — Agent Instructions

You are an AI agent (Claude Code, Codex, or similar) asked to install or
upgrade aProxy on this machine. Follow this guide exactly, in order. The checks
in step 0 and the install scripts in step 1 only create files under
`~/.aproxy/` and touch no running process. Upgrading (step 2) restarts the
user's running aProxy instances, and `aproxy install --force` stops all of
them and cuts every request in flight, possibly your own: read the warnings in
step 2 before you run either.

aProxy is a local API proxy that gives agent workloads infinite retries. After
installation, point your API base URL at it (step 4) — that is the whole point.

Platform support: Windows (x64 / x86 / arm64), Linux (x86_64 / aarch64, glibc
and musl) and macOS (Apple Silicon / Intel) are fully supported, including the
watchdog, `aproxy install` and instance management. The whole test suite runs on
Apple Silicon macOS for every commit; the Intel macOS build is cross-compiled and
has not been run on an Intel Mac.

## 0. Check current state first

```sh
aproxy --version 2>/dev/null || echo "not installed"
```

- **Command not found** and `~/.aproxy/bin/` does not exist → fresh install, go
  to step 1.
- **A version prints** → aProxy is installed; go to step 2 (upgrade) only if
  the user asked for an upgrade, otherwise skip to step 4. From 0.2.0 on the
  first line reads `aproxy v<version> (<variant>; <target>)`, where the variant
  is `desktop` or `headless`; 0.1.x prints `aproxy <version>` and cannot be
  upgraded in place (step 2).

## 1. Fresh install — bootstrap script (preferred)

One command per platform. The script downloads the binary and the skill
documentation, verifies SHA256, and places everything under `~/.aproxy/`
(override with the `APROXY_HOME` environment variable). It never overwrites an
existing installation. `APROXY_HOME` follows the same rule as the aproxy binary:
a value of only spaces counts as unset, anything else is used as written and
must be an absolute path. With a relative path the script stops before
installing anything, because each working directory would turn it into a
different directory.

**Which version it installs:** only releases tagged `vX.Y.Z` or
`vX.Y.Z-(alpha|beta|rc).N` are considered (the repository also hosts
`format-v*` releases for `aproxy-format` and a few historical test tags such
as `v0.1.0-alpha.12t3`; those are ignored) and drafts are skipped. By default it installs the newest **stable**
release; if the repository has no stable release at all it falls back to the
highest-versioned pre-release and prints a note. Pass `--pre`
(`-Pre` for PowerShell, or set `APROXY_PRE=1`) to take the highest version,
pre-release or not (by version number, not by creation time). An explicit tag (`sh install.sh v0.2.0-alpha.2`,
`-Version v0.2.0-alpha.2`) overrides all of this.

**0.2.0 is currently available as a pre-release only**, so without `--pre` the
scripts install the stable 0.1.x, which has no desktop window, no variants and
no `install --force`. To install 0.2.0 pass `--pre` (for `irm | iex`, set
`$env:APROXY_PRE = "1"` first) or name the tag, and check `aproxy --version`
afterwards.

**Windows (PowerShell — preferred):**

```powershell
irm https://raw.githubusercontent.com/MoYeRanqianzhi/aProxy/main/scripts/install.ps1 | iex
```

**Windows (cmd fallback):** `install.cmd` is only a thin front-end — it still
downloads through the Windows PowerShell that ships with the system
(`Invoke-WebRequest`), so it does not help when PowerShell is entirely
unavailable. Use it when the `irm | iex` route is blocked or you prefer a batch
file.

```bat
curl -fsSL https://raw.githubusercontent.com/MoYeRanqianzhi/aProxy/main/scripts/install.cmd -o "%TEMP%\aproxy-install.cmd" && "%TEMP%\aproxy-install.cmd"
```

**Linux / macOS / Git Bash on Windows:**

```sh
curl -fsSL https://raw.githubusercontent.com/MoYeRanqianzhi/aProxy/main/scripts/install.sh | sh
# pre-release: curl -fsSL .../install.sh | sh -s -- --pre
```

Notes:

- The script may download through a proxy: set `APROXY_DL_PROXY` (sh and ps1)
  or `-DownloadProxy <URL>` (ps1) if the machine needs one. The default
  `HTTPS_PROXY` environment variable is honored automatically.
- Skip the skill docs with `APROXY_NO_SKILLS=1` (sh and ps1) or `-NoSkills`
  (ps1). Skip only the small pointer skill the script puts in the user's agent
  directories (step 5) with `APROXY_NO_AGENT_SKILLS=1` (sh, ps1 and cmd),
  `--no-agent-skills` (sh) or `-NoAgentSkills` (ps1). `irm | iex` cannot pass
  arguments, so for PowerShell set the environment variables instead
  (`$env:APROXY_PRE = "1"; irm ... | iex`).
- Windows PowerShell 5.1 cannot parse `install.ps1` when it is run locally with
  `-File` (the file is UTF-8 without BOM). Use the `irm | iex` line above, or
  `pwsh -File scripts/install.ps1`.
- The sh script needs one of `sha256sum`, `shasum` or `openssl` to verify the
  download; without one it stops before downloading anything.
- Linux: the headless gnu build requires glibc 2.28 or newer (the desktop gnu
  build 2.34, see the next note). If glibc is older or the system is
  musl-based, the script picks the statically linked musl build automatically. Before placing the binary it runs
  `--version` as a self-test, and if the gnu build cannot run on the machine it
  switches to the musl build. Nothing is placed unless the self-test passes.
- Every platform has two builds with the same proxy and commands: `desktop`,
  with the window of `aproxy desktop`, and `headless`, without it (musl comes
  only as headless). Windows and macOS get desktop. On Linux the desktop build
  links GTK and WebKitGTK and cannot even run `--version` without them, so the
  sh script installs headless when the system is musl, glibc is below 2.34, or
  WebKitGTK 4.1 is missing (`libwebkit2gtk-4.1-0` on Debian/Ubuntu), and also
  when the downloaded desktop build fails its self-test; it prints why. To
  choose, pass `--variant desktop|headless` to the sh script (or set
  `APROXY_VARIANT`). Servers want headless. After installing, switch with
  `aproxy install --variant desktop` (or `headless`).
- If the script reports the download directory is not on `PATH`, follow its
  printed instruction (it differs per platform) or invoke the binary by full
  path `~/.aproxy/bin/aproxy`.

Source build instead (only if scripts are blocked): `git clone
https://github.com/MoYeRanqianzhi/aProxy.git && cd aProxy && cargo build
--release --no-default-features` — the headless binary lands in
`target/release/`. The desktop build (`cargo build --release` without the flag)
needs the front end built first with Node.js, and on Linux the WebKitGTK 4.1
development package (README, source build).

## 2. Upgrade

**Preferred: the built-in updater** — `aproxy install` replaces the binary and
rolling-restarts every running instance automatically:

```sh
aproxy install          # latest version in your channel; `aproxy upgrade` is an alias
aproxy install --pre    # let pre-releases (alpha/beta/rc) compete as well
```

**Update channel:** `latest` picks the highest version *inside a channel* (by
version number, not creation time). If the installed version is a stable release
only stable releases are considered, so you are never carried onto a pre-release;
if it is a pre-release (e.g. an alpha) the default is already the pre-release
channel; `--pre` selects the pre-release channel explicitly. Only `vX.Y.Z` and
`vX.Y.Z-(alpha|beta|rc).N` releases count (`format-v*` and historical test tags
do not). If the channel has nothing newer you get "already up to date" or "no
version available" and nothing changes — it never switches channels on its own.
A specific version (`aproxy install 0.2.0`) ignores the channel; a target below
the current version is refused unless `--allow-downgrade` is given, and nothing
below 0.2.0 is installed at all.

**Rollback:** if an instance cannot start under the new version during the
rolling restart, `install` brings it back with the old binary and the original
arguments, stops the rollout (other instances are left untouched) and exits
non-zero. Read `~/.aproxy/logs/startup.log`, fix the cause and run `aproxy
install` again; `~/.aproxy/install/state.json` (phase `failed`, `last_error`)
keeps the details.

**From 0.1.x to 0.2.0:** not possible with `install`. 0.1.x and 0.2.0 cannot
control each other's instances, so a 0.1.x `aproxy install` stops before
changing anything, with an error containing `--version 输出无版本号`. Stop the
instances with 0.1.x and reinstall, following "Moving from 0.1.x to 0.2.0" in
the aproxy-cli skill's [0.1.x-to-0.2.x/moving.md](https://github.com/MoYeRanqianzhi/aProxy/blob/main/.agents/skills/aproxy-cli/references/0.1.x-to-0.2.x/moving.md#moving-from-01x-to-020).
0.2.0 refuses the 0.1.x settings.json and config keys, so after the reinstall
run `aproxy migrate --dry-run`, show the user the plan, run `aproxy migrate`,
and settle with the user whatever it leaves for review (a 0.1.x transformer, a
global `api_key` without `defaults.base_url`): `migrate.md` in the same folder
explains each case.
While 0.2.0 is a pre-release, the reinstall needs `--pre` (step 1), or the
script installs 0.1.x again.

**Force install (0.2.0 and later), when the normal install fails or hangs, or
the installed version is broken:** `aproxy install --force` skips the
hand-over. It stops every aproxy process of this home (instances, watchdog,
installers) through the process ledger, replaces the binary, and runs the new
version's `restore` to bring the instances back from their desired-state
records (the saved launch specs).

- It cuts every request in flight through aproxy at once, including your own
  if your client goes through aproxy. Ask the user first. The command asks too,
  and stops with exit code 10 when stdin is not a terminal and `--yes` is
  missing; add `--yes` only after the user agreed.
- Give the command a timeout of at least 10 minutes, do not pipe it into
  `head` or anything else that stops reading early, and read its exit code
  when it ends. A download and the wait for every instance to come back can
  take minutes; killed halfway, it can leave the instances stopped and not
  brought back, and if your own client goes through aproxy your session drops
  too, before you can tell the user. Behind a pipe the shell reports the exit
  code of the last command, not force install's.
- Target: `aproxy install --force [VERSION|latest]` (online, chosen through the
  release's `aproxy-manifest.json`) or `aproxy install --force --from <file>`.
  Downgrades are allowed; nothing below 0.2.0 is installed. `--variant
  desktop|headless` switches the build. Like a normal install, an online force
  install judges a build only by running the downloaded binary's `--version`:
  without `--variant`, a desktop build that cannot run (on Linux usually for
  lack of WebKitGTK) is replaced by the headless build of the same target, then
  on Linux by the musl one; with `--variant desktop` it exits 10 instead.
  With `--from` it only checks that the file is that build. `--no-skills` and
  `--allow-downgrade` are usage errors with `--force` (exit 2, nothing done).
- A second force install on the same home stops the first one, which then
  exits with 1 (Windows) or 137 (Linux, macOS); only the later one's exit code
  counts.
- If the installed binary does not run at all, download the asset for this
  platform from <https://github.com/MoYeRanqianzhi/aProxy/releases>, verify its
  `.sha256`, and run the download itself:
  `<downloaded binary> install --force --from <downloaded binary> --yes`.
- Exit codes: `0` done. `10` no process was stopped and the binary was not
  replaced; the `[ERROR]` line says why; fix it and rerun. `11` at least one
  process was stopped but the binary was not replaced; fix the reported cause
  and rerun the same command, or run `aproxy restore` to bring the instances
  back on the old binary. `12` the binary was replaced but the listed
  instances did not come back; each line gives the command that starts it,
  and `~/.aproxy/logs/startup.log` says why it failed.
- It only repairs an existing installation: when the home directory does not
  exist (usually a mistyped `APROXY_HOME`) it ends with `10`; install with the
  bootstrap script first.
- It does not update the skill documents; run `aproxy install --skills-only`
  afterwards.
- It stops only processes recorded in the ledger. Processes started by 0.1.x
  (which keeps no ledger) are listed, not stopped; stop them with that 0.1.x
  CLI as in "From 0.1.x to 0.2.0" above.

Never kill aproxy processes by name: the user's own sessions may go through
them.

## 3. Verify

```sh
aproxy --version   # e.g. aproxy v0.2.0-alpha.2 (desktop; x86_64-unknown-linux-gnu)
aproxy status      # lists running instances (empty is fine after install)
```

Check that the version is the one you meant to install: a `0.1.x` here after
you wanted 0.2.0 means the script or the npm tag picked the stable release
(step 1).

## 4. Point agent traffic at aProxy

aProxy transparently forwards everything to the configured upstream. Default
local endpoint: **`http://127.0.0.1:12345`**.

- **A fresh install has no upstream configured**, and starting without a
  `base_url` fails. Configure it first, then start:

  ```sh
  aproxy config set base_url <UPSTREAM_URL>
  aproxy config set api_key <KEY>
  aproxy start
  ```

- Start it: `aproxy start` (background daemon) or `aproxy start --foreground` (debugging).
- **Claude Code** — set both of these (shell environment variables, or the `env`
  field of Claude Code's `~/.claude/settings.json`):

  ```sh
  export ANTHROPIC_BASE_URL=http://127.0.0.1:12345
  export CLAUDE_STREAM_IDLE_TIMEOUT_MS=86400000
  ```

  The second one is **required**. To keep "a stream that breaks midway is still
  retried transparently", aProxy buffers the whole response and replays it only
  once it checks out; while waiting it sends SSE comment heartbeats. Those cover
  Claude Code's first-byte timeout (about 360 s) and byte-level idle timeout
  (300 s) but not its event-level idle timeout (600 s by default; neither
  comments nor `ping` count as events), so without this variable any retry
  period or long generation beyond 10 minutes makes Claude Code disconnect and
  resend. `API_TIMEOUT_MS` does not control this timer. (Measured on Claude Code
  2.1.288; ordinary `"stream": false` requests have no keepalive channel and
  need a large client timeout — `API_TIMEOUT_MS` for Claude Code.)
- **Codex** — add a provider pointing at aProxy to `~/.codex/config.toml` (or
  `$CODEX_HOME/config.toml`) and raise `stream_idle_timeout_ms` (**required**):

  ```toml
  [model_providers.aproxy]
  name = "aproxy"
  base_url = "http://127.0.0.1:12345/v1"
  env_key = "OPENAI_API_KEY"   # any non-empty value works if aProxy sets api_key
  wire_api = "responses"
  stream_idle_timeout_ms = 86400000
  ```

  Then select it with `model_provider = "aproxy"` (and a `model` the upstream
  serves). Merge this into the user's existing config instead of overwriting
  it, and ask before switching their default `model_provider`. Codex's
  `stream_idle_timeout_ms` defaults to 300 s and is measured between SSE events,
  which the heartbeats do not reset: without it any wait beyond 5 minutes makes
  Codex disconnect and reconnect, and the turn fails after 5 attempts.
  (Measured on codex-cli 0.160.0.)
- **Other clients** — see the README section "Using with agent clients". In
  short: Qwen Code needs `QWEN_STREAM_IDLE_TIMEOUT_MS=0` and
  `QWEN_STREAM_MAX_LIFETIME_MS=0`; dsh through its `llm-pi-ai` adapter needs
  `streamIdleTimeoutMs` on that provider; Gemini CLI works with
  `GOOGLE_GEMINI_BASE_URL` + `GEMINI_API_KEY` but is limited by its hard-coded
  300 s response-header timeout; pi, OpenCode, Aider, Cline, Roo Code and Kimi
  CLI work with their defaults.
- Configure your API base URL to the local endpoint; keep the request path
  unchanged (e.g. `https://api.anthropic.com/v1/messages` becomes
  `http://127.0.0.1:12345/v1/messages`).
- The upstream address is set in `~/.aproxy/config.toml` (`base_url = ...`);
  edit it, then apply with `aproxy restart` (or `aproxy config set base_url
  <URL>` before starting). `restart` checks the new configuration before
  stopping the running instance, so a typo leaves the old instance running.
- By default the proxy rejects requests that carry an `Origin` header (browser
  and Electron/WebView-style clients send one) with a local 403, and only
  accepts `localhost` / `127.0.0.1` / `[::1]` as Host. CLI agents such as Claude
  Code are unaffected. For a client that does send `Origin`, add it to
  `allowed_origins` in `config.toml` (see the README, "Inbound origin checks").
- Keep the proxy on `127.0.0.1`. Do not set `listen_addr` to `0.0.0.0` or a LAN
  address: the proxy has no authentication of its own and injects your upstream
  key into every request (see SECURITY.md).

## 5. Skill documentation

The installer puts the full skills under `~/.aproxy/skills/` (`<home>/skills/`
when `APROXY_HOME` is set), at the same version as the binary: `aproxy-cli`
(commands, configuration, behavior, troubleshooting, moving from 0.1.x),
`aproxy-format` (format programs), the `aproxy-audit-*` skills (judging whether a
format program, theme or extension is safe) and `aproxy-contribute-security`.
Read the one the task needs before improvising CLI flags.

From 0.2.0 on it also writes a small pointer skill, `aproxy`, into
`~/.agents/skills/aproxy/` and into Claude Code's skills directory
(`~/.claude/skills/aproxy/`, or under `CLAUDE_CONFIG_DIR` when that is an
absolute path). It only says where the full skills are, so your agent finds
them in later sessions. It replaces only a copy aProxy wrote itself; a skill of
the same name from elsewhere, or a link, is left alone with a warning. The
install output names the files it wrote. Tell the user about them, and how to
turn this off: `--no-agent-skills` on `aproxy install` or `aproxy skill
install`, or `aproxy settings set update.agent_skills false`.

`aproxy skill list` shows where the skills are and their versions;
`aproxy skill show <name> [file]` prints one file when your sandbox cannot read
the home directly.

## 6. Troubleshooting quick table

| Symptom | Action |
|---|---|
| Start fails: port occupied | `netstat -ano \| findstr <port>` (Windows); another program owns it |
| Start fails: permission / reserved range | Hyper-V/WinNAT excluded range — pick another port |
| Start fails: `base_url` is empty | fresh install — run `aproxy config set base_url <URL>` and `aproxy config set api_key <KEY>` first |
| Start fails: other | read `~/.aproxy/logs/startup.log` |
| Client gets a local 403 mentioning `allowed_origins` / `allowed_hosts` | the inbound origin check rejected it (never forwarded upstream): add the Origin / host name from the message to `config.toml`, then `aproxy restart <port>` |
| `install.ps1` fails to parse under Windows PowerShell 5.1 | run it via `irm ... \| iex` or `pwsh -File`, not `powershell -File` |
| Install script: no SHA256 tool | install `sha256sum`, `shasum` or `openssl`, then rerun |
| Linux binary will not start (glibc errors, or `error while loading shared libraries: libwebkit2gtk-4.1.so.0`) | rerun the install script (it falls back to the musl or headless build), or download the `aproxy-headless-<arch>-unknown-linux-musl` asset; a desktop build needs glibc 2.34 and WebKitGTK 2.40 |
| Claude Code gives up / resends after about 10 minutes of waiting | `CLAUDE_STREAM_IDLE_TIMEOUT_MS` is not set: Claude Code's event-level idle timeout (600 s) is not reset by aProxy's comment heartbeats. Set it to `86400000` (step 4) |
| Non-streaming (`"stream": false`) requests time out during long retries | they have no keepalive channel (nothing to inject heartbeats into): raise the client's own timeout |
| `aproxy install` stopped with an instance rolled back | the new version failed to start for that instance; read `startup.log`, fix, rerun `aproxy install` |
| `aproxy install` on 0.1.x fails with `--version 输出无版本号` | 0.1.x cannot install 0.2.0 or later; nothing was changed. Reinstall as described in "From 0.1.x to 0.2.0" (step 2) |
| `aproxy install` keeps failing or hangs, or `aproxy` itself no longer runs | after the user agrees to cut in-flight requests: `aproxy install --force` (step 2, "Force install"); with a broken binary, run a downloaded release binary as `<it> install --force --from <it> --yes` |
| `npm i -g @meowo/aproxy` installs an old version | pre-releases are published under the `next` tag: use `@meowo/aproxy@next` |
| Everything else | `aproxy status`, then `aproxy logs <port>` — log files are randomly named per start; never guess them by port |

The full reference lives in the skill docs (step 5) or
[docs/](https://github.com/MoYeRanqianzhi/aProxy/tree/main/docs).
