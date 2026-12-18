# Startup plugins

Check for `aproxy plugin --help` before writing plugin keys. Builds up to and including
`v0.2.1-alpha.1` do not support them and reject unknown keys. Remove the keys before downgrading.
Unlike a desktop extension or a `[[format]]` program, a startup plugin gets one handoff per
instance start. It may exit after replying, leave a service running or register its own CLI command.
The watchdog restarts instances, not individual plugins.

## Scope and precedence

Start with `aproxy config show --config ALIAS --chain programs` and `aproxy settings get plugins`.
These do not run the programs. Check the selected executable, its origin, arguments and any
environment overrides before running it. The program has the user's privileges and inherits the
environment. Masking the configuration sent to it is not a sandbox.

- For one configuration, append a `[[plugin]]` table to its file. For **all** configurations,
  including future ones, use `settings.json`'s top-level `plugins` array of the same objects.
  Ask before broadening scope. Edit the array as a whole, preserving other entries and order.
  `config show --json` gives local entries; do not copy the combined `--effective` list back.
- Give each entry a unique `name` (1–32 lowercase ASCII letters, digits, `_` or `-`, starting
  with a letter or digit; avoid Windows device names) and `command` (one executable, not a command
  line). A relative path starts at the home; a bare name searches `<home>/bin/` before PATH.
  `args` is an array of literal strings, `env` a string map and `timeout_secs` a positive integer
  per handoff (default 10). Prefer a script file over an inline shell command.
- Global entries run first, then local entries. Empty local entries do not disable global ones.
  Each reply sees the merged, masked values so far and may override even `start` flags, but not
  `listen_addr`, `log_file` or the list of plugins. A reply can replace the entire format chain.
  Later replies win. None of these changes is written to the file.
- Only for trusted programs, use `aproxy config check --config ALIAS` to run the handoffs in
  `dry_run` mode, or `aproxy config show --config ALIAS --preview --json` to see the resulting
  values, sources and stage order. Neither uses saved launch flags. `check --formats` also starts
  the resulting format programs for handshakes. A dry run is a request to avoid side effects,
  not a guarantee. Check a running instance with `aproxy status PORT --chain --json` instead.
- A failed handoff stops startup. For `plugin_failed`, look at `error.details.plugin` and `kind`:
  verify the path for `spawn`, the arguments for `blocked`, and the four-line reply for
  `invalid_reply`, `exited` or `timeout`. For `failure`, read `code` and `reason`. A config error
  under `plugin.NAME` is a rejected override. Fix the program or declaration, not the masked view.

## Plugin commands

```
aproxy plugin list [--json]
aproxy plugin register NAME --plugin OWNER /absolute/program [--json] [-- FIXED_ARGS...]
aproxy plugin unregister NAME [--json]
```

The program normally registers its own command. `list` shows the owner, executable and status;
the owner is a label, not proof of origin. Built-ins and aliases always win. A command runs its
registered executable directly, appending the user's arguments. Even `--help` goes to that program.
Do not put credentials in fixed arguments. Repeating the same registration is harmless. To change
a binding, confirm the old owner and path before unregistering it. Removing a command does not
remove a declaration: a later start can register the command again.

## aproxy-tui

Check the plugin version with `aproxy-tui --version`. It is installed separately from aProxy.
Use the trusted executable in `<home>/bin/` or give its absolute path. On Windows point to
`aproxy-tui.exe`, not the npm `.cmd` launcher.
Add this to each configuration the user wants in the dashboard:

```toml
[[plugin]]
name = "aproxy-tui"
command = "aproxy-tui"
args = ["start"]
```

Start or, with agreement, restart those instances. A check does not enroll them. Inspect
`aproxy plugin list` and then run `aproxy tui` interactively, `aproxy tui --once` for plain text or
`aproxy tui --json` for a snapshot. Click a row, scroll or use `j`/`k` to select a run. Click the
chart or press `Tab` to switch between live rates and historical counts. Use the footer buttons or
press `r` to refresh and `q` to exit. A missing row can mean the run was never
enrolled, has since stopped, was replaced on the same port or did not answer. Compare with
`aproxy status PORT --chain --json`. The dashboard never enrolls an instance just because it exists.
