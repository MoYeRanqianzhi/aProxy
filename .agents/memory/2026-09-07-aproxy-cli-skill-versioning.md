---
name: aproxy-cli-skill-versioning
description: 搬动 skill、改 skill 的安装方式或发版之前读——skill 放在仓库的 .agents/skills、安装时往用户的 ~/.agents 与 ~/.claude 放极简指路 skill、各版本文件夹现在有哪些，以及 skill 与代码同步更新的义务
metadata:
  type: project
  scope: 仓库 .agents/skills/ 下全部随版发布的 skill 与它们的安装；每次发版
  status: active
  last_verified: 2026-11-29
---

# skill 的位置、指路 skill 与现有的版本文件夹

修改 skill 内容之前先读 [[skill-version-folders]]，那里是按版本分文件夹的规则；这里记位置与现状。

## 位置（用户 2026-11-29 定）

随版发布的 skill 放在仓库的 `.agents/skills/`（原来是 `.claude/skills/`）。用户：Claude Code 以外的 harness 基本都从
`.agents` 目录加载 skill；仓库里只放一份，不复制到 `.claude`。「这只是一个移动位置任务而已，不要想的太复杂，当然确实对
CI、打包、发布、下载等部分全都有些影响」。

## 指路 skill（用户 2026-11-29 提出，任务 t32）

安装时往用户级的 agent 目录放一个极简的 skill `aproxy`：`~/.agents/skills/aproxy/` 与 Claude Code 的
`~/.claude/skills/aproxy/`（设了绝对路径的 `CLAUDE_CONFIG_DIR` 时在它下面）。它只写 aProxy 的 home 与完整 skill 的位置，
让任何 agent 都找得到 `<home>/skills/` 里的文档；可用参数不放。完整的 skill 仍只装在 `<home>/skills/`，随二进制同版本更新，
不往 agent 目录复制整份，免得多份副本与二进制版本对不上。`npx skills add` 同样会装到这两处，README 写它的用法。

## 现有的版本文件夹（2026-11-29）

- aproxy-cli、aproxy-format 都分三个文件夹：`references/latest/` 描述 0.2.x；`references/0.1.x/` 是 0.1.0 的文档，取自
  `v0.1.0` tag 的中文原文，按 AGENTS.md 的 skill 标准改成英文，原文与 0.1.0 源码不符的几处按源码改正（CHANGELOG
  「skill 按版本分文件夹」列了例子）；`references/0.1.x-to-0.2.x/` 是迁移指南（aproxy-cli：`moving.md` 步骤与退回、
  `migrate.md`、`renamed-keys.md`、`differences.md`；aproxy-format：`moving.md` 讲转换器与 `agg.toml` 怎样换成
  `[[format]]`）。aproxy-cli 的 `latest/compatibility/` 只剩 `versions.md`（该读哪个文件夹）与 `alpha.md`。
- `aproxy migrate` 输出的 `section` 是相对 aproxy-cli `references/` 的路径，指向 `0.1.x-to-0.2.x/` 里的文件
  （2026-11-29 交 t33 改值并加锚点测试）；移动这些文件或改标题时要同步改代码里的那份列表。
- 0.1.0 的 `install --skills-only` 会把 0.2.0 的 skill 装到 0.1.0 的机器上，用户定不处理：0.2 的 skill 里有 0.1.x 的文件夹。
- 此前的两次「不留存」例外（alpha → 0.1.0；2026-10-11 计划 D-9 的 0.1 → 0.2）已被上面的决定取代，git 历史可查。

## 持续更新义务

**Why:** skill 是 agent 操作 aProxy 的依据，与代码不一致就会让 agent 做错事。
**How to apply:** 改变 CLI 用法、配置字段、默认值、行为语义、错误文案的改动，同一提交或紧随其后的提交同步更新
`references/latest/`。skill 与代码不一致按文档缺陷处理，与测试红灯同级。

**Evidence:** 用户 2026-09-07 定调；用户 2026-11-29 的几条消息（skill 换到 `.agents`；指路 skill 装进 `.agents` 与 `.claude`、
可用参数关掉、仓库里不复制两份；latest 与旧版本分文件夹、迁移指南单独一个文件夹；skills-only 不处理）。
**Recheck when:** 用户改变 skill 的位置或安装方式；0.2 → 0.3 发版前。

相关记忆：[[skill-version-folders]]、[[release-engineering]]。
