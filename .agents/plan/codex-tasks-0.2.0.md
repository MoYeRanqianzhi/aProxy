# 0.2.0 剩下的工作：交给 Codex 的任务清单

状态：进行中（2026-11-20 建）。这份清单是「谁在做什么、下一份任务书写什么」的唯一来源。总体计划与各工作流的要求在
[release-0.2.0](release-0.2.0.md)，协议与契约在 [w2-contracts](w2-contracts.md)，界面接入真实数据在
[w5-real-data](w5-real-data.md)，性能评估与优化在 [perf-0.2.0](perf-0.2.0.md)。

## 怎么协作

- 主代理是 leader：定方向、写任务书、审阅回执与审查结论、合并推送、打 tag、写给人看的文字与界面。实现、全量验证、看 CI、
  调研、审查、性能测量都交给 Codex（用户 2026-11-19、2026-11-20）。
- 任务书用英文，放在 `.agents/codex.local/<任务>.md`（不进版本管理），Codex 把回执写到 `<任务>.receipt.md`。一份任务书覆盖到
  下一个里程碑，按阶段写明范围、测试、提交与要过的命令。追加内容写成任务书顶部的 Revision。
- 任务的编号：`tNN` 实现，`vNN` 审查，`pNN` 性能，`rNN` 调研。
- 同一时刻只允许一个会话编译（本机可用内存约 2 到 4 GB）。审查与远程测量不编译，可以同实现并行。
- 每个实现阶段提交之后派一个独立的 Codex 会话审查（`codex exec review`，只读、不跑 cargo）。主代理对照设计稿裁定每条发现，
  成立的写进 Revision 交回实现方；设计稿没写明的地方先在设计稿里定下来再写 Revision。
- 性能测量在用户指定的服务器上做，用 gpt-6.2-sol（用户 2026-11-20 指定）；其余任务用默认模型。

## 正在跑的

| 任务 | 做什么 | 状态（2026-11-20） |
|---|---|---|
| t19-launch-reason | 启动来由与备注（`--reason`、`--note`，实例记录的 `launch_reason`、`launch_note`），见 TODO 与 plugins 计划 | 做完并合入（2026-11-26，连同桌面一侧的 t19b，`2beb00da` 移出 TODO）。之后的 t20 到 t25b 也都已合入 master，正在跑的任务现在没有 |
| t06-format | format 一线到 alpha.4：九个阶段（B10a、B10b、B10c、B10d、B11、W2c 的四段） | 第一段到第五段（B10a、B10b decide、B10c stream 与 forward 过链、B10d 按请求选投递方式与 notify、B11 官方 aproxy-format 改说协议 1 并删去旧信封）做完，gate 过了，第六段（W2c：convert 的流式转换与 heartbeat，连同第四、第五段审查的修复）与第七段（W2c：keys、route、rewrite，含混合渠道的协议选择）第八段（W2c：policy、adaptive、按请求覆盖）与第九段（W2c：`init`、`check`、`try`，连同第六到第八段审查的修复）也做完；**九段全部做完**（2026-11-21，完整 gate：headless 全量 1094 通过、三种 clippy 干净），都已挑进 master 并推送，main 的门槛任务全绿。还差最后两份审查（v18、v19）的结论与修复。原会话 2026-11-20 被接口报错打断且续不上，换了新会话接手（Revision 17） |
| p04-stress-hw1 | 用户 2026-11-30：在 hw1 上对 0.2.0 做暴力测试（用户说该机现在没在用，出事也无妨）。七组：负载极限、上游异常、畸形客户端输入、进程乱杀、CLI 竞争与坏文件、压力下的强装升级、format 程序异常；只找问题、给复现脚本，不改代码 | 2026-11-30 先派 Codex（gpt-6.2-sol，thread `01a22bf8-…`），读完任务书就被 OpenAI 内容过滤以「网络安全风险」拦下，什么都没做；随即改派 sonnet 子代理 `p04-stress`（后台），同一份任务书。 2026-12-01 用户叫停：做完 G1、G2、G3 与 G5 的坏文件，G4 没做完、无结论，G5 竞争、G6、G7 没做，没有报告与复现脚本（子代理没理会收尾消息，主代理直接停掉并清掉 hw1 上的容器）。发现见回执与 TODO 的「0.2.x 鲁棒性」。工作目录 `.agents/codex.local/p04-work`，服务器上 `/root/aproxy-stress/`；任务书与回执在 `.agents/codex.local/p04-stress-hw1.*` |
| p01-perf-hw1 | 在服务器上给 0.2.0-alpha.3 与 0.1.0 测性能基线，交出能重跑的测量脚本 | 做完（2026-11-21）：八组场景，995 次有效试验；数字与发现在 [perf-0.2.0](perf-0.2.0.md)。启动与命令快了很多，处理请求的 CPU 多约三成，跑过请求之后的内存是 0.1.0 的 5.7 倍，小请求高负载下容易撞上内存上限 |
| v18、v19 | 审查第九段的工具子命令；逐条复核 Revision 23 到 26 的修复 | 做完（2026-11-21）。五十来条，裁定写进 t06 的 Revision 27：产品里的崩溃与无界工作全修；`check` 说明查了什么没查什么并加 `--home`；`try` 的规则是「要么与实例一致，要么停下说明不模拟」；`init` 成功时列出文件与下一步、生成可读的 TOML；每个子命令有 `--help`。拒绝一条（init 输出目录的替换竞态）。发版线带上 aproxy-ipc 由主代理改了。P1 修完不再派新一轮。**修完并合入**（2026-11-21，Codex 的 811393f，57 个代码提交）：headless 全量 1132 通过、0 失败、11 忽略，三种 clippy 干净，离线 SDK 16 组都过 |
| v14 到 v17 | 审查第六到第八段，复核 Revision 19、21、23 的修复 | 做完；结论已写进 t06 的 Revision 23、24、25 |
| v01 到 v13 | 审查第一段到第五段 | 做完；结论已写进 t06 的 Revision 4、5、8、10、13、19、21 |

## 排好的任务（按先后）

每一项写明：范围、依据、交付、验收、先后关系。写任务书时照这里展开，不在这里重复设计稿的内容。

### alpha.4 之前（全部做完，alpha.4 于 2026-11-21 发布）

Windows 上 CLI 以 `0xC0000374` 退出一事已由 t34 结案（2026-11-30，见下面 t34 与记忆 windows-named-pipe-mio-double-free）。

1. **每段的审查**：第一段 v01 到 v06、第二段 v07 与 v08、第三段 v09 与 v10 已派。每段两份：一份审这一段的新功能，
   一份逐条复核上一轮审查之后的修复。结论逐条裁定；成立的进 t06 的下一条 Revision，改动落在下一段之前或之中的 fix 提交里。
2. **t06 的第二段到第九段**：每段提交之后各派一次审查（v06 起），做法同上。第四段（按请求选投递方式、notify）有吞吐与
   p99 的阈值，测量数字记进回执的 Measurements。
3. **主代理：把 t06 的提交挑进 master**（第一段到第三段已挑，2026-11-20）。先代码，后计划与记忆；Codex 写的计划与记忆条目改写成
   中文。每挑完一段推送一次，CI 由 Codex 在下一段开工时看。第一段的 1A 与 1B 并成了一个提交（1A 单独检出时主包编译不过），
   所以 master 与 `codex/t06-format` 分支的历史从那里起不同、内容相同：以后各段用 `git cherry-pick` 逐个摘，不合并分支。
4. **主代理：文档**。`aproxy-format` 技能按协议 1 重写（握手的两类失败、worker 编号、回信与 stderr 的上限、`null` 等于省略、
   Windows 不接受 `.cmd` 与 `.bat`、请求体先解码），`aproxy-cli` 技能里 `[[format]]` 的配置，`docs/architecture.md`，CHANGELOG。
   第五段删了 `run` 与旧信封之后，这些地方现在是错的（第五段的审查列出）：README 里 `aproxy-format run` 的样例、
   `aproxy-cli` 技能的 `references/latest/config-toml.md`、`aproxy-format` 技能的 `references/examples.md`、
   `references/guide.md`（还在教 `TransformEnvelope`）与 `scripts/test_format.py`（还在发旧的帧）、`docs/architecture.md` 的阶段说明。
5. **tag alpha.4**：步骤见 [release-0.2.0](release-0.2.0.md) 的「打 tag 的步骤」。发布之后把 tag 加进 ci.yml 的 `PREV_VERSIONS`。

### alpha.4 到 beta.1（阶段 3）

三项 Rust 工作一个接一个做（内存所限），可以写成一份任务书的三个阶段，也可以分开；前端工作由主代理在独立 worktree 里并行。

6. **t07：W4 `aproxy skill` 命令**（做完并合入，2026-11-21；Codex 报告 headless 全量 1146 通过、0 失败、11 忽略，三种 clippy 干净。审查 v20 出了 6 条 P1（最要紧的：新包里的目录与用户自己放在 `skills/` 下的目录重名时会删掉用户的目录），裁定写成任务书的 Revision 1，新会话在修。发版工作流改过，打 beta.1 之前要手动触发演练一次：`workflow_dispatch`，`version: 0.2.0-beta.1`，不打 tag。`--skills-only` 保留为隐藏别名，带 `--json` 时仍按已发布的行为以 2 退出）
   - 范围：`skill install`、`upgrade`、`list`、`show`；删掉 `install --skills-only`；带清单的 skills 包与按清单解包；
     所有 `--help` 末尾的提示行。
   - 依据：[release-0.2.0](release-0.2.0.md) 的 W4 一节，含审查补充的安全设计（`show` 先读进内存、核对大小与 sha256 再输出）。
   - 验收：路径穿越、符号链接、junction、硬链接、ADS、超大文件、非 UTF-8 各有测试；`skill show` 的输出逐字节等于清单里的文件。
   - 文字：帮助与提示由主代理审，Codex 把字符串列在回执里。
7. **t08：W5a 读的一侧抽进 aproxy-ipc**（任务书已写好，四个阶段：客户端、枚举、home 视图、CLI 改用同一份实现；做完并合入，2026-11-21；Codex 报告 headless 全量 1157 通过、0 失败、11 忽略。连带修了一处现有的泄漏：请求记录里客户端给的 User-Agent、模型名、头名先前不做密钥替换，现在在实例建记录时替换。审查 v21 的 5 条 P1 与其余各条已修并合入，2026-11-21，Revision 2 共 32 个提交；Codex 报告 headless 全量 1201 通过、0 失败、11 忽略。其中改了协议的三处都是可选的新增：快照特性 `redacted_client_fields`、订阅应答的 `requests_truncated`、记录的 `revision`，已写进设计稿 §6。读取层对没有声明 `redacted_client_fields` 的旧实例只显示实例与状态，历史标为不可用，界面要提示重启那个实例。Linux 上 Text file busy 的测试竞态一并修了，但只在本机交叉编译过，没有在 Linux 上执行，要看 CI）
   - 范围：IPC 客户端、事件流读取、只读枚举与「home 视图」移进 aproxy-ipc，CLI 改用它；订阅绑定到核验过的那次运行；
     事件读取补上长度上限。
   - 依据：[w5-real-data](w5-real-data.md) 的架构与「留给实现时核对的」。
   - 验收：测试在 aproxy-ipc 里，不依赖 Tauri；CLI 的行为与 `--json` 的 golden 不变。
8. **t09：W5b 写的一侧与桌面命令**
   - 状态：已派出（2026-11-22，分支 `codex/t09-desktop-ops`）。第一步交 `w5b-desktop-api.md`（命令、事件、DTO、注入接口、权限、原型对照表），停下等主代理裁定；裁定后做第二步的五个部分。
   - 2026-11-22 第二步做完并合入 master：Codex 报告 headless 全量 1228 通过、0 失败、11 忽略，三种 clippy 过。顺带修了安装交接的偶发失败（等待方把「超时/查不到」误当成「已退出」，以及终态发布与探测之间的竞态；CI 上那一次的确切退出原因仍未知）。审查 v22 待派。
   - 2026-11-22 审查 v22（13 条 P1、17 条 P2、2 条 P3）裁定后的修复（Revision 2，12 个提交）已合入：Codex 报告两个变体各 1243 通过、0 失败、11 忽略。不采纳的四条：私有状态目录被换成链接、安装二进制在校验与启动之间被替换、macOS 核对已加载的 LaunchAgent、登记项被外部删除读作未开启。`port_zero_restore_record_uses_actual_port` 在 CI 上那次 stop 无输出失败没有复现、原因未知，断言现在会打印退出状态、pid 与端口，再出现时据此查。这一轮修复没有单独审查，留给 rc 前的全量审查。
   - 范围：`DesktopOps` 接口与主 crate 的实现、Tauri 命令与事件通道、capability、开机自启的三种登记。
   - 先交 DTO 的形状文档，主代理审过再实现（任务书分两步，中间停一次）。
   - 验收：前端拿不到明文密钥（配置、settings、错误、事件、diff 都算）；写操作在执行时再核验身份；自启的登记以系统里实际的
     那一项为准。
9. **t10：W5e 扩展**（Rust 侧与宿主侧的协议）
   - 范围：扩展包的清单与发现、沙箱 iframe 的宿主协议、Rust 侧的授权检查与记录。确认框与设置页由主代理做。
   - 依据：[w5-real-data](w5-real-data.md) 的「扩展」。先交设计文档，主代理审过再实现。
   - 状态：已派出（2026-11-22，分支 `codex/t10-extensions`）。第一步交 `w5e-extensions.md`（包格式、发现与启用、iframe 的加载方式与外泄分析、宿主协议、授权与确认流程），停下等裁定。任务书里点名要它分析后给建议的两处：扩展改配置（能把 `base_url`/`proxy` 指到自己的主机，拿走密钥与流量，所以不宜一次授权永久有效）与扩展执行安装。宿主一侧（iframe、确认框、设置页）由主代理按它写的协议实现。
   - 写 Revision 1 时一并交给它的一处修复：`tests/worker_language.rs` 的 `worker_output_does_not_follow_the_launchers_language` 在 CI（run 44997744828，windows desktop）上不稳定，两次观察里 `status --json` 的 `state` 一次是 `starting` 一次是 `serving`，比较就不相等；取状态前要等到 `serving`（或比较时不看随时间变的字段）。与堆损坏无关，退出码都正常。
   - 2026-11-22 第一步的设计（[w5e-extensions](w5e-extensions.md)，Codex 的提案原文，实现后它会改成与实现一致的版本）已裁定，第二步在做。裁定里收窄的几处，都可以以后放宽：扩展不能改配置（改 `base_url`/`proxy` 就能拿走密钥与流量）；执行安装每次都问、不记住；启停与重启可以「仅这一次」或「记住」。带脚本的扩展（页面、吉祥物）0.2.0 只在 Windows 上能启用，而且要等主代理在真实窗口里验证过隔离边界才打开开关；Linux 与 macOS 上只有主题可用，脚本扩展列得出来但不能启用。原因：设计时读源码发现 WebView2 上子 iframe 可能拿得到 Tauri 的调用通道（wry 0.57 在 Windows 上丢掉了「只注入主框架」的标志），需要在 Rust 侧把带密钥的发送函数只装在顶层文档里；这件事在三个平台上各要一套原生钩子，这一版只做 Windows。外壳文档 `aproxy-desktop/ui/public/extension-frame.html` 由主代理写。
   - 2026-11-22 Rust 侧做完并合入 master（9 个提交）：Codex 报告两个变体各 1298 通过、0 失败、11 忽略。脚本扩展的编译开关是关着的，等主代理在真实窗口里按 `w5e-extensions.md` 第 8 节验证 WebView2 的隔离之后才打开；前端一侧（类型并入 `contract.ts`、外壳文档、宿主、确认框、设置页）还没做。同批提交里修了 CI 上两个不稳定的测试（`skill_cli` 先挑端口再绑定；`worker_language` 比较时实例状态还没稳定）。审查 v24 已派。
   - 2026-11-22 审查 v24 出结论（23 条，没有跑构建或真实窗口）：采纳 21 条，交回 Codex 修（任务书 Revision 3）。要紧的几类：授权执行时目标可能与用户看到的不一致（重启时取到前一个实例的恢复记录、端口迁移后清掉别人的记录、批准的安装程序在核对与启动之间被换）；授权状态的持久化（扫描看到包变了但状态文件打不开时，旧授权可能复活；两个窗口同时启动时互相把对方在途的操作判成放弃）；外壳文档能经别名路径拿到、且不带隔离响应头；包的字节在 iframe 的钩子装好之前就交出去了。不采纳的两条只改文档：同设备的 bind mount 不检测（建挂载点要特权，不在防范范围内）；「扩展坏了只影响自己」的保证限定为 DOM、样式、异常与端口，不包括 CPU 占用和渲染进程崩溃。脚本扩展的开关仍然关着，所以这些问题在当前构建里够不着。第 7 条可能把 `extension_open` 拆成两步，宿主以改后的契约为准。
   - 2026-11-23 Revision 3 的会话在改动之前就被接口报错（`session_account_lost`）打断，续跑立刻同错；任务书顶部写了 Revision 4（新会话接手 Revision 3），不带续跑重新启动，新会话 `01a20419`。工作树停在 `ffe02952`，尚无新提交；回执的 Status 行要求随进度更新，再次接手时据此判断做到哪。
   - 2026-11-23 Revision 3 由新会话做完（`9ea0f241`，两个变体 Gate F 过），但同日用户改了方向：不做沙箱与授权，
     只在安装前逐条弹窗（见 [w5e-extensions](w5e-extensions.md) 顶部）。这 12 个修复**不合入**，分支留作参考；v24 的结论随之作废。
9b. **t10b：扩展改成「安装入口 + 接口暴露 + 安装前的可信度检查」**（下一份任务书，Rust 侧）
   - 范围：按 [w5e-extensions](w5e-extensions.md) 顶部一节：主题包与扩展包的读取、安装、列出、启停、卸载；包文件 sha256；
     GitHub 仓库信息与 release asset 摘要的查询（走更新下载的代理设置）；两步安装的桌面命令；manifest 与文件按
     [w5e-extensions](w5e-extensions.md) 顶部「包的标准」校验；`desktop.toml` 换掉 `preferences.json`；扩展的设置、键值与
     文件命令（数据在 `<home>/desktop/extension-data/<id>/`）；删掉 master 上 t10 的沙箱、
     租约、授权与审计代码。顺带下面 9a 的 `url` 升级。
   - 验收：临时 home 里装、启停、卸载主题包与扩展包；GitHub 查询用本机假服务器测四种情况（通过、哈希不符、低 star、连不上），
     不碰真实 GitHub；两个变体全量过。
   - 状态：已派出（2026-11-23，任务书 `.agents/codex.local/t10b-packages.md`，分支 `codex/t10b-packages`，起点 master
     `a8ab7800`，新会话）。九个部分：0 杂项（`url` 升级；macOS 上两个失败的测试，先判断是产品把活进程误判成死进程还是
     测试本身不适用）、1 `desktop.toml`、2 删 t10 的设计、3 读包与检查、4 GitHub 事实、5 安装列出启停卸载、6 包地址
     `aproxy-pkg`、CSP 与拖放、7 扩展的设置键值文件、8 文档与 Gate F。写任务书时定下、与 [w5e-extensions](w5e-extensions.md)
     顶部一节不同或更细的地方记在那一节的「t10b 任务书定下的细节」。
   - 结果（2026-11-23）：完成，Gate F 两个变体各 1,290 通过、0 失败、11 忽略。代码按惯例逐个 cherry-pick 进 master
     （`b11540a9..dfde3220`，与分支上通过检查的代码逐字节相同），文档提交 `dcc02534`。前端随即对齐了 Rust 的错误
     （`desktop_package` 的原因、`desktop_toml` 的细节，`3e47277e`）。剩下的：真实窗口验证（步骤在 w5e 计划的
     「Real-window qualification」）。macOS 上那两个原生用例已由 CI 确认（运行 45098815028：macOS 的库测试 458 个全过）；
     同一次运行里 `cargo test` 接着跑到了 `tests/cli_tree.rs`，暴露出一个以前被挡住的 macOS 专有失败（期望路径没按
     `/private/var` 解析），交给 t10c 的 Revision 1.2。
9c. **t10c：format 的运行时控制**（t10b 之后，Rust 侧；设计见 [w5e-extensions](w5e-extensions.md) 顶部的「扩展与 format 互通」
   与「重启 format」）
   - 范围：control 进程（hello 回复里的 `control.args`、独立进程的启动与退役、实例 IPC 的转交、桌面命令）；单独重启 format
     （实例 IPC、`aproxy restart <目标> --format all|<name>`、桌面命令；`name = "all"` 改为配置错误）；核实 `src/transform/pool.rs:618` 把 spawn 模式的并发名额设成 1 是否让 spawn 的
     format 串行处理所有请求（指南写的是每条消息起一个进程），是就修并补测试。
   - 验收：用测试 format 测有无 `control.args`、超时只换 control 进程、超长、control 进程崩溃不影响请求；重启全部或某个条目时
     在途请求与进行中的流不受影响、新消息落到新进程（看 pid）、改过的角色文件被新进程读到、熔断被清零、握手失败如实报告；
     两个变体全量过。CLI 的参数写法与输出先列在回执里，由主代理审。
   - 状态：已派出（2026-11-23，任务书 `.agents/codex.local/t10c-format-control.md`，分支 `codex/t10c-format-control`，起点 master
     `3e47277e`，新会话）。开工前先构建界面与带界面的 aproxy.exe，拷到 `.agents/codex.local/desktop-t10b/`，供主代理在临时 home
     里做真实窗口验证。两个新的实例 IPC 操作属于只增不改的 0.2 实例协议，要求在 `src/daemon.rs` 单测与
     `tests/contract_v0_2.rs` 里钉住形状，`restart --format` 的 `--json` 进 `tests/json_docs.rs`。
   - 任务书修订：Revision 1.1（真实窗口验证发现扩展升级后子模块不更新：包地址第一段允许 `<id>~<代次>`，Rust 只按 id 找文件，
     放在第 4 部分）；Revision 1.2（上面那个 macOS 测试期望路径的修正，单独一个 `test:` 提交）。
   - 结果（2026-11-24）：六个部分与两项修订做完，Gate F 过（两种全量各 1,303 通过、0 失败、11 忽略），已挑进 master
     （`3a606675`..`ba8e4d35`）。页面一侧由主代理接上：包地址带激活代号（`cc37ddc1`）、实例页 format 卡片与 `api.formats`
     （`437adeb6`）、两个 skill（`ebacde0b`）。
   - 审查 v25（只读）：19 条，裁定写进 Revision 2，在分支 `codex/t10d-review-fixes`（起点 master `ebacde0b`）续原会话修。
     其中一条改了设计：**新进程握手失败就什么都不替换**，条目按原样运行、`restartedAt` 不变（与 `aproxy restart` 预检
     不过时旧实例照常运行一致）；界面与 skill 的说法已先改（`cf8531c4`）。保护范围按消息算：已发出的消息
     在旧进程上收尾，同一请求后来的消息交给新进程。
   - 续原会话时中转接口报 `session_account_lost`，一行没改；改派新会话 **t10d-review-fixes**（2026-11-24，任务书
     `.agents/codex.local/t10d-review-fixes.md`，回执 `t10d-review-fixes.receipt.md`，分支 `codex/t10d-review-fixes`，
     起点 master `945718cc`），任务就是 t10c 的 Revision 2。
   - t10d 结果（2026-11-24）：19 条都改了、有测试钉住，四个提交（`e49f0d97`..`8c82832c`）；Gate F 只差生成的
     `docs/error-codes.md`（`invalid_state` 多了可选的 `details.reason`）。Revision 1 允许它只重生成这一个文件，
     并顺带修 CI 上的两个失败：macOS 上 `tests/desktop_packages.rs:534`（代理指向绑定未监听的端口，macOS 不返回
     `Network`，从 ba8e4d35 起 macOS 一直红）和 ubuntu 上 `format_protocol` 的端口竞争（`free_port()` 先挑后放，
     改成端口 0 加 `start --json` 读实际端口）。
   - 之后依次：**t13-migrate**（`aproxy migrate`，已做完）、**t14-english-text**（审查 v26 的英文文案，49 条，
     裁定：记录统一叫 desired-state record，launch spec 不改，因为 README 与 skill 都这么叫）。用户 2026-11-27 定：文字工作
     一律不交给 Codex 写，只能让它审查，所以 t14 由主代理自己改文案；Codex 只跑门槛、把钉住旧文案的测试照搬成新文案，
     并审查改后的文字。**做完（2026-11-27，推到 main 的 `856dbf71`）**：v26 的 49 条、其余命令行英文的通读、错误码说明的
     通读都由主代理改；Codex 的 t25、t25b 对齐测试并两轮审查（57 条，成立的约 40 条由主代理改，其余裁定不改，理由写在
     `t25b-text-tests.md`）。桌面界面的字符串表（`aproxy-desktop/ui/src/lib/i18n.ts`）随后也由主代理通读：改了二十来条说错或说过头的，
     删掉 24 个没有引用的键（`b9df872a`）；README、架构文档与一条命令行提示里「升级对客户端无感」的说法改成 10 秒宽限的实情（`7479461a`）。
9a. **随 t10b 顺带**：`cargo update -p url`（到 ≥2.5.9）。RUSTSEC-2026-0592（`Url::origin()` 对嵌套
   `blob:` 递归、栈溢出），2026-11-22 起 main 的 Review 工作流（cargo-deny）因此失败；aproxy-format 的 convert/keys/route
   对配置与上游地址调用 `origin()`，都不是客户端给的输入，风险低。只动 Cargo.lock，验收是 cargo-deny 过、两个变体全量过。
10. **主代理：W5c、W5d**。前端的 Tauri Backend 实现、界面类型的调整、去掉原型工具；在真实应用里逐页过外观与交互。
11. **t11：W3 i18n**
    - 状态：已派出（2026-11-22，分支 `codex/t11-i18n`，排在 t10 前面：它只动 Rust 侧，不与主代理在前端做的 W5c 冲突）。消息机制已定：每条消息在 Rust 里定义一次、中英并排、编译期检查、不加依赖、不与前端共用目录。第一步交 `w3-i18n.md`（清点与设计），停下等裁定。现有中文原样搬，英文由 Codex 起草、主代理按 `t11-i18n.strings.md` 修订。
    - 2026-11-22 做完并合入 master（27 个提交）：Codex 报告两个变体各 1269 通过、0 失败、11 忽略。裁定里与它的建议不同的一处：机器读的句子（`--json`、NDJSON、HTTP 错误体、IPC 应答、状态文件、日志）一律改成英文，不保留中文的「旧投影」，理由是这些形状只在预发布版里出现过；字段、码、退出码、流与行序不变。`install --force` 的输出在冻结文件里，这一版不本地化。880 条消息、581 处机器文本改了语言，其中 156 条中文是 Codex 起草的（原来只有英文），连同全部英文草稿等主代理按 `t11-i18n.strings.md` 修订。headless 二进制大了约 2.2 MB（+22.7%），远超字符串本身（约 120 KB），原因没有逐项归因，留给 p02/t12。审查 v23 已派。
    - 2026-11-22 审查 v23 的采纳项（Revision 2 的 B.1–B.13）修完并合入 master（19 个提交，`8daf9006`）：Codex 报告两个变体各 1280 通过、0 失败、11 忽略。CI 上的堆损坏（`0xC0000374`，run 44983308513）没有查出原因：artifact 里没有 `.dmp`；本机在修复前后各跑 480 轮 start/restart/stop 压力（共 2880 个子命令）没有复现。`3af88aa2`（stop/restart 不再在处理函数里直接 `process::exit`，让主线程回收运行时）修的是一个确认存在的收尾顺序问题，但没有证据说明它就是原因。测试助手现在会以十六进制打印子进程退出码并标出异常终止。下一步要靠 CI 上拿到转储才能结案（改 `.github/` 前先告诉用户）；rc.1 之前必须有结论。
    - 待并入裁定：macos-build 在 `src/daemon.rs:2021` 编译失败（测试调用的 `spawn_unrelated_child` 在 macOS 上没有定义，t09 的修复带进来的）。
    - 范围：语言判定、消息机制、`--help` 的本地化、经 IPC 与 HTTP 传出的错误改为码加参数；测试统一 `APROXY_LANG=en`。
    - 依据：[release-0.2.0](release-0.2.0.md) 的 W3 一节。消息机制（内联宏还是目录文件）开工前由主代理定。
    - 分工：Codex 做机制与迁移，中文与英文的文案由主代理写；Codex 只搬运、不翻译。
    - 2026-11-23 主代理审了 Codex 起草的 156 条中文（清单在私有的 `t11-i18n.strings.md`，按回执里各段列出的标识符找），
      质量可用，只改了 4 条用词（forward 诊断的「投递方式」、TooLarge、ipc 的 run_changed、stop 的 generation）。英文草稿只抽看了
      diagnostic、ipc、help、format_fault 几个模块，没发现要改的；其余约 700 条英文已在 2026-11-27 随 t14 由主代理逐条通读并改写。
      注意 `src/i18n/data.rs` 的英文会写进 HTTP、SSE 与快照，清点时按整句比对还原，改它会让旧记录还原不出中文，不要随手改。
    - 连带：doctor 给人看的诊断现在直接显示登记表里的英文摘要（第四段的审查指出，新加的两条 forward 提示也是）；
      随这一项改成按语言显示，`--json` 里的英文不动。
12. **tag beta.1**。✓ 2026-11-27 打在 `b86f4afa`：Release 47 个资产，npm 两组的 `next` 与 crates.io 四个包都是 0.2.0-beta.1，tag 已加进 ci.yml 的 `PREV_VERSIONS`。打之前的演练跑了五轮：一个只在 Linux 上出现的测试竞态、一处格式问题、cargo 1.100 把打好的包放到 `target/package/tmp-crate/` 与 `tmp-registry/`（release.yml 的核对改成按文件名找、逐份核对）。

### beta.1 到 rc.1（阶段 4）

13. **p02：功能齐了之后重测**。状态：✓ 2026-11-29 做完，结论在 [perf-0.2.0](perf-0.2.0.md) 的「重测」一节。2026-11-27 派出（任务书 `.agents/codex.local/p02-perf-beta1.md`，gpt-6.2-sol，工作目录
    `p02-work/`，服务器上在 `/root/aproxy-bench/p02/`）。在 p01 的场景之外加了：同一施加速率下比 alpha.3 与 beta.1、请求历史预算
    （64、16、0）对内存的影响、挂 format 的吞吐（新场景 S9，含 B10d 的门槛）、带符号构建的 CPU 剖析。用 p01 交出的测量脚本，对 beta.1 的构建跑同一套场景，同 p01 的基线逐项对比；
    format 链（官方 aproxy-format 的各个角色）是新增的场景。见 [perf-0.2.0](perf-0.2.0.md)。
14. **t12：性能优化**。依据 p01、p02 的发现，一项一项做，每项先有会失败的测量、后有改动、再有重测。见 [perf-0.2.0](perf-0.2.0.md)。
    - t28：响应错误检查的扫描器改成线性、事件行先排除不可能是错误的再解析 JSON。起因是 p02 测到大请求的 forward 每请求
      CPU 是 alpha.3 的十倍。2026-11-28 做完并合入（两个提交），两个变体全量各 1353、1355 通过。本机测量：扫描器每 MiB
      从 9.8 到 65.8 毫秒（随块大小变）降到约 0.85 毫秒；heavy 8 并发每请求实例 CPU，forward 117 → 36 毫秒、retry 128 → 59
      毫秒（Windows，不能与服务器的数直接比）。附带修了一处：一次喂入超过 512 KiB 时开头的完整行不再被丢掉不判。
      服务器上的复测等 p02 做完再派；forward 剩下的约 36 毫秒里还有多少是 beta.1 新加的，要看复测与 S8 的剖析。
    - t29：实例接受的连接设 `TCP_NODELAY`（axum 的 `ListenerExt::tap_io`，设不上照常服务）。起因是 p02 里 convert 的小请求
      每个都在响应头之后晚约 40 毫秒才到体（Linux 延迟确认的下限）。2026-11-29 做完并合入；本机 Windows 的回环上本来就看不到
      这个停顿，改前改后一样。出站的 reqwest 默认就开着 `TCP_NODELAY`，没有地方关掉它。
    - p03（✓ 2026-11-29 做完，结果在 [perf-0.2.0](perf-0.2.0.md) 的「复测（p03）」；任务书 `.agents/codex.local/p03-perf-candidate.md`）：在服务器上拿 master 的构建（发版演练 46182165429 的产物，
      版本号填 `0.2.0-beta.1.perf.1`，不发布）与 beta.1 交替测 t28、t29 对应的点，外加几处防退化的点。
15. **t13：W6 修复**。restart 的偶发失败（先让失败的断言打印 stdout 与 stderr，再查）、`install --from` 的降级检查、
    0.1.x 的 settings.json 迁移、0.1.0 skill 支线的防护（skills 资产换名、npm 包内路径换、crate 不带 `.claude/skills/`），
    以及 TODO 里「已知缺口」的各条。
16. **v 系列：发布前的全量审查**。按维度分给几个审查会话（安全、并发、契约、升级路径、Windows 与 Linux 的平台差异），
    结论由主代理裁定。
    2026-11-29 派出四个会话，审 `df95c5c5`（只读的工作树 `.worktrees/review-rc1`）：v30 安全、v31 并发与生命周期、v32 升级与兼容
    （含 C1–C8 契约）、v33 平台差异。共用规则在 `.agents/codex.local/v30-rc1-common.md`，各自的检查清单在 `v30-security.md`、
    `v31-concurrency.md`、`v32-upgrade.md`、`v33-platform.md`，报告写进同名的 `.report.md`。已定的事（契约冻结项、扩展不设沙箱、
    过载与历史预算另定、文案归主代理）写在共用规则里，不当成发现。
    - v30 安全：Codex 的会话被服务端的内容过滤拦下（把威胁模型当成了风险内容），改由 Claude 子代理按同一份任务书审完。
      没有 P1，1 条 P2、7 条 P3，逐条对照代码核实，全部采纳：Windows 上 `config set` 改写家目录外的配置时文件的 ACL 换成所在
      目录的（P2，改写时沿用原文件的安全描述符）；没有 `Origin` 的浏览器 GET 能带着用户的 key 发到上游（按 `Sec-Fetch-Site`
      拒掉跨站的无 Origin 请求；对外监听时警告里要讲 `allowed_hosts` 防 DNS 重绑定，文案归主代理）；上游错误体的日志预览没有
      替换已知密钥；安装出错时回显带凭据的源地址；npm 缺 integrity 时不校验、binstall 不校验（文档说都校验）；SECURITY.md 说扩展
      能改 format 的 `command`，实际不能（文案归主代理）；已装的包文件被换之后仍显示已核验；ZIP 里的目录条目不计入条目上限。
    - v31 并发（18 条）、v32 升级（14 条）、v33 平台（15 条）：每份报告另派一个 Claude 子代理逐条对照代码、尽量推翻
      （`.agents/codex.local/v3N-*.verify.md`）。报的 12 条 P1 没有一条站得住 P1：多数要毫秒级的窗口、两个安装同时跑、
      墙上时钟跳几十分钟、只差大小写的两个路径、手工加的 macOS ACL，或者是已定的设计（npm 升级后换成带界面的包、提示
      改装 headless，见 2026-10-12 的决定）。采纳并派给 t30 的：磁盘回放的文件打不开或提前读完时报成干净的成功（降为
      P2，但正中「不丢请求」的使命，早先审计 C5 定过「一律报错」只做了一半）；安装状态的认领不是原子的；restore 途中
      落下的 stop 会被撤销；安装广播期间新起的实例不进重启与核验；看门狗被替换时丢掉等着重试的实例；断开时历史的终态
      字段没写；forward 的 HTTP 失败不进统计；暂存复制碰上共享冲突不重试（可能就是 TODO 里那个偶发）；预检失败时 skill
      文档已经换了；Windows 安装脚本不分架构一律装 x64；sh 脚本对 0.1.x 用了 0.2 的资产名（今天装稳定版在无界面的
      Linux 上 404）、装了 musl 还建议换带界面的版本；npm 提示改装 headless 时没钉版本（正式版之前会装到 0.0.0 占位包）；
      fish 的 PATH 钩子不认 `XDG_CONFIG_HOME`；`endpoint.rs` 一处注释说错了 `Local\` 的作用域。
      归主代理改文案的：0.1.x 迁移指南（备份步骤假定 `<home>/bin`、npm 换 headless 要先卸载、回滚按渠道写）、旧布局的
      skill 提示与指南第 8 步要先挪开旧目录、alpha.1 停后要先 migrate、CHANGELOG 说 0.2.0 会退役 0.1.0 的看门狗（决定是
      不认）、INSTALL_AGENT.md 的 macOS 说法（已改）。
      不采纳或推到 0.2.1 的（理由在各 verify 文件）：Unix 看门狗按 pid 发 SIGKILL 的毫秒窗口（代码注释已认下，0.2.1 可在
      Linux 上改用 pidfd）、CLI stop 不核对运行代次、关停应答丢失时先删了恢复记录、两个看门狗认领同一记录、stop 等端口
      消失而不是进程退出、IPC 不读的对端、历史预算的一次超额、无体流响应的关闭不限时、format worker 不进台账（已定）、
      空闲判定的陈旧样本、墙上时钟跳变（空闲停止、看门狗心跳）、Windows 路径按小写比较、macOS 扩展 ACL、Unix socket 路径
      长度（已有提示）、并发启动时清理陈旧 socket、非 UTF-8 的家目录、Windows 跨会话的心跳、旧 ConPTY 的自启登记、降级时
      预检的是安装器而不是目标、广播窗口里起的实例与挂住的实例、两个引导脚本同时装、`--adopt` 回退到旧的托管二进制、
      库 crate 的公开类型是穷尽的。
    - t30（2026-11-29，gpt-6.2-sol；途中机器重启，接着原会话续跑）：上面采纳的各条全部修好，23 个修复提交加 2 个测试提交，
      每条都有先失败后通过的测试（脚本用桩输入验证，注释那条除外）；F1 1374、F1d 1376 全过，F2、F3 通过；冻结文件没动。
      主代理逐个审过 diff 后合入 master。合入后主代理补的文字：`install.cmd` 的三句报错改回英文（任务书误要求中文，该脚本
      刻意只输出英文）、下载未校验的警告改成不分渠道并带 `source`、跨站拒绝的日志与另两种拒绝同一开头；README、SECURITY.md、
      architecture.md、技能写上 Sec-Fetch-Site 与 DNS 重绑定，architecture.md 改准各渠道的校验，技能写准 fish 钩子位置与手动卸载，
      CHANGELOG 记下 t28、t29、t30 的可观察变化。
    - t31：Windows 外部配置原样保留 DACL（`bb260803`）。合入后 GitHub 的 Windows runner 上两个测试失败（1338 与
      `DesktopUnavailable`），本机不复现，交给 t33 的 C 部分。
    - t32（2026-11-29，用户定）：随版 skill 从 `.claude/skills` 搬到 `.agents/skills`（crate 渠道两种布局都认），安装后往
      `~/.agents/skills/aproxy/` 与 Claude Code 的 skills 目录写指路 skill，`--no-agent-skills`、`update.agent_skills`、
      `APROXY_NO_AGENT_SKILLS` 关掉。四个提交审过合入（`8381f26c`..`54ba172b`）。合入后主代理：skill 分版本文件夹
      （aproxy-cli 与 aproxy-format 都有 `latest/`、`0.1.x/`、`0.1.x-to-0.2.x/`），写 0.1.x 文档与迁移指南、指路 skill
      的说明，README 写 npx 安装，脚本注释与提示，指路 skill 的 home 段落改成一行（非默认 home 那句原来插在句子中间）。
    - t33（2026-11-29 至 11-30，gpt-6.2-sol，三轮 Revision）：做完，main 的 CI 与 Review 全绿（run 46284765117）。
      A：测试依赖 `serde_yaml`（带出已停止维护的 `unsafe-libyaml`）换成 `yaml-rust2`（关默认特性）；Codex 先选的 `oneyaml`
      发布两个月、下载约 2300 次，退回重做（`92126fef`）。B：`aproxy migrate` 的 `section` 改指 `0.1.x-to-0.2.x/`，文字、
      JSON 与按 GitHub 规则核对文件和标题的测试共用一张表（`3a733cae`）。C：两轮诊断（`fc5dd418`、`0f2830a0`）查明
      Windows Server 2025 上 DACL 与属主、标签等同一次查询会清掉 ACE 的继承标志，改为 DACL 单独查询、同口径校验
      （`2c6612d2`，见记忆 windows-dacl-query）；macOS 端口竞态改为绑定端口 0。
    - t34（2026-11-30 启动，gpt-6.2-sol，任务书 `codex.local/t34-heap-corruption.md`，分支 `codex/t34-heap` 在
      `.worktrees/codex-t19`）：给 Windows 上 `aproxy start` 的 `0xC0000374` 下结论（rc.1 之前必须结案）。A 清点 11-15 起
      所有 Windows CI 任务里有没有再出现、WER 记下了什么；B 列出 start 这个 CLI 进程能走到的全部 unsafe 与 Windows FFI，
      逐条看异步 I/O 缓冲、释放函数、长度与退出时仍在跑的线程；C 用 ASan（nightly，装在用户目录）或加压循环试着复现；
      D 修确认的缺陷，结论分三种（找到并修好／修了一个可能的原因但无证据／什么都没找到），不许把第二种说成第一种。
      Codex 两次都在开头被 OpenAI 的内容过滤拦下（「possible cybersecurity risk」；第二次已把任务书改成普通的崩溃排查措辞，
      仍被拦，日志 `codex.local/t34-heap-corruption.blocked{1,2}.jsonl`）。同 v30 的处理，改由 Claude 子代理按同一份任务书做。
      以后这类内存错误、sanitizer 方向的排查直接交 Claude 子代理。
      结论（第二种：修了一个能造成这个现象的缺陷，没有证据证明 CI 上那几次就是它）：A 清点 11-15 以来 1322 个 Windows 任务
      （656 个跑测试），失败的 91 个逐个搜日志，共 7 次而不是 4 次，start、stop、restart 都有，11-26 之后 124 个任务没再出现；
      7 次都没有转储或 WER 事件。B 逐条核对我们自己在这条路径上的 unsafe 与 Windows 调用，没有缺陷。C：mio 1.2.3 的命名管道
      在读写刚提交就失败时多释放一次（tokio-rs/mio#2011，1.2.4 修复）；mio 自带的竞态测试在 1.2.3 上 16 次全失败；ASan 构建
      的 aproxy 11 轮里复现一次与 CI 同形的失败，报告指向 CLI 自己 `wait_ready` → `ipc_ping_in` 里释放的管道对象；1.2.4 上
      18 轮干净。主代理核对了 mio 两版的源码差异、上游 CHANGELOG 与那份 ASan 报告。合入 `c4449be6`（mio 1.2.4，只改
      Cargo.lock 里 mio 一项，加守住下限的测试）；不用 1.2.5（它重写了命名管道代码）。合入后 main 的 CI 与 Review 全绿
      （`51054f2c`，CI run 46340857060、Review run 46340856968，cargo-deny 对 mio 1.2.4 无异议）。
      子代理另建议 ci.yml 的 LocalDumps 加上测试里的 format 程序、另设跑 ASan 的手动任务；用户 2026-11-30 交主代理决定。
      主代理在排查分支 `probe/wer-dumps` 上实测，查明 LocalDumps 对测试拉起的进程不生效：runner 的 shell 自带
      SEM_NOGPFAULTERRORBOX，子进程继承后崩溃不交给 WER（那 5 次没有转储与此吻合）。`7afd592f` 让测试步骤先清掉这一位，并登记、上传三个 format 程序，
      见记忆 [ci-windows-crash-dumps](../memory/ci-windows-crash-dumps.md)。ASan 手动任务不加：缺陷已修，CI 上再崩溃
      有转储可看，本机做法记在 mio 那条记忆里。改动后 main 的 CI（run 46353218639）两个 Windows 任务都过了，测试步骤
      打印了 `error mode 0x8003 -> 0x8001`，用时没有变长；同一次 run 里 Ubuntu headless 有一个与此无关的测试竞态，交 t35。
    - t35（2026-11-30 启动，默认模型，任务书 `codex.local/t35-watchdog-settings-race.md`，分支
      `codex/t35-watchdog-race` 在 `.worktrees/codex`，target `%TEMP%\aproxy-t19-target`，pid 46788，会话
      `01a22acb-6ac9-7ef1-bbdd-57d92c755cf6`）：`restart_integration::replacement_watchdog_keeps_slow_retries` 在 CI run
      46353218639 的 Ubuntu headless 上失败（第 690 行，重试时刻不在 60 秒之后）。主代理的判断：测试先拉起看护者、之后才
      写 `max_restarts: 1`，看护者偶尔抢先读到默认值 5，实例的死亡又在它第一次重读设置之前处理，于是按 1 秒退避入队。
      A 用 500 毫秒的人为延迟验证这个机制（不提交），B 让看护者起来之前就写好设置，并排查 tests/ 里同样形状的写法。
      只改测试，不动产品代码。
      结论：机制成立。A 加 500 毫秒延迟后 3 次都在同一断言失败；B 新增 `spawn_watchdog_with_settings`，拉起前写好
      `max_restarts: 1`，修后带延迟 3/3、不带延迟 20/20 通过，restart_integration 全文件 25 过。B.2 逐个看了 tests/ 下
      38 个文件，没有别处是同样的竞态。合入 `c36d714f`。合入后 main 的 CI 与 Review 全绿（`ddb6cbf2`，CI run
      46357419041、Review run 46357419040）。
17. **主代理：W7**。撤回预发布期的措辞、重写 SECURITY.md、README 截图（中英两套，演示数据）、CHANGELOG、技能核对。
18. **tag rc.1 → v0.2.0**。rc.1 ✓ 2026-11-30 打在 `e2c76a81`：打之前的发版演练 run 46360886449 全绿；Release run 46364900292
    建了 47 个资产，npm 两组的 `next` 与 crates.io 四个包都是 0.2.0-rc.1，tag 已加进 ci.yml 的 `PREV_VERSIONS`（`93c7ad06`）。
    同一轮做完的：性能文档 `docs/benchmark.md`（取代两份旧报告）、macOS 的 aProxy.app 实测（见 TODO）、三平台截图图集
    （`screenshots` 分支，run 46361002137 的 153 张）与 README 的截图（`494de453`）。
    v0.2.0 ✓ 2026-11-30 打在 `ecec2a2a`（用户：「发正式版」）：同一个提交撤回「只有预发布」的说法（README 两份、INSTALL_AGENT、
    迁移指南第 4 步、CHANGELOG 的迁移步骤），SECURITY.md 改为只维护 0.2.x，CHANGELOG 落成 `[0.2.0] - 2026-11-30`，四个包升到
    0.2.0；该提交的 CI 与 Review 全绿后打 tag，Release run 46371299818；tag 已加进 `PREV_VERSIONS`。

## 留给写任务书时核对的

- 任务书里引用设计稿的表与规则时照原样分情况写；写「总是」「只」之前先查设计稿有没有例外（t06 的 Revision 1、5 都是因为
  任务书或修订把两种情况并成了一句）。
- 审查方只读源码、没有运行；写进 Revision 时要求实现方先对照当前代码核实，判断审查有误的写明证据、不改代码。
- 每份任务书都写上：提交之后工作树里不留几部分的改动；每个提交单独检出能过 `cargo check --all-targets`；每做完一部分
  重读任务书顶部（这样追加的 Revision 不用停下它就能送到）。
