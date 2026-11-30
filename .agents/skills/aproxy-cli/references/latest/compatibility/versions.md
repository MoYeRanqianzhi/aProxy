# Version compatibility: what these docs describe

Part of [compatibility.md](../compatibility.md), which lists the other parts. Which version these
docs describe, and where the documents for other versions are.

## What these docs describe

The files under `references/latest/` describe aProxy 0.2.x: 0.2.0 and the releases after it that
stay compatible with it. Builds from source and the 0.2.0 pre-releases report a pre-release version
such as `0.2.0-rc.1` and lack whatever changed after them; 0.2.0-alpha.1 and alpha.2 still had most
of the 0.1.x command line ([alpha.md](alpha.md)). Changes are listed in `CHANGELOG.md` at the root of the
repository, https://github.com/MoYeRanqianzhi/aProxy, under "[Unreleased]" until they ship; notes
for each release are on its Releases page. When a behavior or a log line quoted in these docs does
not show up on a 0.2.x instance, check the CHANGELOG before treating it as a fault: the instance may
be older than the change. Judge runtime behavior by the instance's version and command syntax by the
CLI's ([../compatibility.md, "Find the version in use"](../compatibility.md#find-the-version-in-use)).

A line that works differently keeps its own documents in a folder next to `latest/`, and a move
between two lines has a folder of its own. Pick by the version in use:

| Version in use | Read |
|---|---|
| 0.2.x | the files under `references/latest/` |
| 0.1.x (`aproxy --version` prints `aproxy 0.1.0`), staying there | [../../0.1.x/overview.md](../../0.1.x/overview.md), which leads to the other 0.1.x files. Much of what `latest/` describes does not exist in 0.1.0, so do not apply it to a 0.1.x instance |
| 0.1.x, moving to 0.2.x or back | [../../0.1.x-to-0.2.x/moving.md](../../0.1.x-to-0.2.x/moving.md) for the steps; [../../0.1.x-to-0.2.x/differences.md](../../0.1.x-to-0.2.x/differences.md) lists what changes for the user, row by row |
| 0.2.0-alpha.1 or alpha.2, or a 0.1.0 alpha build | [alpha.md](alpha.md) |

For a version newer than these docs, refresh them: `aproxy install` updates the skill documents in
`<home>/skills/` together with the binary, and `aproxy install --skills-only` updates only the
documents. Agents find them there through the small pointer skill `aproxy` that install puts into
`~/.agents/skills/` and Claude Code's skills directory; an agent that loads this skill from a copy
somewhere else keeps reading that copy until it is refreshed or replaced with a link.

aproxy-format, the companion format program, is released separately (tags `format-v*`) with its own
version numbers; the aproxy-format skill keeps folders for its versions the same way.
