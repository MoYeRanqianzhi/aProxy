---
name: aproxy
description: "Points to the aProxy skills installed with aProxy on this machine. Use whenever the user mentions aProxy or aproxy, a local proxy that retries failed LLM API requests, or wants to start, configure, connect, upgrade or troubleshoot it, write a format program for it, or check whether an aProxy format, startup plugin, theme or extension is safe. Read the full skill it points to before running any aproxy command."
---

# aProxy skills

This file only says where the real documentation is. The full aProxy skills are installed together
with aProxy, in the `skills` directory of its home, and they match the aproxy version installed
there. Read the one the task needs before running aproxy commands:

| Task | Skill in `<home>/skills/` |
|---|---|
| Run, configure, connect, upgrade or troubleshoot aProxy, including startup plugins | `aproxy-cli/SKILL.md` |
| Write or configure a format program | `aproxy-format/SKILL.md` |
| Judge whether a format program or native startup plugin is safe | `aproxy-audit-format/SKILL.md` |
| Judge whether a theme or desktop extension is safe | `aproxy-audit-theme/`, `aproxy-audit-extension/` |
| Report a new danger signal to the aProxy project | `aproxy-contribute-security/SKILL.md` |

The home is `~/.aproxy` (`%USERPROFILE%\.aproxy` on Windows), or the absolute path in the environment variable `APROXY_HOME` when it is set. So by default the skills are in `~/.aproxy/skills/`.

When that directory is missing or you cannot read files there:

- `aproxy skill list` prints where the installed skills are; `aproxy skill show <name> [file]`
  prints one file, for example `aproxy skill show aproxy-cli`.
- `aproxy skill install` installs the skills that match the installed aproxy.
- If aproxy itself is not installed, follow
  https://raw.githubusercontent.com/MoYeRanqianzhi/aProxy/main/docs/INSTALL_AGENT.md.

Prefer the skills in the home over copies found elsewhere: copies installed from the repository
follow its main branch, which can describe a different version than the one installed.
