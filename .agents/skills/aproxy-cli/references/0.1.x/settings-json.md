# aProxy 0.1.x settings.json

The keys of `<home>/settings.json` in 0.1.0. Part of the 0.1.x references; [overview.md](overview.md)
lists the other parts.

settings.json is the one internal state file of a home, managed by aProxy, alongside the config
files that people write and that can exist side by side. Change it through commands where one
exists: aliases with `aproxy alias add/remove`, the default config with
`aproxy config --set-default/--clear-default`. The numeric keys usually stay at their defaults;
edit them by hand when there is a reason to.

In 0.1.0 the file is one flat JSON object. Keys it does not know are ignored without a warning,
so a misspelled key silently keeps its default.

## When the file is corrupt

A settings.json that is not valid JSON does not stop aProxy. Every command prints
`警告: settings.json 解析失败（<cause>），别名等内部配置已回退为空` ("warning: settings.json does
not parse; aliases and other internal settings fall back to empty") on stderr and runs on the
built-in defaults. `doctor` reports it as an error.

Repair the JSON before anything writes the file. `alias add`, `config --set-default` and
`config --clear-default` save the in-memory defaults over the corrupt file, and every alias is
lost. If the file cannot be repaired, note the aliases it held first (they are readable in the
broken text), then delete the file and add them again.

## All keys

| Key | Type | Default | Managed by |
|---|---|---|---|
| `aliases` | object, name → path | empty | `aproxy alias` |
| `default_config` | string | none | `aproxy config --set-default/--clear-default` |
| `config_dirs` | array of strings | `[]` | hand |
| `log_rotate_mb` | integer | 8 | hand |
| `idle_timeout_secs` | integer | 1800 | hand |
| `max_body_mb` | integer | 128 | hand; a config can override it |
| `disk_cache` | boolean | `true` | hand; a config can override it |
| `forward_only` | boolean | `false` | hand; a config can override it |
| `bounded_retry_paths` | array of strings | `[]` | hand; a config can override it |
| `allowed_hosts` | array of strings | `[]` | hand; a config can override it |
| `allowed_origins` | array of strings | `[]` | hand; a config can override it |
| `keepalive_trigger` | string | `"any"` | hand; a config can override it |
| `watchdog` | boolean | `true` | hand |
| `watchdog_heartbeat_secs` | integer | 30 | hand |
| `watchdog_stale_after_cycles` | integer | 1 | hand |
| `watchdog_max_restarts` | integer | 5 | hand |
| `watchdog_idle_exit_secs` | integer | 300 | hand |
| `download_chain` | array | built-in chain | hand |
| `skill_auto_update` | boolean | `true` | hand |
| `download_proxy` | string | none | hand |

## What each key does

### aliases

Maps an alias to the absolute path of a config file, for `aproxy start/stop/restart/logs <alias>`.
Paths are stored absolute (`~` expanded). A running instance is matched to an alias by its config
path, compared without regard to case, separator style or the Windows `\\?\` prefix, so an alias
still finds its instance after the port changed. `alias add` refuses invalid names (all digits,
`all`, `idle`, `default`, `defult`); an invalid name written by hand is reported as an error by
`doctor` and by every command.

### default_config

The config used when no `--config` is given (stored absolute, `~` expanded). Without it,
`<home>/config.toml`. The reserved target `default` also resolves to it.

When it names a file that no longer exists, every command run without `--config` exits 1, `status`,
`stop` and `config --clear-default` included. Add `--config <any path>` to such a command to get
past the check, then fix or clear the key.

### config_dirs

Extra directories whose `*.toml` files `aproxy find` and `aproxy doctor` look at (one level, not
recursive). `<home>/` and `<home>/configs/` are always searched; list only additional directories
here. Duplicates are ignored and `~` is expanded.

### log_rotate_mb

Every hour, an instance whose log file is larger than this many MB truncates it to empty. Logs are
not renamed into a pile of rotated files, and `aproxy logs` notices the truncation and starts
again from the top. `0` turns this off. Separately, at start, a log over 2 MiB is emptied whatever
this key says. One value for all instances.

### idle_timeout_secs

How long since an instance last received a client request before it counts as idle, for
`aproxy status --idle/--busy` and `aproxy stop idle` (an explicit number of seconds on `stop idle`
replaces it for that run). Default 1800 (30 minutes).

### Global defaults for instance keys

`max_body_mb`, `disk_cache`, `forward_only`, `bounded_retry_paths`, `allowed_hosts`,
`allowed_origins` and `keepalive_trigger` apply to every instance whose config.toml does not set
the same key. What each one means is in [config-toml.md](config-toml.md), under the key's name.

- A value in config.toml always wins, even `[]` for `allowed_hosts` / `allowed_origins`, which
  restores the built-in policy for that instance.
- An invalid `keepalive_trigger` or an invalid `bounded_retry_paths` pattern here is reported by
  `aproxy doctor`, and every instance that relies on it fails to start. The start error names
  settings.json as the source.
- Instances read these at start: restart them after a change.

### watchdog and the watchdog_* keys

The watchdog is one process for the whole home that watches every instance, so it is configured
here and not per config. [behaviors.md, "Watchdog"](behaviors.md#watchdog) describes what it does.

- `watchdog` (default `true`): `false` stops `aproxy start` and the instances' self-check from
  starting a watchdog. A watchdog already running keeps working.
- `watchdog_heartbeat_secs` (default 30): the watchdog's scan period. A hung instance is noticed
  after about period × (1 + `watchdog_stale_after_cycles`), and a crashed one is respawned at the
  next scan. `0` is reported as an error by `doctor` (a busy loop).
- `watchdog_stale_after_cycles` (default 1): an instance counts as hung when its heartbeat is older
  than period × (N + 1) **and** a round of pings over its pipe (3 probes) gets no answer. Raise it
  if healthy instances under heavy load get killed.
- `watchdog_max_restarts` (default 5): after this many failed respawns in a row the watchdog gives
  up on an instance (backing off 1 s, 2 s, 4 s … up to 300 s in between), writes that to
  startup.log and keeps the `.restore` record for `aproxy restore`. `0` only observes and never
  respawns (`doctor` warns).
- `watchdog_idle_exit_secs` (default 300): once no instance runs, the watchdog exits after this many
  seconds. `0` keeps it running.

### download_chain

The ordered list of channels `aproxy install` tries. Without it, the built-in chain
`["github", "npm", "cargo-binstall", "cargo"]` applies. When set, it is used **exactly** as written,
with no default entries added, so list every channel wanted. An entry is a channel name or a URL
template object such as `{"url": "https://mirror.example/{version}/{asset}"}`, with the
placeholders `{version}`, `{asset}`, `{target}`, `{variant}`. No CDN is built in.

### skill_auto_update

Default `true`: `aproxy install` updates the skill documents in `<home>/skills/` along with the
binary. `false` skips them. `--no-skills` skips them for one install; `--skills-only` updates only
them.

### download_proxy

A proxy for `aproxy install`'s downloads only, separate from the config's `proxy`, which carries
upstream API traffic. Without it, downloads use the environment's proxy (`HTTPS_PROXY` and the
like). `aproxy install --download-proxy <URL>` overrides it for one install. Credentials in the URL
are masked in messages.
