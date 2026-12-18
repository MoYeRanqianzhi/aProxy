# aproxy-tui

A terminal dashboard for [aProxy](https://github.com/MoYeRanqianzhi/aProxy).
Watch requests, retries and rescued requests for the instances you enroll. The dashboard
reads local IPC while open. It does not intercept requests or run a polling daemon.

## Install

Check `aproxy plugin --help` first. **aProxy v0.2.1-alpha.1 and earlier do not support
startup plugins** and reject the new configuration keys. If building from source, use
the host from the same checkout as the plugin.

Install the plugin separately, using **one** of these methods:

- Download the `aproxy-tui-<target>` binary from the matching `tui-v*`
  [release](https://github.com/MoYeRanqianzhi/aProxy/releases). Check its SHA-256,
  rename it to `aproxy-tui` (`aproxy-tui.exe` on Windows) and place it in your aProxy
  home's `bin/` directory. On Unix, make it executable with `chmod +x`.
- Run `cargo install aproxy-tui --locked`.
- Run `npm install -g @meowo/aproxy-tui` with optional dependencies enabled.
  On Windows set `command` to the native `aproxy-tui.exe` in the installed platform
  package, not the npm `.cmd` launcher.

## Enroll an instance

Append this to its config file. If aProxy cannot find the executable in its home's
`bin/` or on its PATH, set `command` to its absolute path. Keep the name unchanged.

```toml
[[plugin]]
name = "aproxy-tui"
command = "aproxy-tui"
args = ["start"]
```

Start the instance, or restart it when safe. A config check alone does not register
the command. Run `aproxy tui` in the same aProxy home.

| Action | Keyboard | Mouse |
| --- | --- | --- |
| Select an instance | ↑/↓ or `k`/`j` | Click a row or scroll |
| Switch between live rates and historical counts | Tab | Click the chart |
| Refresh | `r` | Click Refresh |
| Leave the dashboard without stopping the proxy | `q` or Esc | Click Quit |

Use `aproxy tui --once` for a plain table, `aproxy tui --json` for a snapshot or
`aproxy tui --version` for the plugin version. See the
[plugin guide](https://github.com/MoYeRanqianzhi/aProxy/blob/main/docs/plugins.md)
for the handoff protocol and command registration.
