<div align="center">

# aProxy

简体中文 · [English](README_EN.md)

**本地 API 代理，让 agent 的每一次请求都不失败。**

纯粹 · 高性能 · 无限重试

[![CI](https://img.shields.io/github/actions/workflow/status/MoYeRanqianzhi/aProxy/ci.yml?branch=main&label=CI&logo=github)](https://github.com/MoYeRanqianzhi/aProxy/actions/workflows/ci.yml)
[![Release](https://img.shields.io/github/v/release/MoYeRanqianzhi/aProxy?label=release&color=2ea44f)](https://github.com/MoYeRanqianzhi/aProxy/releases/latest)
[![crates.io](https://img.shields.io/crates/v/aproxy?logo=rust&color=e57324)](https://crates.io/crates/aproxy)
[![npm](https://img.shields.io/npm/v/@meowo/aproxy?logo=npm&color=cb3837)](https://www.npmjs.com/package/@meowo/aproxy)
[![Platform](https://img.shields.io/badge/platform-Windows%20%7C%20macOS%20%7C%20Linux-informational)](#平台支持)
[![Rust](https://img.shields.io/badge/Rust-1.90%2B-b7410e?logo=rust)](https://www.rust-lang.org)
[![License](https://img.shields.io/github/license/MoYeRanqianzhi/aProxy?color=blue)](LICENSE)

</div>

> 「飘风不终朝，骤雨不终日。」——《道德经》

- **纯粹** —— 本体只做一件事：把请求原样转发给上游，失败了就重试，直到成功。路径、查询串、请求头与响应字节一律透传，接入只需改一个 base URL。协议转换、多 key、路由这些能力都不在本体里，交给可插拔的 format 程序；不配就不加载，也就没有开销。
- **高性能** —— Rust 编写，一个可执行文件，没有运行时依赖。空闲实例约 8 MiB，24 毫秒启动到能服务；每个请求的 CPU 开销约 150 微秒，单核每秒处理六千多个请求，p99 1.6 毫秒；对话类请求的开销藏在上游的生成时间里，测不出来。（[实测](docs/benchmark.md)）
- **不失败** —— 限流、5xx、断流、超时都在本地接住：无限重试，指数退避；流式请求等待期间注入心跳保活，成功后按原字节完整回放。上游连续出错 120 秒，在等的 800 个客户端全部拿到完整、正确的响应。对客户端来说，这次请求只是慢了一点。

<img src="https://raw.githubusercontent.com/MoYeRanqianzhi/aProxy/screenshots/macos/overview-zh-CN-light.png" alt="总览：四个实例，其中一个上游不稳、正在重试" width="100%">

更多截图：点平台名展开，点图片看原尺寸。

<details>
<summary><b>Windows 11</b></summary>

**浅色**

<img src="https://raw.githubusercontent.com/MoYeRanqianzhi/aProxy/screenshots/windows/overview-zh-CN-light.png" alt="Windows 11 · 浅色 · 总览" width="32%"> <img src="https://raw.githubusercontent.com/MoYeRanqianzhi/aProxy/screenshots/windows/log-detail-zh-CN-light.png" alt="Windows 11 · 浅色 · 请求详情：第一次 529、第二次成功" width="32%"> <img src="https://raw.githubusercontent.com/MoYeRanqianzhi/aProxy/screenshots/windows/instance-zh-CN-light.png" alt="Windows 11 · 浅色 · 实例页：在途请求逐个重试" width="32%">

**深色**

<img src="https://raw.githubusercontent.com/MoYeRanqianzhi/aProxy/screenshots/windows/overview-zh-CN-dark.png" alt="Windows 11 · 深色 · 总览" width="32%"> <img src="https://raw.githubusercontent.com/MoYeRanqianzhi/aProxy/screenshots/windows/log-detail-zh-CN-dark.png" alt="Windows 11 · 深色 · 请求详情：第一次 529、第二次成功" width="32%"> <img src="https://raw.githubusercontent.com/MoYeRanqianzhi/aProxy/screenshots/windows/instance-zh-CN-dark.png" alt="Windows 11 · 深色 · 实例页：在途请求逐个重试" width="32%">

</details>

<details>
<summary><b>macOS</b></summary>

**浅色**

<img src="https://raw.githubusercontent.com/MoYeRanqianzhi/aProxy/screenshots/macos/overview-zh-CN-light.png" alt="macOS · 浅色 · 总览" width="32%"> <img src="https://raw.githubusercontent.com/MoYeRanqianzhi/aProxy/screenshots/macos/log-detail-zh-CN-light.png" alt="macOS · 浅色 · 请求详情：第一次 529、第二次成功" width="32%"> <img src="https://raw.githubusercontent.com/MoYeRanqianzhi/aProxy/screenshots/macos/instance-zh-CN-light.png" alt="macOS · 浅色 · 实例页：在途请求逐个重试" width="32%">

**深色**

<img src="https://raw.githubusercontent.com/MoYeRanqianzhi/aProxy/screenshots/macos/overview-zh-CN-dark.png" alt="macOS · 深色 · 总览" width="32%"> <img src="https://raw.githubusercontent.com/MoYeRanqianzhi/aProxy/screenshots/macos/log-detail-zh-CN-dark.png" alt="macOS · 深色 · 请求详情：第一次 529、第二次成功" width="32%"> <img src="https://raw.githubusercontent.com/MoYeRanqianzhi/aProxy/screenshots/macos/instance-zh-CN-dark.png" alt="macOS · 深色 · 实例页：在途请求逐个重试" width="32%">

</details>

<details>
<summary><b>Linux</b></summary>

**浅色**

<img src="https://raw.githubusercontent.com/MoYeRanqianzhi/aProxy/screenshots/linux/overview-zh-CN-light.png" alt="Linux · 浅色 · 总览" width="32%"> <img src="https://raw.githubusercontent.com/MoYeRanqianzhi/aProxy/screenshots/linux/log-detail-zh-CN-light.png" alt="Linux · 浅色 · 请求详情：第一次 529、第二次成功" width="32%"> <img src="https://raw.githubusercontent.com/MoYeRanqianzhi/aProxy/screenshots/linux/instance-zh-CN-light.png" alt="Linux · 浅色 · 实例页：在途请求逐个重试" width="32%">

**深色**

<img src="https://raw.githubusercontent.com/MoYeRanqianzhi/aProxy/screenshots/linux/overview-zh-CN-dark.png" alt="Linux · 深色 · 总览" width="32%"> <img src="https://raw.githubusercontent.com/MoYeRanqianzhi/aProxy/screenshots/linux/log-detail-zh-CN-dark.png" alt="Linux · 深色 · 请求详情：第一次 529、第二次成功" width="32%"> <img src="https://raw.githubusercontent.com/MoYeRanqianzhi/aProxy/screenshots/linux/instance-zh-CN-dark.png" alt="Linux · 深色 · 实例页：在途请求逐个重试" width="32%">

</details>

每个页面的完整截图见[截图图集](https://github.com/MoYeRanqianzhi/aProxy/tree/screenshots)。截图用的是内置的演示数据。

## 特性

### 纯粹：本体只做转发与重试

> 见素抱朴，少私寡欲。——《道德经》

- **代理端口只做透传** —— 大音希声，大象无形。路径、查询串、请求头原样转发，响应按上游的原字节交给客户端。`status`、`stop` 这些控制命令走单独的通道（Windows 上是命名管道，Linux 与 macOS 上是 Unix socket），不占代理端口，也不经 HTTP。
- **本体不含任何转换逻辑** —— 协议转换、多 key 轮换、按模型路由、重试策略，全部由外部的 format 程序提供（见下一节）。不需要的能力不配置，就不加载、不占资源。
- **少即是多** —— 一个可执行文件，无界面版本约 7.7 MB；一个实例就是一份 `config.toml`，整个 home 的程序状态只有一份 `settings.json`。

### 可编程：format 程序、启动插件与桌面扩展

> 道生一，一生二，二生三，三生万物。——《道德经》

- **七个时刻全部可编程** —— 化而欲作，吾将镇之以无名之朴。发往上游之前、重试之前、一次尝试失败之后、响应交付之前、流式响应逐块经过时、每一拍心跳、请求结束之后，aProxy 都可以把决定交给外部的 format 程序。程序可以是任何可执行文件、用任何语言写，一行 JSON 一问一答。改写请求、换 key 换渠道、决定重试还是停止、等多久，都由你的程序说了算：能写成代码的转发与重试策略都能接进来，在这个意义上，aProxy 的行为是图灵完备的。
- **串成一条链，坏了有熔断** —— 多个程序按配置顺序串成链，官方与自己写的可以混用。程序连续出错就熔断：判断类程序被跳过，请求回到无限重试。
- **官方 `aproxy-format` 开箱即用** —— OpenAI Chat、OpenAI Responses 与 Anthropic Messages 之间的协议转换（**流式与非流式**），多 key 轮换与冷却，按模型的多渠道路由与故障切换，按状态码与响应体的重试策略，按请求在真流式与无限重试之间自动选择。
- **启动插件** —— 一个独立程序就能为某些实例提供配置、预设整条 format 链，或通过本地 IPC 做另一套界面。示例 [aproxy-tui](docs/plugins.md) 只展示启用了它的实例。
- **桌面扩展与主题** —— 扩展是在窗口里运行的 JavaScript，可以加页面和面板、读写实例与配置；主题换颜色、样式表、图片与字体。写法见 [docs/extensions.md](docs/extensions.md)。

### 高性能

> 以无厚入有间，恢恢乎其于游刃必有余地矣。——《庄子·养生主》

Rust 编写，无 GC、无运行时依赖。在一台 2 vCPU、1.7 GiB 内存的 Linux 虚拟机上测得（中位数，[完整报告](docs/benchmark.md)）：

| 指标 | 实测 |
|---|---:|
| 空闲实例内存（PSS） | 8.2 MiB |
| `aproxy --version` 冷启动 | 14.7 毫秒 |
| 前台启动到能服务 | 24.3 毫秒 |
| 后台启动（看护者开着） | 110 毫秒 |
| 1 KiB 小请求，单核每秒完成 | 6119 个 |
| 1 KiB 小请求，p99 | 1.64 毫秒 |
| 每个小请求的 CPU 开销 | 约 150 微秒 |
| 仅转发模式，32 路并发吞吐 | 与直连上游持平（每秒 21.2 对 21.5） |

- 对话类请求的节奏由上游的生成决定，aProxy 的开销藏在里面，吞吐与延迟和不经过它时一样。
- 大请求体与大响应可以溢写到磁盘（`disk_cache`），不全压在内存里。
- 看门狗的代价：可执行文件 +2.4%，常驻内存 +2.9 MB，转发热路径零损耗。
- 已知的上限：在途请求的缓冲还没有总量上限，小机器上扛极高并发时内存会先于吞吐到头，见报告的「高负载」一节。

### 安全

> 为之于未有，治之于未乱。——《道德经》

- **默认只服务本机** —— 只监听回环地址；入站 Host 校验防 DNS 重绑定，Origin 校验挡住网页借代理调用上游。被拒的请求在本地返回 403，不转发、不注入密钥、不进入重试。
- **密钥不外泄** —— 上游请求不跟随重定向，密钥不会被带到 3xx 指向的主机；密钥不出现在实例与看护者的进程命令行上；日志、`status` 与桌面窗口对凭据打码，可以放心粘贴分享。
- **控制通道只认自己人** —— 只接受启动实例的那个用户（以及 SYSTEM 或 root），Unix 上 socket 权限 0600 并逐个连接核对 uid。主目录只让属主访问，权限过宽时自动收紧，`aproxy doctor` 会指出问题。
- **计费保护** —— 客户端断开，上游请求立即中止，不为没人要的结果付费。
- **装什么都先讲清楚** —— 安装脚本校验 SHA256；第三方扩展安装前逐条列出风险（闭源、摘要对不上、仓库星数很少、核对不了）并要你确认，另附审查 skill 让 agent 先审一遍。

威胁模型与漏洞报告方式见 [SECURITY.md](SECURITY.md)，使用上的注意事项见下文「安全须知」。

### 不失败：重试、看门狗与自愈

> 锲而不舍，金石可镂。——《荀子·劝学》

- **无限重试** —— 夫唯不争，故天下莫能与之争。网络错误、4xx/5xx、错误 JSON（200 里携带 error）都触发重试，指数退避，封顶可配。两个由你显式开启的出口：`delivery = "forward"` 放弃重试，换取请求体与响应的流式直通；`[[retry.rules]]` 让确定性报错的端点在达到 `max_attempts` 后透传真实响应，不再无限等待（流式请求的响应头已被心跳提交时，改以终态 SSE error 事件告知）。
- **守护进程** —— `aproxy start` 在后台启动，关掉终端也不停；`status`、`stop`、`logs`、`restore` 管理全部实例。
- **看门狗** —— 天网恢恢，疏而不失。全局看护进程自动重拉崩溃或卡死的实例，默认开启。身份按进程 ID 加创建时间核验，与可执行文件名无关。连续重拉失败也不放弃，转为每 300 秒重试一次，直到实例起来或被 `aproxy stop` 删掉期望状态记录；重拉出的实例存活满 60 秒才清空之前的失败计数。每个扫描周期重读 settings，关掉 `watchdog.enabled` 即退出。
- **自愈** —— 复命曰常，知常曰明。崩溃、断电或系统重启之后，`aproxy restore` 一条命令恢复全部实例，没有要恢复的就静默成功，适合开机自启。期望状态记录（配置文件、覆盖参数、钉住的端口、启动时的代理环境与 PATH、日志路径）只有 `stop` 删除；`restart` 中途失败或配置文件暂时找不到时都保留，修好原因后可以拉回。
- **多开** —— 万物并育而不相害。每份 `config.toml` 一个实例，端口各自独立，互不干扰。
- **升级不怕坏** —— `aproxy install` 逐个滚动重启实例，某个实例起不来就用旧版本拉回并停止滚动；真坏到跑不起来，还有强制安装兜底，从 0.2.0 起任意两个版本之间都能互相强装。

### 其他

- **桌面界面** —— 总览全部实例，查看每个请求的每次尝试为什么失败，编辑配置，安装更新。也有不带界面的 headless 版本，给服务器用。
- **为 agent 设计** —— 一句话就能让 agent 完成安装与配置；每个版本随附 skill，agent 读了就能替你操作和排障。
- **跨平台** —— Windows、Linux（glibc 与 musl）、macOS，x86 与 ARM；安装脚本、npm、cargo 任选。

## 入门

**交给 agent 一句话即可**——把下面这行发给你的 agent（Claude Code 等），它会读文档并完成安装与配置：

```text
Read https://raw.githubusercontent.com/MoYeRanQianzhi/aProxy/main/docs/INSTALL_AGENT.md and install (or upgrade) aProxy on this machine exactly as it says.
```

**人类自装**（首装二进制 + skill 文档，SHA256 校验，落位 `~/.aproxy/`）。默认安装最新**稳定版**；仓库里一个稳定版都没有时，回退到版本号最大的预发布并给出提示；加 `--pre` 则预发布也参与选择，取版本号最大者（PowerShell 为 `-Pre`，也可设环境变量 `APROXY_PRE=1`）。只认 `vX.Y.Z` 与 `vX.Y.Z-(alpha|beta|rc).N` 格式的 tag。

> 已经装着 0.1.x 的，不能原地升级到 0.2.0，见下文「从 0.1.x 升级」。

```powershell
# Windows (PowerShell)
irm https://raw.githubusercontent.com/MoYeRanqianzhi/aProxy/main/scripts/install.ps1 | iex
```

```sh
# Linux / macOS / Git Bash（加预发布：curl ... | sh -s -- --pre）
curl -fsSL https://raw.githubusercontent.com/MoYeRanqianzhi/aProxy/main/scripts/install.sh | sh
```

```bat
rem Windows (cmd 兜底；下载委托系统自带的 Windows PowerShell，需其可用)
curl -fsSL https://raw.githubusercontent.com/MoYeRanqianzhi/aProxy/main/scripts/install.cmd -o install.cmd && install.cmd
```

脚本说明：
- 已安装则不覆盖，升级走 `aproxy install`；sh 脚本需要 `sha256sum`、`shasum` 或 `openssl` 之一做 SHA256 校验。
- Linux：glibc 过低或 musl 系统自动改用静态链接的 musl 产物；落位前先 `--version` 自检，gnu 产物在本机跑不起来会自动改拉 musl。
- **两个变体**：每个平台都有带桌面界面的 desktop（`aproxy desktop` 打开窗口）与无界面的 headless 两个版本，代理与命令行完全相同；musl 只有 headless。Windows 与 macOS 装 desktop。Linux 上带界面的版本动态链接 GTK 与 WebKitGTK，缺库或库太旧时连 `--version` 都起不来，所以 sh 脚本先看本机：musl、glibc 低于 2.34、找不到 WebKitGTK 4.1（Debian/Ubuntu 的 `libwebkit2gtk-4.1-0`）的装 headless 并说明原因，带界面的版本下载后自检跑不起来（例如 WebKitGTK 低于 2.40）也改装 headless。要指定变体：sh 脚本加 `--variant desktop|headless`（或设 `APROXY_VARIANT`）；装好之后换变体用 `aproxy install --variant desktop`（或 `headless`）。
- 首次安装最后把 `<home>/bin` 加进当前用户的 PATH，带界面的版本再建一个打开窗口的入口（Windows 开始菜单、macOS 的「应用程序」、Linux 的应用菜单）；不想改 PATH：sh 脚本加 `--no-path`，PowerShell 脚本加 `-NoPath`，或设 `APROXY_NO_PATH=1`。
- `irm | iex` 无法传参，PowerShell 脚本可用环境变量代替：`APROXY_PRE`、`APROXY_NO_SKILLS`、`APROXY_DL_PROXY`（下载代理，与上游请求代理无关）、`APROXY_NO_PATH`。
- Windows PowerShell 5.1 用 `-File` 本地运行 `install.ps1` 会解析失败（文件为 UTF-8 无 BOM）；请用上面的 `irm | iex`，或 `pwsh -File`。

其他渠道（装好后用 `aproxy install --adopt` 收编到标准位置：复制进 `<home>/bin`、加 PATH、建窗口入口，`--no-path` 与 `--no-shortcut` 分别跳过后两步）：

```sh
npm install -g @meowo/aproxy                 # 带桌面界面，按平台自动选二进制
npm install -g @meowo/aproxy-headless        # 无界面（服务器、缺 WebKitGTK 的 Linux）；两个包都提供 aproxy 命令，只装其一
cargo install aproxy --locked                # 源码编译，需 rustc 1.90+
```

正式版发在 npm 的 `latest` 标签，预发布发在 `next`（要试用预发布时写 `@next`）；cargo 不写版本号时只取正式版。

`cargo install` 默认编带桌面界面的版本，Linux 上要先装 WebKitGTK 4.1 的开发包（Debian/Ubuntu：`libwebkit2gtk-4.1-dev`）；Linux 服务器上用 `cargo install aproxy --locked --no-default-features` 编无界面的 headless 版本。`--locked` 让依赖取包里 Cargo.lock 记的、发布前测过的版本；不加时 cargo 会改用各依赖当下的最新兼容版本。`cargo binstall aproxy` 取带界面的预编译产物（musl 系统上取 headless）；要无界面的版本，指定资产地址：

```sh
cargo binstall aproxy --pkg-url '{ repo }/releases/download/v{ version }/{ name }-headless-{ target }{ binary-ext }' --pkg-fmt bin
```

手动下载：带界面的是 `aproxy-<target>[-v3]`，无界面的是 `aproxy-headless-<target>[-v3]`，Releases 页的 `.sha256` 与发布清单 `aproxy-manifest.json` 可供核对。npm 装的带界面版本在 Linux 上缺库起不来时，启动器会提示改装 `@meowo/aproxy-headless`。

升级：`aproxy install`（在线下载，替换二进制后逐个重启实例；`--from <路径>` 本地安装、`--adopt` 收编既有安装）。每个实例重启时给在途请求最多 10 秒收尾，更长的请求（长流式、还在等待重试的请求）会被中断。
- **更新通道**：`install` 默认的 `latest` 在「通道」内取版本号最大者。当前是正式版则只取正式版（不会被带到预发布）；当前是预发布（如 alpha）则默认就在预发布通道；`--pre` 显式让预发布参与选择。只认 `vX.Y.Z` / `vX.Y.Z-(alpha|beta|rc).N`，按版本号而非创建时间比较，`format-v*`、`tui-v*` 与历史测试 tag 不参与。通道内没有更新版本时提示「已是最新」或「暂无可用版本」并保持现状，不会偷偷换通道。指定具体版本号（`aproxy install 0.2.0`）不受通道影响；低于当前版本的目标默认拒绝，需 `--allow-downgrade`；低于 0.2.0 的版本一律不装。
- **从 0.1.x 升级**：0.1.x 与 0.2.0 起的版本互相控制不了对方的实例，0.1.x 的 `aproxy install` 装不上 0.2.0（下载后报 `--version 输出无版本号` 退出，什么都不改）。按 [CHANGELOG](CHANGELOG.md) 的「从 0.1.x 迁移」停掉实例、重新安装，再用 `aproxy migrate` 把 settings.json 与配置文件转换成 0.2.0 的写法（先 `--dry-run` 预览，原文留 `.0.1.bak` 备份）。
- **下载渠道与代理**：在线安装按 github → npm → cargo-binstall → cargo 的顺序尝试，settings.json 的 `update.download_chain` 可以调整次序、加镜像（url 模板）；下载走代理用 `--download-proxy <URL>` 或 settings.json 的 `update.download_proxy`，与上游请求代理无关。字段说明见 skill 文档 [settings-json.md](.agents/skills/aproxy-cli/references/latest/settings-json.md)。强制安装不读 settings.json，只用命令行的 `--download-proxy`（没给就走系统环境代理）。
- **变体**：升级保持已装的变体（`aproxy --version` 括号里的第一段）；`aproxy install --variant desktop|headless` 换变体，通道里没有更新的版本时重装当前版本的另一个变体。安装器不预先猜本机缺什么，只看下载下来的二进制自检（`--version`）能不能跑：没写 `--variant` 时，带界面的版本跑不起来（Linux 上多半是缺 WebKitGTK）就改装同一目标的 headless 并说明，Linux 上再不行换 musl 产物；写了 `--variant desktop` 就报错退出，什么都不改。`install --force` 也一样。
- **失败回滚**：滚动重启时某个实例在新版本下起不来，`install` 会用旧二进制按同一份拉起规格把它拉回、中止滚动（其余实例不动）并以非零退出；排除原因后重新执行 `aproxy install` 继续。
- **强制安装**：普通安装失败、卡住，或装着的版本坏到跑不起来时，用 `aproxy install --force [版本|latest]`（或 `--from <下载好的二进制>`）。它不走交接：按进程台账结束这个 home 下当前用户的全部 aproxy 进程，换上新二进制，再用新版本的 `restore` 按期望状态记录里的拉起规格拉回实例。这会立即中断所有经 aproxy 的在途请求，所以先确认（非交互环境加 `--yes`）。装着的版本连运行都不行时，手动下载新版本，执行 `<新版本> install --force --from <新版本>`。退出码：0 完成；10 一个进程都没结束、二进制没换；11 结束过进程、二进制没换（再执行一次即可）；12 二进制已换、有实例没回来（输出里按端口列出启动命令）。它不更新 skill 文档，之后执行 `aproxy install --skills-only`。

源码构建：

```powershell
git clone https://github.com/MoYeRanqianzhi/aProxy.git
cd aProxy/aproxy-desktop/ui
npm ci
npm run build          # 桌面界面的前端，输出到 aproxy-desktop/dist；需要 Node.js 20.19+ 或 22.12+
cd ../..
cargo build --release
```

桌面界面的前端编进二进制，所以带界面的版本要先构建前端，缺了它编译会报错并说明做法。不要界面时跳过前端，用 `cargo build --release --no-default-features` 编无界面的 headless 版本，不需要 Node.js。Linux 编带界面的版本还要 WebKitGTK 4.1 的开发包（见上）。

## 平台支持

| 平台 | 状态 |
|---|---|
| Windows（x64 / x86 / arm64） | 全功能 |
| Linux（x86_64 / aarch64，glibc 与 musl） | 全功能；headless 的 gnu 产物要求 glibc ≥ 2.28，带界面的 gnu 产物要求 glibc ≥ 2.34 与 WebKitGTK ≥ 2.40（glibc 下限由发布流程构建时断言）；更低版本的 glibc 与 musl 系统使用静态链接的 musl 产物（只有 headless） |
| macOS（Apple Silicon / Intel） | 全功能；每次提交都在 Apple Silicon 的 macOS 上跑全部测试，看门狗、安装升级与桌面窗口也在上面实测过。Intel 版交叉编译，没有在 Intel Mac 上运行过 |

[0.2.1-alpha.1 的修复和性能数据](CHANGELOG.md) · [0.2.x 已知限制与绕开办法](docs/known-issues.md)

## 起手

新装机没有上游地址，直接运行 `aproxy start` 会因 `base_url` 为空而启动失败——先配置再启动：

```powershell
# 1. 配置上游（写入 ~/.aproxy/config.toml；每次改一个键）
aproxy config set base_url https://api.anthropic.com
aproxy config set api_key sk-ant-...
#    密钥不想留在 shell 历史里时：aproxy config set api_key -

# 2. 启动（默认后台）
aproxy start

# 3. 把 agent 软件的 API base URL 指向本地代理
#    https://api.anthropic.com  →  http://127.0.0.1:12345
```

## 接入 agent 客户端

为了让「流中途断开也能透明重试」，aProxy 会缓冲完整响应、校验无误后才回放，等待期间只向客户端发 SSE 注释心跳。注释心跳能续住客户端**按字节计时**的超时，续不住**按 SSE 事件计时**的超时（注释与 `ping` 都不算事件）。客户端若有后一种超时，就**必须**调大它，否则任何超过它的重试期或长生成都会被客户端断开重发。

### Claude Code

```powershell
# PowerShell
$env:ANTHROPIC_BASE_URL = "http://127.0.0.1:12345"
$env:CLAUDE_STREAM_IDLE_TIMEOUT_MS = "86400000"
claude
```

```sh
# sh / bash / zsh
export ANTHROPIC_BASE_URL=http://127.0.0.1:12345
export CLAUDE_STREAM_IDLE_TIMEOUT_MS=86400000
claude
```

也可以写进 Claude Code 的 `~/.claude/settings.json` 的 `env` 字段，对每个会话生效：

```json
{
  "env": {
    "ANTHROPIC_BASE_URL": "http://127.0.0.1:12345",
    "CLAUDE_STREAM_IDLE_TIMEOUT_MS": "86400000"
  }
}
```

Claude Code 的事件级空闲超时默认 600 秒，由 `CLAUDE_STREAM_IDLE_TIMEOUT_MS` 控制，`86400000`（24 小时）经实测可用；`API_TIMEOUT_MS` 不控制这道闸。首字节（约 360 秒）与字节级空闲（300 秒）两道超时由心跳覆盖。（Claude Code 2.1.288 黑盒实测）

### Codex

在 `~/.codex/config.toml` 里加一个指向 aProxy 的 provider，并**必须**调大 `stream_idle_timeout_ms`：

```toml
model = "gpt-5"                     # 换成上游提供的模型名
model_provider = "aproxy"

[model_providers.aproxy]
name = "aproxy"
base_url = "http://127.0.0.1:12345/v1"
env_key = "OPENAI_API_KEY"          # Codex 从该环境变量取 key；aProxy 配了 api_key 时填任意非空值
wire_api = "responses"
stream_idle_timeout_ms = 86400000   # 24 小时
```

Codex 的 `stream_idle_timeout_ms` 默认 300000（5 分钟），按 SSE 事件计时，注释心跳续不住；超时后自动重连，默认 5 次后本轮失败。实测：设为 60 秒时恰好 60 秒断开重连；设为 24 小时后，10 分钟以上的等待正常完成。（codex-cli 0.160.0 源码与黑盒实测）

### 其他客户端

| 客户端 | 接 aProxy 需要做什么 |
|---|---|
| Qwen Code | 设环境变量 `QWEN_STREAM_IDLE_TIMEOUT_MS=0` 与 `QWEN_STREAM_MAX_LIFETIME_MS=0`（事件级空闲默认 240 秒，另有 15 分钟流总时长上限，两个都要关） |
| dsh（DeepSeek Harness） | 经 `llm-pi-ai` 适配器（OpenAI / Anthropic 兼容网关）接入时，给该 provider 设 `streamIdleTimeoutMs`（如 `172800000`）；`llm-deepseek` 适配器默认即可 |
| Gemini CLI | 用 `GOOGLE_GEMINI_BASE_URL` 与 `GEMINI_API_KEY` 接入，结果正常（实测）。但它的流式请求不进保活通道，而它的响应头超时写死为 300 秒（新版更短），重试期加生成超过这个时长就会失败，没有配置可调 |
| pi、OpenCode、Aider、Cline、Roo Code、Kimi CLI | 默认即可（只有按字节计时的超时）；OpenCode 1.18 起不要设 `timeout`，它限制的是含等待在内的整请求时长 |

除 Claude Code、Codex、Gemini CLI 外，上表来自源码调研，未逐个实测。各客户端的调研版本、配置位置与依据见 skill 文档 [clients.md](.agents/skills/aproxy-cli/references/latest/clients.md)。

注意：请求体里 `"stream": false` 的普通请求没有保活通道（没有可注入心跳的响应流），首字节延迟等于完整生成时长，客户端需自行调大超时（Claude Code 为 `API_TIMEOUT_MS`）。

## 给 agent 的 skill

aProxy 随每个版本发布一组 skill（英文），给替你操作 aProxy 的 agent 读：

- `aproxy-cli`：命令、配置、接入客户端、排障，以及从 0.1.x 迁到 0.2.x；
- `aproxy-format`：配置与编写 format 程序；
- `aproxy-audit-format`、`aproxy-audit-theme`、`aproxy-audit-extension`：判断第三方 format、主题、扩展是否安全；
- `aproxy-contribute-security`：向本项目报告审查 skill 没覆盖到的危险信号。

**随 aProxy 安装。** 安装与升级时，完整的 skill 装进 `<home>/skills/`（默认 `~/.aproxy/skills/`），与二进制同一版本。

- `aproxy skill list`：列出已装的 skill 和它们的版本；
- `aproxy skill show <名字> [文件]`：打印其中一个文件；
- `aproxy skill install`：补装与当前二进制同版本的 skill；
- 不想装：加 `--no-skills`，或在 settings.json 设 `update.skill_auto_update = false`。

**指路 skill。** 装完完整的 skill 之后，aProxy 还会放一个很小的 skill `aproxy`，只写完整的 skill 在哪里，这样 agent 一提到 aProxy 就找得到文档。它放在两处：

- `~/.agents/skills/aproxy/`：Claude Code 以外的大多数 agent 从这里读；
- Claude Code 的 skills 目录：`~/.claude/skills/aproxy/`，设了绝对路径的 `CLAUDE_CONFIG_DIR` 时放在它下面。

aProxy 只替换它自己写的那份，别人放的同名 skill 和链接都不动。home 不在默认位置时，这份副本会写明实际路径。不想要它：

- `aproxy install` 或 `aproxy skill install` 加 `--no-agent-skills`；
- 或在 settings.json 设 `update.agent_skills = false`；
- 安装脚本加 `--no-agent-skills`（PowerShell 为 `-NoAgentSkills`），或设环境变量 `APROXY_NO_AGENT_SKILLS=1`。

**用 npx 从仓库安装。** 没装 aProxy 时，也可以先用 [skills](https://www.npmjs.com/package/skills) 命令行把 skill 装给 agent：

```sh
npx skills add MoYeRanqianzhi/aProxy -g                     # 逐项询问装哪些 skill、装给哪些 agent
npx skills add MoYeRanqianzhi/aProxy -g --skill aproxy-cli   # 只装一个
```

`-g` 装到用户级目录，不加则装进当前项目；`-y` 跳过询问。这样装的是仓库 main 分支上的版本，可能比你装的 aProxy 新或旧。装了 aProxy 之后，以 `<home>/skills/` 里与二进制同版本的那份为准，指路 skill 也会这样告诉 agent。npx 用链接把 `aproxy` 装给某个 agent 时，aProxy 安装不往链接里写，会为那个目录提示一行警告，安装照常完成。

## 命令

| 命令 | 说明 |
|---|---|
| `aproxy start` | 后台启动代理（默认配置，默认端口 127.0.0.1:12345） |
| `aproxy start <别名\|路径>` | 按别名或配置文件路径启动 |
| `aproxy start --foreground` | 前台运行（日志走控制台，Ctrl+C 停止） |
| `aproxy status` | 列出 home 里的实例与看护者：运行中、无响应、等待恢复的实例与读不懂的记录分块列出；`--idle`/`--busy` 只筛运行中的实例 |
| `aproxy stop [PORT\|all\|别名]` | 停止实例；多实例必须指定端口、`all` 或别名；`--force` 立即强杀（不会被看门狗复活）；目标已崩溃时删掉它留下的期望状态记录 |
| `aproxy restart [PORT\|all\|别名]` | 重启运行中的实例（只重启不启动；改配置生效用）；停旧实例前先预检新配置，不通过则旧实例保持运行；失败时记录保留，`restore` 或看门狗可拉回；`--force` 立即强杀重启；`--format all\|<名字>` 只重启 format 程序，实例与在途请求不受影响 |
| `aproxy logs [PORT\|别名]` | 打印实例日志最近 200 行后退出；`-n N` 改行数，`-f` 持续跟随；不支持 `all` |
| `aproxy restore` | 恢复崩溃/重启前在运行的实例（按期望状态记录）；配置文件暂时找不到时保留记录并说明；无实例则只打印一行提示、正常退出（开机自启友好） |
| `aproxy alias add\|remove\|list` | 管理配置别名（存于 settings.json） |
| `aproxy doctor` | 配置体检：settings.json 与每份配置都按 `start` 的规则检查，另查 home 与配置文件的权限、读不懂的记录；有 error 时以 3 结束 |
| `aproxy find [关键字]` | 从配置目录发现全部配置；`--aliased/--unaliased --port PORT` 过滤 |
| `aproxy config check [--config 别名或路径] [--formats] [--json]` | 校验配置并试运行声明的插件。加 `--formats` 还会启动合并后的 format 程序做握手。不绑定代理端口、不发送上游请求 |
| `aproxy config show --preview` | 试运行插件，查看合并后的值和 format 阶段顺序。加 `--json` 查看逐键来源。普通 `show` 和 `--effective` 不执行插件 |
| `aproxy status [端口或别名] --chain` | 从运行中实例读取插件交接结果与实际的 format 链，不重跑外部程序 |
| `aproxy plugin list\|register\|unregister` | 查看、注册或注销当前 home 的第三方命令。内置命令及其别名始终优先 |
| `aproxy config show\|get\|set\|unset` | `show` 打印文件里写的值，`--effective` 补上全局默认、内置默认并注明来源；`set`/`unset` 每次改一个键 |
| `aproxy config show --chain [名称]` | 不写名称列出全部链路。`source` 选中文件的原因，`overrides` 每个值的覆盖关系，`programs` 程序路径与同名遮挡，`formats` 阶段顺序，`spec` 重拉时复用的规格，`network` 网络路径，`headers` 头名与覆盖顺序，`retry` 投递、规则与退避。只读、不运行程序；保存的规格不等于在线状态 |
| `aproxy settings show\|get\|set\|unset` | 查看或修改全局设置（`~/.aproxy/settings.json`）：别名、`defaults` 全局默认、看护者、日志、安装更新；settings.json 有错误时也能用，用来修复它 |
| `aproxy migrate [路径...]` | 把 0.1.x 的 settings.json 与配置文件改写成 0.2.x 的写法；`--dry-run` 只预览，原文留 `<文件>.0.1.bak`，需要人决定的地方原样不动并列出 |
| `aproxy skill list\|show\|install` | 查看或补装随版发布的 skill 文档（见「给 agent 的 skill」） |
| `aproxy install [版本]` | 安装或升级（别名 `upgrade`），逐实例滚动重启，动第一个实例之前先预检；`--check` 只查询有没有新版本，`--variant` 换变体，`--force` 强制安装；见「入门」里的升级说明 |
| `aproxy desktop` | 打开桌面界面（见下） |

`start` 的参数：`<别名|路径>` 或 `--config <PATH>`（指定配置文件，多开用；两者等价）、`--listen-addr <ADDR>`、`--base-url <URL>`、`--proxy <URL>`、`--api-key <KEY|->`（只记录进这次启动的拉起规格，`restart`/`restore` 沿用，不写进 config.toml；`-` 表示从 stdin 读一行）、`--log-file <PATH>`、`--foreground`。不带命令的 `aproxy` 只打印帮助并以退出码 2 结束。

`start`、`restart`、`restore` 还接受 `--note <文字>`：一行说明（至多 512 字节，不要写密钥），说清谁、为什么启动这个实例，例如 `aproxy restart 12346 --note "换上新的重试规则"`。它只属于这一次启动，记进实例日志，`aproxy status` 在 `Last start:` 一行显示（中文界面为「最近一次启动」）。不写时也会记下来由：手动的启动、重启、恢复，登录时恢复，看门狗在崩溃或卡死后重拉（附上一个进程的退出码），升级后重启（附新旧版本）。代插件启动时用 `--reason plugin` 标明。

## 桌面界面

`aproxy desktop` 打开桌面界面。它是一个独立的窗口进程，关掉窗口就退出，实例照常运行，与窗口开没开无关。和其余 aproxy 命令一样，它发现上次的安装没做完时会在后台把安装续完，续作可能逐个重启实例。

- **能做什么**：总览这个 home 下的全部实例（状态、在途请求、重试与救回、近一小时的走势）；查看请求日志与单条请求的详情（请求与响应的正文、每次尝试为什么失败，密钥已打码），把要留着的请求固定下来；启动、停止、重启实例，或只重启某个 format 程序；编辑配置（保存前按 `start` 的规则检查，重启实例后生效）；开关看护者与开机自启；检查并安装更新；切换语言、深浅色、Mica 与吉祥物。界面偏好存在 `~/.aproxy/desktop/desktop.toml`。
- **主题与扩展**：在设置页可以装主题包（换颜色，可以带样式表、图片与字体）与扩展包（在窗口里运行的 JavaScript，可以加页面与面板、读写实例与配置）。包只从本地装：选一个 .zip 文件，或把 .zip 与解开的目录拖进窗口。扩展不在沙箱里，能做窗口能做的一切，所以安装之前窗口会把适用的风险逐条讲清（闭源、与 GitHub release 的摘要对不上、仓库星数很少、核对不了），每一条都要你确认。拿不准时，先让你的 agent 用随 aProxy 发布的审查 skill（`aproxy-audit-extension`、`aproxy-audit-theme`）审一遍。自己写主题或扩展：见 [docs/extensions.md](docs/extensions.md)（英文）。
- Windows 需要 Microsoft Edge WebView2 运行时（Windows 11 自带，Windows 10 没有时按提示安装）。从终端运行时命令立即返回，窗口独立运行。
- Linux 需要图形会话与 WebKitGTK 4.1（2.40 或更新）。带界面的版本动态链接 WebKitGTK，缺这些库时整个程序都起不来（连 `aproxy --version` 也不行），没有图形界面的机器请用无界面的 headless 版本——一键安装脚本与 `aproxy install` 在缺库的机器上会自动装它；musl 构建只有 headless 版本。
- macOS 保留系统的红黄绿三个窗口按钮，页面一直延伸到标题栏里。
- 同一个 home 只开一个窗口，再次运行会提示已经在运行。
- headless 版本（`aproxy --version` 括号里的第一段是 `headless`）没有界面，运行 `aproxy desktop` 会说明怎样换装带界面的版本（`aproxy install --variant desktop`）。

## 多开与别名

```powershell
aproxy start ~/.aproxy/work.toml      # listen_addr = "127.0.0.1:12345"
aproxy start ~/.aproxy/personal.toml  # listen_addr = "127.0.0.1:12346"
aproxy status                            # 两个实例都可见
aproxy stop 12346                        # 按端口管理
```

```powershell
aproxy alias add openrouter ~/.aproxy/openrouter.toml
aproxy alias add anthropic               # 省略路径 = 默认 ~/.aproxy/config.toml
aproxy start openrouter                  # 按别名启动
aproxy stop openrouter                   # 按别名停止（端口变了依然有效）
aproxy alias list
```

别名存于 `~/.aproxy/settings.json`（整个 home 唯一的程序状态；用 `aproxy alias` 管理，也可以 `aproxy settings` 直接读写）。config.toml 人类可读可写、可多份平行并存。

## 开机自启（可选）

任务计划程序创建「登录时运行」任务，操作指向 `aproxy.exe`，参数 `restore`。之前在运行的实例自动恢复；之前全关了则只打印一行提示、正常退出，无副作用。

## 配置文件

`~/.aproxy/config.toml`（多开时各配置文件独立）：

```toml
base_url = "https://api.anthropic.com"   # 上游地址
listen_addr = "127.0.0.1:12345"          # 本地监听（端口 0 = 系统分配；首次拿到的端口会被钉住，重启/恢复回到同一端口）
# api_key = "sk-..."                     # 快捷鉴权（同时覆盖 Authorization: Bearer 与 x-api-key）
# proxy = "http://127.0.0.1:7890"        # 上游经代理转发（支持 socks5，可配用户名密码）
# extra_headers / override_headers       # 追加/覆盖请求头（表：extra_headers = { "x-title" = "..." }）
# max_request_mb = 128                   # 请求体上限（MB；0 = 不设限。未设时取 settings.json 的 defaults.max_request_mb）
# max_response_mb = 256                  # 上游响应缓冲上限（MB；0 = 不设限）
# disk_cache = true                      # 磁盘缓存：大请求体/响应溢写磁盘，内存与负载解耦
# delivery = "retry"                     # 请求起始的投递方式："retry"（默认，缓冲并重试）/ "forward"（仅转发：流式直通，不重试、不发心跳）；format 程序可以按请求改
# log_file = "D:/aproxy-logs/a.log"      # 自定义日志文件（~ 展开，相对路径相对 APROXY_HOME；缺省按启动随机命名，地址经 IPC 获取）
# allowed_hosts = ["myproxy.local"]      # 额外放行的 Host（防 DNS 重绑定；追加到内置名单，"*" 关闭校验）
# allowed_origins = ["http://localhost:5173"] # 放行的浏览器 Origin（默认拒绝一切带 Origin 的请求，"*" 关闭校验）

[timeouts]
# connect_secs = 30                     # 上游连接建立超时（0 = 不设限）
# first_byte_secs = 300                 # 从发出请求到收到响应头的时限（0 = 不设限）
# read_idle_secs = 300                  # 两次读到响应体数据之间的间隔上限（0 = 不设限）

[keepalive]
# interval_secs = 15                    # SSE 心跳间隔，0 关闭保活
# trigger = "any"                       # accept（Accept 含 SSE）/ body_stream（请求体 "stream": true）/ any（任一，默认）
# heartbeat = ": keepalive\n\n"         # 每拍写给客户端的心跳字节（默认 SSE 注释；如客户端容不下注释可改成 "\n"）

[retry]
# max_backoff_secs = 320                # 重试退避封顶（0 = 所有重试零延迟）
# [[retry.rules]]                      # 第 N 次带响应的失败命中规则且 N >= max_attempts 即透传（0 = 不限，可作豁免）
# path = '/v1/messages/count_tokens(\?.*)?'   # 对「路径?查询串」整体的正则，自动锚定两端
# status = [400, 404]                  # 可选，只匹配这些上游状态码
# body = 'not found|not supported'     # 可选，在失败响应的完整正文中搜索正则，不自动锚定
# max_attempts = 3

[history]
# body_budget_mb = 64                   # 请求历史里保留的请求体与响应体合计上限（MB，占内存；0 = 不保留体）

# [[format]]                             # format 程序，可以有多条；列表顺序就是请求方向的顺序（见下文「format 程序」）
# name = "keys"
# command = "aproxy-format"              # 裸命令名先找 ~/.aproxy/bin/，再找 PATH
# args = ["keys", "--config", "keys.toml"]   # 相对路径相对 ~/.aproxy
# process = "persistent"                 # spawn（默认）/ persistent（stream、notify 与有状态的程序必须用）
# stages = ["request", "retry"]          # request / retry / decide / response / stream / heartbeat / notify
# env = { RELAY_KEY_A = "sk-a", RELAY_KEY_B = "sk-b" }   # 追加的环境变量（值不在 config show 中显示）
```

重试规则只处理已经判为失败的响应，按顺序取第一条满足全部条件的规则。`body` 不会把正常回答里的关键词当成错误。
需要匹配正文时，若原始体或解码后超过 8 MiB、编码损坏、无法读全或不是 UTF-8，就不套用后面的宽规则，以免跳过可能的豁免。
`body` 从 0.2.1-alpha.2 起可用；aProxy 0.2.0、0.2.1-alpha.1 和 `aproxy-format` 0.2.0 的离线 `check`、`try` 会拒绝含它的配置。

运行数据在 `~/.aproxy/`：`run/`（实例记录 `<端口>.instance.json`、期望状态记录 `<端口>.restore.json`、看护者记录 `watchdog.json`；启动瞬间还有短暂存在的拉起规格交接文件）、`logs/`（守护日志，按启动随机命名、自动清理与轮转，地址经 IPC 向实例询问；可用 `log_file` 自定义去向）、
`spool/<pid>-<短哈希>/`（磁盘缓存临时文件，每个实例进程一个目录；实例停止时删掉，崩溃留下的由下一个启动的实例或看门狗清理）、
`settings.json`（整个 home 的程序状态：`aliases`、`default_config`、`config_dirs`，`defaults`（config.toml 键的全局默认），以及 `watchdog`、`logs`、`instances`、`update` 各段；`ui` 段保留不用，桌面界面的偏好存在 `desktop/` 下）。

`settings.json` 由 `aproxy settings show|get|set|unset` 读写（键是点号路径，例如 `watchdog.enabled`、`defaults.max_request_mb`）；也可以 `aproxy alias add|remove` 与 `aproxy settings set|unset default_config` 改各自的键。手工编辑只在文件无法解析时作为兜底：它被严格解析，不认识的键、类型不对的值都是错误，此时 `status`、`stop`、`install` 会按内置默认运行并告警（别名不可用），其余命令以退出码 3 结束并打印修法。`defaults` 里的凭据（`api_key`、密钥头、代理口令）只随它的目标继承：实例的 `base_url`/`proxy` 指向别处时不会带上它，`aproxy config show --effective` 会列出被扣下的项。字段说明见 skill 文档 [settings-json.md](.agents/skills/aproxy-cli/references/latest/settings-json.md)。

### 保活（SSE 心跳）

保活适用的请求（`keepalive.interval_secs` > 0、`delivery` 不是 `"forward"`，且按 `keepalive.trigger` 命中：`Accept` 含 `text/event-stream`，或请求体顶层 `"stream": true`；默认 `any` 任一即可）从**首轮**起就走保活通道：

- 任一次尝试上游回 2xx + 未压缩的 `text/event-stream` 时，立即把上游真实的状态码与响应头转给客户端（没有 format 程序声明 `response`、`stream` 或 `decide` 时）；否则约一个保活间隔后先提交骨架头（200 + SSE）。「需要重试」本身不提交，重试几次后很快成功的请求拿到的仍是上游真实响应。
- `"stream": true` 的非 SSE 流（如 Ollama 原生 API 的 NDJSON）在不重试时原样直通；若该上游常需重试（重试拖过一个保活间隔会提交 SSE 骨架头，改写 content-type 并混入心跳），建议该实例设 `[keepalive] trigger = "accept"`。
- 提交之后，无论是在等首字节、上游在途、缓冲上游流还是退避，都按 `keepalive.interval_secs` 发 SSE 注释心跳；响应体仍是缓冲完整、校验无误后才回放，失败尝试的数据不会混入。
- 为避免往压缩流里插入明文心跳，保活适用的请求发往上游时 `accept-encoding` 一律改为 `identity`——这是对「完全透传」的一个有意例外，代价只是上游到本机这一段多传一些字节；不适用保活的请求不改写。
- `"stream": false` 的普通请求没有保活通道；以 `forward` 方式投递的请求与 `keepalive.interval_secs = 0` 同样没有。

### 启动插件与 aproxy-tui

从 aProxy 0.2.1-alpha.2 起，用 `[[plugin]]` 为单份配置启用插件。先用 `aproxy plugin --help` 确认宿主支持，再[单独安装终端看板](aproxy-tui/README.md)，它不会随主程序升级。运行 `aproxy-tui --version` 核对插件版本。也可从本仓库一起构建：

```sh
cargo build --release --locked --no-default-features -p aproxy -p aproxy-tui --bins
```

使用新构建的 `target/release/aproxy`，将同目录的 `aproxy-tui`（Windows 上为 `aproxy-tui.exe`）放进 `<home>/bin/`，或把下面的 `command` 换成可执行文件的绝对路径。把这段追加到想查看的实例配置中：

```toml
[[plugin]]
name = "aproxy-tui"
command = "aproxy-tui"
args = ["start"]
```

启动或重启这份配置后，运行 `aproxy tui`。看板沿用终端背景，每秒刷新。点击实例行、滚动鼠标滚轮或按 ↑/↓ 选择实例，点击图表或按 `Tab` 切换实时速率与历史计数。底栏按钮可以直接点击，也可以按 `r` 刷新、`q` 退出。

`aproxy tui --once` 输出一次表格，`--json` 输出一次快照。它不常驻，也不接触代理请求。试运行不会注册命令。

`settings.json` 顶层 `plugins` 数组对所有配置生效，先于本地条目执行。同名报错，后执行的插件可以覆盖之前的配置值，包括 `start` 的覆盖参数。插件是以当前用户身份运行的程序，**试运行也会执行代码**。只添加可信程序；检查陌生配置先用 `config show --chain programs`。协议、命令注册、作用范围和卸载见 [插件文档](docs/plugins.md)。

### format 程序与官方 aproxy-format

`[[format]]` 条目让 aProxy 在请求的几个固定时刻调用一个外部程序：发往上游之前改写请求（协议转换、选 key、按模型选渠道），返回客户端之前改写响应，一次尝试失败之后决定要不要重试，等待期间生成心跳，请求结束之后得到通知。aProxy 本体不含任何转换逻辑；它与程序之间走 stdin/stdout，一行 JSON 一问一答，任何语言都能写。

**列表顺序就是请求方向的顺序**：写在最前面的离客户端最近，最后面的离上游最近；响应按相反的顺序经过它们。

| 键 | 默认 | 说明 |
|---|---|---|
| `name` | `command` 的文件名主干 | 列表内唯一，1 到 64 字节；出现在日志、`status` 与错误响应的 `details.format` 里 |
| `command` | 必填 | 直接执行，不经过 shell。相对路径相对 `~/.aproxy`；裸命令名先找 `~/.aproxy/bin/`，再找 `PATH`。Windows 上不接受 `.cmd` 与 `.bat`：要用脚本，就把解释器写在 `command`、脚本写在 `args` |
| `args` | `[]` | 原样传给程序；worker 的工作目录是 `~/.aproxy`，相对路径相对它 |
| `env` | `{}` | 追加给程序的环境变量，密钥放这里；`config show` 只列名字 |
| `process` | `"spawn"` | `spawn` 每条消息起一个进程；`persistent` 是常驻进程池，`stream`、`notify` 与要跨请求记状态的程序必须用它 |
| `stages` | 必填 | 这个程序参与的阶段，见下 |
| `required` | `true` | 程序自己出错（崩溃、超时、回信不合法、已熔断）时怎么办：`true` 时请求侧的这次尝试失败并照常重试，连续出错到熔断后以 503 `format_unavailable` 结束；`false` 时跳过这一层 |
| `pool_max` | `4` | `persistent` 进程池的上限；正在处理流的 worker 不计入。状态要在所有请求之间共享的程序配 `1` |
| `worker_idle_secs` | `300` | 空闲多久回收一个 worker；`0` 表示不回收 |
| `timeout_secs` | `30` | 一条消息等回信的时限；`0` 表示不限 |
| `decide_timeout_secs` | `2` | `decide` 阶段的时限；超时按「不表态」处理，不会因此结束请求 |
| `breaker_failures` | `5` | 连续这么多次进程级失败就熔断；`0` 表示不熔断 |
| `breaker_cooldown_secs` | `30` | 熔断之后过多久放一条消息试探；不能为 `0` |

七个阶段：

| 阶段 | 什么时候 | 用来做什么 |
|---|---|---|
| `request` | 每个请求一次，第一次尝试之前 | 转换协议、选 key 与渠道、为这个请求选投递方式 |
| `retry` | 重试之前要重做请求时，带上一次的失败原因与上游的状态、响应头 | 失败后换 key、换渠道 |
| `decide` | 一次尝试失败之后 | 重试还是停止、等多久、要不要重做请求 |
| `response` | 成功的响应交付之前，整体处理 | 转换非流式响应 |
| `stream` | 成功的响应逐块经过 | 边收边转换流式响应 |
| `heartbeat` | 每一拍保活心跳 | 发出客户端协议认得的心跳 |
| `notify` | 请求结束之后，aProxy 不等回信 | 按结果积累判断 |

下面三种写法在启动时报 `config_conflict`：

- 同一个程序同时声明 `response` 与 `stream`；
- 声明 `stream` 或 `notify` 的程序不是 `persistent`；
- 请求方向上，排在声明了 `retry` 的程序之后的程序没有声明 `retry`（前面的程序在重试时给出了新的请求，后面的不重做，发出去的就是上一次的结果）。

**投递方式与 format**：`delivery` 只是每个请求的起点。`request` 阶段的程序可以把单个请求改成 `forward` 或 `retry`；`forward` 请求在一个字节都没写给客户端之前失败时，声明了 `decide` 的程序可以让它当场转为 `retry`。所以推荐保持默认的 `retry`，由官方的 `adaptive` 把没失败过的请求改成真流式的 `forward`：它不可用时，一切回到无限重试。把 `delivery` 配成 `"forward"` 时，请求体直接流向上游（链上有程序要请求体或声明了 `decide` 时除外，那时先读完），响应经过声明了 `stream` 的程序边收边转；声明 `response` 的程序要整个响应，那一层会失去真流式。只配了请求侧的转换、没有配 `stream` 或 `response` 时，客户端收到的仍是上游协议的响应。

**单独安装**：[aproxy-format 0.2.0](https://github.com/MoYeRanqianzhi/aProxy/releases/tag/format-v0.2.0) 使用协议 1，`aproxy install` 不会安装或升级它。
核对 SHA256 后把对应平台的文件放到 `~/.aproxy/bin/aproxy-format`（Windows 加 `.exe`，Unix 需 `chmod +x`）。
也可用 `cargo install aproxy-format --locked` 或 `npm install -g @meowo/aproxy-format`；Windows 的 npm `.cmd` 不能作为 `command`。
用 `aproxy-format keys --help` 验证。0.1.x 的 `run` 与旧信封不兼容，请先[迁移配置](.agents/skills/aproxy-format/references/0.1.x-to-0.2.x/moving.md)。

**官方 `aproxy-format`** 把常用的功能做成角色，一个子命令一个角色，各占一个 `[[format]]` 条目，也能与自己写的程序混用：

| 角色 | 做什么 | `args` 的最小写法 | `stages` |
|---|---|---|---|
| `convert` | Anthropic Messages、OpenAI Chat、OpenAI Responses 三种协议互转，流式与非流式都支持 | `["convert", "--from", "anthropic_messages", "--to", "openai_chat"]` | `request`、`stream`（排在 `route` 之后时加 `retry`） |
| `keys` | 多个 key 轮换：轮询、加权或随机，失败的 key 冷却（尊重 `Retry-After`），可按对话粘性 | `["keys", "--config", "keys.toml"]` | `request`、`retry` |
| `route` | 按模型选渠道：别名、优先级、权重、故障切换，每个渠道可带自己的凭据与超时覆盖 | `["route", "--config", "route.toml"]` | `request`、`retry` |
| `policy` | 按状态码、失败原因与响应体的规则决定重试或停止，停止时可以回一个客户端协议的错误 | `["policy", "--config", "policy.toml"]` | `decide` |
| `adaptive` | 按请求在 `forward` 与 `retry` 之间选：没失败过的走真流式，失败过的固定用重试 | `["adaptive", "--config", "adaptive.toml"]` | `request`、`decide`、`notify` |
| `rewrite` | 增删请求头，用 JSON Pointer 改请求体，给模型改名 | `["rewrite", "--config", "rewrite.toml"]` | `request`（排在 `route` 之后时加 `retry`） |
| `heartbeat` | 把保活心跳换成客户端协议的事件（Anthropic Messages 的 `ping`） | `["heartbeat"]` | `heartbeat` |

一条完整的链（Claude Code 接到一个只有 OpenAI Chat 接口、有两个 key 的中转）：

```toml
base_url = "https://relay.example.com"

[[format]]
name = "adaptive"
command = "aproxy-format"
args = ["adaptive", "--config", "adaptive.toml"]
process = "persistent"
stages = ["request", "decide", "notify"]
required = false          # 判断类程序：坏了就跳过，请求照常无限重试
pool_max = 1              # 它的判断记在一个进程里
worker_idle_secs = 0

[[format]]
name = "convert"
command = "aproxy-format"
args = ["convert", "--from", "anthropic_messages", "--to", "openai_chat"]
process = "persistent"
stages = ["request", "stream"]

[[format]]
name = "keys"
command = "aproxy-format"
args = ["keys", "--config", "keys.toml"]
process = "persistent"
stages = ["request", "retry"]
pool_max = 1              # key 的冷却记在一个进程里
worker_idle_secs = 0
```

不必手写：四个工具子命令负责生成与验证。

```powershell
aproxy-format init adaptive-relay --output ~/.aproxy   # 生成一套起步配置并列出下一步；场景还有 claude-relay、key-rotation、openrouter
aproxy-format check ~/.aproxy/config.toml              # 校验整条链与各角色的配置，不执行配置里的命令
aproxy-format try ~/.aproxy/config.toml --request sample.json   # 拿本地样例干跑整条链，不连上游
aproxy-format translate --from anthropic_messages --to openai_chat < request.json   # 一次性转换一个请求
```

`init` 不写密钥（配置里只有环境变量的名字），也不覆盖已有的文件。`check` 通过时会说明查了什么、没查什么：环境变量有没有设置、实例的其余配置都不在它的范围内，后者用 `aproxy doctor` 检查。`try` 默认只在进程内模拟官方角色，链上的第三方程序显示为跳过；加 `--allow-external` 才会启动它们，这时样例与环境变量会交给那个程序。`check` 与 `try` 可以用 `--home <目录>` 指明实例的 home，相对路径就按实例的方式解析。每个子命令都有 `--help`。

已知的限制：

- **Chat 上游的流式工具调用**：把 OpenAI Chat 的流转成 Messages 或 Responses 时，工具调用的参数要到这次调用结束才一起交付，生成很长的参数期间客户端看不到进度；内容不丢。
- **Messages 上游转给 Chat 客户端的 thinking**：Chat 协议没有地方放 thinking 的签名。带着工具结果续接时，没有签名的 thinking 块被丢掉，开着 thinking 的上游可能拒绝这次续接。
- **Chat 与 Responses 路径上的心跳只是传输层保活**：`heartbeat` 角色在这两种协议上原样保留 aProxy 的心跳字节（SSE 注释），不造事件，所以连接不会断，但喂不住按事件计时的客户端看门狗。Anthropic Messages 路径上发的是原生的 `ping` 事件。
- 多个 worker 各记各的状态，所以 `keys` 与 `adaptive` 要配 `pool_max = 1`、`worker_idle_secs = 0`；实例重启后冷却与判断记录从头开始。

协议的逐字段说明、各角色配置文件的写法、怎样自己写一个 format 程序，见 skill 文档 [aproxy-format](.agents/skills/aproxy-format/SKILL.md)；`[[format]]` 在 aProxy 一侧的全部行为见 [config-toml.md](.agents/skills/aproxy-cli/references/latest/config-toml.md)。

### 入站来源校验

代理默认只服务本机 CLI 类客户端，并对网页类来源设防（详见 [SECURITY.md](SECURITY.md)）：

- **Host**（防 DNS 重绑定）：监听回环地址时，只放行 `localhost` / `127.0.0.1` / `[::1]` 与监听地址自身的主机名；`allowed_hosts` 的条目在此基础上**追加**（忽略端口、不区分大小写）。监听非回环地址且 `allowed_hosts` 为空时不做 Host 校验；这时网页可借 DNS 重绑定访问代理，对外监听时请把客户端访问用的主机名写进 `allowed_hosts`。
- **Origin**：任何携带 `Origin` 头的请求默认拒绝（只有浏览器、Electron/WebView 类客户端会发），除非精确匹配 `allowed_origins`（不区分大小写，忽略末尾 `/`）；浏览器从别的站点发来、不带 `Origin` 的请求（`Sec-Fetch-Site` 为 `same-site` 或 `cross-site`）同样拒绝。与监听地址无关。
- 两项都可写 `"*"` 关闭；`[]` 等同未配置。每实例的 `config.toml` 与 settings.json 的 `defaults.allowed_hosts`/`defaults.allowed_origins` 均可配置（toml 优先）。
- 被拒请求在本地返回 **403**，错误文案点名对应配置项；它从未转发上游、不注入 `api_key`、不进入重试，对被放行的请求无任何影响。
- 受影响的客户端：Cherry Studio、Open WebUI 等会发 `Origin` 的应用，需把其 Origin 加入 `allowed_origins`。Claude Code 等 CLI 客户端不发 `Origin`、Host 为 `127.0.0.1:端口`，不受影响。

## 安全须知

aProxy 是本机单用户代理：它持有并向每个转发请求注入上游密钥，代理端口本身没有鉴权。

- 默认只监听回环地址（`127.0.0.1`）。**不要把 `listen_addr` 改成 `0.0.0.0` 或局域网地址**——那等于让同网段的任何主机免鉴权使用你的密钥；确需对外开放时，启动、`startup.log` 与 `aproxy doctor` 会给出警告。
- `api_key` 以明文存放在 `config.toml`。aProxy 的主目录（默认 `~/.aproxy`）只让当前用户访问：新建时就是这样，已有而权限过宽的会在下一次写入时被收紧，`aproxy doctor` 会指出别的用户读得到的主目录。放在主目录之外的配置文件（`--config` 指向别处）请自己收紧权限。
- 控制通道（`status`、`stop` 等命令与实例之间）只接受启动实例的那个用户（unix 上另外放行 root），不开网络端口。
- format 程序（`[[format]]` 条目）会按配置执行任意命令；只配置你信任的程序，且不要让他人能修改你的 `config.toml`。
- 日志与 `status` 对 URL 内嵌凭据与查询串的值打码（`?key=***`），可安全粘贴分享。

完整的威胁模型与漏洞报告方式见 [SECURITY.md](SECURITY.md)。

## 开发

```powershell
cargo test --workspace --locked           # 全量测试（含 aproxy-envelope / aproxy-format）
cargo clippy --workspace --all-targets --locked -- -D warnings   # 必须零警告（项目纪律）
cargo fmt --all -- --check
```

默认特性带桌面界面，编译之前先构建一次前端（见「源码构建」）。无界面的 headless 版本同样要过一遍，排除 `aproxy-desktop`（它是 workspace 成员，`--no-default-features` 管不到它）：

```powershell
cargo test --workspace --exclude aproxy-desktop --no-default-features --locked
cargo clippy --workspace --exclude aproxy-desktop --all-targets --no-default-features --locked -- -D warnings
```

界面开发：在 `aproxy-desktop/ui` 里 `npm run dev`，浏览器里打开的是带审核工具条与模拟窗口的原型；改完 `npm run build`（先跑 svelte-check，零警告），再编译 aproxy。

架构与开发文档见 [`docs/`](docs/)；面向 agent 的开发文档在 `.agents/docs/`。

## License

MIT

感谢 [LinuxDo](https://linux.do/) 社区
