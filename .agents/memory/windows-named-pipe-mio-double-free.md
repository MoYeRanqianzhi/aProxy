---
name: windows-named-pipe-mio-double-free
description: Windows 上 aproxy 命令（start、stop、restart 等）无声退出、退出码 0xC0000374 时，或要改 mio、tokio 的版本、改控制管道的收发方式之前读——mio 1.2.3 及更早的命名管道重复释放，是这类崩溃已知的原因
metadata:
  type: project
  scope: Windows 上经 Tokio 命名管道走控制通道的所有 CLI 进程（aproxy-ipc 的客户端）；Cargo.lock 里 mio 的版本
  status: active
  last_verified: 2026-11-30
---

# Windows 控制管道：mio 1.2.3 及更早会重复释放管道对象

**事实**：mio 1.2.3 及更早，`NamedPipe` 的读写在 `ReadFile`/`WriteFile` 返回 `ERROR_IO_PENDING`（已提交）之后，还用
`GetOverlappedResult(bWait = FALSE)` 窥看一次结果。若 I/O 驱动线程恰好已经取走这次 I/O 的完成包（例如对端刚关管道，读以
`ERROR_BROKEN_PIPE` 结束），窥看拿到这个错误，mio 就把「已提交」当成「没提交」，不为完成回调留 `Arc<Inner>` 的引用，
回调照样释放一次：管道对象被多释放一次，进程以 `0xC0000374`（STATUS_HEAP_CORRUPTION）退出，不 panic、不输出。
上游 tokio-rs/mio#2011，1.2.4 由 tokio-rs/mio#2014 修复（CHANGELOG：Fix named pipe use-after-free when I/O fails right
after submit）。aProxy 的 CLI 每次 IPC 都是「写一行、读一行就断开」，实例答完一行即关管道，正好容易落进这个窗口。

**Why:** 2026-11-20 到 11-26，CI 的 Windows 任务里 7 次 CLI 进程（`start --json` 4 次、`stop`、`restart <端口>`、
`restart all` 各 1 次）以 0xC0000374 无声退出，当时以为只有 start，3af88aa2（主线程回收运行时）没有解决。t34 查明：
我们自己在这条路径上的 unsafe 与 Windows 调用逐条核对过没有缺陷；mio 自带的竞态测试在 1.2.3 上 16 次全失败、1.2.4 上通过；
在 7a8abb93 上用 AddressSanitizer 构建的 aproxy 跑 `tests/format_protocol.rs`，11 轮里复现一次与 CI 同形的失败
（`start --json` 没有输出而实例已起来），报告是 mio `named_pipe::Inner` 的 heap-use-after-free，释放发生在 CLI 自己的
`wait_ready` → `ipc_ping_in`。升到 1.2.4 之后同样的 ASan 循环 18 轮干净（这一点单独看统计上偏弱）。
结论属于「修了一个能造成这个现象的缺陷，没有证据证明 CI 上那几次就是它」：7 次都没留下转储或 WER 事件
（原因后来查明：测试拉起的进程继承了 SEM_NOGPFAULTERRORBOX，见 [[ci-windows-crash-dumps]]）。

**How to apply:**
- Cargo.lock 里的 mio 不得低于 1.2.4。`src/daemon.rs` 的测试 `locked_mio_keeps_submitted_named_pipe_io_referenced`
  守着这个下限：`--locked` 构建只认 Cargo.lock，降回旧版本没有任何编译期提示。升级 mio 时先看它 CHANGELOG 里 Windows
  命名管道的改动（1.2.5 重写了命名管道代码，rc.1 之前没有采用）。
- 之后再出现 0xC0000374，不要默认是它：这次的证据就不再能解释，按新问题查，先拿转储或 WER 事件。2026-11-30 起
  ci.yml 的 Windows 任务失败时会上传 aproxy 与测试用 format 程序的转储和符号，并打印崩溃事件；它依赖测试步骤清掉
  继承来的错误模式，见 [[ci-windows-crash-dumps]]。
- 本机复现这类堆错误的办法：nightly 的 `-Zsanitizer=address`（MSVC 的 ASan 运行时），设 `ASAN_OPTIONS=log_path=...` 让
  测试、CLI、实例与 format 程序各写各的报告；普通循环在本机跑一百多万次管道交换也没撞上。注意：Codex 两次因内容过滤
  拒绝这类排查，交 Claude 子代理做。

**Evidence:** t34 回执 `.agents/codex.local/t34-heap-corruption.receipt.md`（本地记录：Part A 的 7 次清单与 1322 个
Windows 任务的统计、Part C 的 ASan 报告路径）；mio 1.2.3 与 1.2.4 的 `src/sys/windows/named_pipe.rs` 差异；修复提交
`c4449be6`（master）。
**Recheck when:** mio 或 tokio 换大版本；Cargo.lock 里出现第二份 mio；控制通道改用别的传输；Windows 上再出现 0xC0000374。
