# 0.1.x examples

Complete small programs, and the official `aproxy-format` 0.1.x binary with its routing config. Part
of the 0.1.x references; [overview.md](overview.md) lists the other parts.

## Contents

- [Rotating keys (bash and jq)](#rotating-keys-bash-and-jq)
- [Converting a request between protocols (Python)](#converting-a-request-between-protocols-python)
- [The official aproxy-format binary](#the-official-aproxy-format-binary)
- [Rewriting responses (Python)](#rewriting-responses-python)

## Rotating keys (bash and jq)

Rotating several keys of one upstream only means rewriting `authorization`:

```bash
#!/usr/bin/env bash
# rotate.sh: extra is {"keys":["sk-a","sk-b","sk-c"]}
n=0
while IFS= read -r line; do
  # jq needs -c: its default pretty-printing writes several lines and breaks the one-line rule.
  count=$(printf '%s' "$line" | jq -r '(.extra | fromjson).keys | length')
  key=$(printf '%s' "$line" | jq -rc --argjson i "$n" '(.extra | fromjson).keys[$i] // empty')
  printf '%s' "$line" | jq -c --arg k "Bearer $key" '.headers.authorization = $k | del(.extra)'
  n=$(( (n + 1) % count ))
done
```

```toml
request_transform = { command = "bash", args = ["/abs/path/rotate.sh"], mode = "persistent", extra = '{"keys":["sk-a","sk-b","sk-c"]}' }
```

In spawn mode each request starts a new process whose counter is 0, so it would always use the first
key; rotation needs `mode = "persistent"`. Each worker of the pool counts on its own; offset by
`worker_id` to spread keys evenly ([guide.md](guide.md#techniques)).

## Converting a request between protocols (Python)

The `process` function of the [Python template](guide.md#templates), turning an Anthropic Messages
request into an OpenAI Chat request:

```python
def process(env):
    import json
    req = json.loads(env.get("body") or "{}")
    out = {
        "model": "gpt-4o",                                   # or look it up in a table
        "messages": [{"role": m["role"], "content": m["content"]}
                     for m in req.get("messages", []) if m["role"] != "system"],
    }
    if req.get("system"):
        out["messages"].insert(0, {"role": "system", "content": req["system"]})
    if req.get("max_tokens"):
        out["max_tokens"] = req["max_tokens"]
    env["url"] = "https://api.openai.com/v1/chat/completions"
    # A fresh table on purpose: the client's Anthropic credentials must not reach OpenAI.
    env["headers"] = {"content-type": "application/json",
                      "authorization": "Bearer " + env["extra"]}  # the key comes from extra
    env["body"] = json.dumps(out)
    return env
```

This handles plain text messages only. For a complete conversion, non-streaming, use the official
binary below or a conversion library. The official binary does not convert SSE between protocols
either: a streaming request needs a channel of the client's own protocol.

## The official aproxy-format binary

`aproxy-format` 0.1.x (tags `format-v0.1.0`, `format-v0.1.1`) converts between `anthropic_messages`,
`openai_chat` and `openai_responses`, rotates keys, and routes models to channels. Use 0.1.1, which
has the safer `client_format = "auto"` described below.

Install it in one of two ways:

- Download the asset `aproxy-format-<target>[-v3][.exe]` and its `.sha256` from the
  `format-v0.1.1` GitHub release, check the hash, and put it at `~/.aproxy/bin/aproxy-format`.
- Or run `npm i -g @meowo/aproxy-format@0.1.1`, which puts it on PATH.

Pin the version: releases from 0.2 on speak format protocol 1 and do not work with aProxy 0.1.x.

The routing config, for example `~/.aproxy/agg.toml`:

```toml
client_format = "anthropic_messages"   # required: the protocol clients speak, or "auto"

[models]                               # optional: client model name → upstream model name
"claude-sonnet" = "claude-sonnet-4-5"

[[channel]]
name = "official"
format = "anthropic_messages"          # the channel's protocol
url = "https://api.anthropic.com/v1/messages"   # the full endpoint (see preserve_path)
keys = ["sk-ant-1", "sk-ant-2"]
strategy = "weighted"                  # "round_robin" (default) or "weighted"
weights = [1, 1]                       # with "weighted": one positive weight per key
# models = ["claude-*"]                # model name globs this channel serves; absent = all
# preserve_path = false                # true: append the request's path and query to url

[[channel]]
name = "relay"
format = "openai_chat"
url = "https://relay.example.com/v1/chat/completions"
keys = ["sk-relay-1"]
```

- `client_format` is required. `"auto"` detects each request's protocol from its body. In 0.1.1
  `"auto"` allows only channels of the detected protocol: a request routed to a channel of another
  protocol fails on the request side with
  `client_format = "auto" 只支持同协议：…` ("auto supports the same protocol only"), before anything
  is sent upstream. The response side cannot know the client's protocol, so it could not convert
  the answer back. Detection is a heuristic, too: an Anthropic request without `system` looks like
  OpenAI Chat. **Set `client_format` explicitly in production.** (In 0.1.0, `"auto"` let such
  requests through and guessed the protocol on the response side, which could return the wrong
  shape.)
- Without `preserve_path`, `url` replaces the request URL entirely, so write the full endpoint.
  `preserve_path = true` with a bare origin is the other way: the request's path and query are
  appended.
- `weights` must have as many entries as `keys`, none of them 0; `weights = [2, 1]` sends A, A, B,
  A, A, B …
- At least one `[[channel]]` is required, and every channel needs at least one key.
- Protocol names are exactly `anthropic_messages`, `openai_chat`, `openai_responses`.

Connect it in config.toml, one key per side, with the same arguments and the config path in
`extra`. Each worker reads the file on its first envelope and keeps it, so restart the instance after
editing it.

```toml
request_transform = { command = "~/.aproxy/bin/aproxy-format", args = ["run"], mode = "persistent", extra = "~/.aproxy/agg.toml" }
response_transform = { command = "~/.aproxy/bin/aproxy-format", args = ["run"], mode = "persistent", extra = "~/.aproxy/agg.toml" }
```

`run --config <path>` (or `--config=<path>`) names the file instead of `extra`. The binary expands a
leading `~/` in the path itself.

What it does with a request:

1. It routes by the body's `model` to the first channel whose `models` globs match, after applying
   `[models]`.
2. It picks a key by the channel's strategy. The counter lives in the worker's memory, so routing
   needs persistent mode.
3. If the protocols differ, it converts the request (non-streaming only).
4. It rewrites the URL and the credentials: `x-api-key` plus `anthropic-version: 2023-06-01` for
   `anthropic_messages`, `authorization: Bearer` for the OpenAI protocols.

On the response side it finds the channel by the envelope's `url`, converts the response back, and
**removes credential headers** so upstream keys never reach the client. Same-protocol SSE passes
through; a cross-protocol SSE response fails on the response side with
`SSE 流式响应的跨协议转换尚未支持（…）` ("cross-protocol conversion of SSE responses is not supported
yet"), and aProxy passes the upstream's stream through, which the client cannot parse.

Converting one request body without aProxy:

```bash
aproxy-format convert --from anthropic_messages --to openai_chat < req.json > out.json
```

The usage message of `convert` shows the names as `AnthropicMessages / OpenAiChat / OpenAiResponses`,
but only the lowercase names above are accepted; others fail with `未知 wire format: <name>`
("unknown wire format").

## Rewriting responses (Python)

```python
def process(env):
    # env["url"] is the URL the request side finally used (with several channels, it tells which
    # one answered).
    body = env.get("body", "")
    env["body"] = body.replace("sensitive-word", "***")
    # The table replaces every response header. Keep the ones the client needs, and drop any
    # upstream credential the request side may have added.
    env["headers"] = {k: v for k, v in env["headers"].items()
                      if k not in ("authorization", "x-api-key", "cookie", "proxy-authorization")}
    return env
```

aProxy removes `content-length` and `content-encoding` from the response side itself.
