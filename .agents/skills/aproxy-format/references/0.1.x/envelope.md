# The 0.1.x envelope protocol

The wire format between aProxy 0.1.x and a transformer program, for any language. Part of the
0.1.x references; [overview.md](overview.md) lists the other parts.

An envelope is one line of JSON. aProxy writes one line to the program's stdin; the program writes
one line back to stdout. The request side and the response side use the same shape with different
rules per field.

## Contents

- [Fields](#fields)
- [Required fields and types](#required-fields-and-types)
- [Serialization](#serialization)
- [Lines and encoding](#lines-and-encoding)
- [Sample lines](#sample-lines)
- [Field details](#field-details)
- [Security](#security)

## Fields

| Field | Type | Request side, in | Request side, out | Response side, in | Response side, out |
|---|---|---|---|---|---|
| `url` | string | the upstream URL aProxy computed | **may change** (absent = keep) | the final upstream URL of the request side | ignored |
| `method` | string | `"POST"` and the like | may change (absent = keep) | **absent: this is how the response side is recognized** | ignored |
| `headers` | object | header table, lowercase names | **replaces the whole table** | header table | **replaces the whole table** |
| `body` | string | the body as UTF-8 text | the new body as text | same | same |
| `body_b64` | string | the body in base64 when it is not UTF-8 | same, for binary output | same | same |
| `worker_id` | integer | pool slot (always 0 in spawn mode) | ignored | same | ignored |
| `extra` | string | the transformer's `extra`, unchanged | need not be returned | same | need not be returned |
| `error` | string | never present | **why this request failed** (exit 0) | never present | same |

## Required fields and types

A violation makes aProxy fail to parse the reply, and the request side answers 502.

| Field | aProxy sends | The program returns |
|---|---|---|
| `headers` | always (possibly `{}`) | **required** (possibly `{}`) |
| `worker_id` | always (integer ≥ 0) | optional; if present, an integer from 0 to 4294967295 |
| `extra` | always (string, possibly `""`) | optional; if present, a string |
| `url`, `method`, `body`, `body_b64`, `error` | the key is absent when there is no value | optional; `null` means the same as absent |

The most common failure is a reply like `{"body": "..."}`: without `headers` it does not parse,
the request side answers 502, and the log says
`信封 JSON 解析失败: missing field `headers`` ("envelope JSON failed to parse").

The second most common one is the opposite: `{"headers": {}, "body": "..."}` parses, but the empty
table **replaces** every header, so the request goes out without `content-type`, without
credentials, without anything. Return the headers you received when you do not mean to change
them; the simplest correct program edits the envelope it read and writes it back. `{"headers": {}}`
is right only next to an `error`, where aProxy ignores everything else.

## Serialization

- **Absent means no key.** An optional field without a value is left out of the line aProxy
  writes, never written as `null`. Parse every optional key as possibly missing. In replies both
  forms are fine.
- **Unknown keys are ignored.** Extra keys in a reply (debug fields, internal state) are dropped
  silently and go nowhere.
- **Types are strict.** `worker_id` must be a non-negative integer (a negative number, a fraction or a
  string fails); `extra` must be a string; header names and values must be strings.
- **`body` and `body_b64` exclude each other.** Both present is an error, on either side.
- **An `error` wins.** When `error` is not empty, aProxy reads only its text and ignores the rest
  of the reply; `{"headers": {}, "error": "..."}` is enough.

`body_b64` uses the **standard** alphabet (`A-Z a-z 0-9 + /`) **with `=` padding** and no line
breaks:

- Python: `base64.b64encode` / `base64.b64decode` (not `urlsafe_b64encode`).
- Go: `base64.StdEncoding` (not `URLEncoding` or the `Raw` variants).
- Node: `Buffer.from(b64, "base64")` / `buf.toString("base64")`.
- MIME-style line breaks every 76 characters make decoding fail.

## Lines and encoding

- A line is one compact JSON value followed by `\n` (no `\r`). JSON string escaping keeps newlines
  inside the body from breaking the line; do not escape again on top of it.
- **Exactly one reply line per request.** The envelope has no sequence number: aProxy pairs the
  Nth line a worker writes with the Nth request it gave it. Any extra line (a log line on stdout,
  `jq` without `-c`, output while idle) is a protocol error. The worker is removed, and the request
  gets a 502 whose text starts `format 输出违反信封协议:` ("format output breaks the envelope
  protocol"). Write logs to stderr, which aProxy discards.
- UTF-8 throughout, no BOM. Non-ASCII characters may be written as they are; aProxy does not escape
  them as `\uXXXX`, and a program need not either. **On Windows**, a scripting language's stdout
  may default to the system code page (GBK and the like). Set it to UTF-8 explicitly
  ([guide.md](guide.md) has the line for Python), or non-ASCII text is garbled or raises an
  encoding error.

## Sample lines

Request side, as aProxy sends it (wrapped here for reading; the real line is one line):

```json
{
  "url": "https://api.anthropic.com/v1/messages",
  "method": "POST",
  "headers": {
    "content-type": "application/json",
    "authorization": "Bearer sk-client-value",
    "x-api-key": "sk-client-value"
  },
  "body": "{\"model\":\"claude-3\",\"messages\":[...],\"max_tokens\":100}",
  "worker_id": 2,
  "extra": "~/.aproxy/agg.toml"
}
```

Response side: no `method`, and `url` is the final upstream URL of the request side.

```json
{
  "url": "https://api.anthropic.com/v1/messages",
  "headers": {"content-type": "application/json"},
  "body": "{\"role\":\"assistant\",\"content\":[...]}",
  "worker_id": 0,
  "extra": "~/.aproxy/agg.toml"
}
```

A successful reply returns what changed; anything left out stays as it was:

```json
{"url": "https://relay.example.com/v1/chat/completions", "method": "POST", "headers": {"content-type": "application/json", "authorization": "Bearer sk-relay-1"}, "body": "{...}"}
```

A failure, with exit code 0:

```json
{"headers": {}, "error": "model gpt-nope matches no channel"}
```

## Field details

### body and body_b64

Exclusive. Both absent means an empty body. aProxy sends `body_b64` when the body is not valid
UTF-8 (a multipart upload, for example). Do the same in replies: binary output goes in `body_b64`.

### headers

- Names are lowercase (`authorization`, `x-api-key`).
- **The returned table replaces the whole set**: it is exactly what goes upstream (request side) or
  back to the client (response side). To remove a header, leave it out.
- Hop-by-hop headers (`connection`, `transfer-encoding`, `host` and the like) and `content-length`
  are removed before the envelope is written; returning them has no effect.
- Of a header with several values (several `set-cookie`, for example) only the first enters the
  envelope, and aProxy logs a warning. LLM API requests have no such headers.
- aProxy does not remove credentials from response-side headers. If the request side put an upstream
  key into the headers, build a clean table on the response side (the official binary does).

### url on the request side

Changing it moves the request to another host or path, the core of protocol conversion: for example
from `https://api.anthropic.com/v1/messages` to `https://relay.example.com/v1/chat/completions`.
Absent keeps the URL aProxy computed.

### url on the response side

The URL the request side finally sent the request to, after any rewrite. The request and response
transformers are different processes with no shared state, so this URL is the only way to tell
which channel a response came from. The official binary routes the response back by it.

### error

```json
{"headers": {}, "error": "model matches no channel"}
```

An `error` reply, with exit code **0**, fails this one request. On the request side the client gets
a 502 containing `format 报告转换失败: <your text>` and nothing goes upstream; on the response side
the client gets the upstream's original response.

### worker_id

The worker's slot in a persistent pool (0 to `pool_max` − 1); always 0 in spawn mode. A rotating
program can start its key index at `worker_id % number_of_keys`, so the workers of one pool do not
all begin with the same key.

### extra

The transformer's `extra` from config.toml, unchanged, in whatever format the program expects. The
official binary reads it as the path of its routing config. aProxy does not expand `~` in it.

## Security

- **The envelope carries the client's credentials.** `headers` holds the `authorization`,
  `x-api-key` and other values the client sent. Never write them to a log, and never send them
  anywhere but the envelope's `url`. When the request side rewrites a credential header, remove the
  old value before writing the channel's.
- **The response side's header table goes straight to the client.** If the request side put a real
  upstream key into the headers, rebuild a clean table on the response side. The official binary
  removes `authorization`, `x-api-key`, `cookie` and `proxy-authorization`.
- **Heartbeat path:** when the request is on aProxy's heartbeat path, the response head has already
  gone out with the placeholder, so header changes from the response side have no effect there; only
  the body is used.
