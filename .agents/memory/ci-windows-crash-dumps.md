---
name: ci-windows-crash-dumps
description: 要从 CI 的 Windows 任务拿崩溃转储或崩溃事件时，或者改 ci.yml 里跑测试、登记 LocalDumps、上传转储的步骤之前读——runner 的 shell 自带 SEM_NOGPFAULTERRORBOX，不清掉它，WER 不会为测试拉起的进程留下任何东西
metadata:
  type: project
  scope: GitHub Actions 的 windows-latest（2026-11 是 Windows Server 2025，10.0.26100）；ci.yml 的 Windows 任务，以及任何在 Actions 的 Windows 步骤里起进程、又想要 WER 转储或崩溃事件的地方
  status: active
  last_verified: 2026-11-30
---

# CI 的 Windows 任务：要转储，先清掉继承来的 SEM_NOGPFAULTERRORBOX

**事实**：Actions 在 Windows runner 上起的 shell 自带错误模式 SEM_NOGPFAULTERRORBOX（pwsh 步骤里的子进程看到
0x8003，Git Bash 步骤里是 0x3），子进程创建时原样继承，cargo 和测试二进制都不改它。带着这一位的进程崩溃时系统
不交给 WER：堆损坏（0xC0000374）、访问违例（0xC0000005）、fastfail（0xC0000409）三种都既不写 LocalDumps 的
转储，也不写应用日志的事件 1000。清掉这一位（或子进程以 CREATE_DEFAULT_ERROR_MODE 创建）之后，三种都留下完整
转储和事件，一个小程序每次崩溃只要 0.2 到 0.3 秒；没登记 LocalDumps 的程序崩溃也不会卡住（镜像设了 DontShowUI、
ForceQueue，WerSvc 平时 Stopped、按需启动）。

**Why:** 从 2026-11-21 起 ci.yml 已给 aproxy.exe 登记 LocalDumps，aproxy 在测试里以 0xC0000374 退出的 5 次却
一份转储都没有（见 [[windows-named-pipe-mio-double-free]]），当时怀疑 WER 服务，加了打印服务状态的步骤也没看出
原因。2026-11-30 在排查分支上让小程序沿同一条链（pwsh → cargo → 测试二进制 → 子进程）故意崩溃，才查明是继承来的
错误模式；那 5 次是推断与此吻合，当时的进程没有留下可以直接核对的记录。

**How to apply:**
- ci.yml 的 Windows 测试步骤在起 cargo 的同一个 pwsh 里先清掉这一位。错误模式按进程记，放在另一个步骤里无效；
  登记 LocalDumps、失败时打印事件、上传转储这几步都靠它，改测试步骤（换 shell、换测试运行器）时保留。
- LocalDumps 按可执行文件名登记。测试拿 example 当 aproxy 命令行或 format 程序跑（format-start-clock、
  format-echo、format-official），名字跟着 example 走；新增这类 example 时一并登记，并上传它的 exe 与 pdb
  （在 `target/debug/examples/`，pdb 文件名里连字符换成下划线）。
- 别的工作流（release.yml 等）的 Windows 步骤同样带着这一位，要在那里拿转储，照同样的做法。
- 本机复现崩溃、想要 WER 转储时，先确认进程的错误模式里没有这一位（GetErrorMode），本机的 shell 未必是默认值。

**Evidence:** 排查分支 `probe/wer-dumps` 的工作流（分支用完已删，run 仍可按编号查看）：run 46352405690（继承 0x8003 时三种崩溃 0 份转储、0 个事件；
CREATE_DEFAULT_ERROR_MODE 的子进程 3 份转储与事件）；run 46352752612（pwsh 里清掉这一位后，直接运行与经
cargo test 拉起的子进程都留下转储）。修改提交 `7afd592f`（master）。
**Recheck when:** windows-latest 换镜像；Actions runner 大版本升级；ci.yml 的测试步骤换 shell 或换测试运行器
（例如 nextest）；CI 上又出现崩溃却没有转储。
