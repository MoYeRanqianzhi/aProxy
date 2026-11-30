# aProxy 0.1.x at run time

What a 0.1.0 instance does with requests, and what its watchdog, logs and installer do. Read it to
predict behavior, explain a symptom, or connect a client. Part of the 0.1.x references;
[overview.md](overview.md) lists the other parts. How to write each key is in
[config-toml.md](config-toml.md); symptoms and fixes are in [troubleshooting.md](troubleshooting.md).

## Contents

- [A request's life](#a-requests-life)
- [What is retried](#what-is-retried)
- [Heartbeats](#heartbeats)
- [Connecting Claude Code](#connecting-claude-code)
- [Streaming responses](#streaming-responses)
- [Disk spooling](#disk-spooling)
- [Forward-only mode](#forward-only-mode)
- [Transformers](#transformers)
- [Several instances](#several-instances)
- [The control pipe](#the-control-pipe)
- [Logs](#logs)
- [Recovery after a crash](#recovery-after-a-crash)
- [Watchdog](#watchdog)
- [During aproxy install](#during-aproxy-install)

## A request's life

```
client → aProxy (127.0.0.1:<port>) → upstream base_url

Inbound check, in both modes: a Host that is not accepted, or an Origin not in
allowed_origins → local 403; not forwarded, not retried.

Default mode (forward_only = false):
  1. Read and buffer the whole request body (over max_body_mb → 413, not forwarded).
  2. Pass method, path, query and headers through; extra/override headers and api_key apply here.
  3. With request_transform: the program rewrites the request (method, URL, headers, body).
     Every retry resends that result.
  4. Buffer the upstream response in memory or on disk.
  5. Judge it: failure → back off and go to 2; success → with response_transform, the program
     rewrites it; then replay it to the client.
  Requests that qualify for heartbeats get a response head early and SSE comment heartbeats
  during steps 4 and 5. Other requests get no byte until the replay.

Forward-only mode (forward_only = true):
  1. Stream the request body upstream as it arrives (counted: over max_body_mb → cut, 413).
  2. Stream the response back as it arrives (status and headers unchanged, content-length kept).
  3. Upstream failure → 502, no retry; a cut stream is cut for the client too, and logged.
```

- When the client disconnects, the upstream request is cut at once and retrying stops, so a gone
  client does not keep costing money.
- Path, query and almost every header pass through unchanged; only `extra_headers`,
  `override_headers` and `api_key` change the request.
- The replay is byte for byte: status, headers, body. A streaming response stays streaming
  (chunked).

## What is retried

Without an attempt limit, until success or until the client gives up:

1. Network errors while connecting, sending or reading, timeouts included (`read_timeout_secs`).
2. Any 4xx or 5xx status. Rate limits (429) and passing auth glitches are common on real
   upstreams, so even a 4xx that will never succeed is retried. That is an accepted cost: the
   heartbeats keep the client connected, so it sees a slow request, not an error.
3. A 200 whose body is JSON carrying an error (some upstreams wrap errors in 200).
4. A streaming response that breaks midway: an error marker in the SSE stream, or a cut connection.

Backoff doubles from 5 s (5, 10, 20 …) up to `max_retry_backoff_secs` (default 320; 0 retries at
once).

**Bounded retry paths.** A request that matches `bounded_retry_paths` is retried normally after
its first and second attempts fail with an upstream response. From the third attempt on, the first
failure with an upstream response is passed to the client unchanged and retrying stops; for a
deterministic 404 that is 3 attempts in total, and the first two retries do not wait. Network
errors are still retried without limit (the next failure with a response is then judged by the
same rule). On the heartbeat path, a fast failure is passed through as it is; only when a slow
failure let the heartbeat send a placeholder head first does the request end with an SSE error
event, because the real status can no longer be sent.

Not retried, ending the request:

- a bounded retry path's failure from the third attempt on (passed through);
- a response larger than `spool_limit_mb` (a retry would exceed it again);
- a failed write to the disk spool (502, or an SSE error event);
- any failure in forward-only mode;
- a failed request transformation (502).

## Heartbeats

A request that qualifies gets an SSE comment line, `: keepalive`, every `keepalive_interval_secs`
(default 15 s). SSE clients ignore comment lines, but every hop on the way (Nginx, browsers, agent
clients) sees the connection alive and does not time out.

**Which requests qualify:** `keepalive_interval_secs` above 0, not forward-only, and a match for
`keepalive_trigger`: `accept` (the `Accept` header contains `text/event-stream`), `body_stream`
(the body has top-level `"stream": true`) or `any` (the default, either). The decision is made on
the client's request, before any transformer.

**When the response head is sent.** For a qualifying request the head is sent once, driven by time
and by the upstream's own head; a failed attempt by itself does not send it. Until it is sent,
during every attempt and every backoff:

- The upstream answers 2xx with uncompressed `text/event-stream` and no `response_transform` is set:
  the upstream's real status and headers go to the client at once (without `content-length` and
  hop-by-hop headers).
- One heartbeat interval passes without such a head: a **placeholder head** (200,
  `text/event-stream`) is sent, so the first byte arrives within one interval. With
  `response_transform` set, only the placeholder is ever sent.
- The upstream answers 2xx but **not** SSE (NDJSON with `"stream": true`, or plain JSON from an
  upstream that ignored `stream`): no placeholder is sent during this attempt. A success then passes
  through unchanged, content type and body included. If the attempt fails after all (a 200 with an
  error JSON), the placeholder is sent at once and heartbeats go on. The cost: an upstream that
  sends its head and then stalls leaves the client without bytes for up to `read_timeout_secs`.
- An attempt succeeds before anything was sent: the response goes out exactly as from a request
  without heartbeats, real head included.

If a non-SSE success arrives after the placeholder was already sent, it cannot be taken back: it is
replayed inside that response and a warning is logged. Set `keepalive_trigger = "accept"` for such
an instance.

**Heartbeats cover every wait** after the head: waiting for the upstream's first byte, the upstream
request in flight, buffering its stream, backoff. The body is still replayed only when it is
complete and has passed the checks, and only the successful attempt's bytes are replayed. A stream
that fails midway is retried inside the same client response, so the client sees heartbeats and
never data from a failed attempt.

- Qualifying requests go upstream with `accept-encoding: identity`, because plain heartbeats inside
  a compressed stream would break decompression. If the upstream compresses anyway, its head is not
  forwarded; the placeholder is sent when the interval ends, and the successful body is decoded in
  full before replay. A truncated or corrupt compressed body ends the request with an SSE error
  event, never half a body.
- `"stream": false` requests have no stream to carry heartbeats. Their first byte arrives with the
  complete answer, which during retries can take several times the backoff cap; the client needs a
  long HTTP timeout. Forward-only instances have no heartbeats either.
- `keepalive_interval_secs = 0` turns heartbeats off. Not recommended: during long backoffs clients
  and proxies in between drop the connection.
- **No heartbeats while a transformer runs.** A slow program can leave the client without any byte
  for as long as it takes.
- When a client disconnects after waiting on a sent head for about 590 seconds or more, the
  instance logs a warning beginning
  `客户端在已提交的响应上等待约 <n> 秒后断开。若客户端是 Claude Code：…`
  ("the client disconnected after waiting about <n> seconds on a sent response. If the client is
  Claude Code: …"), which goes on to recommend `CLAUDE_STREAM_IDLE_TIMEOUT_MS`. Other clients behave
  the same; only the message names Claude Code.

## Connecting Claude Code

Point Claude Code at the instance with `ANTHROPIC_BASE_URL`, and also set
`CLAUDE_STREAM_IDLE_TIMEOUT_MS`:

```sh
export ANTHROPIC_BASE_URL=http://127.0.0.1:12345      # the instance's port
export CLAUDE_STREAM_IDLE_TIMEOUT_MS=86400000          # 24 hours
```

In PowerShell, `$env:ANTHROPIC_BASE_URL = "…"`. Both can also go into the `env` object of Claude
Code's `~/.claude/settings.json`, which applies to every session:
`{"env": {"ANTHROPIC_BASE_URL": "http://127.0.0.1:12345", "CLAUDE_STREAM_IDLE_TIMEOUT_MS": "86400000"}}`.

Why: to retry transparently even when a stream breaks midway, aProxy buffers the whole response and
sends only SSE comment heartbeats while it waits. Claude Code has three stream timeouts (measured
with Claude Code 2.1.288 in October 2026). Heartbeats satisfy two of them: the first byte, about
360 s, and the byte-level idle timeout, 300 s. The third is an event-level idle timeout, 600 s by
default. Neither comments nor `event: ping` count as events, so heartbeats cannot reset it. Without
the variable, any retry period or generation longer than 10 minutes makes Claude Code drop the
request and send it again, and aProxy cuts the upstream request. `86400000` was confirmed to work
(alive after 780 s). `API_TIMEOUT_MS` does not control this timeout. aProxy does not fake protocol
events to get around it. Check Claude Code's own documentation for other versions; other agent
clients were not tested.

- Claude Code's main streaming request is `POST /v1/messages?beta=true` with
  `Accept: application/json` and `"stream": true` in the body. It gets heartbeats only with
  `keepalive_trigger` `"any"` (the default) or `"body_stream"`.
- Requests with `"stream": false` have no heartbeats; raise Claude Code's `API_TIMEOUT_MS` for
  them.
- With `api_key` set, aProxy replaces both `Authorization` and `x-api-key`.
- Claude Code sends no `Origin` and uses `127.0.0.1:<port>` as `Host`, so the inbound check lets it
  through.

## Streaming responses

- A response with an SSE content type (`text/event-stream`) is buffered chunk by chunk, in order,
  and replayed in the same order after success.
- Errors in SSE are detected line by line as the stream arrives. A `data:` line carrying an error
  marker (such as `"type":"error"`, or overloaded) fails the attempt and it is retried. The stream
  went into the buffer, not to the client, so the client never sees half an error stream.
- For compressed responses (gzip, deflate, br, zstd), the in-memory checks decode a copy to inspect
  it. The client always gets the upstream's original bytes. Responses over 1 MiB on the disk path are
  not decoded for inspection: a compressed error body there is judged by status only, which in
  practice does not matter, since error bodies are small.

## Disk spooling

With `disk_cache` on (the default):

- Request bodies and responses over 1 MiB go to temporary files in `<home>/spool/<port>/`
  (`*.spooltmp`). Retries and replay stream them back, so memory use no longer grows with body size
  under heavy concurrent load. Through the OS page cache, throughput on an SSD equals the in-memory
  mode.
- The files are removed when the request completes, when replay reaches the end, and when an
  attempt is discarded. An instance empties its own spool directory when it starts, which clears
  what a crash left. After a normal exit the directory is empty.
- A full disk or failed write fails that request (502, or an SSE error event); it does not fall back
  to piling the body up in memory.
- `disk_cache = false` keeps everything in memory. Bodies under 1 MiB behave the same either way.
- Forward-only instances never spool.

## Forward-only mode

With `forward_only = true` an instance takes a different, minimal path: no buffering, no retries, no
heartbeats. The request body goes upstream as it arrives, and the response comes back as it arrives.
This gives up aProxy's retry guarantee; use it only when the upstream is reliable and the client
copes with errors and cut streams itself.

- **Request body:** streamed, never buffered or spooled. Counted on the way: over `max_body_mb` the
  upstream request is cut and the client gets 413. That is the only limit still enforced. An empty
  body takes the same path.
- **Response:** status and headers pass through unchanged (hop-by-hop headers are still dropped, but
  `content-length` is kept, since the bytes are unchanged). The body streams back without any SSE
  judgment.
- **Upstream failure:** 502 with the cause, no retry, recorded as the last error in `status`.
- **Stream cut midway:** cut for the client too. Nothing the upstream did not send is added; the
  instance logs a warning with the error and the bytes forwarded.
- **Client disconnects:** the upstream connection closes too.
- Not used: the retry loop, placeholder heads, heartbeats, error detection in 200 bodies,
  `disk_cache`, `spool_limit_mb`, `keepalive_interval_secs`, `max_retry_backoff_secs`.

There is no setter: write it in the config or settings.json, then restart the instance.

## Transformers

With `request_transform` or `response_transform` set, requests and responses are handed to an
external program at the buffering boundary, one JSON line in and one out. The aproxy-format skill's
`references/0.1.x/` has the protocol and how to write a program; this section is aProxy's side.

```
request:  fully buffered → [request program] → upstream → retries resend the result
response: buffered + judged a success → [response program] → replayed to the client
```

- **What can change:** on the request side method, URL, headers and body (changing the URL is how
  protocol conversion moves the path or host); on the response side headers and body.
- **The two sides fail differently.** A failed request transformation (crash, timeout, an `error`
  line, output that breaks the envelope protocol) gives a 502 with the cause; the request is not
  sent upstream, not retried, and recorded as the last error in `status`. A failed response
  transformation passes the upstream's original response through, with a warning
  `响应转换失败，透传上游原始响应` ("response transformation failed; passing the upstream's original
  response through"). On the heartbeat path it is passed through too, without an SSE error event.
  The 502 messages name the cause:

  | 502 text contains | Meaning |
  |---|---|
  | `format 进程启动失败（检查 command 路径）` | the program could not start: check `command` |
  | `format 报告转换失败: <text>` | the program answered with an `error` line; the text is its own |
  | `转换超时` | no answer within `timeout_secs`; the worker was killed and removed |
  | `format 进程意外退出且无输出` | the program exited without output, even on a fresh worker |
  | `format 输出违反信封协议: <detail>` | the output was not exactly one valid envelope line |

- **Persistent pool:** with `mode = "persistent"` each worker loops, reading one line and writing
  one. The pool grows with concurrency up to `pool_max` (more requests wait, which adds latency, not
  failures), and retires a worker idle for `idle_timeout_secs` (0 = never). A worker that does not
  answer within `timeout_secs` is killed. Workers are retired by closing their stdin: when the
  instance exits, the program must exit at EOF.
- **One retry in the pool:** a worker that died while idle (fails before any output) is replaced and
  the transformation retried once. An `error` line, a protocol violation or a timeout is not
  retried.
- **Exactly one line per request.** The envelope has no sequence number: a worker's Nth output line
  belongs to its Nth request. An extra line on stdout, invalid JSON, or output while idle removes the
  worker at once, since otherwise the next request would read the previous one's output and one
  session's body or key would go to another. The program's stderr is discarded.
- **Keys rotate between requests,** never between retries of one request.
- **Headers:** envelope header names are lowercase, and the table the program returns replaces the
  whole set. Hop-by-hop headers and `content-length` are kept out of the envelope (aProxy sets the
  real length). Of a header with several values only the first enters the envelope, with a warning.
  Invalid header names or values from the program are dropped with a warning; an invalid method
  keeps the original method, with a warning. On the response side `content-length` and
  `content-encoding` are always removed, since the bytes changed. On the heartbeat path the head
  was already sent (with `response_transform` set, always the placeholder), so the program's header
  changes have no effect there; only its body is used.
- `command` may start with `~/`; aProxy expands it.
- **Skipped:** a failure passed through by `bounded_retry_paths`. Forward-only instances cannot
  have transformers at all (the start fails).
- When they are enabled, the instance logs `外部转换器已启用（信封协议交给外部 format 程序改写）`
  ("transformers enabled"); each rewritten request logs `请求已由外部转换器改写` ("request rewritten
  by the transformer").

## Several instances

- One config, one instance. Each needs its own port in `listen_addr`: instances are told apart by
  port (the registry, the pipe name and the spool directory all carry it; log file names do not).
- Two instances on the same port with different addresses cannot both run.
- An alias finds its instance by config path, so it keeps working after a port change. A port finds
  its instance through the pipe, so `stop` and `logs` by port work even without a registry record.

## The control pipe

`status`, `stop`, `restart` and `logs` reach an instance through its control channel: on Windows
the named pipe `\\.\pipe\aproxy-<port>`, on Unix the socket `<home>/run/<port>.sock`. The proxy
port carries only HTTP traffic.

- The Windows pipe name has only the port in it, so it is shared by every home on the machine: a
  command under one `APROXY_HOME` reaches an instance of another home on the same port. The Unix
  socket belongs to one home.
- When an instance cannot create its pipe, it logs
  `IPC 控制通道启动失败（aproxy stop/status 将不可用）` ("control channel failed to start;
  aproxy stop/status will not work") and **keeps proxying** without it. `stop` and `status` cannot
  reach it, and its registry record may replace another instance's. Stop such an instance with
  `stop --force <port>`, or by its pid.

## Logs

- An instance logs to `<home>/logs/` under a name chosen at random at each start (a hex timestamp
  and the pid, such as `19ac3f2e8b5d-1a2b.log`), UTF-8 without BOM. Every start, restart and restore
  writes a new file, so a port change does not break the log. Ask the instance for the path
  (`aproxy status`, `aproxy logs`, the message after `start`). `log_file` or `--log-file` chooses the
  file instead.
- Why an instance failed to start (config errors, bind errors) is in `<home>/logs/startup.log`.
- Size: a log over 2 MiB is emptied at start; while running, every hour, a log over `log_rotate_mb`
  (default 8; 0 = never) is emptied.
- Clean-up: `status` deletes every `*.log` in the logs directory that neither a running instance
  nor a `.restore` record refers to (startup.log and files not ending in `.log` are kept). So an
  instance's log goes away at the first `status` after it stopped gracefully, and a crashed
  instance's log stays until it is restored. Copy a log elsewhere before running `status` if it
  must be kept.
- Credentials are masked in every log line: API keys and header values keep their first 6
  characters plus `***`. A URL (`base_url`, the proxy, the upstream target, the request's
  `path?query`, URLs inside errors) loses its user information to `***@`, each query value becomes
  `***` while the names stay (`?beta=true` shows as `?beta=***`), and a `#fragment` is hidden. The
  same applies to the last error in `status` and the warning for a refused inbound request. Matching
  of `bounded_retry_paths` uses the real query.
- A listen address that is not loopback is warned about at start: on stderr, in the instance log and
  startup.log, and by `doctor`, more strongly when `api_key` is set.
- The preview line of an upstream error response shows `content-type` and `content-encoding` and
  the body decoded (gzip, deflate, br, zstd). Decoding is only for the log and the error checks; the
  client gets the original bytes.
- A request passed through by a bounded retry path logs
  `受限重试路径达到尝试上限，透传最后一次上游响应` ("bounded retry path reached its attempt limit;
  passing the last upstream response through").

## Recovery after a crash

- An instance writes `<home>/run/<port>.restore` (a snapshot of its start command line) when it has
  bound its port, and deletes it when it exits gracefully.
- `aproxy restore` starts each recorded instance again. It skips instances that run, deletes records
  whose config is gone, and waits for each new instance as `start` does (by the new pid, up to 8 s).
  When the instance comes up on another port (the config changed it, or the port is 0), it reports
  the real port and removes the old record.
- With no records it exits 0 silently, so it can run as a logon task to recover after a crash, power
  loss or reboot.
- `status` never deletes `.restore` records: a crashed instance depends on its record until it is
  restored.

## Watchdog

On by default: one process for the home (the same binary, started with an internal flag; no public
subcommand; about 2 to 3 MB of memory whatever the number of instances). It turns "an instance
died, and nobody serves its port until someone notices" into a short gap. The keys are in
[settings-json.md](settings-json.md#watchdog-and-the-watchdog_-keys). It runs on Windows and Linux,
not on macOS.

**Identity.** Whether a process is still "the same one" is decided by pid plus process start time,
not by the binary's file name, so an instance running from a renamed binary (such as the release
asset `aproxy-<target>`) is watched too. Instances record their start time in the registry
(`process_start`). Instances from alpha builds have none: the watchdog does not adopt such an
instance when it hangs, and `--force` on it needs confirmation over the pipe.

**What it notices and does:**

- **Process death** (crash, kill, power loss): the watchdog learns of a death without polling on
  Windows, and within about a second on Linux, but it acts only at its next scan, up to
  `watchdog_heartbeat_secs` (30 s) later. It then checks `.restore`: if the record is there, the
  instance crashed and is started again; if not, it exited gracefully and is no longer watched. A
  failed respawn is retried with backoff (1 s, 2 s, 4 s … up to 300 s). When the respawned instance
  lands on another port, the old port's records are removed and the new port is watched.
- **Hang** (process alive, runtime stuck): each instance writes a heartbeat every 10 s to shared
  memory (`aproxy-heart-<port>`). At each scan the watchdog checks it; a stale heartbeat **and** no
  answer to pings over the pipe means hung, and the process is killed and respawned the same way.
- **Crash loop:** after `watchdog_max_restarts` (default 5) failed respawns in a row it gives up,
  says so in startup.log, and keeps `.restore` for `aproxy restore`.
- **One watchdog only:** `<home>/run/watchdog.claim` records the watchdog's pid, start time and
  heartbeat. Concurrent starts are settled by an atomic takeover of that file; when several
  instances notice the watchdog is missing at once, the one with the lowest pid starts it. A reused
  pid is caught by the start time.
- **Mutual care:** a watchdog crash does not affect instances. Each instance checks every 5 minutes
  and starts a watchdog if none is there (logging `看护者缺席，已由守护补种（选举胜出者）`, "watchdog
  missing; started by an instance"), and `aproxy start` does the same.
- **Idle exit:** when no instance is left, it waits `watchdog_idle_exit_secs` (default 300 s), then
  exits and removes its claim file.

Limits: a dead process takes its in-flight requests with it (clients see a connection reset), and
clients must resend them after the respawn. The watchdog prevents the port from staying dead, not
the loss of what was in flight; clients that retry on their own (Claude Code and the like) see a
pause. After replacing the binary by hand, restart the watchdog too, or it keeps respawning
instances from the old binary. `status` does not show the watchdog; see
[troubleshooting.md](troubleshooting.md).

## During aproxy install

While `aproxy install` restarts instances one by one, the instance being replaced is told so over
its pipe and `status` shows it as `二进制更换中` ("binary being replaced"):

- It can be stopped and started on the new binary at any moment, within seconds.
- **Do not stop or kill it from outside** during that window; that fights the installer.
- The watchdog adapts: an instance death in that window is rechecked 5 times 3 s for the instance
  to return (a restart by the installer looks like that) before it respawns anything. A hung
  installer is resumed by the watchdog. The instances' own watchdog self-check is held back, so an
  old watchdog does not bring old binaries back.
- An instance that never acknowledges the replacement (an alpha build, or a fault) is restarted
  first, which also moves it to the installer's version. If that keeps failing, the install aborts
  and names the instance. **It never kills instances.** Stop that instance, then install again.
- An instance that fails to start on the new binary is started again on the old one, and the rolling
  restart stops; [commands.md, "install / upgrade"](commands.md#install--upgrade) has the details.
- The old binary is kept for that rollback: `bin/aproxy.old.exe` on Windows (also the fallback of
  the launcher script), `bin/aproxy.old` on Unix (a hard link or copy made before the swap). The
  clean-up at the end deletes it; on Windows, if a running process still locks it, at the next
  install.

**Skill documents** are updated alongside the binary, in parallel, into `<home>/skills/` (aproxy-cli
and aproxy-format, from one package of the same tag). It is optional: a failed download is retried
and then given up, and the install still succeeds. The sub-state is the `skill` field of
`install.state`; `--continue` does not retry a failed skill update. Installing into an agent's skill
directory (such as `~/.claude/skills/`) is left to the user or the agent: 0.1.0 never touches agent
directories.

**Two proxies, never confused:**

- the request proxy, config.toml's `proxy`: upstream API traffic;
- the download proxy, settings.json's `download_proxy` or `install --download-proxy`: only the
  install's downloads (binary and skills).

Without either, install uses the environment's proxy (`HTTPS_PROXY` and the like). Credentials in
URLs are masked in messages, as in `config --show`.
