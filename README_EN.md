<div align="center">

# aProxy

English · [简体中文](README.md)

**A local API proxy that makes sure no agent request ever fails.**

Pure · Fast · Retries without limit

[![CI](https://img.shields.io/github/actions/workflow/status/MoYeRanqianzhi/aProxy/ci.yml?branch=main&label=CI&logo=github)](https://github.com/MoYeRanqianzhi/aProxy/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/MoYeRanqianzhi/aProxy?label=release&color=2ea44f)](https://github.com/MoYeRanqianzhi/aProxy/releases/latest)
[![crates.io](https://img.shields.io/crates/v/aproxy?logo=rust&color=e57324)](https://crates.io/crates/aproxy)
[![npm](https://img.shields.io/npm/v/@meowo/aproxy?logo=npm&color=cb3837)](https://www.npmjs.com/package/@meowo/aproxy)
[![Platform](https://img.shields.io/badge/platform-Windows%20%7C%20macOS%20%7C%20Linux-informational)](#platform-support)
[![Rust](https://img.shields.io/badge/Rust-1.90%2B-b7410e?logo=rust)](https://www.rust-lang.org)
[![License](https://img.shields.io/github/license/MoYeRanqianzhi/aProxy?color=blue)](LICENSE)

</div>

> "The impediment to action advances action. What stands in the way becomes the way."
> — Marcus Aurelius, *Meditations*

- **Pure** — The core does one thing: forward the request upstream as it is,
  and retry on failure until it succeeds. Paths, queries, headers and response
  bytes pass through untouched; pointing a client at it means changing one
  base URL. Protocol conversion, multiple keys and routing are not in the
  core: they come from pluggable format programs, and what you don't
  configure is never loaded and costs nothing.
- **Fast** — Written in Rust, one executable, no runtime dependencies. An
  idle instance takes about 8 MiB and is serving 24 ms after launch; each
  request costs about 150 µs of CPU, one core completes over 6,000 requests
  per second at a p99 of 1.6 ms, and on conversational requests the overhead
  disappears inside the upstream's generation time. ([Measurements](docs/benchmark.md))
- **Never fails** — Rate limits, 5xx, broken streams and timeouts are all
  caught locally: unlimited retries with exponential backoff; streaming
  requests are kept alive with heartbeats while they wait, and the successful
  response is replayed byte for byte. With the upstream failing for 120
  seconds straight, all 800 waiting clients got complete, correct responses.
  To the client, the request just took a little longer.

<img src="https://raw.githubusercontent.com/MoYeRanqianzhi/aProxy/screenshots/macos/overview-en-light.png" alt="Overview: four instances, one of them retrying against a shaky upstream" width="100%">

More screenshots: click a platform to expand it, click a picture for full size.

<details>
<summary><b>Windows 11</b></summary>

**Light**

<img src="https://raw.githubusercontent.com/MoYeRanqianzhi/aProxy/screenshots/windows/overview-en-light.png" alt="Windows 11 · Light · Overview" width="32%"> <img src="https://raw.githubusercontent.com/MoYeRanqianzhi/aProxy/screenshots/windows/log-detail-en-light.png" alt="Windows 11 · Light · Request details: a 529 on the first attempt, success on the second" width="32%"> <img src="https://raw.githubusercontent.com/MoYeRanqianzhi/aProxy/screenshots/windows/instance-en-light.png" alt="Windows 11 · Light · Instance page: requests in flight being retried" width="32%">

**Dark**

<img src="https://raw.githubusercontent.com/MoYeRanqianzhi/aProxy/screenshots/windows/overview-en-dark.png" alt="Windows 11 · Dark · Overview" width="32%"> <img src="https://raw.githubusercontent.com/MoYeRanqianzhi/aProxy/screenshots/windows/log-detail-en-dark.png" alt="Windows 11 · Dark · Request details: a 529 on the first attempt, success on the second" width="32%"> <img src="https://raw.githubusercontent.com/MoYeRanqianzhi/aProxy/screenshots/windows/instance-en-dark.png" alt="Windows 11 · Dark · Instance page: requests in flight being retried" width="32%">

</details>

<details>
<summary><b>macOS</b></summary>

**Light**

<img src="https://raw.githubusercontent.com/MoYeRanqianzhi/aProxy/screenshots/macos/overview-en-light.png" alt="macOS · Light · Overview" width="32%"> <img src="https://raw.githubusercontent.com/MoYeRanqianzhi/aProxy/screenshots/macos/log-detail-en-light.png" alt="macOS · Light · Request details: a 529 on the first attempt, success on the second" width="32%"> <img src="https://raw.githubusercontent.com/MoYeRanqianzhi/aProxy/screenshots/macos/instance-en-light.png" alt="macOS · Light · Instance page: requests in flight being retried" width="32%">

**Dark**

<img src="https://raw.githubusercontent.com/MoYeRanqianzhi/aProxy/screenshots/macos/overview-en-dark.png" alt="macOS · Dark · Overview" width="32%"> <img src="https://raw.githubusercontent.com/MoYeRanqianzhi/aProxy/screenshots/macos/log-detail-en-dark.png" alt="macOS · Dark · Request details: a 529 on the first attempt, success on the second" width="32%"> <img src="https://raw.githubusercontent.com/MoYeRanqianzhi/aProxy/screenshots/macos/instance-en-dark.png" alt="macOS · Dark · Instance page: requests in flight being retried" width="32%">

</details>

<details>
<summary><b>Linux</b></summary>

**Light**

<img src="https://raw.githubusercontent.com/MoYeRanqianzhi/aProxy/screenshots/linux/overview-en-light.png" alt="Linux · Light · Overview" width="32%"> <img src="https://raw.githubusercontent.com/MoYeRanqianzhi/aProxy/screenshots/linux/log-detail-en-light.png" alt="Linux · Light · Request details: a 529 on the first attempt, success on the second" width="32%"> <img src="https://raw.githubusercontent.com/MoYeRanqianzhi/aProxy/screenshots/linux/instance-en-light.png" alt="Linux · Light · Instance page: requests in flight being retried" width="32%">

**Dark**

<img src="https://raw.githubusercontent.com/MoYeRanqianzhi/aProxy/screenshots/linux/overview-en-dark.png" alt="Linux · Dark · Overview" width="32%"> <img src="https://raw.githubusercontent.com/MoYeRanqianzhi/aProxy/screenshots/linux/log-detail-en-dark.png" alt="Linux · Dark · Request details: a 529 on the first attempt, success on the second" width="32%"> <img src="https://raw.githubusercontent.com/MoYeRanqianzhi/aProxy/screenshots/linux/instance-en-dark.png" alt="Linux · Dark · Instance page: requests in flight being retried" width="32%">

</details>

Every page, in full: see the [screenshot gallery](https://github.com/MoYeRanqianzhi/aProxy/tree/screenshots). The screenshots use the built-in demo data.

## Features

### Pure: the core only forwards and retries

> "Look to the plain, hold to the simple." — *Tao Te Ching*

- **The proxy port only passes traffic through** — Transparency as a principle. Paths, queries and headers
  are forwarded as they are, and the client gets the upstream's own response
  bytes. Control commands such as `status` and `stop` use a separate channel
  (a named pipe on Windows, a Unix socket on Linux and macOS) that takes no
  port and speaks no HTTP.
- **No conversion logic in the core** — Protocol conversion, key rotation,
  routing by model and retry policy all come from external format programs
  (next section). A capability you don't configure is not loaded and uses no
  resources.
- **Less is more** — One executable, about 7.7 MB for the headless build; an
  instance is one `config.toml`, and the whole home keeps its program state in
  a single `settings.json`.

### Programmable: format programs, startup plugins and desktop extensions

> "The Way gives birth to one, one to two, two to three, and three to the ten thousand things." — *Tao Te Ching*

- **Seven programmable moments** — Let change come, and meet it with plainness. Before a request goes upstream, before a
  retry, after a failed attempt, before the response is delivered, as a
  streamed response passes through, on every heartbeat, and after the request
  ends, aProxy can hand the decision to an external format program. It can be
  any executable in any language, speaking one JSON line in and one out.
  Rewriting the request, switching keys or channels, deciding whether to
  retry or stop and how long to wait: your program decides. Any forwarding or
  retry policy you can write as code can be plugged in; in that sense,
  aProxy's behaviour is Turing-complete.
- **Chained, with circuit breakers** — Programs run as a chain in configuration
  order, official and your own mixed freely. A program that keeps failing
  trips its breaker: a judging program is skipped and requests fall back to
  unlimited retries.
- **The official `aproxy-format` works out of the box** — Protocol conversion
  between OpenAI Chat, OpenAI Responses and Anthropic Messages (**streaming
  and non-streaming**), key rotation with cooldown, multi-channel routing and
  failover by model, retry policy by status code and response body, and an
  automatic per-request choice between true streaming and unlimited retries.
- **Startup plugins** — Supply configuration, a preset chain of format programs, or a different
  interface over local IPC. The [aproxy-tui example](docs/plugins.md) shows only enrolled runs.
- **Desktop extensions and themes** — An extension is JavaScript running in the
  window that can add pages and panels and read and write instances and
  configuration; a theme changes colours, style sheets, images and fonts. See
  [docs/extensions.md](docs/extensions.md) to write one.

### Fast

> "The blade has no thickness and the joints have space; it moves through them with room to spare." — *Zhuangzi*

Written in Rust, with no garbage collector and no runtime dependencies.
Measured on a Linux VM with 2 vCPUs and 1.7 GiB of memory (medians;
[full report](docs/benchmark.md), in Chinese):

| Metric | Measured |
|---|---:|
| Idle instance memory (PSS) | 8.2 MiB |
| `aproxy --version`, cold | 14.7 ms |
| Foreground launch to serving | 24.3 ms |
| Background launch (watchdog on) | 110 ms |
| 1 KiB requests completed per second, one core | 6,119 |
| 1 KiB requests, p99 | 1.64 ms |
| CPU per small request | about 150 µs |
| Forward-only throughput, 32 concurrent | same as direct to upstream (21.2 vs 21.5 per second) |

- Conversational requests are paced by the upstream's generation; aProxy's
  overhead hides inside it, and throughput and latency match going without it.
- Large request and response bodies can spill to disk (`disk_cache`) instead
  of sitting in memory.
- The watchdog costs +2.4% binary size and +2.9 MB resident, with zero
  overhead on the forwarding hot path.
- A known limit: buffers of requests in flight have no total cap yet, so on a
  small machine under extreme concurrency memory runs out before throughput
  does; see "高负载" (high load) in the report.

### Secure

> "Deal with a thing before it exists; set it in order before disorder begins." — *Tao Te Ching*

- **Serves only this machine by default** — Listens on loopback only; inbound
  Host checks stop DNS rebinding, and Origin checks stop web pages from using
  the proxy to call the upstream. A refused request gets a local 403: it is
  not forwarded, gets no key injected and is never retried.
- **Keys don't leak** — Upstream requests do not follow redirects, so a key is
  never carried to a host a 3xx points at; keys never appear on the instance's
  or watchdog's command line; logs, `status` and the desktop window mask
  credentials, so they are safe to paste and share.
- **The control channel admits only you** — Only the user who started the
  instance (plus SYSTEM or root); on Unix the socket is 0600 and every
  connection's uid is checked. The home directory is accessible to its owner
  only, is tightened when its permissions are too wide, and `aproxy doctor`
  reports problems.
- **Billing protection** — When the client disconnects, the upstream request is
  aborted at once, so you don't pay for a result nobody will read.
- **Know what you install** — Install scripts verify SHA256; before a
  third-party extension is installed, each applicable risk is listed (closed
  source, digest mismatch, very few stars, cannot be verified) and must be
  confirmed, and bundled audit skills let your agent review it first.

See [SECURITY.md](SECURITY.md) for the threat model and how to report a
vulnerability, and "Security notes" below for safe use.

### Never fails: retries, watchdog and self-healing

> "Carve and never stop, and even metal and stone will yield." — *Xunzi*

- **Infinite retries** — What stands in the way becomes the way. Network errors, 4xx/5xx and error JSON (a 200 carrying
  an error) all trigger retries, with exponential backoff and a configurable
  cap. Two exits you opt into explicitly: `delivery = "forward"` drops retries
  in exchange for streamed request and response passthrough, and
  `[[retry.rules]]` lets an endpoint that fails deterministically pass its
  real response through once `max_attempts` is reached instead of waiting
  forever (a streaming request whose headers a heartbeat already committed is
  told through a terminal SSE error event instead).
- **Background daemon** — `aproxy start` runs in the background and survives
  closing the terminal; `status`, `stop`, `logs` and `restore` manage every
  instance.
- **Watchdog** — Nothing slips through. A global supervisor revives crashed or hung instances, on by
  default. Process identity is checked by PID plus creation time,
  independent of the executable's file name. After `watchdog.max_restarts`
  failed respawns it does not give up: it retries every 300 s until the
  instance starts or `aproxy stop` deletes its record, and a respawned
  instance must stay up 60 s before earlier failures are forgotten. It
  re-reads settings every scan, so turning off `watchdog.enabled` stops it.
- **Self-healing** — To return is to endure; to know enduring is to see clearly. After a crash, power loss or reboot, `aproxy restore`
  brings every instance back in one command, and succeeds quietly when there
  is nothing to restore, which makes it safe for login autostart. An
  instance's desired-state record (config file, override flags, pinned port,
  launch-time proxy environment and PATH, log path) is deleted only by
  `stop`; a failed `restart` or a temporarily missing config file leaves it in
  place, so the instance can be brought back once the cause is fixed.
- **Multi-instance** — All things grow side by side and do not harm one another. Every `config.toml` is its own instance on its own port,
  with no interference.
- **Upgrades that can't strand you** — `aproxy install` restarts instances one
  by one, and if one fails to start it is brought back on the old binary and
  the rollout stops; if an install is broken beyond running, a forced install
  is the fallback, and from 0.2.0 on any two releases can force-install each
  other.

### And also

- **Desktop window** — An overview of every instance, why each attempt of each
  request failed, configuration editing and updates. A headless build without
  the window is there for servers.
- **Built for agents** — One sentence gets an agent to install and configure
  it; every release ships skills an agent reads to operate and troubleshoot
  aProxy for you.
- **Cross-platform** — Windows, Linux (glibc and musl) and macOS, on x86 and
  ARM; install with a script, npm or cargo.

## Getting started

**Hand it to your agent** — send this line to your agent (Claude Code etc.)
and it will read the instructions and take care of installation:

```text
Read https://raw.githubusercontent.com/MoYeRanqianzhi/aProxy/main/docs/INSTALL_AGENT.md and install (or upgrade) aProxy on this machine exactly as it says.
```

**Manual install** (first install pulls the binary + skill docs, verifies
SHA256, places everything under `~/.aproxy/`). By default it installs the
latest **stable** release; if the repository has no stable release at all it
falls back to the highest-versioned pre-release and says so.
Add `--pre` to let pre-releases compete too and take the highest version
(`-Pre` for PowerShell, or set `APROXY_PRE=1`). Only tags in the form `vX.Y.Z`
or `vX.Y.Z-(alpha|beta|rc).N` are considered.

> If 0.1.x is already installed, it cannot be upgraded to 0.2.0 in place; see
> "Upgrading from 0.1.x" below.

```powershell
# Windows (PowerShell)
irm https://raw.githubusercontent.com/MoYeRanqianzhi/aProxy/main/scripts/install.ps1 | iex
```

```sh
# Linux / macOS / Git Bash (pre-release: curl ... | sh -s -- --pre)
curl -fsSL https://raw.githubusercontent.com/MoYeRanqianzhi/aProxy/main/scripts/install.sh | sh
```

```bat
rem Windows (cmd fallback; downloads are delegated to the built-in Windows PowerShell, which must be available)
curl -fsSL https://raw.githubusercontent.com/MoYeRanqianzhi/aProxy/main/scripts/install.cmd -o install.cmd && install.cmd
```

About the scripts:
- They never overwrite an existing install; upgrades go through `aproxy
  install`. The sh script needs one of `sha256sum`, `shasum` or `openssl` for
  the SHA256 check.
- Linux: systems with an old glibc, or musl systems, automatically get the
  statically linked musl build; the binary is self-tested with `--version`
  before being placed, and if the gnu build cannot run on the machine the
  script switches to musl.
- **Two variants**: every platform has a `desktop` build (with the window of
  `aproxy desktop`) and a `headless` build without it; the proxy and the
  commands are the same. musl comes only as headless. Windows and macOS get
  desktop. On Linux the desktop build links GTK and WebKitGTK and cannot even
  run `--version` without them, so the sh script checks the machine first:
  musl, glibc below 2.34, or no WebKitGTK 4.1 (`libwebkit2gtk-4.1-0` on
  Debian/Ubuntu) gets headless with the reason printed, and so does a desktop
  build that fails its self-test after the download (WebKitGTK older than
  2.40, for example). To choose, pass `--variant desktop|headless` to the sh
  script (or set `APROXY_VARIANT`); once installed, switch with
  `aproxy install --variant desktop` (or `headless`).
- `irm | iex` cannot pass arguments, so the PowerShell script reads
  environment variables instead: `APROXY_PRE`, `APROXY_NO_SKILLS`,
  `APROXY_DL_PROXY` (download proxy; unrelated to the upstream request proxy).
- Windows PowerShell 5.1 fails to parse `install.ps1` when it is run locally
  with `-File` (the file is UTF-8 without BOM); use the `irm | iex` line
  above, or `pwsh -File`.

Other channels (afterwards `aproxy install --adopt` moves the install to the
standard location):

```sh
npm install -g @meowo/aproxy                 # with the desktop interface; picks the right binary
npm install -g @meowo/aproxy-headless        # without it (servers, Linux without WebKitGTK); both provide the aproxy command, install one
cargo install aproxy --locked                # builds from source; needs rustc 1.90+
```

Stable releases go to npm's `latest` tag and pre-releases to `next` (add `@next` to try a
pre-release); cargo without a version takes only stable releases.

`cargo install` builds the version with the desktop interface by default; on Linux, install the
WebKitGTK 4.1 development package first (Debian/Ubuntu: `libwebkit2gtk-4.1-dev`). On Linux
servers use `cargo install aproxy --locked --no-default-features` for the headless build.
`--locked` builds with the dependency versions in the package's Cargo.lock, the ones tested
before the release; without it cargo picks the newest compatible version of each dependency.
`cargo binstall aproxy` fetches the prebuilt desktop build (headless on musl systems); for the
headless build, give the asset address:

```sh
cargo binstall aproxy --pkg-url '{ repo }/releases/download/v{ version }/{ name }-headless-{ target }{ binary-ext }' --pkg-fmt bin
```

Manual downloads: `aproxy-<target>[-v3]` is the desktop build, `aproxy-headless-<target>[-v3]`
the headless one; check them against their `.sha256` or the release manifest
`aproxy-manifest.json`. When the npm desktop build cannot start on Linux for missing libraries,
its launcher suggests `@meowo/aproxy-headless` instead.

Upgrades: `aproxy install` replaces the binary and restarts running instances
one at a time (`--from <path>` installs
a local binary, `--adopt` takes over a copy installed elsewhere: it moves it into
`<home>/bin`, adds that to your `PATH` and, for the desktop build, adds an app menu
entry that opens the window; `--no-path` and `--no-shortcut` skip those two steps).
Each restart gives requests in progress up to 10 seconds to finish and cuts off
longer ones, such as long streams or requests waiting to retry.
- **Update channel**: the default `latest` picks the highest version inside a
  channel. If the current version is a stable release only stable releases are
  considered (you are never carried onto a pre-release); if it is a
  pre-release (e.g. an alpha) the default is already the pre-release channel;
  `--pre` lets pre-releases compete explicitly. Only `vX.Y.Z` /
  `vX.Y.Z-(alpha|beta|rc).N` are considered, compared by version number rather
  than creation time; `format-v*`, `tui-v*` and historical test tags are ignored. When
  the channel has nothing newer you get "already up to date" or "no version
  available" and nothing changes — it never switches channels silently. An
  explicit version (`aproxy install 0.2.0`) ignores the channel; a target below
  the current version is refused unless `--allow-downgrade` is given, and
  nothing below 0.2.0 is installed at all.
- **Upgrading from 0.1.x**: 0.1.x and 0.2.0 or later cannot control each
  other's instances, so a 0.1.x `aproxy install` cannot install 0.2.0 (it exits
  with `--version 输出无版本号` after the download and changes nothing). Stop the
  instances and reinstall, following
  [Moving from 0.1.x to 0.2.0](.agents/skills/aproxy-cli/references/0.1.x-to-0.2.x/moving.md#moving-from-01x-to-020)
  (the Chinese version is "从 0.1.x 迁移" in the [CHANGELOG](CHANGELOG.md)), then
  convert settings.json and the config files to the 0.2.0 keys with
  `aproxy migrate` (preview with `--dry-run`; each original is kept as
  `<file>.0.1.bak`).
- **Download channels and proxy**: online installs try github → npm →
  cargo-binstall → cargo in that order; `update.download_chain` in settings.json
  reorders them or adds a mirror (URL template). Use `--download-proxy <URL>`
  or `update.download_proxy` in settings.json to download through a proxy; it is
  unrelated to the upstream request proxy. The fields are described in the skill
  document
  [settings-json.md](.agents/skills/aproxy-cli/references/latest/settings-json.md).
  Force install reads no settings.json and uses only the command line's
  `--download-proxy` (the system's proxy environment otherwise).
- **Variants**: upgrades keep the installed variant (the first word in the
  parentheses of `aproxy --version`); `aproxy install --variant desktop|headless`
  switches, reinstalling the current version in the other variant when
  nothing newer is available. The installer does not guess what the machine
  lacks; it trusts only the downloaded binary's `--version` self-test. Without
  `--variant`, a desktop build that cannot run (on Linux usually for lack of
  WebKitGTK) is replaced by the headless build of the same target, with the
  reason printed, and on Linux by the musl build after that; with
  `--variant desktop` the install stops with an error and changes nothing.
  `install --force` behaves the same.
- **Rollback on failure**: if an instance cannot start under the new version
  during the rolling restart, `install` brings it back with the old binary from
  the same launch spec, stops the rollout (the other instances are left
  alone) and exits non-zero; fix the cause and run `aproxy install` again.
- **Force install**: when a normal install fails or hangs, or the installed
  version is too broken to run, use `aproxy install --force [VERSION|latest]`
  (or `--from <downloaded binary>`). It skips the hand-over: it stops every
  aproxy process of this home that belongs to the current user, through the
  process ledger, swaps in the new
  binary, and brings the instances back with the new version's `restore` from
  their desired-state records. That cuts every request in flight through aproxy at
  once, so it asks for confirmation (add `--yes` when not interactive). If the
  installed version does not run at all, download the new version yourself and
  run `<new binary> install --force --from <new binary>`. Exit codes: 0 done;
  10 no process stopped and the binary not replaced; 11 processes stopped but
  the binary not replaced (run it again); 12 binary replaced but some instances
  did not come back (each listed with the command that starts it). It does not
  update the skill documents; run
  `aproxy install --skills-only` afterwards.

From source:

```powershell
git clone https://github.com/MoYeRanqianzhi/aProxy.git
cd aProxy/aproxy-desktop/ui
npm ci
npm run build          # the desktop front end, written to aproxy-desktop/dist; needs Node.js 20.19+ or 22.12+
cd ../..
cargo build --release
```

The desktop front end is compiled into the binary, so the build with the interface needs it built
first; without it, compilation stops with an error that says what to do. Without the interface,
skip the front end and run `cargo build --release --no-default-features` for the headless build,
which needs no Node.js. On Linux the build with the interface also needs the WebKitGTK 4.1
development package (see above).

## Platform support

| Platform | Status |
|---|---|
| Windows (x64 / x86 / arm64) | Full support |
| Linux (x86_64 / aarch64, glibc and musl) | Full support; the headless gnu build requires glibc ≥ 2.28, the desktop gnu build glibc ≥ 2.34 and WebKitGTK ≥ 2.40 (glibc floors asserted at build time in the release pipeline); older glibc and musl systems use the statically linked musl build (headless only) |
| macOS (Apple Silicon / Intel) | Full support; every commit runs the whole test suite on Apple Silicon macOS, where the watchdog, installs and upgrades, and the desktop window have also been tried by hand. The Intel build is cross-compiled and has not been run on an Intel Mac |

[Fixes and performance results in 0.2.1-alpha.1](CHANGELOG.md) · [Known limitations and workarounds in 0.2.x](docs/known-issues.md) (both in Chinese)

## Quick start

A fresh machine has no upstream configured, so running `aproxy start` right away
fails because `base_url` is empty — configure first, then start:

```sh
# 1. Configure the upstream (writes ~/.aproxy/config.toml; one key per command)
aproxy config set base_url https://api.anthropic.com
aproxy config set api_key sk-ant-...
#    keep the key out of the shell history: aproxy config set api_key -

# 2. Start (background daemon)
aproxy start

# 3. Point your agent's API base URL at the local proxy
#    https://api.anthropic.com  →  http://127.0.0.1:12345
```

## Using with agent clients

So that a stream which breaks mid-way can still be retried transparently, aProxy
buffers the whole upstream response, checks it, and only then replays it; while
it waits, the client receives nothing but SSE comment heartbeats. Heartbeats keep
alive any client timeout measured **between bytes**, but not one measured
**between SSE events** (comments and `ping` are not events). If a client has the
latter, you **must** raise it, or any retry period or long generation longer than
it makes the client disconnect and resend.

### Claude Code

```powershell
# PowerShell
$env:ANTHROPIC_BASE_URL = "http://127.0.0.1:12345"
$env:CLAUDE_STREAM_IDLE_TIMEOUT_MS = "86400000"
claude
```

```sh
# sh / bash / zsh
export ANTHROPIC_BASE_URL=http://127.0.0.1:12345
export CLAUDE_STREAM_IDLE_TIMEOUT_MS=86400000
claude
```

Or put them in the `env` field of Claude Code's `~/.claude/settings.json`, which
applies to every session:

```json
{
  "env": {
    "ANTHROPIC_BASE_URL": "http://127.0.0.1:12345",
    "CLAUDE_STREAM_IDLE_TIMEOUT_MS": "86400000"
  }
}
```

Claude Code's event-level idle timeout defaults to 600 s and is controlled by
`CLAUDE_STREAM_IDLE_TIMEOUT_MS`; `86400000` (24 h) is verified to work.
`API_TIMEOUT_MS` does not control this timer. The first-byte (about 360 s) and
byte-level idle (300 s) timeouts are covered by the heartbeats. (Black-box
measurements on Claude Code 2.1.288.)

### Codex

Add a provider pointing at aProxy to `~/.codex/config.toml`, and **raise**
`stream_idle_timeout_ms`:

```toml
model = "gpt-5"                     # use a model name your upstream serves
model_provider = "aproxy"

[model_providers.aproxy]
name = "aproxy"
base_url = "http://127.0.0.1:12345/v1"
env_key = "OPENAI_API_KEY"          # Codex reads the key from this variable; any non-empty value works if aProxy sets api_key
wire_api = "responses"
stream_idle_timeout_ms = 86400000   # 24 h
```

Codex's `stream_idle_timeout_ms` defaults to 300000 (5 min) and is measured
between SSE events, so heartbeats do not reset it; on timeout Codex reconnects,
and the turn fails after 5 attempts by default. Measured: with 60 s it
disconnects exactly 60 s after the headers; with 24 h a wait of over 10 minutes
completes normally. (codex-cli 0.160.0 source and black-box test.)

### Other clients

| Client | What to do with aProxy |
|---|---|
| Qwen Code | Set `QWEN_STREAM_IDLE_TIMEOUT_MS=0` and `QWEN_STREAM_MAX_LIFETIME_MS=0` (event-level idle defaults to 240 s, plus a 15-minute stream lifetime cap; turn off both) |
| dsh (DeepSeek Harness) | Through the `llm-pi-ai` adapter (OpenAI / Anthropic compatible gateways), set `streamIdleTimeoutMs` on that provider (e.g. `172800000`); the `llm-deepseek` adapter works as is |
| Gemini CLI | Connect with `GOOGLE_GEMINI_BASE_URL` and `GEMINI_API_KEY`; it works (measured). But its streaming requests get no keepalive channel, and its response-header timeout is hard-coded at 300 s (shorter in newer versions), so a retry period plus generation longer than that fails, with no setting to change it |
| pi, OpenCode, Aider, Cline, Roo Code, Kimi CLI | Defaults are fine (byte-level timeouts only); with OpenCode 1.18+ do not set `timeout`, which caps the whole request including the wait |

Apart from Claude Code, Codex and Gemini CLI, the table comes from reading
source code and was not tested client by client. Versions, config locations and
evidence are in the skill document
[clients.md](.agents/skills/aproxy-cli/references/latest/clients.md).

Note: plain requests with `"stream": false` in the body have no keepalive
channel (there is no response stream to inject heartbeats into), so the first
byte arrives only after the whole generation; the client must raise its own
timeout (for Claude Code, `API_TIMEOUT_MS`).

## Skills for agents

Every release ships a set of skills for the agents that operate aProxy for you:

- `aproxy-cli`: commands, configuration, connecting clients, troubleshooting, and moving from
  0.1.x to 0.2.x;
- `aproxy-format`: configuring and writing format programs;
- `aproxy-audit-format`, `aproxy-audit-theme`, `aproxy-audit-extension`: judging whether a
  third-party format program, theme or extension is safe;
- `aproxy-contribute-security`: reporting a danger signal the audit skills miss to this project.

**Installed with aProxy.** Installs and upgrades put the full skills in `<home>/skills/`
(`~/.aproxy/skills/` by default), at the same version as the binary.

- `aproxy skill list` lists them with their versions;
- `aproxy skill show <name> [file]` prints one file;
- `aproxy skill install` installs the ones that match the current binary;
- `--no-skills`, or `update.skill_auto_update = false` in settings.json, skips them.

**The pointer skill.** After the full skills, aProxy also writes a very small skill named
`aproxy` that only says where the full skills are, so an agent finds them as soon as aProxy comes
up. It goes in two places:

- `~/.agents/skills/aproxy/`, read by most agents other than Claude Code;
- Claude Code's skills directory: `~/.claude/skills/aproxy/`, or under `CLAUDE_CONFIG_DIR` when
  that is set to an absolute path.

aProxy replaces only the copy it wrote itself and leaves a skill of the same name from anyone else,
or a link, alone. When the home is not in the default place, the copy names the real path. To turn
it off:

- add `--no-agent-skills` to `aproxy install` or `aproxy skill install`;
- or set `update.agent_skills = false` in settings.json;
- for the install scripts, use `--no-agent-skills` (`-NoAgentSkills` in PowerShell) or the
  environment variable `APROXY_NO_AGENT_SKILLS=1`.

**From the repository with npx.** Without aProxy installed, the
[skills](https://www.npmjs.com/package/skills) command line can install the skills for your agents:

```sh
npx skills add MoYeRanqianzhi/aProxy -g                     # asks which skills, for which agents
npx skills add MoYeRanqianzhi/aProxy -g --skill aproxy-cli   # just one
```

`-g` installs at user level; without it the skills go into the current project. `-y` skips the
questions. These copies follow the repository's main branch, which can be newer or older than the
aProxy you run. Once aProxy is installed, prefer the copies in `<home>/skills/`, which match the
binary; the pointer skill tells agents the same. When npx installs `aproxy` for an agent as a link,
aProxy's install does not write through the link: it prints a warning for that directory and
finishes as usual.

## Commands

| Command | Description |
|---|---|
| `aproxy start` | Start the proxy in the background (default config, default port 127.0.0.1:12345) |
| `aproxy start <alias\|path>` | Start by alias or config file path |
| `aproxy start --foreground` | Run in the foreground (logs to console, Ctrl+C to stop) |
| `aproxy status` | List the home's instances and watchdog: running, unresponsive and waiting-to-be-restored instances and unreadable records, each in its own block; `--idle`/`--busy` filter the running ones |
| `aproxy stop [PORT\|all\|alias]` | Stop instances; multi-instance requires a port, `all`, or an alias; `--force` kills instantly (the watchdog will not revive it); a target that already crashed has its desired-state record deleted |
| `aproxy restart [PORT\|all\|alias]` | Restart running instances (restart-only, never starts); the new config is pre-checked before the old instance is stopped, and a failed check leaves it running; a failed start keeps the record, so `restore` or the watchdog can bring it back; `--force` kills instantly; `--format all\|<name>` restarts only format programs, leaving the instance and its in-flight requests alone |
| `aproxy logs [PORT\|ALIAS]` | Print the instance's most recent 200 log lines and exit; `-n N` sets the count, `-f` keeps following; `all` not supported |
| `aproxy restore` | Revive instances from their desired-state records; a temporarily missing config file keeps the record and is reported; prints one line and exits successfully if none |
| `aproxy alias add\|remove\|list` | Manage config aliases (stored in settings.json) |
| `aproxy doctor` | Check settings.json and every config by the rules `start` applies, plus home and config permissions and unreadable records; exits 3 when it finds an error |
| `aproxy find [keyword]` | Discover all configs in configured directories; `--aliased/--unaliased --port PORT` filters |
| `aproxy config check [--config ALIAS\|PATH] [--formats] [--json]` | Validate configuration and dry-run declared plugins. Add `--formats` to start the resulting format programs for handshakes. Does not bind the proxy port or send upstream requests |
| `aproxy config show --preview` | Dry-run plugins and show merged values and stage order. Add `--json` for per-key sources. Plain `show` and `--effective` never run plugins |
| `aproxy status [PORT\|ALIAS] --chain` | Show live plugin handoffs and actual format stage order without rerunning programs |
| `aproxy plugin list\|register\|unregister` | Inspect or change third-party command registrations in this home. Built-ins and their aliases take precedence |
| `aproxy config show\|get\|set\|unset` | `show` prints values from the file; `--effective` includes global and built-in defaults with their sources. `set`/`unset` change one key at a time |
| `aproxy config show --chain [NAME]` | Omit NAME to list the views: `source` file selection, `overrides` value precedence, `programs` executable lookup and shadowing, `formats` stage order, `spec` saved relaunch options, `network` route, `headers` header names and precedence, `retry` delivery, rules and backoff. Read-only; no programs are started. Saved options are not live status |
| `aproxy settings show\|get\|set\|unset` | View or modify the global settings (`~/.aproxy/settings.json`): aliases, `defaults` global defaults, watchdog, logs, install updates; works even when settings.json has errors, to repair it |
| `aproxy migrate [PATH...]` | Rewrite 0.1.x settings.json and config files into the 0.2.x form; `--dry-run` only previews, the original stays as `<file>.0.1.bak`, and whatever needs a decision is left untouched and listed |
| `aproxy skill list\|show\|install` | Read or install the skill documents that ship with each release (see Skills for agents) |
| `aproxy install [VERSION]` | Install or upgrade (alias `upgrade`), rolling-restarting instances after a precheck of each; `--check` only looks for a newer version, `--variant` switches the build, `--force` forces an install; see the upgrade notes under Getting started |
| `aproxy desktop` | Open the desktop window (see below) |

`start` options: `<alias|path>` or `--config <PATH>` (the same thing;
multi-instance), `--listen-addr <ADDR>`, `--base-url <URL>`,
`--proxy <URL>`, `--api-key <KEY|->` (recorded in this launch's spec and reused by
`restart`/`restore`; never written to config.toml; `-` reads one line from stdin),
`--log-file <PATH>`, `--foreground`. A bare `aproxy` with no command only prints the
help and exits 2.

`start`, `restart` and `restore` also take `--note <TEXT>`: one line (at most 512 bytes, no
secrets) saying who started the instance and why, for example
`aproxy restart 12346 --note "new retry rules"`. It belongs to that one start, goes into the
instance log, and `aproxy status` shows it on the instance's `Last start:` line. Without a note the
reason is still recorded: a manual start, restart or restore, a restore at login, a watchdog
relaunch after a crash or hang (with the previous process's exit code), or a restart for an
upgrade (with the old and new versions). Use `--reason plugin` when starting on behalf of a
plugin.

## Desktop window

`aproxy desktop` opens the desktop window. It is a separate process that exits when its window is
closed; instances keep running whether the window is open or not. Like every other aproxy command,
it resumes an interrupted install in the background when it finds one, and finishing that install
may restart instances one at a time.

- **What it does**: an overview of every instance in the home (state, requests in flight, retries
  and rescues, the last hour at a glance); the request log and each request's details (request and
  response bodies, why each attempt failed, with keys redacted), with pins for the requests you
  want to keep; starting, stopping and restarting instances, or restarting just one format
  program; editing configs (checked by the rules `start` applies before saving, applied by
  restarting the instance); the watchdog and start-at-login switches; checking for and installing
  updates; language, light and dark, Mica and mascots. Window preferences are kept in
  `~/.aproxy/desktop/desktop.toml`.
- **Themes and extensions**: the settings page installs theme packages (colors, optionally a
  stylesheet with images and fonts) and extension packages (JavaScript that runs in the window and
  can add pages and panels and read and change instances and configs). Packages come only from
  your machine: choose a .zip file, or drag a .zip or an unpacked folder into the window.
  Extensions are not sandboxed and can do anything the window can, so before installing, the
  window explains each risk that applies (closed source, a digest that does not match the GitHub
  release, a repository with few stars, nothing to check against) and asks you to confirm each one.
  When in doubt, have your agent review the package first with the audit skills that ship with
  aProxy (`aproxy-audit-extension`, `aproxy-audit-theme`). To write your own, see
  [docs/extensions.md](docs/extensions.md).
- Windows needs the Microsoft Edge WebView2 runtime (built into Windows 11; on Windows 10, install
  it when told to). Run from a terminal, the command returns at once and the window runs on its
  own.
- Linux needs a graphical session and WebKitGTK 4.1 (2.40 or later). The build with the interface
  links WebKitGTK dynamically, so without those libraries the program does not start at all (not
  even `aproxy --version`); use the headless build on machines without a graphical interface. The
  install script and `aproxy install` pick it on their own when the libraries are missing. musl
  builds come only as headless.
- On macOS the window keeps the system's red, yellow and green buttons, and the page extends into the
  title bar.
- One window per home; running it again says it is already open.
- Headless builds (`headless` as the first word in the parentheses of `aproxy --version`) have no
  window; `aproxy desktop` there explains how to switch to the build with the interface
  (`aproxy install --variant desktop`).

## Multi-instance & aliases

```sh
aproxy start ~/.aproxy/work.toml      # listen_addr = "127.0.0.1:12345"
aproxy start ~/.aproxy/personal.toml  # listen_addr = "127.0.0.1:12346"
aproxy status                            # both visible
aproxy stop 12346                        # manage by port
```

```sh
aproxy alias add openrouter ~/.aproxy/openrouter.toml
aproxy alias add anthropic               # no path = default ~/.aproxy/config.toml
aproxy start openrouter                  # start by alias
aproxy stop openrouter                   # stop by alias (survives port changes)
aproxy alias list
```

Aliases live in `~/.aproxy/settings.json` (the home's program state; use
`aproxy alias`, or read and write it directly with `aproxy settings`). config.toml
stays human-readable and may exist in many parallel copies.

## Login autostart (optional)

Point a "run at logon" scheduled task at `aproxy.exe` with the argument
`restore`. Instances that were running come back; if none were, it prints one
line and exits successfully.

## Configuration

`~/.aproxy/config.toml` (one file per instance):

```toml
base_url = "https://api.anthropic.com"   # upstream address
listen_addr = "127.0.0.1:12345"          # local listener (port 0 = OS-assigned; the first port is pinned, so restart/restore return to it)
# api_key = "sk-..."                     # quick auth (overrides Authorization: Bearer and x-api-key)
# proxy = "http://127.0.0.1:7890"        # forward via proxy (socks5 supported)
# extra_headers / override_headers       # append/override request headers (tables, e.g. extra_headers = { "x-title" = "..." })
# max_request_mb = 128                   # request body cap (MB; 0 = unlimited; defaults to settings.json defaults.max_request_mb)
# max_response_mb = 256                  # upstream response buffer cap (MB; 0 = no limit)
# disk_cache = true                      # spool large bodies/responses to disk
# delivery = "retry"                     # the mode a request starts in: "retry" (default: buffer and retry) / "forward" (stream both ways, no retries, no heartbeats); format programs can change it per request
# log_file = "D:/aproxy-logs/a.log"      # custom log file (~ expanded; relative paths resolve against APROXY_HOME; default is a random per-start name, resolved via IPC)
# allowed_hosts = ["myproxy.local"]      # extra Hosts to allow (DNS-rebinding guard; appended to the built-in list, "*" disables the check)
# allowed_origins = ["http://localhost:5173"] # browser Origins to allow (any request carrying Origin is rejected by default, "*" disables the check)

[timeouts]
# connect_secs = 30                     # TCP/TLS connect timeout (0 = none)
# first_byte_secs = 300                 # from sending the request until response headers arrive (0 = none)
# read_idle_secs = 300                  # longest gap between two response-body reads (0 = none)

[keepalive]
# interval_secs = 15                    # SSE heartbeat interval, 0 disables keepalive
# trigger = "any"                       # accept (Accept has SSE) / body_stream (body "stream": true) / any (either, default)
# heartbeat = ": keepalive\n\n"         # heartbeat bytes per tick (default SSE comment; e.g. "\n" for clients that choke on comments)

[retry]
# max_backoff_secs = 320                # retry backoff cap (0 = retry instantly)
# [[retry.rules]]                      # attempt N with an upstream response stops once N >= max_attempts (0 = no limit, an exemption)
# path = '/v1/messages/count_tokens(\?.*)?'   # regex over path?query, anchored at both ends
# status = [400, 404]                  # optional: match only these upstream status codes
# body = 'not found|not supported'     # optional: search the complete failure body with an unanchored regex
# max_attempts = 3

[history]
# body_budget_mb = 64                   # cap on request/response bodies kept in the request history (MB of memory; 0 = keep none)

# [[format]]                             # format programs, any number; list order is the request direction (see "Format programs" below)
# name = "keys"
# command = "aproxy-format"              # a bare name is looked up in ~/.aproxy/bin/, then PATH
# args = ["keys", "--config", "keys.toml"]   # relative paths resolve against ~/.aproxy
# process = "persistent"                 # spawn (default) / persistent (required for stream, notify and stateful programs)
# stages = ["request", "retry"]          # request / retry / decide / response / stream / heartbeat / notify
# env = { RELAY_KEY_A = "sk-a", RELAY_KEY_B = "sk-b" }   # extra environment variables (values are never shown by config show)
```

The first rule whose conditions all match wins. Rules apply only to responses already classified as
failures: `body` never turns a successful answer into an error. When a rule needs the body, both the
original and decoded bytes must fit in 8 MiB. If either exceeds the limit or aProxy cannot read the
complete UTF-8 text, it leaves the attempt uncapped rather than risk skipping an exemption and
applying a broader rule. `body` is available from 0.2.1-alpha.2. aProxy 0.2.0,
0.2.1-alpha.1 and the offline `check` and `try` tools in `aproxy-format` 0.2.0 reject it.

Runtime data lives in `~/.aproxy/`: `run/` (instance records `<port>.instance.json`, desired-state
records `<port>.restore.json`, the watchdog record `watchdog.json`, and a short-lived launch-spec
handoff while an instance starts), `logs/` (daemon logs, randomly named per
start, rotated and
orphan-cleaned; paths reported via IPC — customize with `log_file`),
`spool/<pid>-<hash>/` (disk-cache
scratch space, one directory per instance process; removed when the instance
stops, and leftovers of a crashed one are removed by the next instance that
starts or by the watchdog), `settings.json` (the home's program state: `aliases`,
`default_config`, `config_dirs`, `defaults` with global config.toml defaults, and
the `watchdog`, `logs`, `instances` and `update` sections; the `ui` section is
not used, and the desktop window keeps its preferences under `desktop/`).

`settings.json` is read and written with
`aproxy settings show|get|set|unset` (keys are dotted paths such as
`watchdog.enabled` or `defaults.max_request_mb`); `aproxy alias add|remove` and
`aproxy settings set|unset default_config` edit their own keys. Hand-edit it
only when it cannot be parsed at all: it is parsed strictly, so an unknown key or
a wrong type is an error. In that state `status`, `stop` and `install` run on
built-in defaults with a warning (aliases unavailable) and every other command
exits 3 with the repair steps. Credentials in `defaults` (`api_key`, secret
headers, proxy passwords) are inherited only by instances whose `base_url` /
`proxy` names the same target; `aproxy config show --effective` lists what was withheld.
The fields are documented in the skill file
[settings-json.md](.agents/skills/aproxy-cli/references/latest/settings-json.md).

### Keepalive (SSE heartbeats)

A request is eligible for keepalive when `keepalive.interval_secs` > 0, the
instance's `delivery` is not `"forward"`, and it matches `keepalive.trigger`:
`Accept` contains `text/event-stream`, or the body has a top-level `"stream":
true` (default `any` = either). Eligible requests use the keepalive channel from
the **first** attempt:

- If any attempt gets a 2xx with an uncompressed `text/event-stream` from the
  upstream, its real status and headers are forwarded to the client immediately
  (when no format program declares
  `response`, `stream` or `decide`); otherwise, after about one
  keepalive interval, skeleton headers (200 + SSE) are committed. Needing a
  retry does not commit anything by itself, so a request that succeeds after a
  few quick retries still gets the real upstream response.
- A `"stream": true` stream that is not SSE (e.g. NDJSON from Ollama's native
  API) passes through unaltered when no retry is needed; if that upstream often
  needs retries (a retry lasting past one keepalive interval commits SSE
  skeleton headers, rewriting the content type and mixing in heartbeats), set
  `[keepalive] trigger = "accept"` for that instance.
- Once committed, SSE comment heartbeats go out every
  `keepalive.interval_secs` while waiting for the first byte, while the
  upstream is in flight, while its stream is being buffered and during backoff;
  the body is still replayed only after it is fully buffered and checked, so
  data from failed attempts never leaks in.
- To avoid injecting plain-text heartbeats into a compressed stream, eligible
  requests are sent upstream with `accept-encoding: identity` — a deliberate
  exception to "total passthrough" that only costs some extra bytes between the
  upstream and this machine; ineligible requests are not rewritten.
- Ordinary `"stream": false` requests have no keepalive channel, nor do
  requests delivered in `forward` mode or instances with
  `keepalive.interval_secs = 0`.

### Startup plugins and aproxy-tui

Check `aproxy plugin --help` (aProxy 0.2.1-alpha.2 or later). Add `[[plugin]]` to the individual configurations you want
to enroll. [Install the dashboard separately](aproxy-tui/README.md) and check its version with
`aproxy-tui --version`. Upgrading the proxy does not upgrade the plugin. To build both from source:

```sh
cargo build --release --locked --no-default-features -p aproxy -p aproxy-tui --bins
```

Use the newly built `target/release/aproxy`. Put `aproxy-tui` (`aproxy-tui.exe` on Windows) from
that directory in `<home>/bin/` or set `command` to its absolute path. Append to your config:

```toml
[[plugin]]
name = "aproxy-tui"
command = "aproxy-tui"
args = ["start"]
```

Start or restart the instance, then run `aproxy tui`. The dashboard keeps your terminal background
and refreshes every second. Click a row, scroll or press ↑/↓ to select an instance. Click the chart
or press `Tab` to switch between live rates and historical counts. Click the footer buttons or use
`r` to refresh and `q` to quit.

Use `--once` for a table or `--json` for a snapshot. The dashboard needs no background service
and never handles proxy requests. A dry run does not register the command.

Top-level `plugins` in `settings.json` runs before the local list on every configuration. Names must
be unique. Later plugins can override earlier values, even `start` flags. Plugins run with your
account's privileges, **including during dry runs**. Inspect an unfamiliar setup with `config show
--chain programs` first. See [the plugin guide](docs/plugins.md) for protocol, scope and removal.

### Format programs and the official aproxy-format

A `[[format]]` entry makes aProxy call an external program at fixed points of a
request's life: to rewrite the request before it goes upstream (protocol
conversion, picking a key, choosing a channel by model), to rewrite the response
before it returns to the client, to decide after a failed attempt whether to
retry, to generate heartbeats while the client waits, and to be told how the
request ended. aProxy contains no conversion logic of its own; it talks to the
program over stdin/stdout, one JSON line per question and one per answer, so any
language will do.

**List order is the request direction**: the first entry is closest to the
client, the last closest to the upstream; responses pass through them in
reverse.

| Key | Default | Meaning |
|---|---|---|
| `name` | file stem of `command` | Unique in the list, 1 to 64 bytes; shown in logs, `status` and the error body's `details.format` |
| `command` | required | Run directly, never through a shell. A relative path resolves against `~/.aproxy`; a bare name is looked up in `~/.aproxy/bin/`, then on `PATH`. On Windows `.cmd` and `.bat` are rejected: to run a script, put the interpreter in `command` and the script in `args` |
| `args` | `[]` | Passed verbatim; the worker's working directory is `~/.aproxy`, so relative paths resolve there |
| `env` | `{}` | Extra environment variables for the program; put secrets here. `config show` lists names only |
| `process` | `"spawn"` | `spawn` starts a process per message; `persistent` keeps a worker pool and is required for `stream`, `notify` and programs that keep state between requests |
| `stages` | required | The stages this program takes part in, see below |
| `required` | `true` | What happens when the program itself breaks (crash, timeout, invalid reply, open breaker): with `true` the attempt fails on the request side and is retried as usual, and once the breaker opens requests end with 503 `format_unavailable`; with `false` the layer is skipped |
| `pool_max` | `4` | Upper bound of the `persistent` pool; workers busy with a stream are not counted. Use `1` for a program whose state must be shared by all requests |
| `worker_idle_secs` | `300` | Idle time after which a worker is retired; `0` = never |
| `timeout_secs` | `30` | Time limit for one reply; `0` = none |
| `decide_timeout_secs` | `2` | Time limit at the `decide` stage; a late answer counts as "no opinion" and never ends the request |
| `breaker_failures` | `5` | This many process-level failures in a row open the breaker; `0` = no breaker |
| `breaker_cooldown_secs` | `30` | How long an open breaker waits before probing with one message; must not be `0` |

The seven stages:

| Stage | When | What for |
|---|---|---|
| `request` | Once per request, before the first attempt | Convert the protocol, pick a key and a channel, choose this request's delivery mode |
| `retry` | Before a retry whose request is rebuilt, with the previous failure and the upstream's status and response headers | Switch key or channel after a failure |
| `decide` | After a failed attempt | Retry or stop, how long to wait, whether to rebuild the request |
| `response` | On a whole successful response before delivery | Convert non-streaming responses |
| `stream` | On a successful response, chunk by chunk | Convert streaming responses as they flow |
| `heartbeat` | On every keepalive tick | Emit a heartbeat the client's protocol recognises |
| `notify` | After the request ended; aProxy does not wait for the answer | Learn from outcomes |

Three shapes are refused at start with `config_conflict`:

- one program declaring both `response` and `stream`;
- a program declaring `stream` or `notify` that is not `persistent`;
- in the request direction, a program listed after one that declares `retry`
  without declaring `retry` itself (on a retry the earlier program produces a
  new request; the later one would send out the previous result).

**Delivery and formats**: `delivery` is only where each request starts. A
program at the `request` stage may switch a single request to `forward` or
`retry`, and when a `forward` request fails before any byte was written to the
client, a program that declares `decide` can turn it into a `retry` request on
the spot. The recommended setup therefore keeps the default `retry` and lets
the official `adaptive` role move requests that have not failed before to
truly streamed `forward`: when it is unavailable, everything falls back to
unlimited retries. With `delivery = "forward"` the request body streams
straight to the upstream (unless a program in the chain wants the body or
declares `decide`; then it is read in full first) and the response is converted
on the fly by programs that declare `stream`; a program that declares
`response` needs the whole response, so that layer loses true streaming. With
only request-side conversion configured and neither `stream` nor `response`,
the client still receives the upstream's protocol.

**Install separately.** [aproxy-format 0.2.0](https://github.com/MoYeRanqianzhi/aProxy/releases/tag/format-v0.2.0)
speaks protocol 1. `aproxy install` neither installs nor upgrades it. Verify the SHA256 and save the matching binary as
`~/.aproxy/bin/aproxy-format` (add `.exe` on Windows; `chmod +x` on Unix). Alternatively, use `cargo install aproxy-format --locked`
or `npm install -g @meowo/aproxy-format`. On Windows the npm `.cmd` launcher cannot be a `command`; use the `.exe`.
Check with `aproxy-format keys --help`. The 0.1.x `run` command and envelope are incompatible; [migrate the configuration](.agents/skills/aproxy-format/references/0.1.x-to-0.2.x/moving.md) first.

**The official `aproxy-format`** packages the common functions as roles, one
subcommand per role, each in its own `[[format]]` entry, freely mixed with
programs of your own:

| Role | What it does | Minimal `args` | `stages` |
|---|---|---|---|
| `convert` | Converts between Anthropic Messages, OpenAI Chat and OpenAI Responses, streaming and non-streaming | `["convert", "--from", "anthropic_messages", "--to", "openai_chat"]` | `request`, `stream` (plus `retry` when placed after `route`) |
| `keys` | Rotates several keys: round robin, weighted or random, cools down a failing key (honouring `Retry-After`), optional per-conversation stickiness | `["keys", "--config", "keys.toml"]` | `request`, `retry` |
| `route` | Chooses a channel by model: aliases, priority, weight, failover, per-channel credentials and timeout overrides | `["route", "--config", "route.toml"]` | `request`, `retry` |
| `policy` | Rules over status, failure reason and response body that retry or stop; a stop can answer with an error in the client's protocol | `["policy", "--config", "policy.toml"]` | `decide` |
| `adaptive` | Chooses `forward` or `retry` per request: requests that never failed stream for real, ones that failed are pinned to retry | `["adaptive", "--config", "adaptive.toml"]` | `request`, `decide`, `notify` |
| `rewrite` | Adds and removes request headers, edits the body by JSON Pointer, renames models | `["rewrite", "--config", "rewrite.toml"]` | `request` (plus `retry` when placed after `route`) |
| `heartbeat` | Replaces the keepalive heartbeat with an event of the client's protocol (Anthropic Messages `ping`) | `["heartbeat"]` | `heartbeat` |

A complete chain (Claude Code in front of a relay that only speaks OpenAI Chat
and has two keys):

```toml
base_url = "https://relay.example.com"

[[format]]
name = "adaptive"
command = "aproxy-format"
args = ["adaptive", "--config", "adaptive.toml"]
process = "persistent"
stages = ["request", "decide", "notify"]
required = false          # a judge: when it breaks, skip it; requests keep retrying without limit
pool_max = 1              # what it has learned lives in one process
worker_idle_secs = 0

[[format]]
name = "convert"
command = "aproxy-format"
args = ["convert", "--from", "anthropic_messages", "--to", "openai_chat"]
process = "persistent"
stages = ["request", "stream"]

[[format]]
name = "keys"
command = "aproxy-format"
args = ["keys", "--config", "keys.toml"]
process = "persistent"
stages = ["request", "retry"]
pool_max = 1              # key cooldowns live in one process
worker_idle_secs = 0
```

You need not write this by hand; four tool subcommands generate and verify it.

```bash
aproxy-format init adaptive-relay --output ~/.aproxy   # generate a starter set and list the next steps; other scenarios: claude-relay, key-rotation, openrouter
aproxy-format check ~/.aproxy/config.toml              # validate the chain and each role's file; runs none of the configured commands
aproxy-format try ~/.aproxy/config.toml --request sample.json   # rehearse the whole chain on a local sample, without contacting an upstream
aproxy-format translate --from anthropic_messages --to openai_chat < request.json   # convert one request, once
```

`init` writes no secrets (the files hold only the names of environment
variables) and overwrites nothing. When `check` passes it says what it checked
and what it did not: whether the environment variables are set and the rest of
the instance's configuration are outside its scope; use `aproxy doctor` for the
latter. `try` simulates the official roles in-process by default and shows
third-party programs in the chain as skipped; only `--allow-external` starts
them, and then the sample and the environment are handed to that program.
`check` and `try` accept `--home <dir>` to name the instance's home, so that
relative paths resolve the way the instance resolves them. Every subcommand
answers `--help`.

Known limits:

- **Streaming tool calls from a Chat upstream**: when an OpenAI Chat stream is
  converted to Messages or Responses, a tool call's arguments are delivered
  together when that call finishes, so the client sees no progress while long
  arguments are generated; nothing is lost.
- **Thinking from a Messages upstream to a Chat client**: the Chat protocol has
  no place for the thinking signature. When the client continues with a tool
  result, the unsigned thinking block is dropped, and an upstream with thinking
  enabled may refuse that continuation.
- **Heartbeats on Chat and Responses paths are transport keepalive only**: on
  these two protocols the `heartbeat` role leaves aProxy's heartbeat bytes (an
  SSE comment) as they are and invents no event, so the connection stays open
  but a client watchdog that counts events is not fed. On Anthropic Messages
  paths the heartbeat is the native `ping` event.
- Each worker keeps its own state, so `keys` and `adaptive` need
  `pool_max = 1` and `worker_idle_secs = 0`; cooldowns and learned decisions
  start from scratch after an instance restart.

The protocol field by field, each role's configuration file, and how to write
a format program of your own are in the
[aproxy-format skill](.agents/skills/aproxy-format/SKILL.md); everything
`[[format]]` does on the aProxy side is in
[config-toml.md](.agents/skills/aproxy-cli/references/latest/config-toml.md).

### Inbound origin checks

The proxy serves local CLI-style clients by default and defends against
web-page origins (see [SECURITY.md](SECURITY.md)):

- **Host** (DNS-rebinding guard): when listening on a loopback address, only
  `localhost` / `127.0.0.1` / `[::1]` and the listen address's own host name
  are accepted; `allowed_hosts` entries are **added** to that set (port
  ignored, case-insensitive). When listening on a non-loopback address with an
  empty `allowed_hosts`, no Host check is done, which leaves the proxy open to
  DNS rebinding from web pages; when listening beyond this machine, list the
  host names your clients use in `allowed_hosts`.
- **Origin**: any request carrying an `Origin` header is rejected by default
  (only browsers and Electron/WebView-style clients send it) unless it exactly
  matches an `allowed_origins` entry (case-insensitive, trailing `/` ignored).
  A browser request from another site that carries no `Origin`
  (`Sec-Fetch-Site` is `same-site` or `cross-site`) is rejected too. Independent
  of the listen address.
- Either list may contain `"*"` to disable that check; `[]` is the same as
  unset. Both can be set per instance in `config.toml` and as global defaults
  under `defaults` in `settings.json` (toml wins).
- A rejected request gets a local **403** whose message names the setting to
  change. It was never forwarded, no `api_key` was injected and no retry
  happens; requests that pass are unaffected.
- Affected clients: apps that send `Origin` (Cherry Studio, Open WebUI, ...)
  need their origin added to `allowed_origins`. CLI clients such as Claude Code
  send no `Origin` and use `127.0.0.1:<port>` as Host, so they are unaffected.

## Security notes

aProxy is a local single-user proxy: it holds the upstream key and injects it
into every forwarded request, and the proxy port itself has no authentication.

- It listens on loopback (`127.0.0.1`) by default. **Do not set `listen_addr`
  to `0.0.0.0` or a LAN address** — that lets any host on the network use your
  key without authentication; if you do need it, start-up, `startup.log` and
  `aproxy doctor` will warn you.
- `api_key` is stored in plain text in `config.toml`. aProxy's home directory
  (`~/.aproxy` by default) is accessible only to your own user: it is created
  that way, an existing home with looser permissions is tightened the next
  time aProxy writes into it, and `aproxy doctor` points out a home that other
  users can read. Restrict the permissions yourself for a config kept outside
  the home (`--config` pointing elsewhere).
- The control channel between commands such as `status` and `stop` and the
  instance accepts only the user who started the instance (plus root on
  Unix), and it never opens a network port.
- Format programs (`[[format]]` entries) run
  arbitrary commands from the config; only configure programs you trust and do
  not let others edit your `config.toml`.
- Logs and `status` mask URL-embedded credentials and query-string values
  (`?key=***`), so they are safe to paste.

The full threat model and how to report vulnerabilities are in
[SECURITY.md](SECURITY.md).

## Development

```sh
cargo test --workspace --locked                                # full suite (incl. aproxy-envelope / aproxy-format)
cargo clippy --workspace --all-targets --locked -- -D warnings # must be warning-free (project rule)
cargo fmt --all -- --check
```

The default features include the desktop interface, so build the front end once before compiling
(see "From source"). Check the headless build too, excluding `aproxy-desktop` (it is a workspace
member, and `--no-default-features` does not reach it):

```sh
cargo test --workspace --exclude aproxy-desktop --no-default-features --locked
cargo clippy --workspace --exclude aproxy-desktop --all-targets --no-default-features --locked -- -D warnings
```

Interface work: `npm run dev` in `aproxy-desktop/ui` opens the prototype in a browser, with its
review toolbar and simulated window; afterwards `npm run build` (svelte-check first, zero
warnings) and compile aproxy.

Architecture docs in [`docs/`](docs/); agent-facing development docs in
`.agents/docs/`.

## License

MIT
