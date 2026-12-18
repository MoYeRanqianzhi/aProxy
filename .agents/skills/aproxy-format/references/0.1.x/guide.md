# Writing a 0.1.x transformer program

What a correct program must do, templates to start from, how to configure it in aProxy 0.1.x, and
how to test it without aProxy. Part of the 0.1.x references; [overview.md](overview.md) lists the
other parts, and [envelope.md](envelope.md) has the field rules.

## Contents

- [What the program must do](#what-the-program-must-do)
- [Templates](#templates)
- [Testing without aProxy](#testing-without-aproxy)
- [Configuring it in aProxy](#configuring-it-in-aproxy)
- [Techniques](#techniques)
- [Common mistakes](#common-mistakes)

## What the program must do

A program is a function that handles one envelope, wrapped in a loop. Each obligation, and what
breaking it costs:

| Obligation | If broken |
|---|---|
| Read stdin line by line, one envelope per line | Lines run together and every transformation fails |
| Write **exactly one line per request** to stdout, and nothing else there; logs go to stderr | An extra line is a protocol error: the worker is removed and the request gets 502 `format 输出违反信封协议` |
| Flush stdout after each line | aProxy waits until `timeout_secs` (default 30 s) and kills the worker |
| **Exit when stdin reaches EOF** (persistent mode) | The worker stays behind as an orphan after the instance stops |
| Report a failed request as an `error` line with exit code 0 | A nonzero exit counts as a crash: the worker is removed and no reason reaches the client |
| Return a complete JSON object with `headers`, holding the full table to send | Without `headers`: 502. With `{}`: the request goes out with no headers |
| Leave out `content-length` and hop-by-hop headers | They are ignored anyway |
| Answer unexpected input with an `error` line, not a crash | A crash gives 502 and costs the worker |

Write every program as a persistent loop. In spawn mode aProxy kills the process after it answers,
so the same loop works in both modes.

## Templates

Each template echoes the envelope unchanged; put the transformation where the comment says.

Python (works in both modes):

```python
#!/usr/bin/env python3
import sys, json

# On Windows, stdin and stdout default to the system code page (GBK and the like); non-ASCII text
# in an envelope is then garbled or raises UnicodeEncodeError. Force UTF-8.
if hasattr(sys.stdout, "reconfigure"):
    sys.stdin.reconfigure(encoding="utf-8")
    sys.stdout.reconfigure(encoding="utf-8")

def process(env: dict) -> dict:
    # Change env["url"], env["headers"], env["body"] here.
    return env

def main():
    while True:
        line = sys.stdin.readline()
        if not line:                    # EOF: exit
            return
        line = line.strip()
        if not line:
            continue
        try:
            env = json.loads(line)
        except Exception as e:
            out = {"headers": {}, "error": f"cannot parse envelope: {e}"}
        else:
            try:
                out = process(env)
            except Exception as e:      # a failed request, not a crash
                out = {"headers": {}, "error": f"transformation failed: {e}"}
        sys.stdout.write(json.dumps(out, ensure_ascii=False) + "\n")
        sys.stdout.flush()

main()
```

Node (writing to a pipe has no encoding trouble, and `JSON.stringify` is compact by default):

```javascript
#!/usr/bin/env node
'use strict';
const rl = require('readline').createInterface({ input: process.stdin });
rl.on('line', (line) => {
  const t = line.trim();
  if (!t) return;
  let out;
  try {
    out = JSON.parse(t);                         // change it here
  } catch (e) {
    out = { headers: {}, error: `cannot parse envelope: ${e.message}` };
  }
  process.stdout.write(JSON.stringify(out) + '\n');
});
rl.on('close', () => process.exit(0));           // EOF: exit
```

Rust, with the `aproxy-envelope` crate from crates.io (version 0.1), which parses and writes
envelopes and enforces the `body` / `body_b64` rule:

```rust
// Cargo.toml: aproxy-envelope = "0.1"
use std::io::{BufRead, Write};
use aproxy_envelope::TransformEnvelope;

fn main() {
    let stdin = std::io::stdin();
    let stdout = std::io::stdout();
    let mut out = stdout.lock();
    for line in stdin.lock().lines() {            // ends at EOF
        let Ok(line) = line else { break };
        let t = line.trim_end();
        if t.is_empty() { continue; }
        let reply = match TransformEnvelope::from_line(t) {
            Ok(env) => env,                       // change env.url / env.headers / env.body here
            Err(e) => TransformEnvelope {
                headers: Default::default(),
                error: Some(format!("cannot parse envelope: {e}")),
                ..Default::default()
            },
        };
        let line = reply.to_line()
            .unwrap_or_else(|_| r#"{"headers":{},"error":"cannot serialize reply"}"#.to_string());
        let _ = writeln!(out, "{line}");
        let _ = out.flush();
    }
}
```

Use `aproxy-envelope` 0.1.x: later versions of the crate implement format protocol 1 for aProxy 0.2.

C++, for the lowest overhead (no interpreter, millisecond start, microseconds per request in
persistent mode), with the single-header nlohmann/json:

```cpp
// g++ -O2 -std=c++17 -I<dir of json.hpp> fmt.cpp -o fmt
// MSVC: cl /O2 /std:c++17 /utf-8 /I<dir> fmt.cpp /Fe:fmt.exe   (save the source as UTF-8)
#include <iostream>
#include <string>
#include <nlohmann/json.hpp>
using json = nlohmann::json;

int main() {
    std::ios::sync_with_stdio(false);
    std::string line;
    while (std::getline(std::cin, line)) {        // ends at EOF
        if (line.empty()) continue;
        json out;
        try {
            out = json::parse(line);              // change it here
        } catch (const std::exception& e) {
            out = json{{"headers", json::object()},
                       {"error", std::string("cannot parse envelope: ") + e.what()}};
        }
        std::cout << out.dump() << "\n" << std::flush;
    }
    return 0;
}
```

In C, read lines with `getline(3)` (an envelope can be megabytes long, up to `spool_limit_mb`, so
a fixed `fgets` buffer is too small), parse with cJSON or yyjson, and `fflush(stdout)` after each
line. C and C++ have no standard base64; use a small library, or answer binary bodies with an
`error` line if the program only handles text.

Pitfalls by language, most frequent first:

| Language | Pitfall | Fix |
|---|---|---|
| Python on Windows | stdout defaults to GBK; non-ASCII raises or is garbled | the `reconfigure(encoding="utf-8")` lines above |
| bash + jq | `jq` pretty-prints over several lines, so each request gets several lines and a 502 | always `jq -c`; end with `printf '\n'` |
| Node | mixing `console.log` with `process.stdout.write` interleaves output | use `process.stdout.write(json + "\n")` only |
| Python | `json.dumps` escapes non-ASCII as `\uXXXX` by default | both are valid JSON; `ensure_ascii=False` is customary |
| Go, C, Rust | a buffered writer never flushed; fixed-size line buffers | read with a line scanner; flush after every line |
| any | debug output on stdout | stderr only, or your own log file |
| any | URL-safe base64 | standard alphabet with `=` padding |

## Testing without aProxy

Feed one envelope by hand and check the reply:

```bash
printf '%s\n' '{"method":"POST","headers":{"content-type":"application/json"},"body":"{}","url":"https://up.example.com/v1/x","worker_id":0,"extra":""}' \
  | python fmt.py
```

Expect exactly one line back:

- Pipe the output through `wc -l` and expect `1`.
- Feed an input that should fail, and check that the reply is `{"headers":{},"error":...}` and that
  the exit code is 0.
- Without `method` in the input you test the response side.
- Close stdin and check that the program exits. A persistent program that keeps running here would
  be left behind by aProxy.

Use made-up keys in test envelopes: the program sees every header.

## Configuring it in aProxy

The keys go in the instance's config.toml; there is no global default and no setter.

```toml
# Request side: the rewritten method, URL, headers and body go upstream.
request_transform = { command = "python", args = ["/abs/path/fmt.py"], mode = "persistent", pool_max = 4, idle_timeout_secs = 300, timeout_secs = 30, extra = "any string" }
# Response side: a separate key. Without it, responses come back untransformed.
response_transform = { command = "python", args = ["/abs/path/fmt.py"], mode = "persistent" }
```

- **Give `command` and file arguments as absolute paths, or with `~/`.** A bare name is looked up
  on PATH; a relative path depends on the instance's working directory, which depends on who
  started it from where. aProxy expands a leading `~/` in `command`
  (`~/.aproxy/bin/aproxy-format` works).
- **Spawn mode runs one transformation at a time per instance.** Use persistent mode under load;
  the pool grows to `pool_max`.
- **Request and response are two keys.** Protocol conversion needs both, pointing to the same
  program.
- **Rotation, counters and routing need `mode = "persistent"`.** A spawned process starts from zero
  each time, so it would always pick the first key.
- **Keys rotate between requests only.** Every retry of a request resends its one transformation.
- **`forward_only = true` cannot be combined with a transformer**; the start fails.
- **`extra` is the only way to pass parameters**: a config path, a JSON key list, anything. The two
  keys have separate `extra` values. aProxy does not expand `~` in it; pass an absolute path, or
  expand `~/` in the program as the official binary does.
- No heartbeats reach the client while the program runs. Keep transformations fast and
  `timeout_secs` below the client's own timeout.
- Restart the instance after a change: `aproxy restart <port or alias>`. `aproxy config --show`
  prints the effective values.

## Techniques

**Spread keys across a pool with `worker_id`.** Each persistent worker counts on its own, so all of
them would start with the first key. Offset by the slot:

```python
start = env.get("worker_id", 0) % len(keys)
idx = (start + n_local) % len(keys)   # n_local: requests this worker has handled
```

**Pass structured parameters in `extra`.** JSON is the most flexible:

```toml
extra = '{"keys":["sk-a","sk-b"],"model_map":{"gpt":"gpt-4o"}}'
```

**One program for both sides.** An envelope with `method` is the request side; one without is the
response side. Branch on it and configure both keys with the same program.

**Route responses back by `url`.** On the response side `url` is the URL the request side finally
used; with several channels it tells which one answered, since the two sides share no state.

**Check for `body_b64` first.** A binary body arrives as `body_b64` with no `body`.

**SSE responses arrive whole, as text.** aProxy buffers the complete response before handing it
over, so a stream is just text: transform it line by line and join it back. The client receives
nothing new while that happens.

## Common mistakes

| Mistake | Symptom | Fix |
|---|---|---|
| No flush | Requests hang until the 30 s timeout | Flush after every line |
| Log lines on stdout, or `jq` without `-c` | 502 `format 输出违反信封协议`, worker removed | stdout for envelope lines only |
| Loop ignores EOF | Orphan workers after the instance stops | Exit at EOF |
| `exit 1` for a failed request | Worker removed, no reason shown | An `error` line and exit 0 |
| Reply without `headers` | 502 `missing field `headers`` | Return the table you received, changed as needed |
| Reply with `"headers": {}` | Upstream rejects the request (no credentials, no content type) | Return the full table |
| `content-length` in the reply | No effect, only confusion | Leave it out |
| Rotation in spawn mode | Always the first key | `mode = "persistent"` |
| Only `request_transform` configured | Responses not converted | Configure both |
| Config changed, instance not restarted | Nothing changed | `aproxy restart <port or alias>` |
| Upstream credentials returned on the response side | The key leaks to the client | Build a clean header table on the response side |
| Assuming a UTF-8 `body` | Crash on binary bodies | Check `body_b64` first |
| Uppercase header names | Works, but not portable | Lowercase names |

[troubleshooting.md](troubleshooting.md) goes through each 502 message.
