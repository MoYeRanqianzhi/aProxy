# aProxy 0.1.x config.toml

Every key of a 0.1.0 instance config, its type, default and meaning. Part of the 0.1.x references;
[overview.md](overview.md) lists the other parts.

The default config is `<home>/config.toml`. Each instance can have its own file, chosen with
`--config` or an alias. Every key may be left out and then takes its default. Seven keys fall back
to a global default in settings.json first (see [Precedence](#precedence)).

## Contents

- [Example](#example)
- [All keys](#all-keys)
- [Precedence](#precedence)
- [What each key does](#what-each-key-does)
- [Checks at start](#checks-at-start)
- [Normalization](#normalization)

## Example

```toml
base_url = "https://api.anthropic.com"   # required: the only key without a default
listen_addr = "127.0.0.1:12345"
# api_key = "sk-..."
# extra_headers = { "x-custom" = "v" }
# override_headers = { "user-agent" = "my-agent/1.0" }
# keepalive_interval_secs = 15
# keepalive_trigger = "any"
# proxy = "http://127.0.0.1:7890"
# proxy_username = "u"
# proxy_password = "p"
# max_retry_backoff_secs = 320
# spool_limit_mb = 256
# connect_timeout_secs = 30
# read_timeout_secs = 300
# max_body_mb = 128
# disk_cache = true
# forward_only = false
# bounded_retry_paths = [ '/v1/messages/count_tokens' ]
# log_file = "D:/aproxy-logs/inst-a.log"
# allowed_hosts = ["myproxy.local"]
# allowed_origins = ["http://localhost:5173"]
# request_transform = { command = "~/.aproxy/bin/aproxy-format", args = ["run"], mode = "persistent", extra = "~/.aproxy/agg.toml" }
# response_transform = { command = "~/.aproxy/bin/aproxy-format", args = ["run"], mode = "persistent", extra = "~/.aproxy/agg.toml" }
```

## All keys

| Key | Type | Default | Meaning |
|---|---|---|---|
| `base_url` | string | none, required | Upstream API base URL; a trailing `/` is removed |
| `listen_addr` | string | `"127.0.0.1:12345"` | Local listen address; must include the port |
| `api_key` | string | none | Credential injected into every request, as both `Authorization: Bearer` and `x-api-key` |
| `extra_headers` | table | empty | Headers added only when the request lacks them (names compared case-insensitively) |
| `override_headers` | table | empty | Headers that always replace the request's own |
| `keepalive_interval_secs` | integer | 15 | Seconds between SSE heartbeats, and the longest wait before a placeholder response head is sent; 0 turns heartbeats off |
| `keepalive_trigger` | string | settings.json, else `"any"` | Which requests get heartbeats: `"accept"`, `"body_stream"` or `"any"` |
| `proxy` | string | none | Outbound proxy for upstream traffic: `http`, `https`, `socks4`, `socks4a`, `socks5`, `socks5h` |
| `proxy_username` | string | none | Proxy user name; wins over one embedded in the URL |
| `proxy_password` | string | none | Proxy password; wins over one embedded in the URL |
| `max_retry_backoff_secs` | integer | 320 | Cap of the exponential retry backoff; 0 retries at once every time |
| `spool_limit_mb` | integer | 256 | Largest upstream response aProxy buffers, in MB; a larger one fails without retry |
| `connect_timeout_secs` | integer | 30 | Timeout for connecting to the upstream; 0 = none |
| `read_timeout_secs` | integer | 300 | Longest gap between two reads from the upstream, the wait for the first byte included; 0 = none |
| `max_body_mb` | integer | settings.json, else 128 | Largest request body, in MB; a larger one gets 413; 0 = no limit |
| `disk_cache` | boolean | settings.json, else `true` | Spill bodies over 1 MiB to disk instead of memory |
| `forward_only` | boolean | settings.json, else `false` | Stream requests and responses straight through: no retries, buffering or heartbeats |
| `bounded_retry_paths` | array of strings | settings.json, else empty | Regular expressions; a matching request passes its failure through after 3 attempts |
| `log_file` | string | none (random name) | The instance's log file |
| `allowed_hosts` | array of strings | settings.json, else empty | Extra host names the inbound `Host` check accepts; `"*"` turns the check off |
| `allowed_origins` | array of strings | settings.json, else empty | Origins accepted from browser-like clients; every other `Origin` gets 403; `"*"` turns the check off |
| `request_transform` | table | none | Hand each request to a transformer program; a failure is a 502 without retry |
| `response_transform` | table | none | Hand each successful response to a transformer program; a failure passes the original through |

0.1.0 also reads `upstream_url` as another name for `base_url`, and writes `base_url` when it saves
the file. Keys 0.1.0 does not know are ignored without a warning, so a typo in a key name silently
leaves its default in place. Check with `aproxy config --show`.

## Precedence

For `max_body_mb`, `disk_cache`, `forward_only`, `bounded_retry_paths`, `allowed_hosts`,
`allowed_origins` and `keepalive_trigger`:

```
value in config.toml  >  value in settings.json  >  built-in default (128 / true / false / [] / [] / [] / "any")
```

Every other key: value in config.toml, else the built-in default. `aproxy config --show` marks the
values that come from settings.json.

`allowed_hosts = []` or `allowed_origins = []` in config.toml counts as a value and means the
built-in policy. Use it to undo a global list from settings.json for one instance.

## What each key does

### base_url

Where requests go: `<base_url>/<original path>?<original query>`, with path and query passed through
unchanged. It must start with `http://` or `https://` (any case) and must not contain `?` or `#`,
which would break the joined URL.

### listen_addr

The address the instance listens on. It must include a port; a missing or invalid port is reported
at start, not mistaken for a port in use. The default binds 127.0.0.1 only, so the LAN cannot
reach it. Port 0 lets the system choose (`status` shows the result). Instances are told apart by
port, so each needs its own.

On an address other than loopback, `start`, startup.log and `doctor` warn, more strongly when
`api_key` is set: anyone who can reach the port can spend that key. The start goes ahead.

### api_key

Replaces `Authorization` with `Bearer <api_key>` in every forwarded request, and `x-api-key` with
the same value. Anthropic-style upstreams read the raw key from `x-api-key`, and replacing only
`Authorization` would leak the client's own `x-api-key` upstream. Use it when the client cannot
send the right credential itself. It behaves exactly like an `override_headers` entry for
`Authorization`. An empty or blank value counts as unset.

### extra_headers and override_headers

Inline tables of string to string:

```toml
extra_headers = { "x-title" = "my-app", "http-referer" = "https://example.com" }
override_headers = { "user-agent" = "my-agent/1.0" }
```

- `extra_headers` adds a header only when the request does not carry it (name compared
  case-insensitively). Use it for defaults.
- `override_headers` always replaces the header, the client's `Authorization` included.
- Names are trimmed; an empty name is dropped; of two names equal after trimming, the first wins.

### keepalive_interval_secs and keepalive_trigger

Requests that qualify for keepalive get a response head early and then an SSE comment line
(`: keepalive`) every `keepalive_interval_secs`. This covers every wait: for the first byte, while
the upstream works, while its stream is buffered, and during backoff. The body is still replayed
only once it is complete and has passed the checks, so data from failed attempts never reaches the
client. [behaviors.md, "Heartbeats"](behaviors.md#heartbeats) has the details.

A request qualifies when `keepalive_interval_secs` is above 0, `forward_only` is off, and
`keepalive_trigger` matches:

- `"accept"`: the client's `Accept` header contains `text/event-stream`.
- `"body_stream"`: the client's request body is a JSON object with top-level `"stream": true`.
- `"any"` (the default): either. Claude Code's streaming requests send
  `Accept: application/json` with `"stream": true` in the body, so `"accept"` alone gives them no
  heartbeats.

Only these lowercase spellings are valid. An invalid value in config.toml stops the start; one in
settings.json is reported by `doctor` and stops every instance that relies on it. The decision is
made on the client's request, before any `request_transform` runs. There is no setter for
`keepalive_trigger` (`config --keepalive-secs` sets only the interval).

Qualifying requests go upstream with `accept-encoding: identity`: plain-text heartbeats inside a
compressed stream would break the client's decompression. This is a deliberate exception to
passing headers through. Requests that do not qualify are not changed.

A streaming response that is not SSE, such as Ollama's NDJSON with `"stream": true`: when the
upstream answers 2xx with a non-SSE head, no placeholder head is sent for that attempt, and a
success passes through unchanged. If such an upstream often needs retries, the placeholder SSE head
sent meanwhile would wrap the eventual non-SSE body. Set `keepalive_trigger = "accept"` for that
instance.

Requests without heartbeats: plain requests with `"stream": false` (there is no stream to put a
heartbeat in, so the first byte arrives only when the whole answer is ready, and the client needs a
long enough timeout), any request on a `forward_only` instance, and every request when
`keepalive_interval_secs = 0`.

### proxy, proxy_username, proxy_password

The outbound proxy for upstream traffic. Without `proxy`, the system or environment proxy applies;
with it, traffic goes only through that proxy. The URL may embed `user:pass@`; explicit
`proxy_username` / `proxy_password` win over it. A user name or password without `proxy` is an
error. `config --clear-proxy` clears all three.

### max_retry_backoff_secs

Retries wait 5 s, 10 s, 20 s and so on, doubling up to this cap, then keep retrying at the cap.
`0` retries at once every time: useful with an upstream that recovers fast, but it hammers an
upstream that keeps failing.

### spool_limit_mb

The largest upstream response aProxy buffers. A larger response fails for good, since a retry would
exceed the limit again. The client gets a 502 and none of the response; what was buffered is
discarded. If the request had already received a placeholder head on the heartbeat path (status
already sent), it ends with an `event: error` whose `error.type` is `proxy_spool_limit` instead.
Raise it to pass very large files such as model downloads.

### connect_timeout_secs and read_timeout_secs

- `connect_timeout_secs`: connecting to the upstream, TCP and TLS.
- `read_timeout_secs`: the longest gap between two reads, which also limits the wait for the first
  byte. Raise it for upstreams that queue long; too low a value turns a slow but healthy upstream
  into an endless retry loop.
- `0` disables either. Both concern only the upstream side; the client keeps its own timeouts.

### max_body_mb

The largest request body. A larger one gets 413 with
`请求体超出上限（<limit>），可在 settings.json 的 max_body_mb 或 config.toml 的 max_body_mb 调整`
("request body over the limit; adjust max_body_mb") and is not forwarded. `0` removes the limit, at
the price of memory and disk use growing with load. Long conversations with images can reach tens
of MB; the default 128 covers them.

### disk_cache

When on (the default), request bodies and upstream responses larger than 1 MiB are written to
`<home>/spool/<port>/*.spooltmp`. Retries and replay read them back as streams, so memory no longer
grows with body size, and on an SSD throughput is the same as in memory. The files are removed when
the request ends, when replay finishes, and when the instance starts. A failed disk write fails that
request (502, or an SSE error event) rather than piling the body up in memory. Off keeps everything
in memory; bodies under 1 MiB are in memory either way.

### forward_only

Off by default. On, the instance gives up retrying, aProxy's main guarantee, in exchange for true
streaming: the request body goes upstream as it arrives and the response comes back as it arrives,
with no buffering, retries, spooling or heartbeats. Turn it on only when the upstream is reliable
and the client handles upstream errors and cut streams itself.

- `max_body_mb` still applies, counted while streaming: over the limit, the upstream request is cut
  and the client gets 413. It is the only limit left.
- `disk_cache`, `spool_limit_mb`, `keepalive_interval_secs`, `max_retry_backoff_secs` have no
  effect.
- An upstream failure gets a 502 with the cause, without retry; it shows as the last error in
  `status`.
- A response stream cut midway is cut for the client too. aProxy adds no bytes and logs a warning
  with the byte count forwarded.
- A 200 that carries an error JSON is no longer treated as a failure.
- The response keeps the upstream's `content-length`, since the bytes are unchanged. The request
  goes upstream `chunked`, without a length.
- Cannot be combined with `request_transform` / `response_transform` (the start fails), because
  transformers need the whole body.

### bounded_retry_paths

An array of regular expressions, empty by default (the feature is off). A matching request is
retried after failures that got an upstream response for its first two attempts. From the third
attempt on, the first such failure is passed to the client unchanged and retrying stops. A
deterministic 404 therefore costs exactly 3 attempts, and the first two retries do not wait. Network
errors are still retried without limit.

Some upstreams always fail certain endpoints; aggregators and mirrors that do not implement a helper
endpoint the client uses are the common case. Retrying such a request forever means the client never
gets an answer. Which endpoints these are depends entirely on the upstream, so aProxy ships none;
configure them for the upstream in use.

How a pattern matches:

- Each pattern is matched against the whole `path?query` of the request and is anchored at both
  ends. A plain path without metacharacters is an exact match:
  `"/v1/messages/count_tokens"` matches only that path without a query.
- A query must be written in the pattern. `?` is a metacharacter, so write `\?`, preferably in a
  single-quoted TOML string so the backslash needs no escaping:
  `'/v1/messages/count_tokens\?beta=true'`.
- It matches the request target as received, percent-encoding included, case-sensitively. A space
  in a query is `%20`; a literal space in the pattern does not match it.
- `$` and `^` are anchors. Write `\$` or `\^` for those characters in a query. A wrong pattern
  passes the check and simply never matches.
- Wildcards use regex syntax: `'/v1/messages/count_tokens\?.*'` matches that path with any query;
  `"/v1/messages/.*"` matches everything under `/v1/messages/`.
- An invalid regular expression stops the start, with the pattern in the message.

```toml
# Pass count_tokens failures through after 3 attempts. In single quotes \ needs no doubling.
bounded_retry_paths = [
  '/v1/messages/count_tokens',
  '/v1/messages/count_tokens\?.*',
]
```

Logs mask query values (`?beta=true` shows as `?beta=***`). Matching still uses the real query, so
write the pattern from what the client sends, not from the log.

On the heartbeat path the same limit applies. When the response head has not been sent yet (fast
failures, the usual case), the real failure response is passed through. When a slow failure let the
heartbeat send a placeholder head first, the request ends with an SSE `event: error`, because the
real status can no longer be sent.

When Claude Code on an unofficial API (an aggregator or mirror) hangs on `/compact` and finally
times out, the upstream most likely lacks `POST /v1/messages/count_tokens`. Its 404 is retried
forever. Add the path as above and restart: `/compact` works again. Treat the same problem with
other clients and endpoints the same way.

### allowed_hosts and allowed_origins

Arrays of strings, empty by default (the built-in policy). aProxy adds the upstream credential to
every request it forwards, and any web page open in a local browser can send requests to
`127.0.0.1`. These two checks keep web pages from spending the user's quota through the proxy. CLI
clients such as Claude Code send no `Origin` and use `127.0.0.1:<port>` as `Host`, so they pass.

- **Host check** (`allowed_hosts`, against DNS rebinding). It applies when the instance listens on
  a loopback address (127.0.0.0/8, `::1`, `localhost`) or when `allowed_hosts` is not empty. It
  accepts `localhost`, `127.0.0.1`, `[::1]`, the host part of the listen address (except wildcard
  addresses such as `0.0.0.0` and `[::]`), and the listed names: the list adds to these, it does not
  replace them. Ports are ignored on both sides, and case does not matter. On a non-loopback address
  with an empty list there is no Host check, because LAN and container clients send all kinds of
  `Host` values.
- **Origin check** (`allowed_origins`). A request with an `Origin` header (only browsers and
  Electron or WebView apps send one) is refused unless the origin matches an entry exactly,
  ignoring case and a trailing `/`. Write it as the browser sends it, such as
  `"http://localhost:5173"`. It applies whatever the listen address.
- `"*"` in either list turns that check off. An empty list `[]` means the built-in policy, not
  "refuse all" or "allow all".
- A refused request gets **403** locally. The body names the key to change and how, for example
  `若这是你信任的客户端，请把该主机名（不含端口）加入 config.toml 的 allowed_hosts` ("if you trust
  this client, add the host name, without the port, to allowed_hosts"). The instance logs a warning
  such as `入站请求被拒绝：Origin 不在 allowed_origins 白名单（未转发上游）` ("inbound request refused:
  Origin not in allowed_origins; not forwarded"). The request is never forwarded, gets no `api_key`,
  is not retried and is not counted.
- Electron and browser clients (Cherry Studio, Open WebUI and the like) need their origin in
  `allowed_origins`, or every request gets 403.

```toml
allowed_hosts = ["myproxy.local"]            # a container reaches the proxy as myproxy.local
allowed_origins = ["http://localhost:5173"]  # a local web page or Electron client
```

### log_file

The instance's log file. Without it, the log goes to `<home>/logs/` under a random name made of a hex
timestamp and the pid, such as `19ac3f2e8b5d-1a2b.log`. Each start, restarts and restores included,
writes a new file, so the log survives a port change. The name does not contain the port: ask the
instance for it with `aproxy status` or `aproxy logs`.

- `--log-file` wins over `log_file`, for that run only.
- `~` is expanded. A relative path resolves against the working directory of the process that
  started the instance, so use an absolute path.
- The instance creates the file and its directory. Log rotation (settings.json's `log_rotate_mb`)
  applies to it too.
- There is no global default in settings.json.

### request_transform and response_transform

Tables, absent by default. They hand the whole request, or the whole successful response, to an
external transformer program as one JSON line and take its rewritten version back. That is how
protocol conversion (OpenAI to Anthropic and back), key rotation and multi-channel routing work.
aProxy has no transformer built in. The aproxy-format skill's `references/0.1.x/` covers the
program side: the envelope protocol, writing a program, and the official `aproxy-format` binary
of that line.

```toml
request_transform  = { command = "~/.aproxy/bin/aproxy-format", args = ["run"], mode = "persistent", extra = "~/.aproxy/agg.toml" }
response_transform = { command = "~/.aproxy/bin/aproxy-format", args = ["run"], mode = "persistent", extra = "~/.aproxy/agg.toml" }
```

| Key | Type | Default | Meaning |
|---|---|---|---|
| `command` | string | required | The program. It is run directly with its arguments, not through a shell. aProxy expands a leading `~/`. |
| `args` | array of strings | `[]` | Its arguments, such as `["run"]` for the official binary |
| `mode` | string | `"spawn"` | `"spawn"`: a new process per request. `"persistent"`: a pool of processes that loop over lines; required for any program that keeps state such as a rotation counter |
| `pool_max` | integer | 4 | Most workers in a persistent pool; more requests wait. 0 stops the start |
| `idle_timeout_secs` | integer | 300 | Seconds before an idle persistent worker is retired; 0 = never |
| `timeout_secs` | integer | 30 | Most seconds per transformation; 0 = none. A worker that runs over is killed |
| `extra` | string | none | Passed into every envelope unchanged, for the program to interpret. aProxy does not expand `~` in it |

Write `command` and any path in `extra` with `~/` or as absolute paths. The instance's working
directory depends on who started it from where, so relative paths break when it is started
another way. The official binary reads its routing config from `extra`, so give the response side
the same `extra` as the request side.

How they behave:

- **The two sides fail differently.** A failed request transformation (crash, timeout, an `error`
  line from the program, output that breaks the envelope protocol) gives the client a 502 with the
  cause, and the request is not sent upstream and not retried. A failed response transformation
  passes the upstream's original response through and logs a warning: the response is already
  there, and delivering it matters more.
- **One retry inside the pool.** When a persistent pool hands out a worker that died while idle
  (it fails before producing any output), the pool retries once with a new worker. A 502 with
  `format 进程意外退出且无输出` ("format process exited unexpectedly without output") therefore means
  the new worker died too: the program cannot start at all. An `error` line, a protocol violation
  or a timeout is never retried.
- **Exactly one valid envelope line per request.** An extra line on stdout (a log line, a banner,
  `jq` without `-c`), invalid UTF-8 or JSON, or both `body` and `body_b64` count as a protocol error.
  The worker is removed and the request gets a 502 containing `format 输出违反信封协议`
  ("format output breaks the envelope protocol"). aProxy discards the program's stderr; to keep
  diagnostics, have the program write its own file.
- **Keys rotate between requests, not between retries.** A request is transformed once, and
  every retry resends that result, with the same key.
- **No heartbeats while a transformer runs.** A slow program can leave a client without a single
  byte for that long; keep `timeout_secs` well below the client's own timeout.
- The request is transformed once its body is fully buffered, and the result is resent on every
  retry. The response is transformed after it is judged a success and before it is replayed. An SSE
  response is handed over whole, as text. The official binary converts between protocols only for
  non-streaming responses: a cross-protocol SSE response fails on the response side and the
  upstream's stream passes through, which the client cannot parse. Same-protocol SSE passes through
  unchanged.
- A failure passed through by `bounded_retry_paths` skips the response transformer.
- The two keys are independent: with only `request_transform`, responses come back untransformed.
- Config file only: no settings.json default, no setter.

## Checks at start

An instance does not start when a check fails; the message names the file and the fix.

1. `base_url` is not empty, starts with `http://` or `https://`, and contains no `?` or `#`.
2. `proxy`, if set, parses as a URL with a supported scheme and a host.
3. `proxy_username` or `proxy_password` requires `proxy`.
4. Every `bounded_retry_paths` entry compiles as a regular expression.
5. `keepalive_trigger` is one of the three values.
6. A transformer has a non-empty `command`, `pool_max` of at least 1 in persistent mode, and is not
   combined with `forward_only`
   (`forward_only 与外部转换器互斥：forward_only 不缓冲请求体，转换器需要全量 body（两者只能留一个）`,
   "forward_only and transformers exclude each other; keep one").

## Normalization

Applied when the file is loaded, and again when it is saved:

- The trailing `/` of `base_url` is removed.
- `api_key`, `proxy`, `proxy_username` and `proxy_password` are trimmed; blank counts as unset.
- Header names and values are trimmed; empty names are dropped; of duplicate names the first wins.
- A transformer's `command` is trimmed; blank means the transformer is not set.
