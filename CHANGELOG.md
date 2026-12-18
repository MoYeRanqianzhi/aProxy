# 更新日志

格式参考 [Keep a Changelog](https://keepachangelog.com/zh-CN/1.1.0/)，版本号遵循 [语义化版本](https://semver.org/lang/zh-CN/)。
0.1.0 是第一个正式版本；此前的 `0.1.0-alpha.*` 预发布版本不再维护，也不在此记录。

## [Unreleased]

## [aproxy-tui 0.1.0](https://github.com/MoYeRanqianzhi/aProxy/releases/tag/tui-v0.1.0) - 2026-12-18

首个[终端看板](aproxy-tui/README.md)独立发布，不随主程序安装或升级。需 aProxy 0.2.1-alpha.2 或更高版本。
`aproxy tui` 只显示启用它的实例，沿用终端背景，支持鼠标和键盘操作、实时速率与历史计数图表、一次性表格及 JSON 快照。

## [0.2.1-alpha.2] - 2026-12-18

这是预发布版。稳定版用户可用 `aproxy install 0.2.1-alpha.2` 试用；安装会逐个重启实例，请先等长请求完成。
旧版不认识新增的配置键，降级前请从全局设置和实例配置中移除这些键。

- 新增原生启动插件协议 1：全局 `plugins` 和实例 `[[plugin]]` 依次交接，支持配置覆盖、format 预设、IPC、命令注册和桌面编辑。交接失败会阻止启动。
- `aproxy config check` 校验单份配置并试运行声明的插件；加 `--formats` 探测 format 握手。`config show --preview` 展示插件合并结果，`status [目标] --chain` 展示实际运行的链路。
- `aproxy config show --chain` 新增 `source`、`programs`、`spec`、`network`、`headers`、`retry` 六种只读视图，支持 `--json`。
- 桌面端可直接编辑实例的投递方式、退避上限、历史正文预算、请求与响应上限、磁盘缓存、Host 和 Origin 列表及日志路径。
  重试规则和 Format 程序可增删、修改和排序。保存前检查整份配置，保存后列出需要重启的实例，不自动重启。
- `[[retry.rules]]` 和 `defaults.retry.rules` 新增可选 `body` 正则，只在已判定失败的完整上游响应中搜索。
  原始体或解码后超过 8 MiB、读不全或无法解成 UTF-8 时保留重试，不用片段决定停止。默认规则仍为空，重试不限次。

## [aproxy-format 0.2.0](https://github.com/MoYeRanqianzhi/aProxy/releases/tag/format-v0.2.0) - 2026-12-15

这是独立发布的官方程序，不随 `aproxy install` 升级。适用于 aProxy 0.2.x 的 `[[format]]` 与协议 1。
原 `run` 改为 `convert`、`keys`、`route`、`policy`、`adaptive`、`rewrite`、`heartbeat` 七个角色，支持流式协议转换。
新增 `init`、`check`、`try`、`translate` 离线工具。从 0.1.x 升级请先[迁移配置](.agents/skills/aproxy-format/references/0.1.x-to-0.2.x/moving.md)。

## [0.2.1-alpha.1] - 2026-12-15

这是预发布版。0.2.0 默认不会升级到此版本；要试用，请运行 `aproxy install 0.2.1-alpha.1`。安装后默认跟随预发布通道。
安装会逐个重启实例，请先等长请求完成。默认无限重试、64 MiB 历史正文预算和强制安装契约不变。

### 修复

- 上游回 HTTP 200 但在流里报错时，`retry` 不再漏掉带 UTF-8 BOM、仅用 CR 换行或把错误 JSON 分成多行
  `data:` 的 SSE。`response.failed` 事件里的 `response.status` 为 `failed` 或 `response.error` 非 null
  也触发重试。内存和落盘都检查，`forward` 只记录失败，仍按原样转发。跨行拼接超出 512 KiB 时退回逐行检查。
- 上游意外回 `101` 不再被当作成功；仅转发模式下，上游在发完响应头、首块正文前断开时回 502（#33、#28）。
  客户端请求头读取限 60 秒，等待下一块上传数据限 120 秒，不是上游生成或重试的总时限（#27）。
- 必需的 `stream` 转换中断时不再把缺失内容的响应当作完整流结束。减少转义对 format 帧的放大，限制
  `decide` 预览的解压量，并区分本地解码线程启动失败和上游断流（#29、#35–#37）。
- `restart` 能识别看护者刚接管并正在登记的同规格实例，不会据此把无关的端口占用判成成功。
  Unix 会回收已退出的看护者；线程不足时 CLI 给出诊断；安装后提示未能替换的无应答实例（#30、#31、#38）。
- Windows 上普通安装会短暂等待刚退出进程占用的暂存文件；写回 aProxy 主目录内的配置时使用私有权限（#41）。
- `response` 阶段准备 format 输入时，落盘正文不再整体读回内存；解压与 JSON/base64 编码
  使用分块读取和临时文件，保留协议 1、原有回信预算与失败透传语义。本地输入读写失败不计入
  format 熔断器（#34）。format 程序与回信解析自身的整包内存开销不在此项改动内。
- Linux 的 fish 安装集成测试复用已有的可执行文件启动重试，处理刚复制的文件短暂被写句柄
  占用时的 `Text file busy`，不重跑已经启动过的命令。

### 性能

按实收量分配请求和历史正文，减少回放复制、历史淘汰扫描以及等待中的请求和 format 执行状态，缩短启停确认的等待。
以下是[性能专项的分阶段对照](https://github.com/MoYeRanqianzhi/aProxy/pull/45)，不是发布二进制与 0.2.0 的整版对比。
各组固定配置交替运行，百分数为逐对变化率的中位数，不可叠加。

| 场景 | 实测变化 | 对照提交 |
|---|---|---|
| Linux 2,048 路等待响应头，相对空闲的 PSS 增量 | 普通重试 −37.98%，SSE 重试 −48.87%，仅转发 −37.93% | `3de25744` → `0720b23e` |
| Linux 32 路、双向 1 KiB、单个持久 worker，request → decide → response | 每秒完整交付 2,354 → 2,601（+10.73%）；代理与 worker 合计 PSS −11.93%；每份交付四方 CPU −8.59% | `3de25744` → `1bc31464` |
| Linux 4,096 路闭环，默认重试，改进历史淘汰 | 每秒完整交付 +32.89%，代理 CPU/份 −24.76%，p99 −26.55%（仍为 2.33 秒） | `96228172` → `ca65bf8a` |
| 默认看护下的后台重启，30 对 | Windows 438 → 202 ms，Linux 258 → 24 ms | `c45d3c08` → `26a29ad7` |

四方包括代理、worker、压测端和模拟上游。32 路三阶段的 worker 单独看 CPU 增加 2.59%，p99 没有稳定下降。

## [0.2.0] - 2026-11-30

### 破坏性变更

0.2.0 不能从 0.1.x 原地升级，请按下面的「从 0.1.x 迁移」重新安装。

- **0.1.x 的 `aproxy install` / `aproxy upgrade` 装不上 0.2.0**：它下载 0.2.0 之后先运行一次新二进制的 `--version` 自证版本，这一步报 `--version 输出无版本号` 并以 1 退出（下载本身是成功的，随后那句下载代理的建议不用理会）。它不建安装状态、不动实例、不换二进制，也不更新 skill 文档；在线安装只在 `~/.aproxy/staging/` 下留着下载的文件，可以删掉。`--from` 同样在这一步失败。
- **删除与 0.1.0 互通的兼容层**：0.1.0 的 CLI 与安装器联系不上 0.2.0 的实例，0.2.0 的 CLI 也联系不上 0.1.0 的实例。Windows 上不再在 0.1.0 的控制管道名 `\\.\pipe\aproxy-<端口>` 上应答，控制协议只认 v1（不带 `v` 的请求按 `bad_request` 拒绝），安装宣告只用本 home 的名字，安装状态机去掉只由 0.1.0 写入的 `relaying` 阶段。0.2.0 也不认 0.1.0 的看门狗：迁移时它还在的话，会在最后一个实例停下约 5 分钟后自行退出。
- **`--version` 输出改为永久格式** `aproxy v<版本> (<变体>; <目标三元组>[; x86-64-v3])`，例如 `aproxy v0.2.0 (desktop; x86_64-pc-windows-msvc; x86-64-v3)`：变体是 `desktop`（带桌面界面的版本）或 `headless`（无界面版本），最后一段只在 x86-64-v3 构建上出现。之后的每个版本都按这一格式输出、安装器也按它认版本，格式不再改动。解析过 `aproxy <版本>` 的脚本请改为取首行 `aproxy v` 之后、到空格为止的部分。`aproxy --version` 与 `aproxy -V` 不读写 `APROXY_HOME`、不联网、不拉起任何进程，输出写不出去（例如接到已经关闭的管道）时退出码仍是 0。
- **安装状态挪到 `<home>/install/`**：状态文件由 `run/install.state` 改为 `install/state.json`，备料与下载暂存由 `staging/<版本>/` 改为 `install/staging/<版本>/`，一键安装脚本的下载暂存由 `staging/bootstrap` 改为 `install/bootstrap`。0.1.0 留下的 `run/install.state` 与 `staging/` 不再被读取。
- **`aproxy install` 拒绝低于 0.2.0 的版本**：在线安装指定的版本号与 `--from` 的二进制都一样，`--allow-downgrade` 也不行，报 `目标版本 <版本> 低于 0.2.0，不能安装：…` 并说明怎样回到 0.1.x。0.2.0 的预发布（alpha、beta、rc）不受影响。
- **`aproxy install` 的指令集档参数改名为 `--cpu`**：原来的 `--variant v3|baseline` 改为 `--cpu x86-64-v3|baseline`（与 `--version` 末段的写法一致）。`--variant` 改为选变体，取 `desktop|headless`（见「新增」里的两个版本）。
- **命令行改版**：不带子命令的 `aproxy` 不再启动实例，改为打印帮助并以 2 退出；启动一律写 `aproxy start`。0.1.x 的写法按下表改：

  | 0.1.x | 0.2.0 |
  |---|---|
  | `aproxy`、`aproxy --config <文件>` | `aproxy start`、`aproxy start <文件>`（`aproxy start --config <文件>` 同样接受） |
  | `aproxy --foreground` | `aproxy start --foreground` |
  | `aproxy --baseurl <URL>`、`--listen <地址>` | `aproxy start --base-url <URL>`、`--listen-addr <地址>` |
  | 顶层的 `--proxy`、`--api-key`、`--log-file`、`--config` | 只属于 `start`，写在 `start` 之后；`--api-key -` 从标准输入读一行 |
  | `aproxy stop idle 600`、`aproxy restart idle 600` | `aproxy stop idle --idle-threshold-secs 600`（`restart` 同） |
  | `aproxy logs`（一直跟随） | `aproxy logs` 打印最近 200 行就退出，`-n <行数>` 定行数，`-f` 才跟随 |
  | `aproxy config`、`aproxy config --show` | `aproxy config show`（文件里写了的值）、`aproxy config show --effective`（生效值与来源） |
  | `aproxy config --baseurl <URL>`、`--listen`、`--api-key`、`--proxy`、`--proxy-username`、`--proxy-password`、`--keepalive-secs <秒>` | `aproxy config set <键> <值>`，键依次是 `base_url`、`listen_addr`、`api_key`、`proxy`、`proxy_username`、`proxy_password`、`keepalive.interval_secs`；一条命令改一个键 |
  | `aproxy config --extra-header k=v`、`--override-header k=v` | `aproxy config set extra_headers.k v`、`aproxy config set override_headers.k v` |
  | `aproxy config --clear-api-key`、`--clear-headers`、`--clear-proxy` | `aproxy config unset <键>` |
  | `aproxy config --set-default <文件>`、`--clear-default` | `aproxy settings set default_config <文件>`、`aproxy settings unset default_config` |
  | `aproxy --config <文件> config …` | `aproxy config --config <别名或文件> …`（写在子命令前后都可以） |

  `aproxy logs` 的说明文字（连上了哪个实例、日志文件在哪、实例已停止）改写到标准错误，标准输出上只有日志行。`--idle-threshold-secs` 配在 `idle` 以外的目标上是用法错误（退出码 2）。读出来的密钥不再是「前 6 个字符加 `***`」：给人看的输出里是 `<secret>`（值不短于 24 个字符时带首尾各 4 个字符，如 `<secret sk-a…f3a9>`），`--json` 里是占位对象。
- **退出码按一张固定的表**：0 完成（或要的状态已经达成），1 失败，2 用法错误，3 配置无效，4 目标或文件不存在，5 部分完成，各命令一致。与 0.1.x 不同的地方：配置错误时 `start` 以 3 结束（原来是 1），别名或配置文件不存在以 4 结束；`stop` 一个没在运行的目标是 0（要的状态已经达成，留着的期望状态记录照旧删掉），原来是 1；`restart` 一个没在运行的目标以 4 结束，预检发现配置无效以 3 结束，`restart all` 有成有败时以 5 结束；`stop all` 遇到不应答的实例时逐个报告并以 5 结束；`restore` 全部失败以 1 结束，部分失败或有配置文件找不到的记录以 5 结束（原来总是 0）；`logs` 多个实例而没指定目标、或写 `all` 时以 2 结束，没在运行也没有记录可读时以 4 结束；默认配置文件的指向失效时以 4 结束；`doctor` 发现 error 时以 3 结束（原来不论结果如何都是 0）；`install` 在动第一个实例之前的预检不通过时以 3 结束、指定的版本不存在时以 4 结束（原来都是 1）。
- **config.toml 的键重新命名，并改为严格解析**：不认识的键、类型不对的值都是错误，指出文件、键与行列（形如 `config.toml:3:1: forward_only: unknown key forward_only [config_unknown_key]`），实例不启动；此前不认识的键被静默忽略，写错一个字母的键等于没写。0.1.x 的键按下表改名：

  | 0.1.x | 0.2.0 |
  |---|---|
  | `max_body_mb` | `max_request_mb`（0 表示不限） |
  | `spool_limit_mb` | `max_response_mb`（0 表示不限） |
  | `forward_only = true` | `delivery = "forward"`（默认 `"retry"`） |
  | `connect_timeout_secs` | `[timeouts] connect_secs` |
  | `read_timeout_secs` | `[timeouts] first_byte_secs`（等响应头）与 `[timeouts] read_idle_secs`（两次读到数据之间），各自计时，默认都是 300 |
  | `keepalive_interval_secs`、`keepalive_trigger` | `[keepalive] interval_secs`、`[keepalive] trigger` |
  | `max_retry_backoff_secs` | `[retry] max_backoff_secs` |
  | `bounded_retry_paths = ["…"]` | `[[retry.rules]]`，每条写 `path`（正则）与 `max_attempts`，可加 `status` |
  | `[request_transform]`、`[response_transform]` | `[[format]]` 条目，用 `stages` 写它参与的阶段（`request`、`retry`、`decide`、`response`、`stream`、`heartbeat`、`notify`）；程序本身要按 format 协议 1 重写，或换用官方 `aproxy-format` 的角色命令 |
  | 转换器的 `mode`、`idle_timeout_secs` | `process`、`worker_idle_secs` |
  | 转换器的 `extra` | 没有对应的键，改用 `args` 或 `env` 传给程序 |

- **settings.json 改成分节的形状，并改为严格解析**：全局默认放进 `defaults`（里面写 config.toml 的键），其余归到 `watchdog`、`logs`、`instances`、`update`、`ui` 各节；`aliases`、`default_config`、`config_dirs` 不变。0.1.x 的平铺字段不再接受，对照如下：

  | 0.1.x | 0.2.0 |
  |---|---|
  | `max_body_mb`、`disk_cache`、`allowed_hosts`、`allowed_origins` | `defaults.max_request_mb`、`defaults.disk_cache`、`defaults.allowed_hosts`、`defaults.allowed_origins` |
  | `forward_only` | `defaults.delivery`（`"forward"` 或 `"retry"`） |
  | `bounded_retry_paths` | `defaults.retry.rules`，每条 `{"path": "…", "max_attempts": 3}` |
  | `keepalive_trigger` | `defaults.keepalive.trigger` |
  | `watchdog`（布尔）、`watchdog_heartbeat_secs`、`watchdog_stale_after_cycles`、`watchdog_max_restarts`、`watchdog_idle_exit_secs` | `watchdog.enabled`、`watchdog.heartbeat_secs`、`watchdog.stale_after_cycles`、`watchdog.max_restarts`、`watchdog.idle_exit_secs` |
  | `log_rotate_mb` | `logs.rotate_mb` |
  | `idle_timeout_secs` | `instances.idle_threshold_secs` |
  | `download_chain`、`download_proxy`、`skill_auto_update` | `update.download_chain`、`update.download_proxy`、`update.skill_auto_update` |

  settings.json 有错误时（不认识的键、类型不对、`schema` 高于本版本认识的）：`aproxy settings` 与 `aproxy doctor` 照常可用；`status`、`stop`、`install` 按内置默认运行并把错误作为告警打印（别名这时不可用，按端口或 `all` 指定实例）；其余命令以退出码 3 结束，给出每个出问题的键的修法；实例不启动。此前解析失败时各命令告警后按内置默认继续运行。
- **0.2.0-alpha.1 / alpha.2 启动的实例，本版本看不见**：那两个版本的运行期记录是 `run/<端口>.pid`、`run/<端口>.restore`、`run/watchdog.claim`，本版本只认 `run/<端口>.instance.json`、`run/<端口>.restore.json`、`run/watchdog.json`，实例快照的形状也变了（`instance` 新增启动标记 `start`、`instance_id`、`foreground`，时刻改为毫秒，`config_path`、`log_path` 可为 null）。由它们启动的实例在升级后继续服务，但新 CLI 的 `status` 不列出、`stop <端口>` 报「端口上没有运行中的 aProxy 实例」，崩溃后 `restore` 与看护者也拉不回。**升级前先用旧版本执行 `aproxy stop all`**，升级后逐个 `aproxy start`；已经换了二进制的，用 `aproxy install --force` 结束它们（按进程台账查找，不依赖记录格式），再逐个 `aproxy start`。旧记录文件不再被读取，可手动删除。0.1.x 写的旧格式记录同样不被读取，迁移步骤里已要求清理。
- **代理自己产生的错误响应改为统一的 JSON 形状**：aProxy 自产的 4xx/5xx（请求体过大、Host 或 Origin 被拒、转换器失败、重试被规则终止等）的响应体是 `{"type":"error","error":{"type":"aproxy_<码>","message":"…","aproxy":{"code":"<码>","request_id":"…","attempts":<已尝试次数>,"details":{…}}}}`（有上游状态码时另带 `upstream_status`），并带 `x-aproxy-error: <码>` 与 `x-aproxy-request-id` 两个头；保活流里的终态错误是内容相同的 `event: error`。此前是各处自拟的中文纯文本或零散的 JSON。Anthropic 与 OpenAI 的官方 SDK 都能把它解析成各自的错误类型。按规则放弃重试后原样透传的上游响应，体不变，只多这两个头。全部错误码见 `docs/error-codes.md`。
- **`APROXY_HOME` 必须是绝对路径**：设成相对路径时，除 `--version`、`--help` 外的命令一律报错退出，`install --force` 以 10 结束（此前相对当前工作目录解析，在不同目录下执行的命令会用到不同的 home）。值原样使用、不再去掉首尾空白，为空或只含空白视同未设；不是合法 UTF-8 的值也照用（此前会静默退回 `~/.aproxy`）。未设时的用户目录与一键安装脚本一致：Windows 取 `USERPROFILE`，其他平台取 `HOME`，为空时才向系统查询；命令行路径参数、配置（`log_file`、变换的 `command`）里的 `~` 与读 `~/.npmrc` 也都用这个用户目录。三个一键安装脚本按同一规则处理 `APROXY_HOME`：只含空白视同未设，不是绝对路径就报错退出、什么都不装。

#### 从 0.1.x 迁移

1. 用 0.1.0 记下现有实例：`aproxy status`（端口与配置文件）、`aproxy alias list`；备份 `~/.aproxy/` 下的 `*.toml` 与 `settings.json`。
2. 用 0.1.0 停掉全部实例：`aproxy stop all`，再执行 `aproxy status` 确认已经没有实例。必须在换二进制之前做：之后的 0.2.0 联系不上 0.1.0 的实例。0.1.0 的看门狗在实例清零后默认 5 分钟自行退出；0.2.0 不认它，也不会替你结束它。
3. 换二进制，按原来安装的渠道：
   - 用一键脚本或 `aproxy install` 装的：删除 `~/.aproxy/bin/` 下的 `aproxy`（Windows 为 `aproxy.exe`，以及可能残留的 `aproxy.old.exe`），再重新运行一键安装脚本（已有二进制时脚本不覆盖）。Windows 上删不掉，是 0.1.0 的看门狗还在用这个文件，等它退出再删。
   - npm 装的：`npm i -g @meowo/aproxy@latest`（无界面版装 `@meowo/aproxy-headless@latest`）。
   - cargo 装的：`cargo install aproxy --locked --force`。
4. 清理 0.1.0 的残留：`~/.aproxy/run/install.state`（如果有）、`~/.aproxy/staging/`，以及 `~/.aproxy/run/*.restore`。本版本只读 `run/<端口>.restore.json`，旧格式的 `.restore` 不会被当作恢复依据（此前崩溃的 0.1.x 实例不会被自动拉回）；删掉它们以免以后误读。第 2 步之前还在运行的实例如果崩了，用新 CLI 重新 `aproxy start` 即可。
5. 配置文件 `config.toml` 与 `settings.json` 要按上面两张对照表转换：两者都改为严格解析，留着旧键时实例不启动、多数命令以退出码 3 结束。用新版本的 `aproxy migrate` 转换：先 `aproxy migrate --dry-run` 看逐项改动，确认后 `aproxy migrate`。它转换 `settings.json` 和 home 知道的每份配置（别名、`default_config`、`config_dirs`、`configs/` 与 home 里的 `*.toml`），每份原文先备份为 `<文件>.0.1.bak`，转换后按 `start` 的规则校验。不能机械转换的文件整份不动，列出要人来定的键与行号：0.1.x 的 `[request_transform]` 一类（协议变了，要换成 `[[format]]` 并选定支持协议 1 的程序）、format 的 `extra`、没有 `defaults.base_url` 的全局 `api_key`（0.2.0 预发布版写的设置）、新旧键同时存在、指向不存在文件的别名。这些改好后再运行一次 `aproxy migrate`，最后 `aproxy doctor` 应当没有错误。也可以手工逐项改：`aproxy config unset <旧键>` 与 `aproxy settings unset <旧键>` 能删掉不认识的键，再用 `aproxy config set` 与 `aproxy settings set` 写上新键。
6. 用 `aproxy --version` 确认装的是 0.2.0 起的版本（首行形如 `aproxy v0.2.0-alpha.2 (desktop; …)`，0.1.x 的输出是 `aproxy 0.1.0`），再用它逐个启动：`aproxy start <别名|配置路径>`。端口不变，agent 客户端的 base URL 不用改。
7. 更新 skill 文档：`aproxy install --skills-only`，再确认 agent 的 skills 目录链接或复制的是 `~/.aproxy/skills/` 里的新文档。

要回到 0.1.x：先用 0.2.0 执行 `aproxy stop all`，删除 `~/.aproxy/bin/` 下的 aproxy 二进制，再用 0.1.x 的一键安装脚本指定版本重新安装（例如 `sh install.sh v0.1.0`、`install.ps1 -Version v0.1.0`）；0.2.0 的 `aproxy install` 不会装回 0.1.x。

### 新增

- **`--json`**：`start`、`stop`、`restart`、`restore`、`status`、`alias list`、`find`、`doctor`，以及 `config` 与 `settings` 各自的四个子命令接受 `--json`，标准输出上只有一个 JSON 文档（带 `"schema":1`），给人看的文字改写到标准错误。整条命令失败时文档是 `{"schema":1,"error":{"code","message","details"}}`，`code` 取自错误码表（`docs/error-codes.md`）；`stop`、`restart`、`restore` 逐个实例给出结局：`{"results":[{"target","port","outcome","error"?,"reason"?}],"summary":{"ok","failed"}}`。
- **`aproxy status` 列出 home 里的全部状况**：除了运行中与无响应的实例，还列出无法采信应答的实例（协议版本不同或身份对不上，附原因码）、等待恢复的实例（没在运行但留着期望状态记录，配置文件找不到的单独标出）、读不懂的记录、看护者（最近一次扫描距今多久，久未扫描时提示可能卡住）、台账里不属于任何实例的其他 aProxy 进程（如界面、0.2.0 之前的版本启动的实例）。`--idle`、`--busy` 只筛选运行中的实例，其余几类总是列出。
- **`aproxy config show --chain`**：按链路展示一份配置是怎样组合出来的，只读文件、不启动程序、不下结论。`overrides` 列出每个键的生效值与来源层，以及被它盖住的下层取值；`formats` 列出各 `[[format]]` 条目、每个阶段的执行顺序（response、stream、heartbeat 逆序）、哪些程序可能给出各项决定、请求发往上游前与响应回到客户端前的最后一层、重试前会重跑的程序、出错时会被跳过的程序。不带链路名时列出可选链路；`--json` 给出同样的内容。
- **记下每次启动的来由**：`start`、`restart`、`restore` 新增 `--note <文字>`（一行、至多 512 字节），说明谁、为什么启动这个实例；代插件启动时用 `--reason plugin`。不写也会记下来由：手动启动、重启、恢复，登录时恢复，看门狗在崩溃或卡死后重拉（附上一个进程的退出码），升级后重启（附新旧版本）。来由与备注只属于这一次启动，不写进期望状态记录；实例按已知密钥打码后记进日志与注册记录，`aproxy status` 在每个实例下显示 `Last start:`（中文界面为「最近一次启动」），`--json` 在 `instance` 里给出 `launch_reason` 与 `launch_note`。旧版本的实例不记录，显示为未知。
- **`aproxy doctor` 逐个文件给出诊断**：settings.json、默认配置、各别名指向的文件与配置目录里的 `*.toml` 都按 `start` 的规则解析（含 settings.json 的全局默认），另查 home 与配置文件的访问权限、`run/` 里读不懂的记录。每条诊断一行，带文件、行列、键与码，形如 `[ERROR] config.toml:3:1: retyr: unknown key retyr [config_unknown_key]`；不认识的键另起一行给出删除它的 `aproxy settings unset …` 或 `aproxy config --config … unset …` 命令。只有 error 让它以 3 结束，warning 与 info 不影响退出码。`--json` 输出整份结果 `{"schema":1,"files":[{"file","kind","diagnostics"}],"summary":{"errors","warnings"}}`，诊断码见 `docs/error-codes.md`。与原来不同：默认配置原来只查监听地址，现在与其他配置一样完整检查；别名指向不存在的文件由 error 改为 warning（`config_file_unreadable`），因为它不是配置内容的问题；同端口的几份配置单独启动都合法、只是不能同时运行，报 warning（`port_shared`）并互相点名。
- **`aproxy install --check`**：只查询 `aproxy install` 会装哪个版本、是否比当前的新，不下载、不改动任何东西，随时可以执行。查询成功就以 0 结束（不论有没有更新），查询失败以 1 结束（`install_download_failed`）。`--json` 输出一个文档：`current`、`latest`（通道里没有版本时为 null）、`update_available`、`channel`、`variant`，答复来自 GitHub 时另有 `published_at` 与 `url`。
- **`aproxy install --json`**：安装过程在标准输出上逐行输出 JSON 事件，给人看的文字改写到标准错误：`plan`（要滚动重启的实例端口）、`phase`（进入的每个阶段）、`progress`（下载进度）、`instance`（每个实例的结局：`restarted`、`rolled_back`、`failed` 或安装期间被停掉的 `skipped`），最后一行是 `result`，失败时带码、说明与详情。交棒给新版本之后，等待的进程从安装状态里读出阶段与实例结局。
- **`aproxy logs` 能读崩溃现场**：实例没在运行、但留着期望状态记录时，打印记录里那个日志文件的末尾（不跟随）。

- **每个平台两个版本：带桌面界面的 desktop 与无界面的 headless**，代理与命令行完全相同。GitHub 资产里带界面的沿用 `aproxy-<target>[-v3]`，无界面的是 `aproxy-headless-<target>[-v3]`；musl 只有 headless，共 22 个二进制；x86_64 的 Windows、Linux gnu 与 macOS 另有 AVX2 优化的 x86-64-v3 档（`-v3`），`aproxy install` 在支持 AVX2 的 CPU 上自动选它。npm 新增 `@meowo/aproxy-headless` 一组（与 `@meowo/aproxy` 都提供 `aproxy` 命令，只装其一；`@meowo/aproxy` 的两个 musl 平台包装的也是无界面的二进制）；cargo 编无界面版本用 `--no-default-features`；`cargo binstall aproxy` 在 musl 系统上取 headless。每个 Release 附发布清单 `aproxy-manifest.json`（每个二进制的目标、变体、指令集档与 SHA256）。`aproxy install` 升级保持已装的变体，`--variant desktop|headless` 换变体，没有更新的版本时重装当前版本的另一个变体；与 `--from` 同用时是核对。Linux 上带界面的版本动态链接 GTK 与 WebKitGTK，缺库时连 `--version` 都起不来。在线安装（含 `--force`）不预先猜本机缺什么，只看下载下来的二进制自检能不能跑：没写 `--variant` 时带界面的版本跑不起来就改装同一目标的 headless 并说明原因，Linux 上再不行换 musl 产物；写了 `--variant desktop` 就报错，什么都不改。普通安装在下载链的哪个渠道都取不到带界面的产物时也不自动改装（渠道分不清「这一版没有为本机发布它」与网络抖动），报错并提示 `--variant headless` 或 `install --force`；`install --force` 读发布清单，确定没有才改装 headless。一键安装脚本 install.sh 首装时在 Linux 上先看本机（musl、glibc 低于 2.34、找不到 WebKitGTK 4.1 的装 headless），带界面的版本下载后自检跑不起来也改装 headless；可用 `--variant desktop|headless`（或 `APROXY_VARIANT`）指定，写明了 desktop 就照装，交给自检判断。npm 装的带界面版本在 Linux 上缺库起不来时，启动器提示改装 `@meowo/aproxy-headless`。
- **桌面界面预览 `aproxy desktop`**：带界面的版本（`--version` 的变体段为 `desktop`）可以打开桌面窗口。这一版的界面是预览版：实例、请求日志与统计都是演示数据，不是这台电脑上正在运行的 aProxy，界面顶部常驻「预览版 · 演示数据」标签；真实数据在之后的版本接入。界面偏好（主题、语言、Mica 开关）这一版也不保存，重新打开窗口恢复默认。窗口是独立的进程，关掉就退出，窗口本身不启停、不改动任何实例（和其余命令一样，发现上次的安装没做完时会在后台续完）；同一个 home 只开一个（再次运行提示已经在运行，以 0 退出），登记在进程台账里（角色 `desktop`），webview 的数据放在 `<home>/desktop/`。Windows 需要 WebView2 运行时：从终端运行时命令立即返回、窗口独立运行，从快捷方式启动时控制台窗口只闪一下（约 0.2 秒）就消失，说明改用对话框；Windows 11 上可以在设置里打开 Mica 背景。Linux 需要图形会话与 WebKitGTK 4.1。打不开时（没有 WebView2、没有图形会话）说明原因并以 1 退出，代理与其余命令不受影响。无界面的 headless 版本也认得这个命令（帮助里不列出），执行时说明怎样换装带界面的版本（`aproxy install --variant desktop`），以 1 退出。
- **强制安装 `aproxy install --force`**：普通安装失败、卡住，或装着的版本坏到跑不起来时使用。它不走交接：先取得并核对目标（在线时读 release 附带的发布清单 `aproxy-manifest.json` 选资产、比对 sha256，或用 `--from <文件>`），在本机跑通它的 `--version`；确认之后按进程台账结束这个 home 下当前用户的全部 aproxy 进程（安装者、看护者、实例；属于别的用户的跳过并报告），清空 `<home>/install/`，换上新二进制，再用新版本的 `aproxy restore` 按期望状态记录里的拉起规格拉回实例。这会立即中断所有经 aproxy 的在途请求，所以先确认；标准输入不是终端时必须加 `--yes`。明确写出的版本号可以降级，但不装低于 0.2.0 的版本；`latest` 解析出的版本低于正在运行的版本时（新版本的发布漏了清单）以 10 结束，不悄悄降级。下载只走 HTTPS，60 秒收不到数据才放弃，清单与资产各有大小上限；`--variant desktop|headless` 选变体，默认与当前相同（与 `--from` 同用时是核对：文件必须正是这个变体）；与 `--force` 冲突的 `--no-skills`、`--allow-downgrade` 等选项按用法错误拒绝（退出码 2，什么都不做）；`--cpu` 显式指定的指令集档必须正好存在，不指定时按本机 CPU 选 x86-64-v3 或基线档。写明了变体或指令集档、而清单里没有这个平台对应的组合时，错误里列出该平台实际有的组合，以 10 结束；没写 `--variant` 而清单里这个平台根本没有当前的变体时，与跑不起来一样改装同一目标的 headless 并说明原因（写了 `--cpu` 就守这一档）。它不读配置与 `settings.json`（损坏的配置挡不住它），也不更新 skill 文档（之后执行 `aproxy install --skills-only`）。它只修已经装着的 home：home 不存在（多半是 `APROXY_HOME` 写错了）时以 10 结束。退出码：0 完成；10 一个进程都没结束、二进制没换；11 结束过进程、二进制没换（再执行一次即可，或 `aproxy restore` 用原来的二进制拉回实例）；12 二进制已换、有实例没回来（按端口列出启动命令）。输出写不出去（例如接到已经关闭的管道）不改变退出码；同一个 home 上后来的强制安装会结束先来的，先来的那个以 1（Windows）或 137（Linux、macOS）结束。装着的版本连运行都不行时，手动下载新版本，执行 `<新版本> install --force --from <新版本>`。从 0.2.0 起，任何版本的强制安装都能安装任何版本、结束任何版本启动的进程，这套约定（目录布局、台账、发布清单、命令行与退出码）不再改动。
- **进程台账 `<home>/ledger/`**：实例（后台与前台）、看护者、安装者与桌面界面在占用端口或拉起子进程之前写一条 `<pid>.json`（pid、进程启动标记、角色、版本，实例另记端口与配置文件），正常退出时删除；写失败只告警、照常运行。强制安装只按台账找进程，结束前核验启动标记，pid 已被别的进程复用时只删条目、不结束。0.1.x 不写台账，它启动的进程由强制安装列出、不结束。
- **`aproxy settings show|get|set|unset`**：查看与修改 settings.json。`show` 打印生效的全部设置（文件里的键盖在内置默认上），`get` 取一个键（点号路径，如 `watchdog.enabled`、`defaults.timeouts.connect_secs`），`set` 只改目标键并拒绝会引入新错误的改动，`unset` 能删任何键（包括不认识的）。值写成 JSON，字符串类型的键可以直接写原文；值写 `-` 表示从标准输入读一行，密钥用它传，不进命令行历史。读出来的密钥一律是占位对象 `{"secret": true, "hint": "…"}`，把占位原样写回等于不改。settings.json 只有本用户可读写（unix 0600；Windows 上只保留当前用户、SYSTEM 与 Administrators）。
- **全局默认可以放任何 config.toml 的键，凭据只发给它所属的上游**：settings.json 的 `defaults` 里能写 `base_url`、`api_key`、`proxy`、头表、超时、重试规则等（`listen_addr`、`log_file`、`[[format]]` 除外），所有实例在自己的配置没写时继承。`defaults.api_key` 与密钥类的头（`authorization`、`x-api-key` 等，按名字识别）只在实例最终的 `base_url` 与 `defaults.base_url` 是同一个目标时继承（比较前去掉末尾斜杠、scheme 与主机转小写、去掉默认端口，路径参与比较）；代理的用户名与口令同理跟着 `defaults.proxy` 走。没被继承的凭据在 `aproxy config --show` 里列出；实例自己也没有这项凭据时另给一条告警。`defaults` 里有凭据却没写它的目标时是错误。
- **`aproxy config show|get|set|unset`**：查看与修改一份 config.toml，取代原来的十几个专用旗标。`show` 打印文件里写了的值，`show --effective` 打印生效的值——每个键来自 config.toml、settings.json 的全局默认还是内置默认，以及全局默认里没有继承的凭据；两者都一并列出配置的诊断，有错误时照样打印，以退出码 3 结束。`get <键>` 取一个键的生效值（键是点号路径，如 `timeouts.connect_secs`、`extra_headers."x-foo"`）。`set <键> <值>` 只改目标键，保留文件里的注释、键的顺序与其余内容；值写成 TOML，字符串类型的键可以直接写原文，值写 `-` 表示从标准输入读一行（传密钥用）；只能设置认识的键，会引入新错误的修改被拒绝；几个进程同时修改不丢更新。`unset <键>` 能删任何键，包括本版本不认识的。`--config <别名|文件>` 指定改哪一份，不写时是默认配置文件。四个子命令都有 `--json`：标准输出上是一个带 `"schema":1` 的 JSON 文档，失败时是 `{"schema":1,"error":{"code","message","details"}}`；`set`、`unset` 的文档里有 `instances_to_restart`——用着这份配置、要重启才用上这次改动的运行中实例的端口（不带 `--json` 时把 `aproxy restart <端口>` 打印到标准错误）。读出来的密钥一律是占位（`{"secret":true}`，够长时带 `hint`），把占位原样写回等于不改，对不上原值时报 `secret_placeholder_unmatched`。退出码：2 键路径或值的写法不对，3 配置无效或键不认识，4 文件不存在（`get`，以及显式 `--config` 的 `show`）。
- **按路径与状态码限定重试次数**：`[[retry.rules]]` 里第一条 `path`（正则）与可选的 `status`（状态码列表）都匹配的规则生效，`max_attempts` 是总尝试次数，`0` 表示这类请求不设上限；例如对某个路径的 404 只试 1 次。因规则放弃时错误码是 `retry_exhausted`，`details.by` 为 `rule:<序号>`。
- **首字节超时与读空闲超时分开**：`[timeouts] first_byte_secs` 管发出请求后等响应头，`read_idle_secs` 管响应体两次读到数据之间的间隔，分别报 `upstream_first_byte_timeout` 与 `upstream_read_idle_timeout`。
- **每个请求有 `request_id`**：形如 `<实例标识>-<序号>`，在错误响应的头与体、日志、以及交给 format 程序的消息里是同一个值，可用来对照一次请求的全程。
- **请求历史**：每个实例在内存里记住最近 1000 个请求——方法、路径、`model`、每一次尝试（发出与结束的时刻、上游状态码、失败原因、是否重试以及由哪条规则决定）、心跳次数、字节数与结局；并在 `[history] body_budget_mb`（默认 64，`0` 表示不保留体；settings.json 里是 `defaults.history.body_budget_mb`）的预算内保留最近请求的请求体、每次尝试发给上游的体与收到的响应体。体超出预算时最旧的请求先丢体、记录留着，单个体比整个预算大则不保留；带 `content-encoding` 的体解码后保存。aProxy 知道的密钥（`api_key`、代理密码、带凭据的头的值、`[[format]]` 的密钥参数与环境变量值）在入库前被替换，体里别的密钥（例如粘进对话的 token）认不出来、原样保留，不想让请求内容留在内存里就把预算设为 `0`。历史只在内存里，实例停止或重启后就没有了；实例的常驻内存会因此多出至多「预算加约 16 MiB」。控制协议新增四个 op 来读它：`requests`（列记录，可翻页）、`request`（一个请求的头与各次尝试）、`body`（分块读一个体，单块至多 1 MiB）、`subscribe`（长连接，先给快照与在途请求，之后推送 `request`、`state`、`heartbeat`、`lagged`、`closing` 事件；同一实例至多 8 条这样的连接，满了回 `busy`）。本版本的命令行还没有读历史的命令。仅转发模式的实例同样记录。
- **可自定义心跳**：config.toml 的 `[keepalive] heartbeat` 指定每个保活间隔写给客户端的字节，默认仍是 SSE 注释 `: keepalive`。aProxy 不认识协议，心跳的形态由用户按客户端决定，例如解析器容不下注释的客户端可改成空行 `"\n"`。启动与 `aproxy doctor` 校验它写完后客户端的 SSE 解析器停在事件边界（非空、以换行结尾、含 `event:`/`data:` 等字段行时以空行收尾），否则心跳会和回放的第一个上游事件拼在一起。
- **format 协议 1**：aProxy 与外部 format 程序之间的协议整个重做，0.1.x 的转换器程序不能原样使用（见「破坏性变更」）。每个进程启动后先握手（hello：协议版本、支持的阶段、各阶段要完整请求体、摘要还是不要、可选的能力），之后一行 JSON 一问一答，回信带同一个 `seq`。`[[format]]` 可以写多条，按列表顺序串成一条链：排在前面的离客户端近，响应按相反的顺序经过；每个程序有自己按请求保存的 `state`。七个阶段：`request`、`retry`（重试之前重做请求，带上一次的失败原因与上游的状态、响应头）、`decide`（一次尝试之后决定重试还是停止、等多久、要不要重做请求，停止时可以附带给客户端的响应）、`response`（整体改写成功的响应）、`stream`（逐块改写流式响应）、`heartbeat`（每一拍心跳）、`notify`（请求结束之后的通知，只发不等）。线上类型在 crate `aproxy-envelope`：0.2.0 正式版之前它与 aproxy 同号发预发布版，正式版时才发 0.2.0。
- **format 的熔断与 `required`**：程序自己出错（起不来、崩溃、超时、回信不合法）与它有意回的 `fail` 分开处理。`fail` 总是照办；出错则看 `[[format]]` 的 `required`（默认 `true`）：required 程序在请求方向上让这次尝试失败并照常重试，可选程序被跳过；decide 出错算不表态，响应方向与心跳出错跳过那一层，都不会结束请求。连续 `breaker_failures`（默认 5）次出错后熔断，`breaker_cooldown_secs`（默认 30）之后放一条消息试探；required 程序熔断期间，请求立即以 503 `format_unavailable` 结束。`decide_timeout_secs`（默认 2）是 decide 的时限。新的终态码 `retry_stopped`、`format_unavailable`，新的尝试失败码 `format_error`、`format_fail`、`format_decision`。
- **按请求选投递方式**：`delivery` 成为每个请求的起点而不是整个实例的开关。request 阶段的 format 程序可以把单个请求改成 `forward`（真流式、不重试）或 `retry`；`forward` 请求在一个字节都没写给客户端之前失败时，声明了 `decide` 的程序可以让它当场转为 `retry`。`delivery = "forward"` 的实例现在可以配 `[[format]]`：请求体在没有程序需要它时仍然直流上游，响应经过声明了 `stream` 的程序边收边转。forward 请求里「200 但内容是错误」的响应仍原样转发，但在请求历史与完成通知里记为失败。`aproxy doctor` 对「默认 forward 而判断程序不可用时不会重试」与「默认 forward 而链上有要整个响应的程序」各给一条提示。
- **官方 `aproxy-format` 按角色重做**：去掉大一统的 `run`，一个子命令一个角色，各占一个 `[[format]]` 条目。`convert`：Anthropic Messages、OpenAI Chat、OpenAI Responses 三种协议互转，**流式也支持**，可以按渠道逐请求定上游协议；`keys`：多 key 轮询、加权或随机，失败的 key 冷却并尊重 `Retry-After`，可按对话粘性；`route`：按模型选渠道，带别名、优先级、权重与故障切换，每个渠道可有自己的凭据与超时覆盖；`policy`：按状态码、失败原因与响应体的规则决定重试或停止，停止时可回一个客户端协议的错误；`adaptive`：没失败过的请求走真流式，失败过的固定用重试；`rewrite`：改请求头，用 JSON Pointer 改请求体，给模型改名；`heartbeat`：Anthropic Messages 路径上发原生的 `ping` 事件。工具子命令：`init <场景> --output <目录>` 生成起步配置（`claude-relay`、`key-rotation`、`openrouter`、`adaptive-relay`，不写密钥、不覆盖已有文件），`check` 校验整条链与各角色的配置而不执行其中的命令，`try` 拿本地样例干跑整条链而不连上游（默认不启动第三方程序，`--allow-external` 才启动），`translate` 一次性转换一个请求。
- **format 生成心跳**（`[[format]]` 条目的 `stages` 里写 `"heartbeat"`）：保活响应等待期间，每一拍的字节依次交给这些程序，各自可以按客户端的协议换掉它（消息里带客户端的路径与是否流式、第几拍、已等待毫秒数、当前第几次尝试与上一次的失败原因）。它不会拖住心跳：一拍没在下一拍之前回来、调用失败或已熔断时，这一拍照发它收到的字节；上游的响应到了，还没回来的那一拍作废。
- **已知限制（协议转换）**：把 OpenAI Chat 的流转成 Messages 或 Responses 时，工具调用的参数要到这次调用结束才一起交付，期间客户端看不到进度，内容不丢；把 Messages 的流转给 Chat 客户端时，thinking 的签名没有地方放，带工具结果续接时没有签名的 thinking 块被丢掉，开着 thinking 的上游可能拒绝这次续接。Chat 与 Responses 路径上 `heartbeat` 角色不造事件，心跳只是传输层保活。`keys` 的冷却与 `adaptive` 的判断记在单个进程里，要配 `pool_max = 1`、`worker_idle_secs = 0`，实例重启后从头开始。
- **给 agent 的指路 skill `aproxy`**：装好完整的 skill 之后，`aproxy install`（含交接、续作与 `--skills-only`）与 `aproxy skill install` 再往 `~/.agents/skills/aproxy/` 与 Claude Code 的 skills 目录（`~/.claude/skills/aproxy/`，设了绝对路径的 `CLAUDE_CONFIG_DIR` 时在它下面）写一个很小的 skill，只说明完整的 skill 装在 `<home>/skills/`，让 agent 在以后的会话里找得到文档；home 不在默认位置时写明实际路径。只替换 aProxy 自己写的那份，别人放的同名 skill、链接或 junction 不动并给出警告；写不进去只是警告，不影响安装。`--no-agent-skills`（`install` 与 `skill install`）、settings.json 的 `update.agent_skills = false`、安装脚本的 `--no-agent-skills` / `-NoAgentSkills` / `APROXY_NO_AGENT_SKILLS=1` 可以关掉；`--json` 的结果多一个 `agent_skills` 对象。
- **`aproxy install --adopt` 配好 PATH 与窗口入口**：把装在别处（npm、cargo、包管理器、手动下载）的 aproxy 收编进 `<home>/bin` 之后，再把 `<home>/bin` 加进当前用户的 PATH（Windows 写用户级 `Path` 并通知资源管理器；macOS 与 Linux 写 `<home>/env`，在 `~/.profile` 等 shell 配置文件里加一行加载它），带界面的版本再建一个打开窗口的入口：Windows 开始菜单的 `aProxy` 快捷方式、macOS 的 `~/Applications/aProxy.app`（升级换二进制后照样能用）、Linux 应用菜单的 `aproxy.desktop`。`--no-path` 与 `--no-shortcut` 分别跳过这两步；它们失败只给警告和手动做法，不影响收编本身。一键安装脚本首次安装的最后也做这一步（`--no-path`、`-NoPath` 或 `APROXY_NO_PATH=1` 跳过 PATH）。Windows 11 24H2 起，从开始菜单或资源管理器打开窗口不再闪出终端窗口，在终端里运行命令的输出与退出码照旧。

### 变更

- **命令的日志改写到标准错误，默认只显示 WARN 以上**：此前命令把日志行（含 INFO）打在标准输出上，和结果混在一起。现在标准输出上只有结果，`--json` 的输出不论 `RUST_LOG` 怎样设置都是一个能直接解析的文档；要看更多日志设 `RUST_LOG=info` 或 `debug`，同样写到标准错误，标准错误不是终端时不带颜色。前台实例（`start --foreground`）照旧把日志打在标准输出上。
- **`watchdog.stale_after_cycles` 写 0 改为错误**：0 原来被看护者静默当作 1；现在 settings.json 因此无效，与其他错误一样由 `aproxy settings` 与 `aproxy doctor` 指出。心跳周期很长（`watchdog.heartbeat_secs` 大于 600）与 `watchdog.max_restarts = 0` 仍然合法，但会推迟或关掉自动恢复，`doctor` 报 warning。
- **实例改按拉起规格启动，期望状态记录只有 `stop` 删除**：后台实例由 `aproxy __serve --home <目录> --spec <文件>` 拉起，看护者由 `aproxy __watchdog --home <目录>` 拉起。拉起规格（配置文件或 null、覆盖参数、钉住的端口、启动者环境里的代理变量与 `PATH`、日志路径）经私有交接文件交给实例，并写进期望状态记录 `run/<端口>.restore.json`；密钥不再出现在实例与看护者的进程命令行上。`restart`、`restore` 与看护者重拉沿用启动时的代理环境与 `PATH`，从另一个 shell 执行也走同一条网络路径、找得到同一批 format 程序。崩溃、强杀、断电、重启、`restart` 失败都保留记录，`aproxy restore` 与看护者都能拉回；`restart` 失败后按提示执行 `aproxy restore` 即可，不再需要手工拼 `aproxy start --config …`。配置文件暂时找不到时 `restore` 保留记录并说明；只有覆盖参数与全局默认、没有配置文件的实例也能 `restart`/`restore`。`--foreground` 实例不写记录，`restart` 明确拒绝。端口为 0 的实例把首次分配到的端口钉进记录，配置仍为 0 时重拉回到同一端口；配置改成固定端口后以配置为准。就绪时限由 8 秒改为 30 秒；实例在 unix 上 `setsid` 自成会话，Windows 上尝试脱出启动者的作业对象（不允许时往 startup.log 写一条告警）。
- **实例记录改为 `run/<端口>.instance.json`**：一行 JSON，带 `schema`、启动标记 `start`（与进程台账同一个，取代数字的进程创建时间）、每次运行各不相同的 `instance_id`、`foreground`；`config_path` 在没有配置文件时为 null，`log_path` 在前台实例上为 null；`started_at` 与快照里的时刻改为 Unix 毫秒。文件只有本用户可读。实例每 30 秒核对一次自己的记录，被删掉就补写——此前记录一旦丢失，这个实例对 `status`、看护者与 `restart` 就永久不可见。IPC 状态快照里的 `instance` 就是这份记录去掉 `schema`。
- **看护者记录改为 `run/watchdog.json`，处置写进 `logs/watchdog.log`**：记录带 `schema`、启动标记、版本、扫描周期、`last_scan_at` 与最近 20 次重拉（端口、时刻、起因 `crash`/`hang`、是否成功），取代 `run/watchdog.claim`。看护者结束了哪个挂死的实例、每次重拉的结果、何时转入慢速重试、何时退出，都以英文写进 `logs/watchdog.log`——此前这些只打到一个没人看得见的标准错误。实例启动时退役旧版本看护者、`install` 换二进制前停看护者，改为按进程台账查找，对任何版本的看护者都有效。旧的 `watchdog.claim` 不再读取，可手动删除。
- **spool 按进程分目录**：磁盘缓存的临时文件从 `spool/<端口>/` 改到 `spool/<pid>-<启动标记短哈希>/`。此前同一端口上第二次启动的进程会在发现端口被占之前清空这个目录，删掉运行中实例正在用的缓存文件。实例正常停止时删掉自己的目录；崩溃或被强杀留下的由下一个开始服务的实例或看门狗清理。旧的按端口命名的目录不再使用，可手动删除。
- **unix 的心跳挪进 home**：看门狗读的实例心跳从 `/dev/shm/aproxy-<home_id>-heart-<端口>` 改为 `~/.aproxy/run/<端口>.heart`，不再在 home 之外留文件；崩溃留下的心跳文件由后台清理收走。Windows 不变（命名共享内存节）。
- **读路径不再删文件，清理移到后台**：`aproxy status`、`stop`/`restart`/`logs` 的目标选择与界面轮询只读，不再顺带删失效的实例记录与没人引用的日志。清理改由实例开始服务之后与看护者每轮扫描执行（`daemon::collect_garbage_in`）：实例记录只在读得懂、且写者经「pid + 创建时间」核验已不在时删；残留的交接文件与原子写临时文件在写者不在且早于 10 分钟时删；孤儿日志只删名字是内置随机名（`<十六进制>-<四位十六进制>.log`）、早于 10 分钟、且不被任何实例记录或期望状态记录引用者；`run/` 里有读不懂的记录时这一轮不删任何日志；自定义 `log_file` 与 `startup.log` 等固定名永不删除。端口为 0 的实例拿到实际端口后改写自己的台账条目，强制安装的端口核对因此有效。
- **看门狗不再放弃重拉，并跟随 settings.json**：连续失败达 `watchdog.max_restarts` 后改为每 300 秒重试一次，直到实例起来或记录被 `aproxy stop` 删掉，不再要人工 `restore`；`max_restarts = 0` 仍表示不自动重拉。重拉出来的实例存活满 60 秒，之前的连续失败才清零，起得来又秒崩的实例按失败计数退避。看护者每个扫描周期重读 settings：`watchdog.enabled` 关掉时它删 claim 退出（实例与记录不受影响），`max_restarts`、`idle_exit_secs` 下一轮生效；`heartbeat_secs`、`stale_after_cycles` 仍在看护者启动时读取。
- **交换二进制改用唯一的中间名，并持有安装锁**：旧二进制让位为 `aproxy.old-<纳秒时间戳>-<pid>[.exe]`，新文件先落在 `aproxy.tmp-<纳秒时间戳>-<pid>[.exe]`，名字已存在就换一个。此前的固定名 `aproxy.old(.exe)` 在短时间内连续安装两次、上一次的旧文件还被占着时必然改名失败。删得掉的 `aproxy.old-*`、`aproxy.tmp-*` 残留在每次交换前清掉，删不掉的（仍被占用）跳过，不再挡住安装。修改 `bin/` 期间持有操作系统级排他锁 `<home>/install/lock`（进程退出即释放）。unix 上让位的旧二进制同样以 `aproxy.old-…` 保留到终验之后。Windows 的入口兜底脚本 `bin/aproxy.bat` 在 `aproxy.exe` 缺席时运行最新的 `aproxy.old-*.exe`，改由 `aproxy install` 在每次交换前写入，一键安装脚本不再写它。
- 源码编译（`cargo install aproxy --locked`）需要 rustc 1.90 或更新的版本（此前 1.88）：安装锁用到 1.89 起稳定的标准库文件锁，默认带上的桌面界面（Tauri 2）要 1.90。默认编带界面的版本，Linux 上要先装 WebKitGTK 4.1 的开发包（Debian/Ubuntu：`libwebkit2gtk-4.1-dev`）；加 `--no-default-features` 编无界面的 headless 版本。从源码仓库构建带界面的版本要先构建前端（Node.js 20.19+ 或 22.12+，步骤见 README）。crates.io 上因此多了一个包 `aproxy-desktop`（桌面界面的 Tauri 外壳与嵌入的前端，`aproxy` 的 `desktop` 特性引入它，`--no-default-features` 时不依赖），随 `aproxy` 一起发布；`cargo install` 不写版本号时只取稳定版，装 0.2.0 的预发布要写 `--version`。
- **控制协议整理为 v1**：请求是 `{"v":1,"op":"ping|shutdown|prepare_swap"}`，可带 `args`；成功应答是 `{"v":1,"ok":true,"result":{…}}`，`result` 含实例记录 `instance`、状态 `state`（`starting` / `serving` / `swap_prepared` / `stopping`，取代原来的 `swap_phase` 布尔值）、行为摘要 `behavior`、观测值 `activity`、支持的 `ops` 与认得的 op 参数 `features`；失败应答是 `{"v":1,"ok":false,"error":{"code","message","details"}}`，码为 `bad_request`、`unsupported_version`、`unknown_op`、`unsupported_arg`、`invalid_state`、`condition_not_met`，`details` 的键见 `docs/error-codes.md`，`message` 为英文。**不认识的参数不再被静默忽略**，整个请求以 `unsupported_arg` 拒绝、不产生任何效果。新增参数：`shutdown` 的 `if_idle_secs`（实例闲置够久才停）、`prepare_swap` 的 `ttl_secs`（更换阶段默认保持 600 秒，到期自己回到 `serving`——此前安装者中途没了的话实例会一直显示「二进制更换中」）。实例记录只保存实例身份字段，请求数、重试数、最近错误等实时值只经控制通道提供。0.1.0 不带 `v` 的请求与应答不再被认，见「破坏性变更」。
- **skill 文档改为英文并重写**：aproxy-cli 与 aproxy-format 两个 skill 按 skill-creator 标准重写，面向操作 aProxy 的 agent。每条事实都对照源码核实；程序输出的中文原文照录，并附英文释义。aproxy-cli 新增 `clients.md`（接入各 agent 客户端）与 `troubleshooting.md`（症状 → 原因 → 处理），`compatibility.md` 讲怎样判断装着的版本。
- **skill 按版本分文件夹**：`references/latest/` 描述 0.2.x；`references/0.1.x/` 是 0.1.0 的文档，取自 v0.1.0 的原文，按 skill 标准改写成英文，并改正了原文里与 0.1.0 源码不符的几处（相对路径的 `--log-file` 按启动进程的工作目录解析、看门狗要到下一轮扫描才重拉崩溃的实例、`status` 会删掉无响应实例的记录等）；从 0.1.x 迁到 0.2.x 的指南不属于任何一个版本，单独放在 `references/0.1.x-to-0.2.x/`：aproxy-cli 那份讲停实例、重装、`aproxy migrate`、键名对照、两版差异与怎样退回，aproxy-format 那份讲把 0.1.x 的转换器与官方 aproxy-format 0.1.x 的 `agg.toml` 换成 0.2 的 `[[format]]` 条目；`aproxy migrate` 的文字与 `--json` 输出里，每条问题的 `section` 也指向这个文件夹里对应的章节。
- **随版发布的 skill 在仓库里改放 `.agents/skills/`**（原来是 `.claude/skills/`）：多数 agent 都从 `.agents` 目录加载 skill。发布包 `aproxy-skills.zip`、npm 包与装进 `<home>/skills/` 的内容不变；`aproxy install` 的 cargo 渠道两种位置都认，已经发布的 crate 照样能装 skill。
- **`aproxy install` 在动手之前确认能重启全部实例**：home 里有旧版本启动、本版本读不懂其记录的实例，或有前台实例（`start --foreground`，没有可用来重启它的记录）时，安装在下载、加锁、写入任何东西之前以 1 失败（`install_unmanaged_instances`、`install_foreground_instances`），并说明怎样处理。下载之后、动第一个实例之前再查一次（期间可能有新起的实例），同时用新版本按当前的 settings.json 预检每个要重启的实例；预检不通过时什么都不改，实例照常运行、二进制不换，列出诊断并以 3 结束（`install_precheck_failed`）。原来这些情况要等换完二进制、停掉实例之后才失败。这一步失败留下的安装状态标为 halted，不会在后台被自动续作，排除原因后重新执行 `aproxy install`。安装期间被停掉的实例跳过，不再让安装失败。每种安装失败都有 `install_*` 码（`docs/error-codes.md`）；`install/state.json` 另记失败时所处的阶段、码、详情、发起安装的版本，以及滚动重启中每个实例的结局（字段都是可选的，旧版本照常能读）。
- **只有改动实例或设置的命令才在后台续作中断的安装**：`start`、`stop`、`restart`、`restore`、`alias add|remove`、`config set|unset`、`settings set|unset`；`status`、`logs`、`find`、`doctor` 与各个 show、get、list 只看不动。原来任何命令都会拉起续作。
- **安装由目标版本执行**：`aproxy install` 下载并校验目标版本后，把广播、交换、滚动重启、终验与清理交给这个新二进制执行（所有平台），发起安装的进程只等待并转告结局，输出 `新版本进程已接手安装（广播、交换、滚动重启、终验），等待其完成...`。从这一版起，每次升级都由新版本驱动，新版本能修掉旧安装器的缺陷。降级仍由发起安装的进程自己执行。新二进制没能接手时，安装以 `目标版本没有接手安装（…）；实例与 bin 里的二进制都未改动` 失败收场。
- **断开提示覆盖所有客户端**：客户端在「只收到心跳」的等待中（响应已提交、尚未收到任何上游真实字节）等了至少 60 秒才断开时，日志提示检查客户端的流空闲超时，并带上已等秒数。原来只在等满 590 秒后提示 Claude Code 的 `CLAUDE_STREAM_IDLE_TIMEOUT_MS`，Codex（默认 300 秒）、Qwen Code（240 秒）到点断开时没有任何提示。
- 实例接受的客户端连接关掉 Nagle 算法（`TCP_NODELAY`）：响应头与响应体分两次写出时，体不再等客户端约 40 毫秒的延迟确认。挂了 convert 的小请求因此快了一个数量级。

### 移除

- **`APROXY_RUN_DIR` 不再存在**：home 是唯一的根，运行期目录固定为 `<home>/run/`，控制通道、注册表、期望状态记录与心跳都按 home 寻址。设了它也不会被读取，请改用 `APROXY_HOME`。
- **两个隐藏内部入口改名**：`--daemon-child` 与 `--daemon-watchdog` 改为 `__serve --home <目录> --spec <文件>` 与 `__watchdog --home <目录>`。它们从来不是公开命令，文档也一直说不要手动使用；若有脚本按旧内部旗标拉起进程，请改用新入口（正常用法是 `aproxy start`）。
- 去掉只为 0.1.0 之前的预发布版本保留的兼容：config.toml 不再把 `upstream_url` 当作 `base_url` 读取（仍在用旧名的配置请改名，否则启动报 `base_url` 为空）；不再读取预发布版本写下的纯数组格式恢复记录（`run/<端口>.restore`）；不再为没有登记进程创建时间的旧注册记录退回「IPC 应答的 pid 一致」来证明身份——这类记录不再被看门狗收养，`stop --force` 也拒绝据它终止进程。

### 安全

- **控制通道只让启动实例的用户使用**：Windows 的控制管道此前用默认的安全描述符，其中有给 Everyone 的读权限；现在每个管道实例都带只含当前用户与 SYSTEM 的显式 DACL，并拒绝远程客户端。unix 的控制 socket 此前按 umask 创建；现在是 `0600`，实例另外核对连接对端的 uid，只接受同一用户与 root（`sudo aproxy stop` 照常可用），命令行一侧也核对在端点上应答的进程属于自己（以 root 运行时属于 home 的属主）。
- **主目录只让属主访问**：新建的主目录在 unix 上是 `0700`，在 Windows 上带只含当前用户、SYSTEM 与 Administrators 的显式 DACL（子项继承），三个安装脚本新建主目录时也这样设。已有的主目录属于当前用户而别人也能访问时（此前按 umask 或上级目录的 ACL 创建），aproxy 下一次往里写东西时把它收紧；只读的命令不改权限，不属于当前用户的主目录不动。其中有明文密钥、日志与落盘的请求内容。`aproxy doctor` 新增一条告警：主目录能被别的用户访问。
- **含密钥的文件从创建的那一刻起就只让属主访问**：Windows 上此前是先按目录的权限建临时文件、再换 DACL，中间有一段别人打得开它的窗口；现在创建时就带最终的 DACL。
- **网页不能再用不带 `Origin` 的请求借本机代理调用上游**：开着 Origin 校验（`allowed_origins` 不是 `["*"]`）时，浏览器从别的站点发来、不带 `Origin` 的请求（`Sec-Fetch-Site` 为 `same-site` 或 `cross-site`）同样以 403 `inbound_origin_rejected` 拒绝，`details.origin` 为空。浏览器的简单 GET/HEAD 可以不带 `Origin`，此前这类请求会被放行。不带 `Sec-Fetch-Site` 的 CLI 与 SDK 请求不受影响。
- **npm 与 cargo-binstall 渠道补上校验**：npm 的 registry 元数据没有 `dist.integrity` 时改用 `dist.shasum`（SHA-1）校验，此前不校验；cargo-binstall 取得到发布附带的 `.sha256` 就比对，不一致即失败。两种摘要都取不到时与 URL 模板渠道一样，记一条未独立校验的警告后继续。
- 下载失败的原因在终端输出、`--json` 事件与 `install/state.json` 里都去掉完整地址（地址里可能带凭据），此前只有 skill 文档的下载这样做。上游错误响应在日志里的预览遮住已知密钥，包括被截断后只剩前缀的。

### 修复

- **实例状态快照带上更多观测值**：在途请求数、重试中的请求数、经过重试才成功的请求数（「救回」）、按错误码的失败计数、最近一小时按 2 分钟一桶的请求/重试/失败走势；「最近错误」带错误码与 `details`。`aproxy status` 的计数行改为 `请求 N  在途 N  重试 N  救回 N  最近错误: …`。
- **`aproxy stop idle` 不再打断刚到的请求**：闲置与否由实例在收到停止请求的那一刻自己判断，被选中之后又收到请求的实例不停，并说明它实际闲置了多久。此前命令行先查闲置、再发停止，两步之间到达的请求会被中断。
- **`aproxy stop` 能结束一个已经崩溃的实例**：目标已不在运行、只剩期望状态记录时（按端口、别名/路径或 `stop all`），删掉它留下的记录并说明，`restore` 与看护者之后不会再把它拉回。此前这种目标只能报「未在运行」，无法表达「不要它了」。
- **`aproxy restore` 不再删掉配置暂时找不到的实例的记录**：配置文件不在时保留记录并说明原因（例如网络盘还没挂上），文件回来后再执行一次即可恢复；此前会直接删掉记录。
- **`restart` 失败后可以直接 `restore`**：停止旧实例时不删期望状态记录，新实例起不来时记录仍在，修好原因后 `aproxy restore` 或看护者能把它拉回；恢复不再需要手工重拼 `--config` 与一次性参数。
- **密钥不再出现在实例与看护者的进程命令行上**：`--api-key` 等覆盖参数随拉起规格经私有交接文件交给实例，实例与看护者的命令行上只有 `__serve`/`__watchdog` 与 home、spec 路径；期望状态记录也只有本用户可读。密钥仍在 shell 历史与短暂的 `aproxy start` 命令行里。
- **后台实例真正脱离启动者**：unix 上 `setsid`，终端给前台进程组发 Ctrl+C 不再停掉实例；Windows 上尝试脱出启动者的作业对象，作业不允许时在 startup.log 说明实例仍会随该作业结束。
- 相对路径的 `--config` 在命令行入口展开 `~` 并转成绝对路径后再写进拉起规格与期望状态记录；此前原样保存，`aproxy restore` 若在别的目录运行会把该实例的恢复记录当失效清掉。
- `aproxy install --skills-only` 可以同时指定版本（`aproxy install <版本> --skills-only`），与 latest 查询失败时的提示一致。
- `aproxy stop` 等不到实例退出时，提示改为跨平台、会核验进程身份的 `aproxy stop <端口> --force`（此前在所有平台都建议 `taskkill`）。
- `settings.json` 的 `default_config` 指向的文件不存在时，只有要读配置的命令（启动、`aproxy config` 查看或修改内容）报错退出；`status`、`stop`、`doctor`、自动拉起的 `install --continue` 等不再被拦，报错信息推荐的 `aproxy config --clear-default` 也能直接执行（此前所有不带 `--config` 的命令都在分发前退出 1）。
- `settings.json` 不是合法的 JSON 时，所有会写它的命令（`aproxy alias add/remove`、`aproxy settings set/unset`）拒绝修改并原样保留文件，不再用默认值写回、冲掉原有的全部别名。这些命令现在只改自己的那个键，不再整份重写文件。
- 相对路径的 `log_file` / `--log-file` 按文档相对 `APROXY_HOME` 解析（此前实际相对当前工作目录）。
- **format 程序纳入心跳节拍**：保活适用的请求，请求链、重试链、decide、响应方向的各层与回放前解码期间照常提交骨架头并发心跳。此前 format 慢（`timeout_secs = 0` 时没有上界）时，客户端可能在收到任何字节之前一直干等。请求侧若在骨架头提交之后才失败，以同码的终态 error 事件收场。
- `override_headers` 里配置的 `accept-encoding` 对保活适用的请求不生效（这些请求一律以 `identity` 发往上游），启动时 warn 一次说明，不再静默覆盖。
- 请求体超过 `max_request_mb` 时，客户端能收到 413 和调整上限的提示。此前代理一发现超限就回 413 并关闭连接，而客户端往往还在上传，结果只看到连接被中止（Windows 上必现）。现在先把剩余的请求体读掉丢弃（最多 10 秒，2 秒没有新数据即止）再回应；缓冲路径与仅转发（`delivery = "forward"`）都是如此。
- 客户端上传大请求体（超过 1 MiB、已溢写到磁盘）途中断开时，`req-*.spooltmp` 临时文件不再残留到下次启动。
- **挂死实例不再从视野里消失**：进程还在、却不应答控制通道的实例（按 pid + 创建时间核验），`aproxy status` 不再删掉它的注册记录与日志，而是单列为「无响应」并提示 `aproxy stop <端口> --force`；`stop`/`restart` 的 `--force` 经注册记录找到它并核验后终止，`stop all --force` 一并处理。此前一次 status 就会删掉记录，`--force` 随即找不到它，尚未被看门狗收养的挂死实例也失去了被收养、处决重拉的依据。
- `aproxy stop` 有目标未能确认停止（等不到退出、`--force` 失败、目标挂死而未加 `--force`）时以 1 退出，脚本可据此判断；此前一律退出 0。
- **控制通道按 home 隔离（Windows）**：控制管道名加上 run 目录的标识（`\\.\pipe\aproxy-<home_id>-<端口>`），`aproxy` 命令只能控制同一个 `APROXY_HOME` 下启动的实例。此前管道名只含端口、全机共享，在临时 home 里做实验时 `aproxy stop 12345` 会停掉用户正在用的 12345 实例。Linux/macOS 的控制 socket 本就在 run 目录里，行为不变。
- **控制通道建不成时实例拒绝启动**：实例先创建控制端点，再写注册表与恢复记录；端点创建失败（同一 home 里另一个实例以不同监听地址占着同一端口，或 unix 上 run 目录路径过长）时在 startup.log 写明 `控制通道 … 创建失败` 并以 1 退出。此前它不带控制通道继续代理，`stop`、`status` 都找不到它，它的注册记录还会盖掉同端口那个实例的记录。unix 上也不再删掉一个仍有进程在听的 socket（此前同端口的第二个守护会把第一个的控制通道抢走）。
- `aproxy stop`、`restart` 与 install 的滚动重启只在实例的控制端点消失后才确认它已退出。此前连续两次探测失败（包括超时、管道忙）就算已退出，挂死、仍占着端口的实例会被报成「已停止」。
- **控制通道更稳、更难冒充**：Windows 上一个连接在建立前断开，不再让整条控制管道停止服务；守护读请求限时 5 秒，客户端读应答限长 1 MiB；客户端核对应答者自报的 pid 与连接对端的进程，对不上即拒收，`status` 也不再把别的进程的应答算到一条注册记录名下。看门狗续写 claim 改为先写临时文件再改名，并发读者不会读到半截 claim、误以为没有看护者。
- **心跳节与安装宣告也按 home 隔离**：看门狗读的心跳节（`aproxy-<home_id>-heart-<端口>`）与 Windows 的安装宣告（`aproxy-<home_id>-install`）带上 run 目录的标识；unix 的安装宣告从 `/dev/shm` 挪进 `<home>/install/announce`，强制安装清空 `install/` 时一并清掉；安装者崩溃留下的过期宣告由下一次续作删掉，看门狗不再每轮拉起一个立即退出的续作。一个 home 的安装不再让别的 home 的看门狗进入安装模式，unix 上也不再与别的用户的 `/dev/shm` 文件撞名。看门狗处理实例死亡时不再删除它的控制 socket（此刻端口上可能已有新实例，删掉就是抢走它的控制通道），残留 socket 由下一个实例启动时清理；unix 上被删的心跳文件会在下一拍重建。
- unix 上实例的控制 socket 文件被别的进程删掉时，实例在一秒内于原路径重建，`stop`、`status` 照常找得到它。从 0.1.0 迁移时还没退出的 0.1.0 看门狗，处理实例退出时就会删掉同一路径上的 socket。
- **升级后不再留着旧版本的看门狗**：install 在所有平台上都先停掉旧看门狗（此前只在 Windows 上停；Linux 上留下的旧看门狗会用已被替换的二进制重拉崩溃实例，重拉必然失败）。看门狗的 claim 记录自己的版本，实例启动时退役比自己旧的看门狗（包括从 0.1.0 迁移时还没退出的 0.1.0 看门狗），再由实例的自检补种新的；同版本或更新的看门狗不受影响。
- 在线 `aproxy install` 也做管辖检查：有实例从 `<home>/bin` 之外的副本（npm、cargo、包管理器）启动时拒绝安装，并指向对应渠道或 `aproxy install --adopt`，检查在下载之前。此前只有 `--from` 检查，在线安装会把这些实例悄悄换到 `<home>/bin` 的二进制上。
- `install --continue` 遇到「实例级失败已中止」的现场时，若快照里的实例其实都已从 `<home>/bin` 的新二进制、以目标版本正常服务，就收尾清场，不再报错拒绝；此前这份现场会让看门狗每天拉起一次注定被拒的续作，而 `install latest` 又报「已是最新」。
- 安装进行中运行的 `aproxy` 命令（它们会顺带拉起 `install --continue`）不再可能与正在接手的进程同时推进同一个安装。此前在 Windows 交换后的接力窗口里，这样一个续作也能接手，两个进程同时滚动重启实例。
- `--no-skills` 对安装的后续进程同样有效：Windows 上接力的进程、以及安装中断后的续作不再自行下载 skill 文档（此前会忽略这个选项照常下载）。
- **看门狗即时重拉崩溃实例**：进程退出的事件一到就处理，崩溃实例在启动耗时内（通常不到 1 秒）回来；此前要等下一个扫描周期，默认最长约 30 秒断流。`stop --force` / `restart --force` 相应改为终止前先摘掉恢复记录（终止失败再放回），强停的实例不会被看门狗拉回；`restart --force` 也不再与看门狗同时拉起新实例争抢端口。
- Windows 的 cmd 一键安装脚本（`scripts/install.cmd`）在没有设 `APROXY_HOME` 时，把二进制装到 `%USERPROFILE%\bin`、skill 文档装到 `%USERPROFILE%\skills`，而不是 aproxy 自己默认的 `%USERPROFILE%\.aproxy` 下；之后 `aproxy install` 管理的是 `.aproxy\bin`，两份二进制各管各的。现在默认装到 `%USERPROFILE%\.aproxy`，与 `install.ps1`、`install.sh` 一致。
- `aproxy install` 只在发布了 x86-64-v3 产物的目标（x86_64 的 Windows、Linux gnu 与 macOS）上按 CPU 选 `-v3`。此前 i686 Windows、musl 上只要 CPU 支持 AVX2 也去取 `-v3`，github 渠道取不到、白白失败一级才落到后面的渠道。
- **磁盘缓存里的响应坏了不再当成完整响应交出去**：回放前缓存文件被删或被截短时，响应头还没发出就返回 507 `local_storage_failed`（`details.op` 为 `read_response`），已经发出就中断响应体；请求历史记为 aProxy 的错误。此前客户端会收到一个被静默截短、看起来成功的响应。
- 客户端在 aProxy 收集上游响应期间断开时，请求历史里这次尝试也记下已收到的字节数与耗时；`delivery = "forward"` 的上游错误状态计入实例的失败统计，与传输失败、中断一样。
- **同一个中断的安装只有一个进程能接着做**：读状态、核对属主、写回改在一把操作系统级的锁 `<home>/install/state.lock` 里完成（进程退出即释放），被接手的旧安装者不能再写回状态或删掉新安装者的现场。广播期间新起的实例并入滚动重启与终验，不再停在「二进制更换中」。Windows 上暂存刚退出的进程的镜像遇到共享冲突时短暂重试。
- **skill 文档在二进制落位之后才更新**：下载、预检失败时已装的 skill 原样保留，「什么都没有改动」名副其实；交给新版本执行的安装，由发起安装的进程在看到安装完成之后更新 skill。此前 skill 与二进制并行下载，安装失败时 skill 可能已经换了。
- **`stop` 与正在进行的恢复不再互相抵消**：`aproxy restore` 与看护者拉起每个实例之前重读它的期望状态记录，新实例只在记录仍是授权它的那一代时才写回（记录多了可选字段 `generation`）。此前恢复途中执行的 `stop` 可能被随后起来的实例撤销。
- 看护者被替换时（升级、强制结束、换任）不再丢掉等着重试的实例：退避队列写进 `run/watchdog.json` 的可选字段 `pending_retries`，接任的看护者接着重试；`stop` 删掉期望状态记录照样取消重试。
- Windows 上 `aproxy config set` 改写主目录之外已有的配置文件时，保留它原来的访问权限，不再换成继承所在目录的权限。
- 桌面界面的扩展与主题：安装之后包目录里的文件被改过时不再显示「已验证」，按手动放进去的包显示（安装记录多存版本与整个目录的摘要）；ZIP 包里的目录与会被忽略的条目也计入条目上限，在解包之前检查。
- **一键安装脚本按机器选对产物**：`install.ps1` 与 `install.cmd` 按处理器架构下载 x64、x86 或 ARM64 的版本（此前一律 x64），落位前先运行一次 `--version`，跑不起来就什么都不装；`install.sh` 安装 0.1.x 的 tag 时用 0.1.x 的资产名。装了 musl 构建时，结尾的提示说明 musl 只有 headless 版本，`aproxy install --variant desktop` 在 musl 构建上下载之前就失败并说明。npm 改装 headless 的提示带上与启动器相同的版本号。fish 的 PATH 钩子在设了 `XDG_CONFIG_HOME` 时放在 `$XDG_CONFIG_HOME/fish/conf.d/` 下。
- **Windows 上的命令偶尔不输出任何东西就退出**：`aproxy start`、`stop`、`restart` 偶尔以 0xC0000374（堆损坏）退出，这时操作可能已经完成（例如实例已经起来），只是命令没有报告结果。所依赖的 mio 1.2.3 在命名管道的读写刚提交就失败时，会把管道对象多释放一次；控制通道一问一答之后实例立即断开，正好容易碰上。依赖升到修复了这个问题的 mio 1.2.4。

## [0.1.0] - 2026-10-04

0.1.0 是首个稳定版，在 `0.1.0-alpha.17` 的基础上收口。

### 新增

- **入站来源校验**：新增配置字段 `allowed_hosts`、`allowed_origins`（每份 `config.toml` 与 `settings.json` 全局默认均可配置，toml 优先）。Host 校验防 DNS 重绑定，Origin 校验防网页借本机代理调用上游；被拒请求在本地返回 403，不转发上游、不注入 `api_key`、不进入重试。用法见 README「入站来源校验」。
- **保活触发条件 `keepalive_trigger`**：新增配置字段（`config.toml` 与 `settings.json` 全局默认均可配置，toml 优先），取值 `accept`（`Accept` 含 `text/event-stream`）/ `body_stream`（请求体顶层 `"stream": true`）/ `any`（任一，默认）；非法值启动报错、`aproxy doctor` 报 settings 里的非法值，`config --show` 展示。`forward_only` 下无效。
- **保活首轮提交与全程心跳**：保活适用的请求从首轮起保活——任一次尝试拿到上游 2xx + 未压缩的 `text/event-stream` 头时立即转发上游真实状态码与响应头，否则约一个保活间隔后提交骨架头（200 + SSE）；「需要重试」本身不提交，重试几次后很快成功的请求仍拿到上游真实头。上游回 2xx 但非 SSE（如 `"stream": true` 的 NDJSON）时该次尝试不提交骨架，成功即原样直通（若该上游常需重试，建议该实例设 `keepalive_trigger = "accept"`）。等首字节、上游在途、缓冲、退避全程发 SSE 注释心跳，响应体仍缓冲完整后回放。已提交的响应等待 590 秒以上后客户端断开时，日志会提示 `CLAUDE_STREAM_IDLE_TIMEOUT_MS`。
- **`aproxy install --pre` 与更新通道**：`install` 的 `latest` 分通道——当前是正式版只取正式版，当前是预发布默认含预发布，`--pre` 显式含预发布；只认 `vX.Y.Z[-(alpha|beta|rc).N]`、按版本号取最大，通道为空时保持现状。
- **滚动升级失败回滚**：滚动重启时某实例在新版本下起不来，`install` 用旧二进制按原参数把它拉回、中止滚动并以非零退出；unix 交换前保留旧二进制为 `bin/aproxy.old`。
- **接入 Claude Code 说明**：README、安装指南与 skill 补充 `ANTHROPIC_BASE_URL` 与必设的 `CLAUDE_STREAM_IDLE_TIMEOUT_MS`（原因与实测依据见 README「接入 Claude Code」）。
- **非回环监听告警**：`listen_addr` 不是回环地址时，`start`、`startup.log` 与 `aproxy doctor` 都会告警；配置了 `api_key` 时措辞更重。
- **安装脚本预发布开关**：`install.sh --pre`（`curl … | sh -s -- --pre`）、`install.ps1 -Pre`、`install.cmd --pre`/`-Pre`，三者都支持环境变量 `APROXY_PRE=1`；`install.ps1` 另支持 `APROXY_DL_PROXY`、`APROXY_NO_SKILLS`（`irm | iex` 无法传参）。
- **SECURITY.md**：威胁模型与漏洞报告方式。
- **README 平台支持矩阵**与 npm / cargo 安装渠道说明；README_EN 与中文版逐节对齐。

### 变更

- **Origin 默认拒绝**：任何携带 `Origin` 头的请求默认被拒绝（只有浏览器、Electron/WebView 类客户端会发），需要时用 `allowed_origins` 放行。
- **凭据脱敏统一**：所有日志与 `status` 的「最近错误」里，URL 的 userinfo（用户名或密码）整体打成 `***@`，查询串保留键名、值变 `***`（`?beta=true` 显示为 `?beta=***`），片段整体遮掉；`config --show` 对转换器 `args` 中密钥旗标之后的值与 `extra` 打码。依赖旧日志格式做文本匹配的脚本需要调整。
- **进程身份判定去名称化**：实例与看护者的身份按 pid + 进程创建时间核验，不再依赖二进制文件名——改名部署的实例同样受看门狗看护，`stop --force` 也不再比对镜像名。注册表与 IPC 新增 `process_start` 字段。
- **restart 先预检后停止**：停旧实例前先校验新配置，预检失败不动旧实例并报告原因；`restart all` 逐个预检、失败的跳过、最后汇总并以非零退出；新实例启动即退出时展示 `startup.log` 的新增内容。
- **安装脚本选版规则**：只认 `vX.Y.Z` 与 `vX.Y.Z-(alpha|beta|rc).N` 格式的 tag（排除 `format-v*` 与 `v0.1.0-alpha.12t3` 这类历史测试 tag）并跳过 draft；默认安装版本号最大的稳定版，仓库尚无稳定版时（0.1.0 发布前）回退到版本号最大的预发布并提示；`--pre` 让预发布也参与，取版本号最大者（按版本号而非创建时间）。
- **保活适用的请求发往上游时 `accept-encoding` 改为 `identity`**：往压缩流里插入明文心跳会让客户端解压失败，这是对「完全透传」的有意例外；不适用保活的请求不改写。上游无视该要求仍回压缩体、而响应头已以骨架提交时，回放前完整解码（截断/损坏则以终态 SSE `event: error` 事件收场）。受限重试路径（`bounded_retry_paths`）在保活请求上达上限时：响应头尚未提交（常态）照常透传真实失败响应；只有已被保活节拍提交了骨架头的，才改以终态 SSE `event: error` 事件收场。
- **`npm` 预发布发 `next` 标签**：预发布发在 `next`，正式版发 `latest`；正式版发布后 `npm i -g @meowo/aproxy` 只会装到正式版，预发布需 `@meowo/aproxy@next`。
- **外部转换器错误按成因表述**：进程/管道层故障、format 自报错误、协议违规的 502 文案各不相同；官方 `aproxy-format` 的 `client_format = "auto"` 改为只放行同协议，跨协议路由在请求侧直接报错并提示显式声明（该项随 `aproxy-format` 新版本生效）。
- 新装机的安装收尾提示改为先 `aproxy config --baseurl … --api-key …` 再 `aproxy`。

### 修复

- **转换器串包**：format 的输出校验为恰好一行合法信封后才归还 worker；多输出、非法输出的 worker 被剔除（此前下一个请求可能读到上一个请求的输出）。复用到已死的空闲 worker 时自动换新 worker 重试一次。
- **Claude Code 的流式请求进不了保活通道**：Claude Code 的主请求是 `Accept: application/json` + 请求体 `"stream": true`，alpha 只看 `Accept` 的判定让它永远得不到心跳；同时保活通道此前不覆盖「上游在途」的等待。现在默认 `keepalive_trigger = any` 并全程发心跳。
- **本地磁盘缓存收尾写失败不再静默**：响应 spool 的最后一块写失败现在返回 502（保活通道为 SSE error 事件），不再把被截断的响应当作成功回放。
- **看门狗重拉换端口残留**：配置换了端口后重拉，旧端口的恢复记录被清理；`restore` 报告实际端口。
- **`stop --force` 不再被复活**：强杀成功后清理该实例的恢复记录，看门狗与 `aproxy restore` 不会再把它拉回来。
- **安装脚本**：`install.cmd` 无参运行时的 PowerShell 语法错误；`install.ps1` 在 `irm | iex` 下会关闭用户的 PowerShell 会话、并改写全局 TLS 设置；`install.sh` 在下载被截断时可能执行半截脚本、skill 解压失败会中止已成功的二进制安装；三个脚本都不再错选 `format-v*` 发版线的 release。
- **Linux gnu 产物的 glibc 下限**：alpha.17 的 gnu 产物需要 glibc 2.39，Debian 12、Ubuntu 22.04 等系统启动即失败；现在发布流程用 cargo-zigbuild 按 glibc 2.28 下限构建并断言。低于下限的系统与 musl 系统自动改用静态链接的 musl 产物，落位前 `--version` 自检，gnu 产物跑不起来时自动改拉 musl；npm 转发器在 glibc 过低时给出清晰报错并优先使用已装的 musl 平台包。
- **发布与 CI**：测试与 clippy 一律带 `--workspace`（此前 aproxy-envelope 与 aproxy-format 的测试从未进入门禁），ubuntu 增加 clippy；发布前在 windows 与 ubuntu 上复跑全量门禁；npm 与 crates.io 发布幂等，任一渠道失败后可单独重跑。
- **文档**：转换器示例补全响应侧 `extra` 并改用不依赖守护进程工作目录的路径写法；删除不存在的 `aproxy watchdog` 子命令与 `status` 看护者告警的描述；aproxy-format skill 补充协议违规排障。

### 安全

- 入站 Host / Origin 校验（见上），挡住 DNS 重绑定与网页跨站调用。
- 凭据脱敏统一出口（见上），日志与 `status` 可安全粘贴分享。
- 非回环监听告警（见上）。

### 已知限制

- **macOS**：提供预构建二进制，但未经真机验证；看门狗、`aproxy install` 与依赖进程查询的实例管理用到 Linux 专有接口（`/dev/shm`、`/proc`），在 macOS 上不可用或退化，需要在真机上补齐。
- **`aproxy-format` 的跨协议转换只支持非流式**：跨协议的 SSE 流式响应不支持（响应侧转换报错后透传上游原始响应）；同协议 SSE 原样直通。
- **Windows PowerShell 5.1** 用 `-File` 本地运行 `install.ps1` 会解析失败（文件为 UTF-8 无 BOM），请用 `irm | iex` 或 `pwsh -File`。
- **`"stream": false` 的请求没有保活通道**：没有可注入心跳的响应流，首字节延迟等于完整生成时长，客户端需自行调大超时。
- **CI 的 macOS job 已知为红**（`/dev/shm`、`/proc` 依赖），不进发布门禁，也不设 `continue-on-error`。
- `aproxy status` 目前不展示看护者的运行状态。

### 从 alpha 升级的注意事项

- **会发 `Origin` 的客户端需要配置**：Cherry Studio、Open WebUI 等基于浏览器/Electron 的客户端升级后会收到本地 403，需把它们的 Origin 加入 `allowed_origins`。Claude Code 等 CLI 客户端不发 `Origin`、Host 为 `127.0.0.1:端口`，不受影响。
- **接入 Claude Code 必须设 `CLAUDE_STREAM_IDLE_TIMEOUT_MS`**（推荐 `86400000`）：aProxy 的注释心跳覆盖不了 Claude Code 的事件级空闲超时（默认 600 秒），不设则超过 10 分钟的重试期或长生成会被客户端断开重发；`API_TIMEOUT_MS` 不控制这道闸。
- **日志里的查询串值被打码**：用日志调试 `bounded_retry_paths` 时，日志显示 `?beta=***`，匹配仍按真实查询串。
- **升级后需重启实例**才会采用新行为（`aproxy install` 会逐实例滚动重启；手动升级用 `aproxy restart all` 或 `stop all` + `restore`）。旧版本实例的注册记录没有 `process_start`，看护者对它们按保守策略处理（挂死的旧实例不被收养，`--force` 需 IPC 确认）。
- **`aproxy install` 的 `latest` 现在分通道**：从 alpha 升级时默认仍在预发布通道；0.1.0 正式版之后，正式版用户不会再被带到预发布，需要时加 `--pre`。
- **npm 渠道的旧二进制**更新 skill 会失败（skill 包由单包改为多 skill 总包），不影响安装，下次 `aproxy install` 自愈。
- 配置文件向前兼容：新版本读旧配置取默认值；旧二进制读到新字段（如 `allowed_hosts`）静默忽略。
