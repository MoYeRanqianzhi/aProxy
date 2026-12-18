# 0.1.x troubleshooting

Transformer failures with aProxy 0.1.x and the official `aproxy-format` 0.1.x binary, by the message
you see. Part of the 0.1.x references; [overview.md](overview.md) lists the other parts.

aProxy discards the program's stderr. To see why a program fails, run it by hand on one envelope:

```bash
printf '%s\n' '<envelope JSON>' | <command> <args>
printf '%s\n' '<envelope JSON>' | <command> <args> | wc -l    # expect 1
```

Instance logs: `aproxy logs <port>` (log files have random names; never construct the path). The
lines that concern transformers: `外部转换器已启用` at start, `请求已由外部转换器改写` per rewritten
request, `请求转换失败，502 终态…` for a failed request transformation, `响应转换失败，透传上游原始响应`
for a failed response transformation.

## 502 with `format 进程启动失败（检查 command 路径）`

aProxy could not start `command`. Write an absolute path or one starting with `~/` (such as
`~/.aproxy/bin/aproxy-format`). A relative path depends on PATH and on the instance's working
directory, which is not reliable. On Windows a path with spaces is fine in TOML: the program is
started directly with its arguments, not through a shell.

## 502 with `format 报告转换失败: <text>`

The program answered with an `error` line: its own decision, such as a model that matches no
channel. The text after the colon is the program's; look for it in the program's logic.

## 502 with `转换超时`

No reply within `timeout_secs` (default 30). The worker was killed and removed; the next request gets
a new one. Raise `timeout_secs` for slow transformations. A worker stuck on a previous request
causes this too; check that the program flushes after each line.

## 502 with `format 进程意外退出且无输出`

The program exited without writing an envelope: it crashed. Reproduce it by hand with the input that
fails. A persistent pool already retried once with a fresh worker, so the program cannot start at all
(a wrong argument, a missing runtime or dependency, a crash on start). It is not a pool glitch.

## 502 with `format 输出违反信封协议: <detail>`

stdout did not hold exactly one valid envelope line for the request. The envelope has no sequence
number, and the Nth line a worker writes answers its Nth request. Any doubt about that pairing
removes the worker, since otherwise the next request would read this one's output. Usual causes:

- log lines, a banner or debug output on stdout (send them to stderr);
- `jq` without `-c`, which writes one request's reply over several lines;
- a loop that prints twice, or a background thread printing while the worker is idle;
- output that is not valid JSON, contains invalid UTF-8, or carries both `body` and `body_b64`.

Check with the `wc -l` command above: exactly 1.

## 502 mentioning `missing field `headers``

The reply has no `headers` key. Return the header table you received, changed as needed.

## Upstream rejects every transformed request (401, 400)

The reply's `headers` replaced the whole table, probably with `{}` or with only the keys the program
changed. Return the full table.

## Workers do not exit; orphan processes after the instance stops

The program's loop ignores EOF on stdin. aProxy retires workers by closing stdin; exit when it reads
EOF ([guide.md](guide.md#templates)).

## Responses are not converted

- Is `response_transform` set? Request and response are separate keys.
- A failed response transformation passes the original through; look for
  `响应转换失败，透传上游原始响应` in `aproxy logs <port>`.
- A failure passed through by `bounded_retry_paths` never reaches the transformer.

## Keys do not rotate

The counter lives in process memory, and spawn mode starts a new process per request. Set
`mode = "persistent"`. Each worker of the pool counts on its own from the first key; offset by
`worker_id` (the official binary does).

## The client gets nothing while the program runs

aProxy 0.1.x sends no heartbeats during a transformation. Make the program faster or keep
`timeout_secs` below the client's timeout.

## Official binary: `model <name> 未命中任何渠道（检查渠道表的 models 模式）`

No channel's `models` globs match the request's model ("matches no channel"). Check:

- whether `[models]` should map the client's name to an upstream name first;
- the glob (`claude-*` matches a prefix; a channel without `models` matches everything);
- with `client_format = "auto"`, a body that does not look like any known protocol fails detection
  too; set `client_format` explicitly.

## Official binary: `client_format = "auto" 只支持同协议：…`

With `"auto"`, 0.1.1 allows only channels of the protocol it detected from the request body. This
request was detected as one protocol and routed to a channel of another, so it was refused before
anything went upstream. The response side has no way to know the client's protocol, so it could not
convert the answer back. Set `client_format` explicitly (`"anthropic_messages"`, `"openai_chat"` …)
and restart the instance.

Detection is a heuristic: Anthropic's `system` is optional, and a plain Anthropic request
(`{model, max_tokens, messages}`) is detected as OpenAI Chat. Set it explicitly in production.

## Official binary: a streaming response is not converted

Cross-protocol conversion handles non-streaming responses only. A streaming request (Claude Code
sends `"stream": true` by default) routed to a channel of another protocol fails on the response
side with `SSE 流式响应的跨协议转换尚未支持（渠道协议 … ≠ 客户端协议 …）`. aProxy then passes the
upstream's stream through, in the channel's protocol, which the client cannot parse. Use a channel of
the client's own protocol for streaming clients, or write a program that converts streams.

## Official binary: `url <url> 反查不到渠道（检查渠道表的 url 配置）`

The response side could not find the channel for the URL the request went to ("no channel for this
URL"). Some other program in front changed the URL to one outside the channel table, or the table
changed. Each channel's `url` must match the URL actually sent (by prefix with `preserve_path`).

## Official binary: a config error at the first request

The routing config is read at a worker's first envelope, so its errors appear as `error` replies
(502 on the request side) starting `聚合配置加载失败:` ("loading the routing config failed"), for
example with `至少需要一个 [[channel]]` ("at least one [[channel]] is required"),
`渠道 <name> 的 keys 不能为空` ("the channel's keys cannot be empty") or a weights mismatch.
`未提供聚合配置（--config 或 transform extra 均为空）` means neither `--config` nor `extra` names a
file. A worker whose load failed tries again on the next request, so a fixed file takes effect
without a restart. A worker that loaded the file keeps it: after editing a file that loaded fine,
restart the instance.
