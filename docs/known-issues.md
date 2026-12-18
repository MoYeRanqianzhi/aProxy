# 已知限制与绕开办法（0.2.x）

**使用 0.2.0 正式版时**，请看[这个版本的问题与临时绕法](https://github.com/MoYeRanqianzhi/aProxy/blob/6d4ca70d9f4c3030583d48a113d263f31268978d/docs/known-issues.md)。
其中 #27–#31、#33–#38、#41 的修复已收录到 [0.2.1-alpha.1](../CHANGELOG.md)。这是预发布版，不会自动替换稳定版。

下列行为在 0.2.1-alpha.1 中仍然存在。

## 所有实例

| 问题 | 谁会遇到 | 绕开的办法 |
|---|---|---|
| 请求目标是 `*` 时（`OPTIONS * HTTP/1.1`）无限重试，客户端一直等不到回应 [#26](https://github.com/MoYeRanqianzhi/aProxy/issues/26) | 发这种请求的客户端；常见的 agent 客户端不发 | 不要用 `OPTIONS *` 探活；需要自定义应答时用 `decide` 阶段的 format 程序 |
| absolute-form 的请求目标（`GET http://别的主机/x`）里的主机名被丢掉，请求照样发给配置的上游，不报错 [#39](https://github.com/MoYeRanqianzhi/aProxy/issues/39) | 把 aProxy 当正向代理用的客户端；aProxy 是反向代理，本来不支持这种用法 | 把客户端的 base URL 指向 aProxy，而不是把它设成 HTTP 代理 |
| 上游回 `Retry-After` 时不参考它，照自己的退避节奏重试 [#32](https://github.com/MoYeRanqianzhi/aProxy/issues/32) | 所有实例；请求最终照样成功，只是重试的时机不按上游的建议 | 不需要；要尊重 `Retry-After`，挂官方 `aproxy-format` 的 `policy` 角色并打开它的 `respect_retry_after` |

## 流内错误检测

- 落盘响应按原始字节检查，不能可靠识别压缩流中的错误事件。需要检查大流时，可让上游返回未压缩的 SSE。
- 跨块的长行只保留末尾 512 KiB。单个 SSE 事件的多行 `data:` 拼接超过 512 KiB 后，改为逐行检查，
  可能漏掉分散在多行里的错误。让上游把错误写在一条短 `data:` 行内。这两项限制都不会裁剪回放内容。

全部问题的列表见 [GitHub issues](https://github.com/MoYeRanqianzhi/aProxy/issues)。发现了新的问题，请开 issue；涉及安全的，按 [SECURITY.md](../SECURITY.md) 私下报告。
