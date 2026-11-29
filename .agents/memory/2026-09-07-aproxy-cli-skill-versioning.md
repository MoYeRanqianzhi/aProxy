---
name: aproxy-cli-skill-versioning
description: 改 skill、搬 skill 目录或发大版本之前读——skill 放在 .agents/skills、latest 放最新版、旧的不兼容版本各占一个目录、迁移指南单独一个目录，以及持续更新义务
metadata:
  type: project
  scope: 仓库的 .agents/skills/ 下全部随版发布的 skill；每次发版
  status: active
  last_verified: 2026-11-29
---

# skill 的位置与版本化

## 位置（用户 2026-11-29 定）

随版发布的 skill 放在仓库的 `.agents/skills/`（原来是 `.claude/skills/`）。Claude Code 以外的 harness 基本都从 `.agents`
目录加载 skill，Claude Code 读 `.claude/skills`；仓库里只放一份，不复制。用户原话：「这只是一个移动位置任务而已，不要想的
太复杂，当然确实对CI、打包、发布、下载等部分全都有些影响」。

安装时 aProxy 把一个极简的指路 skill `aproxy` 装进用户级的 agent 目录（`~/.agents/skills/aproxy/` 与
`~/.claude/skills/aproxy/`，可用参数关掉），里面只写 aProxy 的 home 与完整 skill 所在位置，让任何 agent 都找得到
`<home>/skills/` 里的文档（任务 t32）。完整的 skill 仍装在 `<home>/skills/`，随 `aproxy install` 与二进制同版本更新；
不往 agent 目录复制整份，免得多份副本与二进制版本对不上。`npx skills add` 也会同时装到这两处。

## 版本目录（用户 2026-09-07 定，2026-11-29 修订）

- `references/latest/` 放最新版的文档；小版本直接改 latest。
- 旧的不兼容版本各占一个目录，与 latest 同级：`references/0.1.0/`。内容取自对应 tag（`git show v0.1.0:`），不复制当时的
  latest。0.1.0 的原文是中文，按 AGENTS.md 的 skill 标准重写成英文时只改语言与结构，不改它描述的行为。
- 两个版本之间的迁移指南单独一个目录，与 latest、0.1.0 同级（`references/0.1.0-to-0.2.0/`）：迁移不是哪一个版本的
  内容，是两个版本共有的。latest 里的版本对照（`compatibility/versions.md` 那张「On 0.1.0」表）随之移出或删掉。
- 0.2 → 0.3 时照常判断有没有行为断层；有就把 0.2 的文档从 tag 取出放进 `references/0.2.x/`。

此前的两次例外（0.1.0 不留存 alpha、2026-10-11 计划 D-9 的「0.2.0 不留存 0.1.0」）已被 2026-11-29 的决定取代：用户要求
「latest里面放最新版本，旧的不兼容版本单独放不同文件夹」，0.1.0 的 `install --skills-only` 会装上 0.2.0 skill 的问题因此
不处理（装到 0.1.0 的机器上也查得到 0.1.0 的文档）。

## 持续更新义务

**Why:** skill 是 agent 操作 aProxy 的依据，与代码不一致就会让 agent 做错事。
**How to apply:** 改变 CLI 用法、配置字段、默认值、行为语义、错误文案的改动，同一提交或紧随其后的提交同步更新
`references/latest/`。skill 与代码不一致按文档缺陷处理，与测试红灯同级。

**Evidence:** 用户 2026-09-07 定调；用户 2026-11-29 的几条消息（skill 换到 `.agents`、指路 skill 装进 `.agents` 与 `.claude`
并可关掉、latest 与旧版本分目录、迁移指南单独一个目录、skills-only 不处理）。
**Recheck when:** 用户改变版本化策略或 skill 位置；0.2 → 0.3 发版前。

相关记忆：[[release-engineering]]（正式发布流程）。
