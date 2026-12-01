# 文档索引

## 面向人类（./docs/）

- `docs/architecture.md` — 架构总览：模块职责、重试/流式回放、守护模型、IPC、restore、日志治理
  （**待同步**：main.rs 拆分后的模块分工、磁盘缓存双模缓冲）
- `docs/benchmark.md` — 0.2.0 的性能实测（与 0.1.0 对比；数据来自 p01–p03，见 `.agents/plan/perf-0.2.0.md`）

## 面向 AI 用户（.agents/skills/）

- `aproxy/` — 极简指路 skill，安装时复制到用户的 `~/.agents/skills/` 与 Claude Code 的 skills 目录
- `aproxy-cli/` — aProxy CLI 全量参考（SKILL.md 导航 + `references/latest/` 描述 0.2.x，`references/0.1.x/`
  是 0.1.0 的文档，`references/0.1.x-to-0.2.x/` 是迁移指南）；位置、版本文件夹与持续更新义务见
  `.agents/memory/2026-09-07-aproxy-cli-skill-versioning.md` 与 `.agents/memory/skill-version-folders.md`
- `aproxy-format/` — format 程序编写指南（同样分 `references/latest/`、`0.1.x/`、`0.1.x-to-0.2.x/`：
  协议逐字段、模板、官方 aproxy-format 各角色、排错）；设计决策见
  `.agents/memory/2026-09-23-transform-format.md`
- `aproxy-audit-*`、`aproxy-contribute-security/` — 审查第三方 format、主题、扩展，与向项目提交危险信号

## 面向 agent（./.agents/）

- `AGENTS.md`（仓库根）/ `CLAUDE.md` — 工作约定
- `.agents/MEMORY.md` — 关键记忆索引
- `.agents/memory/` — 长期记忆（架构决策、审查结论、环境事实）
- `.agents/TODO.md` — 共享待办
- `.agents/bench/` — 压测编排脚本与原始采样数据（before/after CSV）
- `.agents/docs/` — 开发文档（本文档树）
- `.agents/review/` — 审查记录：`2026-09-08-第四轮-看门狗与文档一致性.md`；
  `2026-10-04-0.1.0发布前-13维审查.md`（0.1.0 正式发布前全量审查：7 项发布阻断、
  11 项发布前应修、15 项待用户拍板决策、0.1.x/0.2.0 路线图、0.2.0 UI 方案，
  附 88 条确认发现、60 条 P3、113 条建议全表——处置前先读它）

## .agents/docs/ 实际内容

- `daemon-model.md` — 守护进程运行模型决策记录（为什么命名管道而非端口、
  实例键=端口号、restore 记录的生命周期、.restore 不被 status 清理的原因）
- `review-history.md` — 各轮审查的发现与修复分布、有意跳过项及其理由
- `environment.md` — 开发环境事实（本机代理环境变量污染与 NO_PROXY 隔离、
  生产实例保护约定、测试端口派生规则）
- `unix-testing.md` — unix 分支首次实机测试报告（2026-09-09，Ubuntu 实机）：
  5 个 unix 专属缺陷的发现与修复、功能/并发/内存/perf/体积全套数据、
  mock 脚本教训、遗留事项清单
- `unix-stress-review.md` — unix 分支压力实测审查报告（2026-09-10 第二轮）：
  代码逐行审查 + 10 项压力场景实测的问题归档（S1 respawn 竞态/S2 claim 覆写/
  S3-S6 遗留占位与多端差异），含根因链、实测证据、修复方向与探针复现指引；
  探针资产 `.agents/bench/probe/`
