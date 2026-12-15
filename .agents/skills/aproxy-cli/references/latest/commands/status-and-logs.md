# aproxy command reference: status and logs

Part of [commands.md](../commands.md), which lists the other parts. Reading what runs and what it logged: `status`, `logs`.

## status

```
aproxy status [--idle | --busy] [--json]
aproxy status [PORT|ALIAS] --chain [--json]
```

Use `--chain` to see the live plugin handoffs and format order for a target or all responding
instances. It does not rerun programs or infer the chain from the current file. `--json` gives
`instances[]` with `port`, `instance_id`, `state`, `plugins`, `formats` and `stages`. A successful
handoff does not mean the plugin process is still running. Older instances may not report plugins.

Without `--chain`, `status` works as follows.

Takes a read-only inventory of the home: every instance in the registry, desired-state records of
instances that are not running, records this version cannot read, the watchdog, and other aProxy
processes in the process ledger. A record whose process is gone (or whose pid now belongs to
another process) is not an instance. `status` deletes nothing: stale records, leftover launch-spec
files and old unreferenced logs are cleaned in the background by an instance after it starts
serving and by the watchdog (behaviors.md, Logs). The text output has these blocks, each printed
only when it has entries, in this order:

- `Unresponsive aProxy instances (<n>): the processes are running but do not answer on the control channel:`,
  with port, pid, version, config
  and the hint `aproxy stop <port> --force`. Such an instance is almost always hung; with the
  watchdog on, its hang detection terminates and respawns it on its own. This is the only state
  where `--force` is the right answer.
- `Running aProxy instances (<n>):`, described below.
- `aProxy instances whose replies could not be accepted (<n>), for example because of a different protocol version or a mismatched identity. …`,
  with port, pid, version and a reason code. Operate such
  an instance with the aproxy version it runs; do not `--force` it.
- `Instances waiting to be restored (<n>): …`: not running, but their
  desired-state record is kept, so `aproxy restore` or the watchdog can start them again.
  `(configuration file not found)` marks one whose config file is missing; restoring it fails until the file is
  back. `aproxy stop <port>` drops the record when the instance is no longer wanted.
- `Unreadable records (<n>), left in place. …`: files in `run/` this
  version cannot parse, usually written by a newer aproxy; handle them with that version. While
  they exist, `Log cleanup is paused: run/ contains unreadable records.` is printed too.
- `Watchdog: pid <pid>  v<version>  last scan <age> ago`, or
  `no scan for <age> (it may be unresponsive)`.
- `Other aProxy processes registered in this home (<n>):`: pid, role and version
  of processes that belong to no instance or watchdog, such as the desktop window or instances
  started by a version before 0.2.0.

With nothing in any block, it prints `No running aProxy instances.`

Per running instance: port, pid, `v<version>`, uptime, idle time, listen address, masked
upstream, config path (`(no configuration file)` when it was started without one), and the line
`Requests <n>  in flight <n>  retries <n>  rescued <n>  last error: …`: requests received, requests still in flight
(waiting for the upstream, backing off, retrying or still being delivered), upstream retries,
requests that succeeded only after a retry ("rescued"), and the latest error as
`"<code>: <message>" (<age> ago)` or `none`. Each running and each unresponsive instance also has
`Last start: <reason>` with the note in parentheses when one was given, for example
`Last start: relaunched by the watchdog (previous process exited with code 3)` or
`Last start: restarted (Claude Code agent: applying new retry rules)`. The reasons read `started`,
`restarted`, `restored`, `restored at login`, `relaunched by the watchdog`, `restarted for an
upgrade`, `started by a plugin` and `unknown` (an older instance, or a start that gave none); a
spelling this version does not know, from a newer instance, is shown as it is. The fields and their
meaning: [start](start.md#options-for-start), "Reason and note". Extra lines can appear:

- `Starting (not accepting requests yet)`.

- `Replacing the binary during a rolling install. Do not stop or restart this instance.`:
  `aproxy install` is about to restart this instance. Leave it alone.
- `Stopping`: it received a stop and is finishing open requests (up to 10 s).
- `Unknown state (the instance may be newer than this CLI). …`: check it with the aproxy
  version it runs.
- `Instance v<x> differs from CLI v<y>. …`:
  see compatibility.md.

`--idle` shows only running instances idle for at least `instances.idle_threshold_secs`
(settings.json, default 1800); `--busy` the running ones that are not. An instance that has served
no request yet is idle from its start time. The filters apply to running instances only: the other
blocks are always shown, because each of them needs attention whatever the filter. `status` does not
print log paths; see [logs](#logs).

`--json` prints the same inventory as one document, which is the form to parse:

```json
{"schema":1,
 "instances":[{"port":12346,"liveness":"live","instance":{"pid":4321,…},"status":{"state":"serving",…},"restore_pending":false}],
 "unreadable":[{"file":"run/12349.instance.json","reason":{"code":"record_schema_too_new","details":{…}}}],
 "watchdog":{"pid":5555,"version":"0.2.0","state":"running","last_scan_at":1760190123456,…},
 "processes":[{"pid":7777,"role":"desktop","version":"0.2.0",…}]}
```

`liveness` is `live`, `unresponsive`, `incompatible`, `down`, or `unknown` for a state this version
does not know. A `live` entry carries `status` (state and the request counters); an `incompatible`
one carries `reason` (`code`, `details`); a `down` one has `instance: null`, `restore_pending: true`
and, when the config file is missing, `restore_reason: "config_missing"`. `gc_paused` appears only
while log cleanup is paused; `watchdog` is `null` without a watchdog, and its `state` is `running` or
`stale`. `--idle`/`--busy` filter only the `live` entries here as well.

## logs

```
aproxy logs [PORT|ALIAS|PATH|default] [-n N] [-f]
```

Prints the instance's most recent log lines (200 by default) and exits. `-n N` / `--lines N` sets
the count; `-f` / `--follow` keeps printing new lines until the instance stops
(`The instance stopped. Log following has ended.`) or you press Ctrl+C. Log lines
go to stdout; the explanatory lines (`Log file: <path>`, the follow notice) go to stderr, so a
program reading the pipe receives only log lines. It asks the instance for its log path, because
log files get a new random name at every start.

- **Without `-f` it returns by itself**, so it suits a tool call. With `-f` it does not return while
  the instance runs: run it with a timeout (`timeout 5 aproxy logs -f 12345` in a POSIX shell, Git
  Bash included), take the path from its `Log file: <path>` line and read that file
  directly. The same path is the `log_path` field of the instance record
  `<home>/run/<port>.instance.json` (one line of JSON; `null` for a foreground instance).
- Several instances and no target, and `all` (`aproxy logs does not support all. …`), exit 2.
- An instance whose reply cannot be accepted (another protocol version or a mismatched identity)
  is not treated as stopped: `logs` does not fall back to the log of its last run, prints
  `The instance on port <port> answered, but its reply could not be accepted: it may run another aProxy version, or it may not be the instance recorded for this port. Manage it with the aProxy version that started it. Nothing was stopped, and its desired-state record was kept.`
  and exits 1.
- A `--foreground` instance has no log file and exits 1:
  `The instance on port <port> runs with --foreground. Its logs go to its console, not to a file.`
- **A target that is not running but still has its desired-state record** (it crashed or was
  killed) gets the end of the log file named in that record, which is where the crash is recorded.
  stderr says `The instance on port <port> is not running. Showing the log from its last run.`,
  and `-f` does not follow. With no target and nothing running, `logs` does this
  when exactly one record exists and exits 2 listing the ports when there are several. With
  nothing to read it exits 4.
- `── Log file truncated. Following from the beginning. ──` appears
  while following when log rotation empties the file.
