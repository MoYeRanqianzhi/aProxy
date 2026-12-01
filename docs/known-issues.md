# 已知问题（0.2.0）

0.2.0 发布后，我们在一台 Linux 服务器上对它做了暴力测试（乱杀进程、上游各种坏法、畸形请求、资源耗尽、
压力下强装），又把代码逐行审查了三轮。下面是找到、还没修的问题，修复会随 0.2.x 的补丁版本发布。
每条写明谁会遇到、遇到时是什么样、在修好之前怎样绕开；细节、复现方法与修法的讨论在对应的 issue 里。

先说没出问题的：负载极限与一小时长跑、43 种上游故障下重试后的响应逐字节正确、111 种畸形客户端输入、
home 里每个文件的各种损坏、约一万条并发的 CLI 命令、30 轮随机 `SIGKILL` 下的强制安装，都没有发现缺陷。
用默认配置、监听本机、不挂 format 程序的实例，只受下面「所有实例」一节影响，而且都要在罕见的条件下才会遇到。

## 所有实例

| 问题 | 谁会遇到 | 绕开的办法 |
|---|---|---|
| 请求目标是 `*` 时（`OPTIONS * HTTP/1.1`）无限重试，客户端一直等不到回应 [#26](https://github.com/MoYeRanqianzhi/aProxy/issues/26) | 发这种请求的客户端；常见的 agent 客户端不发 | 不需要 |
| absolute-form 的请求目标（`GET http://别的主机/x`）里的主机名被丢掉，请求照样发给配置的上游，不报错 [#39](https://github.com/MoYeRanqianzhi/aProxy/issues/39) | 把 aProxy 当正向代理用的客户端；aProxy 是反向代理，本来不支持这种用法 | 把客户端的 base URL 指向 aProxy，而不是把它设成 HTTP 代理 |
| 没有请求头与请求体的读超时：迟迟不发完请求的连接一直占着 [#27](https://github.com/MoYeRanqianzhi/aProxy/issues/27) | 监听地址对外开放的实例；只监听本机时，只有本机的程序能这样做 | 保持默认的回环监听，见 README 的「安全须知」 |
| 上游回 `Retry-After` 时不参考它，照自己的退避节奏重试 [#32](https://github.com/MoYeRanqianzhi/aProxy/issues/32) | 所有实例；请求最终照样成功，只是重试的时机不按上游的建议 | 不需要；要尊重 `Retry-After`，挂官方 `aproxy-format` 的 `policy` 角色并打开它的 `respect_retry_after` |
| 上游对普通请求回 `101 Switching Protocols` 时原样转给客户端，不重试 [#33](https://github.com/MoYeRanqianzhi/aProxy/issues/33) | 上游的网关配错时；正常的 API 不会这样回 | 不需要 |

## 仅转发模式

| 问题 | 谁会遇到 | 绕开的办法 |
|---|---|---|
| 上游发完响应头、正文第一个字节之前断开时，客户端收不到任何响应（文档说应当回 502）[#28](https://github.com/MoYeRanqianzhi/aProxy/issues/28) | `delivery = "forward"` 的请求遇到上游在这个时刻断开；客户端看到的是连接被关闭 | 默认的重试模式不受影响；上游不稳时不要用仅转发模式 |

## 挂了 format 程序的实例

| 问题 | 谁会遇到 | 绕开的办法 |
|---|---|---|
| **声明了 `stream` 阶段、`required = true` 的程序在流中途出错（崩溃、回信错乱、挂起）时，客户端可能收到缺了一段、看上去却完整的正文** [#29](https://github.com/MoYeRanqianzhi/aProxy/issues/29) | 程序本身出错时才会；测试里用的是故意出错的程序。这是目前最重的问题：数据缺失，客户端察觉不到 | 自己写的流阶段程序，确保每条消息只回一行；不需要它转换协议时可以设 `required = false`，测试里这样几乎全部被吸收 |
| `response` 阶段的程序处理整个响应时，响应全部读进内存，落盘的大响应也会被拉回来 [#34](https://github.com/MoYeRanqianzhi/aProxy/issues/34) | 声明了 `response` 阶段的程序，遇到大响应且并发高时内存会涨 | 不要把 `max_response_mb` 设成 `0`（不设限）；流式请求用 `stream` 阶段的程序 |
| 发给程序的请求体里控制字节很多时，消息被转义放大到原来的最多 6 倍，超出声明的上限 [#35](https://github.com/MoYeRanqianzhi/aProxy/issues/35) | 挂了要请求体的程序、又收到这种请求体的实例；正常的 JSON 请求不会这样 | 内存紧张时调小 `max_request_mb` |
| `decide` 阶段的程序要的响应预览，解压时没有上限：上游发来压缩炸弹时会长时间占住一个线程 [#36](https://github.com/MoYeRanqianzhi/aProxy/issues/36) | 声明了 `decide` 阶段的程序、上游不可信的实例 | 只对可信的上游挂 `decide` 阶段的程序 |
| 线程耗尽、起不了解码线程时，报的是「上游正文中断」，而且不计入熔断 [#37](https://github.com/MoYeRanqianzhi/aProxy/issues/37) | 进程数或线程数到了系统上限的机器 | 见下一节，给 aProxy 留出进程数的余量 |

## 进程与安装

| 问题 | 谁会遇到 | 绕开的办法 |
|---|---|---|
| Linux 与 macOS 上，实例选出来的看护者死掉后留下一个僵尸进程，直到这个实例退出才消失 [#30](https://github.com/MoYeRanqianzhi/aProxy/issues/30) | 看护者被杀掉或崩溃过的实例；僵尸不占内存与 CPU，只占进程表的一格 | `aproxy restart` 那个实例 |
| 容器的进程数上限很低时，CLI 命令在内部崩溃退出，而不是说明原因（`start` 甚至先打印了成功）[#31](https://github.com/MoYeRanqianzhi/aProxy/issues/31) | `--pids-limit` 设得很小的容器 | 给容器留出足够的进程数；`aproxy status` 核对实例的真实状态 |
| 安装或升级时，跳过了活着但不响应控制命令的实例，也不提示：它还在跑旧版本 [#38](https://github.com/MoYeRanqianzhi/aProxy/issues/38) | 安装时恰好有实例卡死的机器；看护者开着时，约 60 秒后会把卡死的实例换成新版本 | 装完用 `aproxy status` 看一眼，有无响应的实例就 `aproxy restart` 它 |

## 桌面与权限

| 问题 | 谁会遇到 | 绕开的办法 |
|---|---|---|
| 桌面窗口允许扩展从任何 HTTPS 地址加载并运行脚本，所以安装之后，扩展运行的代码可以和安装时审过的不一样 [#40](https://github.com/MoYeRanqianzhi/aProxy/issues/40) | 装了第三方扩展的用户 | 只装信任的扩展；审查 skill 只看得到包里的代码，看不到它运行时从网上拉的代码 |
| Windows 上 `aproxy config set` 写回 home 里的 config.toml 时，沿用目录的权限，没有像 settings.json 那样只给当前用户 [#41](https://github.com/MoYeRanqianzhi/aProxy/issues/41) | home 的权限没能收紧的 Windows 机器；home 正常收紧时没有影响 | 运行 `aproxy doctor`，它会指出权限过宽的 home |

全部问题的列表见 [GitHub issues](https://github.com/MoYeRanqianzhi/aProxy/issues)。发现了新的问题，请开 issue；涉及安全的，按 [SECURITY.md](../SECURITY.md) 私下报告。
