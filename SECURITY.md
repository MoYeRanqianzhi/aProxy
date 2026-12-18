# 安全策略 / Security Policy

[中文](#中文) · [English](#english)

## 中文

### 受支持的版本

只有最新的 0.2.x 会收到安全修复，修复随下一个 0.2.x 补丁版本发布。0.1.x 不再维护：它与 0.2.x 不能原地升级，迁移方法见 CHANGELOG 的「从 0.1.x 迁移」。预发布版（`-alpha`、`-beta`、`-rc`）用来试用，其中发现的问题在之后的版本里修，不单独发补丁。

### 威胁模型

aProxy 是**本机单用户**的 API 代理：

- 它持有上游 API 密钥（`config.toml` 的 `api_key`、`override_headers` 等），并向每个转发请求注入。
- 代理端口**本身没有鉴权**：能连到该端口的进程，就能以你的密钥调用上游、花你的额度。信任边界就是「谁能连到这个端口」。
- 默认只监听回环地址 `127.0.0.1`，目的是把这个边界收窄到本机。

**已有的防护**

- 入站 **Host 校验**（防 DNS 重绑定）：监听回环地址时，只放行 `localhost` / `127.0.0.1` / `[::1]` 与监听地址自身的主机名，外加 `allowed_hosts` 追加的条目。
- 入站 **Origin 校验**（防网页借本机代理调用上游）：任何携带 `Origin` 头的请求默认拒绝，除非精确匹配 `allowed_origins`；浏览器从别的站点发来、不带 `Origin` 的请求同样拒绝。CLI 类客户端不发这两个头，不受影响。
- 被这两项拒绝的请求在本地返回 403：不转发上游、不注入密钥、不进入重试。配置语法与例外见 README 的「入站来源校验」。
- 上游请求不跟随重定向（避免把密钥与请求体带到 3xx 指向的任意主机）。
- 日志、`status` 与桌面窗口对凭据打码：URL 的 userinfo、查询串的值、`api_key` 与头值；`config show` 对 `[[format]]` 的 `env` 只列名字，不显示值。
- 控制通道（Windows 上是命名管道，Linux 与 macOS 上是 Unix socket）不占用代理端口，也不经 HTTP 暴露。它只接受启动实例的那个用户（以及 SYSTEM 或 root）：Windows 上管道的访问控制列表只有这个用户与 SYSTEM；Unix 上 socket 的权限是 0600，每个连接还要核对对端的 uid。
- aProxy 的主目录（默认 `~/.aproxy`，可用 `APROXY_HOME` 另指）里有明文密钥（配置、settings.json、期望状态记录）、日志与落盘的请求内容。aproxy 建这个目录时只让属主访问（Unix 上是 0700；Windows 上只有当前用户、SYSTEM 与 Administrators），属于你而权限过宽的主目录会被收紧；不属于当前用户的主目录不动，由 `aproxy doctor` 报告出来。

**不在防护范围内**

- **本机上的其他进程与其他用户**：回环端口对本机所有用户可连。多用户共享的机器上，同机其他用户可以使用你的代理。
- **把监听地址暴露到网络**：`listen_addr` 设为 `0.0.0.0` 或局域网地址后，同网段任何主机都能免鉴权使用你的密钥；没有设 `allowed_hosts` 时，这个网络里任何一台机器的浏览器打开的网页，也能借 DNS 重绑定经它发请求、读到响应。启动、`startup.log` 与 `aproxy doctor` 会对此告警，但不会阻止——**请勿这样做**，除非网络完全可信；确要这样做，把客户端用的主机名写进 `allowed_hosts`。
- **磁盘上的明文密钥**：`api_key` 以明文保存在 `config.toml`。主目录之外的配置文件不受上面的目录保护，请收紧文件权限（Linux/macOS：`chmod 600`；Windows：仅当前用户可读写），并避免把它提交进版本库或放进云同步目录。`--api-key` 命令行参数可被本机其他进程枚举，长期使用请写进配置文件。
- **format 程序是配置驱动的命令执行**：`[[format]]` 条目会以实例的权限启动 `command`（不经 shell，按 argv 执行），按它声明的阶段把请求与响应交给它（头里可能带着凭据，正文给多少由它自己要），它还可以提供 control 方法，供桌面扩展调用。只配置你信任的程序，也不要让他人能修改你的 `config.toml`。拿不准时，让你的 agent 用随 aProxy 发布的 `aproxy-audit-format` skill 先审一遍。
- **桌面窗口的主题与扩展不在沙箱里**：启用的扩展是在主窗口里运行的 JavaScript，能做窗口能做的一切——读请求历史与正文（已打码）、启停实例、改配置（包括密钥、上游地址与代理：把上游或代理指向别人的服务器，等于把密钥与全部请求交给对方）、调用已配置的 format 提供的 control 方法、安装更新，也能联网。主题的样式表可以加载网络资源，也能遮住或改写界面上的提示。aProxy 不限制这些，而是在安装之前把适用的风险逐条讲清（闭源、与 GitHub release 的摘要对不上、仓库星数很少、核对不了），每条都要用户确认。只装你信任的包，拿不准时先用 `aproxy-audit-extension` 或 `aproxy-audit-theme` skill 审一遍。
- **安装脚本的校验**：一键安装脚本校验下载文件的 SHA256，该校验值与二进制出自同一个 GitHub release——能发现传输损坏，但不是独立的发布者签名验证。
- 对上游服务本身的信任：代理会原样转发上游返回的内容。

### 报告漏洞

请**不要**在公开 issue 里披露漏洞细节。请使用 GitHub 的私密漏洞报告：在仓库的 **Security** 页签选择 **Report a vulnerability**（即 [Security Advisories](https://github.com/MoYeRanqianzhi/aProxy/security/advisories/new)）。

请附上：受影响的版本（`aproxy --version`）、平台、复现步骤与你判断的影响范围。如果该页面暂时无法使用，可以开一个不含细节的公开 issue，请维护者提供私下沟通的方式。

第三方的 format、主题或扩展里发现的危险写法不属于 aProxy 自身的漏洞：欢迎经 `aproxy-contribute-security` skill 把它作为新的危险信号补进三个审查 skill，走公开的 pull request。

## English

### Supported versions

Only the latest 0.2.x receives security fixes, shipped in the next 0.2.x patch release. 0.1.x is no longer maintained: it cannot be upgraded to 0.2.x in place; see "Moving from 0.1.x to 0.2.0" in the aproxy-cli skill. Pre-releases (`-alpha`, `-beta`, `-rc`) are for trying out; problems found in them are fixed in a later release, not patched separately.

### Threat model

aProxy is a **local, single-user** API proxy:

- It holds your upstream API key (`api_key` in `config.toml`, `override_headers`, ...) and injects it into every forwarded request.
- The proxy port has **no authentication of its own**: any process that can reach it can call the upstream with your key and spend your quota. The trust boundary is "who can connect to this port".
- It listens on the loopback address `127.0.0.1` by default so that the boundary is the local machine.

**Defenses in place**

- Inbound **Host check** (DNS-rebinding guard): when listening on loopback, only `localhost` / `127.0.0.1` / `[::1]` and the listen address's own host name are accepted, plus anything added via `allowed_hosts`.
- Inbound **Origin check** (stops web pages from using the proxy): any request carrying an `Origin` header is rejected unless it exactly matches `allowed_origins`, and so is a browser request from another site that carries no `Origin`. CLI-style clients send neither header and are unaffected.
- A request rejected by either check gets a local 403: it is not forwarded, no key is injected, no retry happens. See "Inbound origin checks" in the README for syntax and exceptions.
- Upstream requests do not follow redirects (so the key and body are never sent to an arbitrary host named by a 3xx).
- Logs, `status` and the desktop window mask credentials: URL userinfo, query-string values, `api_key` and header values; `config show` lists only the names in a `[[format]]` entry's `env`, never the values.
- The control channel (a named pipe on Windows, a Unix socket on Linux and macOS) never uses the proxy port and is not exposed over HTTP. It accepts only the user who started the instance (plus SYSTEM or root): on Windows the pipe's access list names only that user and SYSTEM; on Unix the socket's mode is 0600 and every connection's peer uid is checked.
- aProxy's home directory (`~/.aproxy` by default, or wherever `APROXY_HOME` points) holds plain-text keys (configs, settings.json, desired-state records), logs and request bodies written to disk. aproxy creates it accessible to its owner only (mode 0700 on Unix; on Windows only the current user, SYSTEM and Administrators) and tightens a home you own that is more open than that. A home owned by another user is left as it is, and `aproxy doctor` reports it.

**Out of scope**

- **Other processes and other users on the same machine**: a loopback port is reachable by every local user. On a shared machine, other users can use your proxy.
- **Exposing the listen address to a network**: with `listen_addr` set to `0.0.0.0` or a LAN address, any host on that network can use your key without authentication, and while `allowed_hosts` is empty, a web page open in a browser on any machine of that network can send requests through it and read the responses (DNS rebinding). Start-up, `startup.log` and `aproxy doctor` warn about this but do not block it — **do not do it** unless the network is fully trusted; if you do, list the host names your clients use in `allowed_hosts`.
- **Plain-text key on disk**: `api_key` lives in plain text in `config.toml`. A config file outside the home directory is not covered by the protection above; restrict the file's permissions (Linux/macOS: `chmod 600`; Windows: current user only) and keep it out of version control and cloud-synced folders. The `--api-key` command-line flag can be enumerated by other local processes; use the config file for anything long-lived.
- **Format programs are configuration-driven command execution**: a `[[format]]` entry launches `command` with the instance's privileges (no shell, argv execution) and hands it requests and responses at the stages it declares (headers may carry credentials; it chooses how much of the body it receives). It can also offer control methods that desktop extensions call. Only configure programs you trust, and do not let others modify your `config.toml`. When in doubt, have your agent review the program first with the `aproxy-audit-format` skill that ships with aProxy.
- **Desktop themes and extensions are not sandboxed**: an enabled extension is JavaScript running in the main window and can do anything the window can: read request history and bodies (redacted), start and stop instances, change configs (including keys, the upstream address and the proxy: pointing either at someone else's server hands them your keys and all your traffic), call the control methods of formats already configured, install updates, and use the network. A theme's stylesheet can load network resources and can hide or reword what the window shows. aProxy does not restrict this; before installing, it explains each risk that applies (closed source, a digest that does not match the GitHub release, a repository with few stars, nothing to check against) and asks the user to confirm each one. Install only packages you trust, and when in doubt review them first with the `aproxy-audit-extension` or `aproxy-audit-theme` skill.
- **Installer verification**: the one-line install scripts check the SHA256 of what they download; that checksum comes from the same GitHub release as the binary, so it catches corruption in transit but is not an independent publisher-signature check.
- Trust in the upstream service itself: the proxy relays whatever the upstream returns.

### Reporting a vulnerability

Please do **not** disclose details in a public issue. Use GitHub's private vulnerability reporting: on the repository's **Security** tab choose **Report a vulnerability** (the [Security Advisories](https://github.com/MoYeRanqianzhi/aProxy/security/advisories/new) form).

Include the affected version (`aproxy --version`), platform, reproduction steps and what you believe the impact is. If that page is unavailable, open a public issue without details and ask the maintainers for a private channel.

A dangerous pattern found in a third-party format, theme or extension is not a vulnerability in aProxy itself: you are welcome to add it to the three audit skills as a new danger signal through a public pull request, using the `aproxy-contribute-security` skill.
