# TODO（团队共享，定期清理；完成项删除并留 git 历史）

> 2026-11-20 整理：做完的条目与全部做完的小节已删（见 git 历史）；现在分三部分：0.2.0、0.2.0 之后、更早留下的未排期条目。

## 性能专项

- [ ] [从 3de25744 起的性能与稳定性优化](plan/perf-optimization.md)：P01–P16 / S01–S10 全面专项已暂停。已知的重启接管、启停等待与 Format 后台任务驻留问题已收尾，不继续扩展排查。

## 0.1.0 已发布（2026-10-04）

v0.1.0 已发布：GitHub Latest、npm `latest`、crates.io 均为 0.1.0（rc.1 演练在先）。硬验收「默认配置下无限重试对真实
Claude Code 端到端成立」通过三次（含 rc.1 正式 release 构建）；Codex 经正反黑盒实测确认需调 `stream_idle_timeout_ms`。
发布计划已结束并删除，最后版本见 `git show 58e62cd:.agents/plan/release-0.1.0.md`；审查依据见
`.agents/review/2026-10-04-0.1.0发布前-13维审查.md`。

## 0.2.0（2026-10-11 用户下令）

计划：[plan/release-0.2.0.md](plan/release-0.2.0.md)，执行顺序、tag 节点与进度在它的「执行顺序与进度」一节（2026-11-11 用户：
做完 0.2.0、过程中持续提交与打 tag）；定调：[0.2.0-direction](memory/2026-10-11-0.2.0-direction.md)。
**接下来做什么、谁在做，看 [plan/codex-tasks-0.2.0.md](plan/codex-tasks-0.2.0.md)**（交给 Codex 的任务清单，按先后排好）。
已发：alpha.1（2026-10-13）、alpha.2（2026-11-17）、alpha.3（2026-11-19）、alpha.4（2026-11-21，format 一线做完）、beta.1（2026-11-27，功能齐了：界面接入真实数据、i18n、skill 命令、扩展与主题）、rc.1（2026-11-30）、**v0.2.0 正式版（2026-11-30，tag 在 `ecec2a2a`）**。之后是 0.2.x 补丁版本。

- [ ] **W2 契约实现**（按设计稿 §14）：全部做完（B10a–B10d、B11、W2c 随 alpha.4 发出）；剩实现落地后重写永久接口清单
- [ ] **性能**（用户 2026-11-20）：在服务器上严格测出基线，功能都接入之后重测，rc.1 之前做优化。见
  [plan/perf-0.2.0.md](plan/perf-0.2.0.md)。基线（p01）、重测（p02）做完；修了两处（大响应的错误检查、入站连接的
  `TCP_NODELAY`），服务器复测（p03）确认有效。用户 2026-11-29 定：请求历史默认预算保持 64 MiB（「正常不会差这点储存」）；
  性能优化可以推后，0.2.0 以能正常发布正式版为准，高负载内存超限、F2 在不限速小请求下没过 B10d、小请求的 CPU 开销都放到
  0.2.1 之后慢慢迭代。p01–p03 测到的数字已写进 [docs/benchmark.md](../docs/benchmark.md)（2026-11-30，取代两份 2026-09 的旧报告）
- [x] **Windows 上 CLI 以堆损坏（`0xC0000374`）无声退出**（2026-11-30 结案，t34）：CI 上 11-20 到 11-26 共 7 次，
  start、stop、restart 都有。mio 1.2.3 的命名管道在读写刚提交就失败时多释放一次，本机 ASan 复现了同形的失败；
  升到 1.2.4 并加了守住下限的测试（`c4449be6`）。CI 上那 7 次没有转储，不能证明就是它；再出现按新问题查，见记忆
  [windows-named-pipe-mio-double-free](memory/windows-named-pipe-mio-double-free.md)
- [ ] **协议转换的两条已知限制**（出在 `switchyard-translation` 里，记在 [format-roles](plan/format-roles.md)）：写进给用户的文档
  （`aproxy-format` 技能与 README），并报给上游。Messages 的 thinking 签名过不了 Chat 这一条，以后可以考虑在 convert 里
  按工具调用 ID 暂存签名、下一轮请求转回 Messages 时补上（跨请求的进程内状态，worker 重启就丢），0.2.0 不做。
- [ ] **format-v* 线在 aproxy 0.2.0 正式版之前发布前，先定 envelope 怎么办**：envelope 现在随主线同号发预发布版
  （align-version.py），release-format.yml 只对齐 aproxy-format 自己，于是会按仓库里的开发版本号（例如
  0.2.0-alpha.0，不对应任何 aproxy 发布）把 envelope 发出去，aproxy-format 也依赖一个预发布版。现在不发 format
  就不用解决。另外 0.2.0 正式版之后 envelope 是继续随主线同号，还是改回只在改动时升版本，届时再定（改回的话，
  改公开 API 必须手动升版本，见记忆 transform-format）
- [ ] **W3 i18n**（给用户看的 en/zh-CN，给 agent 或不可见的固定英文）
- [ ] **W4 `aproxy skill` 命令**（install/upgrade/list/show，show 的安全设计，`--help` 末尾提示行）
- [ ] **W5 UI**（Tauri 2 编进本体、`desktop` feature 默认开、headless 版本；自定义标题栏；Mica 默认关可开）。第 3 步留下的：
  从快捷方式启动会闪一下终端（要 GUI 子系统的启动器，或清单的 consoleAllocationPolicy=detached——后者作用于整个 exe，
  守护进程拉起的 worker 会不会弹窗未验证）；Linux 上「跟随系统」读不到深浅色（要开 tauri 的 dbus 特性、CI 装
  libdbus-1-dev）；界面偏好由 W5b 存进 `<home>/desktop/`，不进 settings.json（`ui` 段保留不用）；改成可手改的 `desktop.toml` 见
  [w5e-extensions](plan/w5e-extensions.md) 顶部。
  接入真实数据的设计与分段见 [w5-real-data](plan/w5-real-data.md)（开机自启：三个平台各一种登记；扩展包：0.2.0 做，不做沙箱与授权，安装前逐条提醒，见 w5e-extensions 顶部；
  Rust 侧 t10b 2026-11-23 已派出，进度见 [codex-tasks-0.2.0](plan/codex-tasks-0.2.0.md) 的 9b）
- [x] **README 截图**（2026-11-30 做完：README 与 README_EN 各三张，全套在 `screenshots` 分支）（用户 2026-10-12）：UI 完成后构造演示数据，拍中英两套截图，中文版用于 README.md，英文版用于
  README_EN.md。演示数据里不能出现真实的 key、上游地址或个人信息
- [x] **macOS 的 .app 入口**（2026-11-30 在 macOS runner 上实测，排查工作流 run 46361383090，用完分支已删）：`install --adopt`
  生成的 `~/Applications/aProxy.app` 用 `open` 打开，菜单栏名字是 `aProxy`，Dock 是 aProxy 的图标，`lsappinfo` 记的
  bundle 路径是这个 .app、bundleID `io.github.moyeranqianzhi.aproxy`，可执行文件解析到 `<home>/bin/aproxy`——「符号链接会让
  系统退回小写进程名」的推测不成立。按安装器的方式换过二进制（新 inode、同路径）再打开，照常起来。.app 是本机生成的，没有
  隔离属性，Gatekeeper 不介入；二进制是链接器的临时签名，启动不受影响。直接运行裸二进制（`aproxy desktop`）时 Dock 里是
  终端图标、名字小写，是预期。配置页把 `/tmp/...` 规范化成 `/private/tmp/...` 的不一致放到 0.2.x
- [ ] **W6 审查发现的修复与重构**；另含 W1 留下的 restart 偶发：
  `tests/restart_integration.rs:170`（`restart_after_port_change_reports_new_port`）断言失败时打印 restart 的 stdout 与
  stderr，再查 2026-10-12 演练 38291736162 的 test (windows-latest, desktop) 里那次偶发（现在只有「restart 应成功，实际
  exit 非零」，查不了原因；同一提交 458900f 的 ci.yml 里 windows 是绿的）
  同类的又一次（2026-11-15，CI run 43745240586 的 windows (desktop)，提交 1607caa）：`tests/proxy_integration.rs` 的
  `port_zero_restore_record_uses_actual_port` 里 `aproxy stop <端口>` 退出非零、stdout 为空（当时没打印 stderr，现在
  断言失败时两者都打印）；同一提交的 windows (headless) 与下一个提交都是绿的。stdout 为空说明走的是只写 stderr 的
  分支——`stop_instance` 的失败提示都写 stdout，所以更像是选目标阶段的 `Unresponsive`（ping 不通而进程还在），
  这是推测，等下一次带 stderr 的失败来证实
- [x] **W7 发布 0.2.0**（2026-11-30 发布；预发布措辞、SECURITY.md、迁移指南、CHANGELOG 在 `ecec2a2a` 一起改了）。另外两件：
  - 撤回预发布期的措辞（`--pre` / `@next` / `--version`、「目前只有预发布」）。2026-10-13 文档终审列的位置：README.md 31、60–63，
    README_EN.md 81、135–142、183，docs/INSTALL_AGENT.md 54–58、156，compatibility.md 步骤 3，CHANGELOG.md 24；
    「演示数据、预览版」的说法已在 2026-11-24 随真实数据改掉（README、architecture、aproxy-cli skill）。行号会漂，按内容找。
    **时机（2026-11-30 定）**：rc.1 仍是预发布，这些说法要到 v0.2.0 正式版发出的同一个提交里才撤，早撤了照文档安装的人会装回
    0.1.0。同一批改：SECURITY.md「受支持的版本」两种语言（改成只有最新的 0.2.x 收修复）、aproxy-cli 迁移指南 `moving.md` 第 4 步
    的 `--pre`/`@next`、CHANGELOG 的 `[Unreleased]` 落成 `[0.2.0] - <日期>`、README 的 cargo 命令去掉 `--version`。
  - 0.1.x 的 settings.json 与 config.toml 的过渡：`aproxy migrate [--dry-run]` 已做完（t13），见 [release-0.2.0](plan/release-0.2.0.md)
    W7 一节与记忆 migration-validation-boundary。

- [ ] **链路视图其余部分**（用户 2026-11-26 定下命令划分）：`config show --chain` 的 overrides 与 formats 已做完（2026-11-26）；
  `config check` 与其余链路（source、programs、spec，其后 network、headers、retry）未做。用户允许：若拖住 0.2.0，可移到 0.2.1。
  设计见 [plan/format-chain-view.md](plan/format-chain-view.md)。
### 0.2.0 之后紧接着（近期，用户 2026-10-12）
- [ ] **rc.1 全量审查推到 0.2.1 的加固**（2026-11-29 裁定，各条理由在 `.agents/codex.local/v31-*.verify.md`、
  `v32-*`、`v33-*`，汇总在 [codex-tasks-0.2.0](plan/codex-tasks-0.2.0.md) 第 16 条）：Linux 上看门狗改用 pidfd 结束进程（去掉
  按 pid 发 SIGKILL 的毫秒窗口）；CLI stop 核对运行代次；空闲停止与看门狗心跳改用单调时钟或能抗墙上时钟跳变；Windows
  上路径按大小写不敏感比较前先规范化；macOS 的家目录权限检查把扩展 ACL 算进去；Windows 跨会话的心跳与安装宣告；
  非 UTF-8 家目录在启动参数与 IPC 里不丢字节；库 crate 的公开类型加 `#[non_exhaustive]` 评估。

- [ ] **并发限制与排队**：aproxy 的排队放行 + 官方 aproxy-format 的并发/限速/额度规则（协议形状在 0.2.0 定稿，见计划 W2 的 format 定稿补充）
- [ ] **用量与费用统计**、**按 key 限速**、**预算上限**（建在生命周期通知上）
- [ ] **Gemini 协议**（官方 aproxy-format 的协议转换）

- [ ] **写扩展的 skill**（文档已在 2026-11-24 写成 [docs/extensions.md](../docs/extensions.md)）：要不要再给 agent 一个写主题与
  扩展的 skill，等有人真的用文档写过一两个包、知道 agent 卡在哪里再定。接口或包格式变了，文档要跟着改。
- [ ] **aProxy 插件 `[[plugin]]`**（用户 2026-11-23，0.2.0 之后，版本未定）：实例启动时拉起配置里的任意程序，经 stdin
  交给它 home、控制端点、协议版本与合成后的配置，读回它的四行回复，之后不再管它；插件经 IPC 与命令行的 `--json` 做事（TUI、别的界面框架、通知等），
  按规范只管理声明了它的配置；settings.json 可声明对全部配置生效的全局插件。启动时检查，防止未知插件被偷偷加上。2026-11-26 用户定：插件命令（如 `aproxy tui`）随插件一起做，由插件自己注册在全局、
  可选；插件可预设整套 format，启动时合并；接入 IPC；看门狗不守护插件；故意几乎不设特殊入口，难写不是 bug；启动时逐个交接
  （插件协议 1：请求一行 JSON，含合成后的完整配置；回复固定四行，末行 success 或 failure；插件压过用户配置，后面的覆盖前面的；
  不应答实例就启动失败；有试运行，数据相同、只是不当真启动；请求带启动来由 `reason` 与备注 `note`，`start`、`restart`、`restore`
  可用 `--reason`、`--note` 指定，这两个选项可早于插件单独做）。整体还只是想法，设计与待定问题见 [plan/plugins.md](plan/plugins.md)。
- [ ] **官方 format 的 UI 扩展样例**（用户 2026-11-23）：给一个官方角色（倾向 keys：看密钥池与冷却状态、临时停用一个 key、
  重启这个 format）做一个扩展样例，示范扩展与 format 的配对、control 进程与 `formats.*` 接口。前提是 t10c 的 control 与
  format 重启做完，且这个角色实现了 control。版本未定。

- [ ] **安全加固：安装时自动识别典型危险信号**（用户 2026-11-23；工作量大、要考虑的情况极多，不是 0.2.0 必需，
  至少 0.2.1 以后才开做）：安装主题包与扩展时自动扫一遍包内容，命中典型危险信号（运行时加载代码、混淆或加密、
  发往 webhook 与隧道之类的地址、读密码框与剪贴板、绕过扩展接口调内部命令、碰安装提醒、主题里带脚本或远程资源等）
  就额外弹窗警告。信号清单从三个审查 skill 的 `references/signals.md`（`.agents/skills/aproxy-audit-*`）起步。
  只提醒、不拦截，与「不做沙箱与授权」一致（见记忆 desktop-extension-trust）。

### 0.2.x 鲁棒性（2026-11-30 在 hw1 上对 v0.2.0 做暴力测试发现的问题；接续测试 2026-11-30 已做完，过程与全部数字见回执 `.agents/codex.local/p04-stress-hw1.receipt.md`、复现脚本在其 `repro/`，不阻塞主线。每条都已建 issue；面向用户的汇总与绕开办法在 `docs/known-issues.md`，修好一条就从那里删掉一条）
- [ ] **请求目标为 `*` 时重试模式无限重试、客户端永远等不到回应**（#26）（复现脚本 `repro/f1-star-target.sh`，3 次里 3 次）：
  `src/proxy/upstream.rs` 的 `upstream_url` 把 base_url 与 `*` 直接拼成没有斜杠的地址，reqwest 报 builder error，
  被当成可重试的网络错误。仅转发模式回 502。构造不出上游请求属于本地错误，应当直接回 4xx，不进重试。
- [ ] **没有请求头与请求体的读超时**（#27）：4 万个空闲连接、2000 个慢速 header 连接、只发一半正文的连接挂 900 秒都不会被关；
  监听只在本机时影响小，但在服务器上绑外网地址时是现成的资源耗尽点。要不要加、默认多长，先定。
- [ ] **仅转发模式下上游发完 200 响应头、正文第一个字节前断开时，客户端连一个响应都收不到**（#28）（复现脚本
  `repro/f3-forward-prebody.sh`：坏 chunked 帧 badchunk:1/4/5 三次里三次、0 字节；连接级断开 cut:0/rst1:0 是竞态，
  复现三次里零次、六成走「头已透传再断开」的文档内路径）；文档说这种情况回 502 `upstream_failed`。
- [ ] **required 的流阶段 format 程序坏在中途时，交付「看似完整实则短缺」的正文**（#29）（2026-11-30 G7，复现脚本
  `repro/g7-extraline.sh` p50 三次里两次；g7 全场垃圾回信/错 seq/多余一行/半帧/挂起五种模式全中，最高 23/160，
  签名一律 short by 1174）：required=false 同故障几乎全被吸收（仅多余一行模式 2/160）。文档失败表只写了 request 阶段
  与流开启，没写流中途；`src/proxy/streams.rs:337` 的 `Layer.required`（注释「层中途损坏时是否必须截断输入」）截断，
  与 config-toml 文档「跳过该层、上游响应原样交付」相抵触；behaviors 文档的输出纪律（换 worker 防串话）在
  「多余一行」上有配错窗口。修前先定语义：中途损坏该截断并注入错误帧，还是跳层透传。
- [ ] **实例选举出的看门狗死后成僵尸，父实例不收割**（#30）（2026-11-30 G4，`repro/g4-zombie-watchdog.sh` 3/3）：
  SIGTERM/SIGKILL 选举出的看门狗，僵尸一直挂到父实例死掉才被 init 收走（G4 loop 终局积了 5 个）；CLI start
  拉的看门狗因父进程即退由 init 正常收割。位置：`src/daemon.rs` `spawn_detached_with`——unix 上 std
  `Command::spawn()` 后即丢弃 Child，无人 wait。
- [ ] **容器 pids 配额耗尽时 CLI 在 tokio 内部 panic**（#31）（2026-11-30 G5，`repro/g5-pids-panic.sh` 三处独立复现）：
  `--pids-limit 10` 下实例+看门狗照常在跑，之后任何 CLI 命令（start 已打印成功块、status）都在建多线程 runtime 时
  panic（`OS can't spawn worker thread: EAGAIN`，tokio worker.rs:515），容器内连 sh 都 Cannot fork；低一档
  （pids=8）同一 start 走「exited immediately after startup, Check the logs」的干净拒绝路径。资源耗尽应清晰报错。
- [ ] 上游的 `Retry-After` 不被参考（#32）（429/500/529 带不带都按自己的退避）；文档没承诺，算改进项。
- [ ] 上游对普通 POST 回 `101` 时原样转给客户端、不重试（#33）；文档只写了拒绝客户端发起的 WebSocket。可能无害，先确认。
- [x] **response 输入准备的全量驻留（#34）**（2026-12-03）：`src/transform/response.rs` 按块解码、编码并溢写，
  pool 按块发送协议 1 帧；保留编码选择与失败透传，本地 I/O 不记入熔断。补丁待发布；format 程序和回信解析仍有整包开销，见 `docs/architecture.md`。
- [ ] **2026-12-01 代码审查与安全审计的发现**（只读审查，静态确认、未做运行时复现，过程在本地 `.agents/codex.local/code-audit-0.2.0.md`）：
  信封转义放大超出帧预算（#35）、decide 预览解压无上限（#36）、
  解码线程起不来被误报成上游中断（#37）、安装静默跳过卡死的实例（#38）、absolute-form 的主机名被丢掉（#39）、
  Windows 上 config.toml 写回的权限档（#41）。桌面 CSP 放行任意 HTTPS 脚本（#40）已于 2026-12-03 按设计行为结案，见记忆 desktop-extension-trust。
- 观察（2026-11-30 接续测试补充，暂不单列）：死进程的台账条目要等下一次实例启动才被 GC（设计如此；G6 用带 17 条
  死条目的台账做了 30 次强装，零问题）；强装降到 alpha.1 走 exit 12 降级路径——停实例、给精确手动命令、记录保留、
  下次安装自愈（契约内的设计路径）；format 回信可以注入远超客户端上限的请求体（5 MiB × 16 并发把 256 MiB 实例
  OOM 两次，看门狗 ~1 s 拉回，在途请求按文档断开）；墙上时钟跳变（±1 天/1970/2100）重试节拍不受影响（走单调钟），
  只让 status 短暂显示「no scan」，0.2.1 那条「时钟加固」按此定级即可。
- [x] **接续测试（2026-11-30 16:45–19:30 UTC 做完）**：F1/F3 复现 3/3；G4 乱杀 30 轮（负载下零错误字节，选举
  271–295 s 补位，实例重拉 1.7–3 s，kill_both 走「记录保留 + 手动 restore」，挂死判定 60 s 阈值 + ping 二意见，
  冻结的旧看门狗被接管者直接处决）；G5 并发竞争 ~1 万条命令零异常，nofile/时钟/满盘/只读家全部干净；
  G6 强装 walk 30 轮随机 SIGKILL 零问题、0.1.x 方向干净拒绝不误伤；G7 17 模式 × required 两值，除上列 G7-A 外
  全部符合文档的失败表。工具侧的历史误判（round-1 G4 的 MANUAL_RESTORE、bothdead 的假阳性）已订正确认为工具
  bug，非产品问题。

### 以后可能会做（低优先级，暂不做）
- [ ] embeddings、图片等非对话接口的转换

## 更早留下的（没排进 0.2.0；按当时的来源分组，动手之前先核对是否仍然成立）

用户原则（2026-10-06）：发布前每一部分都要做到足够优秀，好的设计能避免发布后才发现问题、再改动带来的连锁问题。

### 0.1.0 发布前留下（2026-10-06）

- [ ] **format 扩展的开放问题**（低优先）：（1）`state` 不设大小上限，文档只建议保持很小——若有人塞大对象，它随该请求的每行信封往返；（2）format 生成的协议事件当心跳时，真实客户端（Claude Code 等）的反应未实测；（3）心跳信封没有「最近一次上游失败」摘要（every_attempt 的 retry 信封有）

### 外部转换器（format）+ aproxy-format（2026-09-23 下令，2026-09-30 完成）

- [ ] **其余全局 run 目录测试的隔离化**（低优先）：仍有少数测试走全局
  run 目录（依赖真实环境语义），生产看门狗活跃时的竞争面已大幅收窄，
  逐个评估是否需要同款隔离模式。

### 大审查轮（2026-09-22，用户下令「多角度审查 + 全量实测，主代理进行」）

- [ ] **测试隔离债务：restore_recovers 测试写真实 run 目录**（本轮全量测试
  首跑偶发失败的根因定性）：该测试有意用全局真实 `~/.aproxy/run`（restore
  命令当时无隔离手段的妥协，注释已写明），守护被**生产看护者收养**
  （adopt_scan 每 tick 扫描 run_dir 全部 .restore），行为受生产环境干扰；
  单跑 5/5 过、全量并行首跑失败、复跑全绿。修法：改 APROXY_HOME 子进程级
  注入隔离（`Command.env` + `restore_file_path_in` 断言，参照
  port_zero_restore_record_uses_actual_port 的写法），幂等断言在隔离目录内
  验证。端口 0 新测试已是隔离写法，可作模板
- [ ] **优化候选（审查观察，非缺陷）**：`commands/mod.rs` 的
  resolve_config_target 在 stop/logs/start 三处各有同构展开（别名分支约 20
  行 ×3）；若第四处出现再抽公共函数（现在抽会破坏各命令报错文案的差异化）

### 日志随机命名 + IPC 上报（2026-09-22，用户定调三点）

- [ ] **集成测试补强**：随机命名日志的 e2e（自定义 log_file 经 CLI+IPC、
  换端口 restart 后 log_path 经 IPC 更新、stop 后日志清理/kill -9 后 .restore
  引用保留）——代码已落地，集成测试待补（Windows 侧 e2e + router 实测）

### 仅转发模式 forward_only（2026-09-14）

- [ ] **仅转发模式在 status/find/doctor 里没有模式标识**（审查 items，产品决定）：
  「重试 0」与正常实例的「无需重试」读数完全同形，运维时看不出这个实例已放弃
  重试保障。要做需经 IPC 暴露模式 = bump `IPC_PROTO_VERSION` 并处理混版本。
- [ ] **判定侧与回放侧的 is_streaming 可能分叉**（审查 item，low）：判定侧已按
  解码副本选 `is_streaming`，回放侧三处仍看原始字节。可观察后果仅为分块 vs
  定长分帧的差异（字节不受影响），且只在「压缩体 + content-type 非 SSE + 解码后
  含 data: 行」这种组合下出现。对齐需要二次解码或有代价，暂记。
- [ ] **仅转发模式（forward_only）落地确认**：config.toml 每实例字段 +
  settings.json 全局默认（内置 false），与 `max_body_mb`/`disk_cache` 同款分层。
  开启后**放弃重试/缓冲/心跳**，请求体与响应流式直通——可信上游 + 要真流式的
  **显式取舍**（产品最核心的重试保障让位于真流式）。`max_body_mb` 仍强制；
  上游失败 502 不重试并记 `note_upstream_failure`；响应流中断直接截断 +
  `tracing::warn`。分支点在 `read_request_body` 之前、`requests_total.fetch_add`
  之后；消费统一走 `forward_only_enabled()`（**不得 unwrap**）。文档与 skill 已
  同步（README/README_EN/docs/architecture.md + skill 四份 references + SKILL.md）；
  **代码实现与测试由并行 agent 完成，落地后按上列约束逐条核对本条目**。
  详见 `.agents/memory/2026-09-14-forward-only.md`

### 压缩响应体检查（2026-09-14，用户实测暴露）

- [ ] **测试补强：mock 上游要覆盖压缩**：既有集成测试的 mock 从不发
  `content-encoding`，这正是 220 项全绿却漏掉上述 bug 的直接原因。补一组
  「压缩响应体」集成测试（gzip/br 各一，覆盖判定与预览两条路径）
- [ ] **磁盘模式的压缩体判定（已知边界）**：响应 > 1 MiB 时判定仍走原始字节的
  增量扫描，压缩体不解码（仅预览解头部快照）。现实中 >1 MiB 的压缩错误体不存在，
  故不做流式解码；若将来出现真实场景再补

### alpha.6 之后（2026-09-09~10，unix 实测轮）

- [ ] **产品语义决策**（实测发现）：unix 上 APROXY_RUN_DIR 影响 IPC 寻址
  （UDS 路径在 run_dir 内，Windows 管道全局名不受影响）——是否对齐待定。
  2026-09-22 router 实测补充：logs/status 的注册表读取与 IPC ping 在
  RUN_DIR 重定向下行为一致（`logs <别名>` 正常连接），当前语义对使用者
  无坑；对齐与否降为低优先级设计口味问题
- [ ] **优化候选**：upstream client（reqwest/hyper）开启 TCP_NODELAY——实测与
  无 NODELAY 上游配合时有 40ms Nagle×delayed-ACK 咬合
- [ ] **测试基建**：看门狗测试子进程清理 RAII 化（panic 路径手写 kill 会跳过）；
  daemon.rs 的 UDS IPC roundtrip 单测（现为 Windows-only）
- [ ] **测试守护泄漏治理**（2026-09-14 现场实测；2026-09-21 再度实证并扩大影响面）：
  机器上累积过 46 个 aproxy 进程（2026-09-14），2026-09-21 又累积 60+
  （32 守护 + 32 看护者，tempdir 已删但进程存活）。危害升级实证：**残留
  看护者/守护会干扰并行全量测试**——两轮稳定复现 `logs_via_alias_…` 与
  `watchdog_respawns_killed_daemon` 双双失败（前者「当前未在运行」、后者
  「守护未就绪」），清理残留后同款并行组合 9.9s 全过。清理须遵铁则：
  **绝不按名批量杀**，只走产品优雅路径：`Get-NetTCPConnection` 按
  Temp 路径 pid 反查监听端口 → 逐端口 `aproxy stop <端口>`（IPC shutdown
  删 .restore，看护者不 respawn）→ 看护者等 `watchdog_idle_exit_secs`
  空闲自灭。根因是测试收尾未覆盖 panic/超时路径，与上一条 RAII 化同源

### 修复审查轮遗留（2026-09-10，独立复验后记录，详录 .agents/docs/unix-stress-review.md 复验节）

- [ ] **F2（产品决策）：is_aproxy_process 二进制名精确耦合**——改名运行的二进制
  （如生产 aproxy-using.exe 部署形态）被判非 aProxy 进程：不被收养（失去看门狗
  自动恢复，remote 实证：改名副本运行时看护者收养日志 0 条）、不计入选举、
  处决被关卡拒绝（防误杀方向正确）、claim 接管不杀前任。
  Windows 侧 merge-base 前已有语义，unix 实装后两端一致。待决策：接受「改名
  二进制不受看护」为约定，或放宽比对（会同时削弱防冒名闸门）

### 中期功能（对齐「无限重试、不中断」使命）

- [ ] **正式发布：GitHub 构建指令集多版本**（必然项，2026-09-07 定调）：CI 矩阵 baseline + `RUSTFLAGS="-C target-cpu=x86-64-v3"`（AVX2），产物命名区分，发布页两者都放；详见 memory/release-engineering
- [ ] **H.（可选）配置热重载**：IPC reload，避免 restart 断流（改配置生效目前用 restart，已有单命令路径）
- [ ] **测试稳定性**：proxy_integration 的 alias_start_and_stop_roundtrip
  偶发并行失败（单跑必过——端口/时序竞争，本轮全量跑撞上一次）。2026-11-25 ubuntu (desktop) 上又见两条，各一次、重跑即过：
  `proxy::tests::spool_chunk_dropped_mid_disk_transition_leaves_no_file`（run 45710095430，`src/proxy/tests.rs:510`
  「迁移不应在文件出现前就一次完成」：逐次 poll 时迁移在文件出现前就完成了，测试前提依赖阻塞池的时序）；
  `proxy_integration` 的 `restore_recovers_crashed_daemon_and_is_idempotent`（run 45716490850，`:5641`「restore 应成功」，
  restore 退出 1，断言没打印 stdout 与 stderr，原因查不了，先让它打印）。2026-11-28 本机 Windows 全量跑又见一条，单跑即过：
  `install_cli` 的 `continuation_fails_before_broadcast_with_foreground_instances`（`tests/install_cli.rs:302`），停掉前台
  实例之后的本地安装在暂存复制时撞上共享冲突（Windows 错误 32，`src/install/staging.rs:259`），像是被停的进程还没放开文件
  （t30 已让暂存复制在共享冲突时短暂重试，占用者是谁没查清）。2026-11-29 CI run 46211678249 的 windows (headless)：
  `restart_integration` 的 `incompatible_ping_refuses_targeted_commands_and_preserves_restore` 第二轮以
  `first_pipe_instance(true)` 重建冒充的命名管道时报 Access denied（上一轮 abort 掉的管道句柄还压在 IOCP 里），t30 终验时
  本机也撞上一次；已改为每种应答用独立的 home 与端点（a443aaf4）。不是产品代码的问题
- [ ] **看门狗二期（可选）**：挂死不杀进程原地救（scoped runtime 注入 spike）、实例数极大时线程池死亡等待（unix 死亡等待已实装为轮询，见 unix-testing.md）

## macOS 支持（必须完成——用户 2026-09-12 定调）

- [ ] **macOS 平台支持修复**（后续协作者在 macOS 真机上完成实现与验证）：
  当前 macOS 上代理转发可用，但**看护者与 install 的核心保障是坏的**——
  `#[cfg(unix)]` 的实现依赖 Linux 专用原语：`/dev/shm`（install 宣告节、
  看护者心跳节）与 `/proc`（进程创建时间 / 镜像路径 / 退出判定 / zombie），
  macOS 两者皆无。
  - 症状：CI macos job（`cargo test`）自 `bd36e10` 起**每次红、从未绿过**
    （3 个 lib 测试失败：宣告节创建 / 心跳节创建 / 本进程创建时间）
  - 更严重的静默失效：`is_aproxy_process` 对**活**进程返回 false
    （readlink ENOENT 被当作「进程已死」）→ 选举、收养、处决验证全部失效
    且不报错；`process_image_path` 恒 None → install 管辖检查全部跳过
  - 实现方向：介质换 `<APROXY_HOME>/run`（或 temp_dir）并注释语义差异；
    进程查询走 libproc（`proc_pidpath`/`proc_pidinfo`）+ sysctl（zombie）
  - 验收：CI macos job 全绿 + 真机行为面实测（看护者选举/收养/心跳/清理、
    进程身份判定、install 宣告与滚动升级）
  - 影响面逐行清单、实现细节与验收标准详见
    `.agents/memory/2026-09-12-macos-support-required.md`
- [ ] **CI 现状处理（待用户定）**：macos job 红着会让每次 push 的 CI 结论
  成为 failure，长期会掩盖新失败。可选：(a) 加 `continue-on-error: true`
  并注释指向本工作项；(b) 保持红作显式提示。**回退到 `cargo check` 不可取**
  ——check 通过正是这次问题被藏住的原因

## 已结案（有意跳过，见记忆/审查记录）

- CREATE_BREAKAWAY_FROM_JOB（作业对象不允许时 CreateProcess 直接失败）
- 命名管道 ACL/冒名校验（tokio 不暴露，误判方向 fail-safe）
- stop 退出码差异、status/stop/logs 忽略 --config（有意设计）
- settings.json 并发 add 丢更新（本地单用户 CLI，last-write-wins 可接受）
- ~~unix 分支实测~~ → 已完成（2026-09-10，见上节与 .agents/docs/unix-testing.md）
