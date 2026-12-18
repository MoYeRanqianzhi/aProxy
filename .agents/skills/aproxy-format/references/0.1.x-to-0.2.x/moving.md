# Moving transformers from aProxy 0.1.x to 0.2.x

How to replace a 0.1.x `request_transform` / `response_transform` with `[[format]]` entries for aProxy
0.2.x: with the official `aproxy-format` binary, or by porting a program of your own. Read it when a
0.2 `aproxy migrate` leaves a config for review with
"Choose the format program, stages and arguments before migrating this file.", or before moving an
installation that uses transformers. This guide belongs to neither version. The 0.1.x side is in
[../0.1.x/overview.md](../0.1.x/overview.md), and the 0.2 side in `references/latest/`, starting
from [SKILL.md](../../SKILL.md).

Moving the installation itself (stopping instances, replacing the binary, converting settings.json
and the configs) is in the aproxy-cli skill, `references/0.1.x-to-0.2.x/moving.md`. Do that first;
this guide covers only the transformer part, which `aproxy migrate` cannot do for you.

## Contents

- [What changed](#what-changed)
- [From the official aproxy-format 0.1.x](#from-the-official-aproxy-format-01x)
- [Porting a program of your own](#porting-a-program-of-your-own)
- [The config keys](#the-config-keys)
- [Checking the result](#checking-the-result)

## What changed

A 0.1.x transformer cannot run on 0.2 unchanged. The differences that matter:

| | 0.1.x (envelope) | 0.2.x (format protocol 1) |
|---|---|---|
| Config | `request_transform` and `response_transform`, one program per direction | an ordered list of `[[format]]` entries, each serving the stages it lists |
| First line | the request itself | `hello`: version, stages, how much request body each stage needs |
| Pairing | one line in, one out, by order | every reply echoes the message's `seq`; `v` is `1` on every line |
| Which side | `method` present = request side | the message's `stage`: `request`, `retry`, `response`, `stream` … |
| Request | top-level `url`, `method`, `headers`, `body` | the same fields inside a `request` object |
| Reply | the full envelope; `headers` required and replacing the whole table | a **patch**: omitted fields stay as they were; `headers`, when given, still replaces the whole table |
| Rejecting | `{"headers":{},"error":"…"}` | `fail` with `retry` (true or false), `reason`, optional `code` and `response` |
| Failed request transformation | 502, never retried | a required program fails the attempt (`format_error`), which is retried; an optional one is skipped |
| Parameters | `extra`, one string | `args` and `env`; secrets belong in `env` |
| stderr | discarded | written to the instance log, prefixed `format[<name>]`, with known secrets masked |
| Per-request memory | none | `state`, kept per program and request, back with every later message |
| Streams | the whole SSE response as text, after buffering | `stream` stage, event by event (persistent programs only); or `response`, buffered |
| Retries | every retry resends the one transformation | a retry can rerun the chain from the first entry that declares `retry`: new key, new channel |
| Heartbeats | none while a program runs | programs run inside the heartbeat cycle |

## From the official aproxy-format 0.1.x

The 0.1.x binary did everything in one `run` with one `agg.toml`. From 0.2 on, the same jobs are
separate roles of the binary, each one `[[format]]` entry with its own file:

| `agg.toml` (0.1.x) | 0.2.x |
|---|---|
| `client_format` (explicit or `"auto"`) | `convert --from <protocol>` or `--from auto`. `auto` now recognizes the protocol from path and body, and converts every pair, not only the same protocol |
| `[models]` aliases | `route`'s `[aliases]` |
| `[[channel]]` `name`, `url`, `models` globs, `preserve_path` | `route`'s `[[channel]]`: `id`, `url`, `models` as `{ prefix = }`, `{ exact = }` or `{ regex = }`, `preserve_path`; plus `priority` and `weight` for failover |
| `[[channel]]` `format` | the protocol after conversion: `convert --to <protocol>`, or `to = "auto"` when channels differ |
| `[[channel]]` `keys`, `strategy`, `weights` | `keys`'s `[[pool]]` per upstream origin, keys named by environment variable (`env`), `strategy` `round_robin`, `weighted` or `random`; cooldown after 401, 403, 429. A single channel key can stay in `route`'s `credential_env` |
| cross-protocol SSE not supported | `convert` converts streams event by event (declare `stream`) |

Three things to settle with the user, because they decide where secrets live and which program sees
the requests:

1. **The keys leave the file.** 0.2 role files never hold secrets; each key becomes an environment
   variable, set in the entry's `env` table or in the instance's environment. Agree with the user
   on the variable names and where the values will be set; never print the values.
2. **The 0.1.x binary does not run on 0.2.** Install `aproxy-format` 0.2 or later
   (the aproxy-format skill's `references/examples/setup.md` lists the sources). Check with
   `aproxy-format keys --help`: a build without roles answers with an error. On Windows, use the
   release binary rather than the npm package, whose `.cmd` launcher aProxy refuses as a `command`.
3. **Choose the chain.** `aproxy-format init <scenario> --output <dir>` writes a starting point
   for the common cases: `claude-relay` (one converter), `key-rotation`, `openrouter` (a channel plus
   conversion), `adaptive-relay`. Pick the closest one and carry the values over from `agg.toml`.

A typical 0.1.x setup, Claude Code in front of an OpenAI Chat relay with two keys:

```toml
# 0.1.x config.toml
request_transform  = { command = "~/.aproxy/bin/aproxy-format", args = ["run"], mode = "persistent", extra = "~/.aproxy/agg.toml" }
response_transform = { command = "~/.aproxy/bin/aproxy-format", args = ["run"], mode = "persistent", extra = "~/.aproxy/agg.toml" }

# 0.1.x agg.toml
client_format = "anthropic_messages"
[[channel]]
name = "relay"
format = "openai_chat"
url = "https://relay.example.com/v1/chat/completions"
keys = ["sk-relay-1", "sk-relay-2"]
```

becomes, in 0.2:

```toml
# config.toml
base_url = "https://relay.example.com"

[[format]]
name = "convert"
command = "aproxy-format"
args = ["convert", "--from", "anthropic_messages", "--to", "openai_chat"]
process = "persistent"
stages = ["request", "stream"]
required = true

[[format]]
name = "keys"
command = "aproxy-format"
args = ["keys", "--config", "keys.toml"]
process = "persistent"
stages = ["request", "retry"]
pool_max = 1
worker_idle_secs = 0
env = { RELAY_KEY_1 = "<set with the user>", RELAY_KEY_2 = "<set with the user>" }
```

```toml
# keys.toml, next to config.toml in the instance's home
[[pool]]
origin = "https://relay.example.com"
header = "authorization"
scheme = "Bearer"
keys = [
    { id = "1", env = "RELAY_KEY_1" },
    { id = "2", env = "RELAY_KEY_2" },
]
```

The order matters: `keys` declares `retry`, so it sits after `convert`, and a retry picks a new key.
`pool_max = 1` and `worker_idle_secs = 0` keep cooldowns in one worker that is never retired. With
several channels, add a `route` entry before `convert` and use `--to auto`; the aproxy-format
skill's `references/examples/roles.md` has every role's options and
`references/examples/recipes.md` complete chains.

## Porting a program of your own

Keep the program's logic; replace its I/O loop. Step by step:

1. **Answer `hello` first.** The first line is
   `{"v":1,"seq":0,"stage":"hello","protocols":[1],…}`. Reply with `v`, `seq` 0, `protocol` 1, the
   `stages` the program implements, `features` (`[]`), `name` and `version`. Ask for the request body
   only where it is needed: `request_body` per stage (`"none"`, `"digest"`, `"full"`; request and
   retry default to `full`).
2. **Echo `v` and `seq` on every reply.** A reply without the right `seq` is a protocol error.
3. **Branch on `stage`, not on `method`.** What the 0.1.x request side did belongs in `request`
   (and `retry`, if a retry should redo it). What the response side did belongs in `response` for a
   buffered body, or in `stream` for event-by-event rewriting.
4. **Read from the nested objects.** `env["url"]` becomes `msg["request"]["url"]`, and so on; the
   response side reads `msg["response"]["status"]`, `["headers"]` and `["body"]`.
5. **Reply with a patch.** Return only what changed, inside `request` or `response`. Unlike 0.1.x,
   an omitted `headers` keeps every header. A `headers` you do return still replaces the whole
   table, so return all of it.
6. **Turn `error` lines into `fail`.** `{"fail":{"retry":false,"reason":"…"}}` ends the request
   (422, or your own `response`); `"retry": true` counts as a failed attempt and goes through the
   retry loop. `reason` is short English text shown to the client.
7. **Move `extra` into `args` or `env`.** There is no `extra` in 0.2. Put a config path in `args`
   (a relative path resolves from the instance's home) and secrets in `env`.
8. **Keep per-request facts in `state`,** not in memory: the next message of the same request may
   reach another worker. A rotation counter shared across requests still needs
   `process = "persistent"` with `pool_max = 1` and `worker_idle_secs = 0`.
9. **Send diagnostics to stderr.** 0.2 writes them to the instance log, with known secrets masked;
   stdout stays for replies only.

[../latest/guide.md](../latest/guide.md) has protocol 1 templates in several languages, and
[scripts/test_format.py](../../scripts/test_format.py) plays aProxy's side of protocol 1 to test the
result without an instance.

## The config keys

`aproxy migrate` leaves every transformer table untouched. Write the `[[format]]` entry by hand,
then run `aproxy migrate` again for the rest of the file:

| 0.1.x `request_transform` / `response_transform` | 0.2.x `[[format]]` |
|---|---|
| (one table per direction) | one entry; `stages` lists what it serves, `name` identifies it |
| `command` | `command`. A bare name is looked up in `<home>/bin/` and then on PATH; Windows refuses `.cmd` and `.bat` |
| `args` | `args` |
| `mode = "spawn"` / `"persistent"` | `process = "spawn"` / `"persistent"` (`stream` needs persistent) |
| `pool_max` | `pool_max` |
| `idle_timeout_secs` | `worker_idle_secs` |
| `timeout_secs` | `timeout_secs` |
| `extra` | `args` or `env` |
| (none) | `required`: `true` (default) fails the attempt when the program breaks; `false` skips it. Converters must be required |

`forward_only` and transformers excluded each other in 0.1.x. In 0.2 `forward_only` became
`delivery = "forward"`, and it combines with format entries; requests a program must see whole cost
true streaming on that layer.

## Checking the result

1. `aproxy-format check <config> --home <home>` validates a chain of official roles offline;
   `aproxy-format try <config> --request sample.json --home <home>` rehearses one request through
   it without network traffic.
2. `aproxy doctor` must report no errors; it runs the same checks as `start`.
3. Start the instance and send one real request. `aproxy logs <port>` shows each program's stderr
   prefixed `format[<name>]`.
4. Keep the 0.1.x config (`aproxy migrate` leaves `<file>.0.1.bak`) until the user confirms the new
   chain works.
