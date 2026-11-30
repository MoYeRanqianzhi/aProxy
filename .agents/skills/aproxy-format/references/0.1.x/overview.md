# Transformer programs for aProxy 0.1.x

Read this folder instead of the rest of this skill when the aProxy that will run the program is
0.1.x (`aproxy --version` prints `aproxy 0.1.0`). There a program is configured as
`request_transform` / `response_transform` in config.toml and speaks the **envelope protocol**:
one JSON line in, one JSON line out, no handshake. The rest of this skill describes format protocol
1 and `[[format]]` entries, which only aProxy 0.2.0 and later understand. A program written for one
does not work with the other.

The official `aproxy-format` binary has its own version line (tags `format-v*`). Releases 0.1.0 and
0.1.1 speak the envelope protocol and are the ones to use with aProxy 0.1.x. They have two
subcommands, `run` and `convert`; anything else, `--help` included, prints the usage line
`用法: aproxy-format run [--config <路径>] | convert --from <fmt> --to <fmt>` and exits 1.

To move a program or an `aproxy-format` setup to aProxy 0.2.x, read
[../0.1.x-to-0.2.x/moving.md](../0.1.x-to-0.2.x/moving.md).

## How it works

aProxy puts the whole request, or the whole upstream response, into **one line of JSON** (the
envelope) and writes it to the program's stdin. The program writes **one envelope line** back to
stdout. URL, method, headers and body can all be rewritten. That is the whole mechanism behind
protocol conversion, key rotation and routing between channels.

Two process models (the transformer's `mode` in config.toml):

- **`spawn`** (the default): a new process per request, one line in, one line out, then it exits.
  Any program that reads stdin and writes stdout works. Within one instance, spawn-mode
  transformations run one at a time, so choose persistent under concurrent load.
- **`persistent`**: a pool of processes, each looping over lines (one request at a time, answers
  in order), grown on demand up to `pool_max` and retired when idle. Anything that keeps state in
  memory (a rotation counter, routing state) needs this mode, since a spawned process starts from
  zero every time.

Decide which side the program serves before writing it, because the two sides fail differently:

- **A failed request transformation gives the client a 502**, and the request is neither sent
  upstream nor retried. That covers an `error` line from the program, a timeout, a crash and output
  that breaks the protocol.
- **A failed response transformation passes the upstream's original response through.** The
  response is already there, and delivering it matters more.
- **Keys rotate between requests only.** A request is transformed once, and every retry resends
  that result with the same key.

## The rules that matter most

1. **One line in, exactly one line out, flushed.** Read stdin line by line, write one line per
   request, and flush after each. JSON escapes newlines inside strings, so a long body never
   breaks the line. **stdout carries envelope lines and nothing else.** A log line, a banner, or
   `jq` without `-c` adds lines; aProxy treats that as a protocol error, removes the worker and
   answers 502. Write diagnostics to stderr; aProxy discards it, so keep your own log file if you
   need one.
2. **Report a failed request with an `error` line and exit code 0:**
   `{"headers":{},"error":"<reason>"}`. A nonzero exit is a process failure (crash), which costs the
   worker and gives no reason.
3. **In persistent mode, loop and exit at EOF.** aProxy retires workers by closing their stdin. A
   program that ignores EOF stays behind as an orphan process after the instance stops.
4. **Headers are lowercase and replace the whole table.** The program receives the full header table,
   and the table it returns is exactly what is sent (rotating keys means rewriting
   `authorization`). Do not output `content-length` or `transfer-encoding`: aProxy sets them from the
   real bytes and ignores yours. On the response side `content-encoding` is always removed, because
   the body handed to the program is already decoded; do not handle compression in the envelope.
5. **Every reply needs a `headers` key, holding the full table to send.** It is the only required
   field: a natural `{"body": "..."}` fails to parse and the request side answers 502
   (`信封 JSON 解析失败: missing field `headers``). And because the table replaces every header,
   `{"headers": {}, "body": "..."}` sends the request with no headers at all. Edit the envelope you
   read and write it back. [envelope.md](envelope.md) has every field's rules.
6. **Binary bodies go in `body_b64`**, standard base64 alphabet with `=` padding; text bodies go in
   `body`. Never both.
7. **Try the official binary first.** `aproxy-format run` converts between protocols, rotates keys and
   routes models to channels out of the box ([examples.md](examples.md)). It converts between
   protocols only for non-streaming responses, and with `client_format = "auto"` it routes only to
   channels of the client's own protocol.

## Where to look

| You need | Read |
|---|---|
| Every envelope field: direction, required or not, encoding; sample lines | [envelope.md](envelope.md) |
| Writing a program: the obligations, templates in Python, Node, Rust and C++, configuring it, testing it by hand | [guide.md](guide.md) |
| Key rotation, a protocol conversion, a response rewrite, and the official `aproxy-format` binary with its routing config | [examples.md](examples.md) |
| A 502 that names the format program, an `error` that never shows, a worker that does not exit, routing errors of the official binary | [troubleshooting.md](troubleshooting.md) |

The aProxy side (the config keys, the pool, what is retried) is in the aproxy-cli skill:
`references/0.1.x/config-toml.md` and `references/0.1.x/behaviors.md`.
