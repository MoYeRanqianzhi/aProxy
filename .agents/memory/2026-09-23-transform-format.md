---
name: transform-format
description: 改 format worker 的生命周期、体的处理、重试语义，或 envelope 的发版线之前读
metadata:
  type: project
  scope: aproxy 里的 format 协议 1（0.2.0 起）；更早的旧信封行为与发版决定在下面分开标明
  status: active
  last_verified: 2026-12-15
---

# format 的 worker：协议 1，以及更早的发版线

**Why:** 池子里的一个位置保护的是「同一个操作系统进程的一次对话」，不是请求在队里的位置。排队中的调用者还没拿到 worker，
不该把溢写的体读进内存，也不该开始计管道的时限。阶段消息一旦写出，放弃它的回信就得放弃这个 worker，否则下一个请求会读到
错位的回信。记录与历史里的密钥替换是另一条边界：程序自己给的终态响应是交给客户端的数据，既不是上游响应，也不是诊断信息。

官方角色不做热重载（用户 2026-11-23）：每个进程只在启动时读一次角色文件，求简单稳定。改了角色文件要让它生效，靠重启
format（重启实例，或只重启某个 `[[format]]` 条目，设计见 `.agents/plan/w5e-extensions.md` 的「重启 format」）。不要给
官方角色加文件监视或热重载；第三方 format 要不要热重载由它的作者决定。

**How to apply:** 旧进程被回收之前保留它的编号；逐进程核对 `seq`；区分正常的 EOF 退役与强制剔除。还没回来的心跳要把
worker 让给响应的交付，这次取消不计入熔断；已经写给 worker、到下一拍还没回来的一拍则是超时，要计入。响应就绪之后，
每一拍沿用最近一次按时得到的字节，不再去借交付要用的 worker。测这些边界时，看夹具实际收到的帧、pid、EOF 与放行的应答，不要靠 sleep 推断
先后。请求链里给出的终态响应，让这次尝试的上游响应保持为 null：分别核对客户端收到的字节原样、历史里没有留体、错误字段
经过替换。协议与历史的契约见 `.agents/plan/w2-contracts.md` 的 §6 与 §10。

交给 decide 的响应是有意不完整的预览。表态出来之前要留着完整的上游响应：不带补丁的 `stop` 要原样透传它，补丁也可能沿用
它的体。对成功的尝试回 `stop` 本身不是错误。测试时把表态、这次尝试是否失败、终态码、客户端收到的字节分开核对，不要由
一个推断另一个。熔断的计数说的是阶段消息的回信，不是握手成功。放行用单调时钟算经过的时间；墙上时间与让排队的票作废的
那次故障留着只为报告，恢复之后也留。

流租用的是一次对话，不是池子里的一个普通名额：否则 `pool_max = 1` 加一条长流，别的请求连 open 都发不出去。流拿走空闲 worker
时把名额还回去，但子进程的句柄与 worker 编号要留到操作系统确认它退出。有一帧在途中时客户端断开，不等于可以把 abort 写进
那一帧中间：先在限时内收完它的回信，再把 abort 发给同一个进程。进程台账不是外部 worker 的兜底：停机时确认不了退出的，
要趁实例还知道子进程 pid 的时候记进日志。

HTTP 的交付与 worker 的完成是两条边界。双工的 forward 响应可以在上传还没结束时就开流，这时没有 `stream` 标志表示不知道，
不表示不是流式。响应头一旦写出，投递方式的表态就改不了它。先登记正在上传的原始请求体，再让尝试共享它的 `sent` 引用；
事后登记补不回那个引用。不能只凭客户端的体被丢弃就封存记录：客户端断开时，上游字节数还在 forward 的旁路计数器手里；
发完成通知之前要等的是这两个生命期都结束，而不是旁观程序或 worker 的收尾。要测某一拍或半开探测，等真实的子进程或上游
确认收到那一帧之后再拨代理的时钟；把客户端和它的防挂死期限也冻住，会把卡住的交互藏起来。

worker 的内存不是请求的身份。同一个链条目的 request 与 response 都可能落在不同的进程上：官方角色把认出的客户端协议、
选中的凭据的公开 ID 放进这个条目按请求的 `state`，不放进程里按请求编号的表，更不放密钥。反过来，重发时没被调用的 keys
没法立刻冷却那个 key：只有重跑的重试链才收到上一次的上游响应头。各角色订哪些阶段、怎么带状态，见
`.agents/plan/format-roles.md`。

赶在上游第一个真实事件之前到的心跳，不能替上游编造响应的身份。SDK 会留住第一个 Chat 块的 ID，哪怕它的 delta 是空的；
Responses 要求先有 `response.created`。SSE 注释、协议原生的 ping 与一个空的模型事件，三者不能互换。验证时既看交错之后的事件流，
也看 SDK 最后攒出来的响应，不能只看 JSON 合不合法。同样，decide 的预览说的是解码后的字节，重试带的头说的是上游原来的头：
一个 gzip 的失败响应，不该因为有 decide 程序看过它，就丢了 `content-encoding` 与长度。

完整上传的摘要认的是同一个请求的重放，不是跨轮的同一段对话。要让同一段对话落在同一个渠道与 key 上（提示缓存的亲和），
route 与 keys 各自用稳定的用户文本前缀，前缀本身不保留。429 记在失败那次尝试的 `state` 里的 origin 与 key 上，
不是记在已经为下一次尝试选好的去向上。

stream 订阅对一个普通的 JSON 整体也会提交响应头。缓冲的坏响应可以换成 502，但到流 close 才发现的坏整体只能换体：
所以头要在 open 时、还不知道转换结果之前就清理好。`request_end` 说的是最终的交付，不是每一次失败的尝试：升级过的请求
最后可能成功，但那正是「下次同样的请求不该再走 forward」的证据；在请求结束时记一次，不按重试次数记。

没有体的响应有两个各自独立的完成点：204 不等 worker 对 close 的回信就交付，但 close 那个任务要握着请求的记账句柄，
直到 state 与报告更新完；否则响应体一断开，记录就被过早封存、通知过早发出。反过来，不要等 HTTP 的 EOF 才发出一条还活着的
上游的最后一块解码结果：之后的传输错误与已经拿到的明文是两回事。Responses 的中止收尾若是事先存下的，就不可能知道下一个序号：
活着的 worker 可以按已交付的事件编号，存下的回退必须与位置无关；光是 SSE 语法合法不够，要拿 SDK 在两个位置上各验一次。

**Evidence:** `aproxy-format/tests/sdk/check_streams.py` 的四组中止用例；`committed_json_stream_returns_sanitized_client_error`、`repeated_failures_hold_retry_until_a_healthy_window`；
`tests/format_protocol.rs` 的 `official_keys_cool_the_previous_key_on_429`、
`full_config_roundtrip_routes_mixed_protocols_and_reconverts_on_failover`；`aproxy-format/tests/sdk/check_streams.py`；`tests/format_protocol.rs` 的
`retry_last_response_carries_each_upstream_head_without_the_body`；`aproxy-format/tests/e2e.rs` 的 `cross_format_response_conversion_end_to_end`；`tests/format_protocol.rs` 的
`sample_chain_of_section_7_2_runs_end_to_end`、`retry_last_response_omitted_after_chain_and_connect_failures`；
`tests/history_integration.rs` 的 `forwarded_requests_are_recorded_as_they_stream`；`tests/format_protocol.rs` 的
`forward_stream_can_open_before_the_client_finishes_its_upload`、`forward_vote_on_either_side_of_commitment`、
`forward_disconnect_during_data_preserves_upstream_counts_before_notify` 与用手动时钟的心跳、notify 回归；
`tests/format_protocol.rs` 的 `client_disconnect_aborts_open_streams_on_their_own_workers`、
`stream_workers_do_not_count_toward_pool_max` 与停机限时的各个测试（另见 `src/transform/tests.rs`）；`src/proxy/decide.rs`；`tests/format_protocol.rs` 的 `large_upstream_body_reaches_decide_truncated`、
`decide_success_can_fail_a_200`；`src/transform/tests.rs` 的 `breaker_generation_retains_the_fault_after_recovery`；
`src/transform/pool.rs`、`src/proxy/keepalive.rs`，以及 `tests/format_protocol.rs` 里用真实 worker 的测试
`disconnected_format_request_releases_the_only_worker_without_heartbeat`、
`pending_heartbeat_does_not_delay_a_response_or_its_eof`、`program_terminal_bytes_stay_private_to_the_client`。

**Recheck when:** 进程或流的生命周期、留体的契约有变；官方角色改变协商或携带 state 的方式。下面更早的运行时记录讲的是旧信封，
不是 aproxy 现在的实现；独立二进制与发版、envelope 预发布版本号的决定仍然有效。见 [[config-settings-shape-0-2-0]] 与
[[release-engineering]]。

## 外部转换器（format）+ aproxy-format：设计决策留档

2026-09-23 定稿。功能：aProxy 支持把请求/响应交给外部 format 程序转换
（一行 JSON 信封 stdin/stdout 进出，类 OJ 判题机），另构建官方示例二进制
aproxy-format（协议转换 + key 轮换 + 多渠道聚合）。

## 用户拍板的决策（全部 2026-09-23）

1. **失败语义两侧不对称**：请求侧转换失败 → 502 不重试；
   响应侧失败 → 透传上游原始响应 + warn（响应已在手，可用性优先）。
   2026-10-04 澄清（WS-2，e60de76）：「不重试」不再称作「确定性失败」——错误按成因分类
   （Rejected/Protocol = format 输出本身的问题；Spawn/Io/WorkerDied/TimedOut = 进程层，常为瞬时），
   文案如实表述。池内唯一的重试是「复用的空闲 worker 在产出任何输出前就死了 → 换新 worker
   重做一次」，那是池状态问题，不改变本决策。
   **2026-10-11 用户改定（0.2.0 落地，见 [[0.2.0-direction]]）**：请求侧不再「一律 502 不重试」。format 不靠错误码
   表达失败（用户：「任何错误码都是必须重试的」），而是在回信里带约定的失败结构：标明是转换器的问题、`retry` 是否
   应重试、原因，可选附一份要回给客户端的完整响应（状态、头、体，由 format 按客户端协议生成）。aproxy 据此决定：
   应重试就进正常重试循环；不应重试就原样返回 format 给的响应，没给才回 aproxy 统一的终态错误。进程崩溃、超时、
   输出不合法这类发不出信号的故障一律按应重试处理。实现前本条仍描述现行为。2026-10-12 用户再定（计划 D-12）：单次故障
   仍按应重试，同一程序跨请求连续失败达到阈值就熔断——required 的程序让请求快速失败，`required = false` 的跳过。
   同日用户定：aproxy-format 改为官方单元合集，`aproxy-format <角色>` 每个子命令只做一件事（convert、keys、route、policy、
   adaptive…），理由是性能与稳定性（单进程在高频下会阻塞）；并按请求在「仅转发」与「无限重试」之间切换，判断与暂存
   都在 format 里，aproxy 只给 mode 覆盖、请求内升级、完成通知与请求体摘要。细节在计划 W2c。
2. **二进制 body 走 body_b64**（base64 进信封），不拒绝不透传。
3. **配置仅 toml 层**：无 settings.json 全局默认层、无 CLI 旗标（转换是
   场景特定功能）。
4. **forward_only 与转换器互斥**（validate 启动拦截——forward_only 不缓冲
   请求体，转换器需要全量 body）。
5. **命名**：crate/bin = aproxy-format；信封契约 crate = aproxy-envelope；
   npm = @meowo/aproxy-format。
6. **crate 形态**：Cargo workspace 三成员（依赖树与体积隔离——aproxy 本体
   不受影响是硬要求；单 crate 双 [[bin]] 会让 switchyard 拉进 aproxy 编译
   闭包，直接排除）。
7. **aproxy-format 单独发 Release**：format-v* tag 触发独立 workflow
   （release-format.yml），11 变体同款矩阵；版本独立于 aproxy alpha 线
   （示例程序稳定后几乎不更新）；下载落 ~/.aproxy/bin/；npm 完整平权双包组。
8. **持续模式 = 进程池 + while 串行**（用户定调「OJ 多轮测试」）：每 worker
   一次处理一个请求、输入输出有序、无多路复用；并发靠池扩容；转换耗时
   极低（改 JSON 结构）所以小池撑高并发。

## 关键技术决策（实现期定）

- **worker 回收主机制 = stdin EOF**：实例任何形态退出 → OS 关管道 → format
  按协议义务自行 exit（覆盖 server.rs graceful 后 process::exit 跳过 Drop
  的路径）；kill_on_drop 兜底挂死 worker。对偶约束写进 skill（format 的
  while 循环遇 EOF 必须退出——铁律）。
- **Worker.stdout 必须用同一个 BufReader**（存进 Worker 结构）：每次 convert
  新建 BufReader 会把内部缓冲残留的下一行丢掉——致命 bug 结构上根除。
- **stdout 同步不变量**（2026-10-04，WS-2 修复跨请求串包）：信封协议没有请求序号，第 N 行
  只能靠「一请求恰一行、按序」对应第 N 个请求。worker 只有在输出被确认为一行合法信封、
  且其后无残留时才归还空闲表；归还与取出时各做一次非阻塞探测（probe_stdout），发现多余
  输出/已关闭即剔除。残余微秒级窗口需「信封带请求序号由 format 回显」根治，属 0.1.x 议题。
- **空闲回收用单 reaper 任务扫描**（sleep(min(idle/2,5s))），不用每 worker
  sleep 竞速——无任务爆炸与取消簿记。
- **reaper 惰性启动**（首次 convert 时）：AppState::new 可能不在 tokio
  上下文，直接 spawn 会 panic。
- **多值头仅保留首值 + warn**：set-cookie 逗号合并不合法、拒绝转换代价失衡；
  LLM API 请求侧无多值头。
- **响应侧转换前先解码压缩体**（decode::for_inspection，判定同款），输出
  强制剔除 content-length/content-encoding（字节已变换，旧声明必失真）。
- **响应信封携带 url（请求侧最终上游地址）**：多渠道聚合按它反查渠道表——
  request/response 转换器是不同进程，无共享状态，信封 url 是两侧对齐的
  唯一线索（设计铁律，写进 skill）。
- **聚合状态（轮换计数）在 worker 进程内存**：persistent 专属；spawn 退化
  为恒首 key（文档明示聚合必须 persistent）。worker_id（池槽位）进信封供
  format 做起始偏移防轮换不均。
- **switchyard-translation 0.3.0**（用户指定，已核实存在活跃：sans-I/O、
  依赖轻、WireFormat={OpenAiChat,AnthropicMessages,OpenAiResponses}、
  decode/encode_request + decode/encode_aggregated_response + decode/
  encode_stream）。**无 detect API**——自动检测是自研启发式（aproxy-format
  的 detect.rs，单测钉死）。
- **版本对齐**：`.github/scripts/align-version.py` 的 lock 正则 `name = "aproxy"\r?\n
  version =` 对 `name = "aproxy-format"` 不匹配（引号后是 `-` 不是换行）。2026-10-13 起它把
  aproxy、aproxy-desktop、aproxy-envelope 一起对齐成 tag 版本（envelope 见下文「信封 crate 的
  版本」），aproxy-format 的版本线照旧独立，脚本只改它对 envelope 的要求。
- **npm skill 包形态变更**（alpha.17 起）：主包 skills/aproxy-cli.zip 单包
  → skills/aproxy-skills.zip 多 skill 总包。旧二进制的 npmpkg.rs 找不到新
  inner → skill 支线失败（非强制不影响安装），舰队收敛到新版本后自愈。
- **install_skill_dir 泛化**为遍历 staging 顶层目录逐个落位（返回落位名单）；
  crates.rs 的 add_skill_tree 前缀参数化；release.yml skills job 泛化为
  for 循环遍历 .claude/skills/*/。

## 测试

- 跨平台假 format：examples/format-echo.rs（echo/upper/error/exit1/sleep/
  rotate/rewrite，以及 2026-10-04 新增的 banner/multiline/late-stray/die-idle/oneshot
  ——用于钉死串包与死 worker 重试）——不用系统 python（Windows runner python3 是
  Store stub）。干净 target 下 `--lib`/`--test` 单跑不会编译 examples，需先
  `cargo build --example format-echo`。
- tests/transform_integration.rs 22 项（spawn/persistent × 两方向、url 改写、轮换、失败
  语义、超时、b64、大 body 磁盘、互斥、保活透传、串包与死 worker 回归）。

## 遗留

- 响应侧集成测试挂起问题（见 TODO，工具链 1.96.0→1.98.1 重装后复跑定位）。
- 响应侧大 body 转换内存峰值 2-3× spool_limit（文档明示；不做流式转换）。
- auto 模式（2026-10-04 起）只放行「客户端协议 = 渠道协议」：跨协议请求在请求侧以 error 行
  拒绝（aproxy 回 502、不发上游、不计费），提示显式声明 client_format；该修复随 aproxy-format
  新版本（format-v0.1.1 或之后）生效，需单独发 format 版本。

## 信封 crate 的版本（2026-10-06 定，2026-10-13 改）

- **现行（2026-12-15 核实）**：0.2.0 正式版之后，aproxy-envelope 与 aproxy-ipc 仍由主线的
  `.github/scripts/align-version.py` 对齐；根包用 `=` 钉住，aproxy-format 用同号的 caret 要求。
  `format-v*` 只对齐 aproxy-format 自己，不按其独立版本号选择共享 crate。
- **Why:** 正式版号一经发布就永久占用。仓库里 envelope 原是 0.2.0（677f671 升的），照旧不对齐的话，
  alpha.1 会把 0.2.0 发出去，配的却是 W2 之前的接口，而 W2 还要加 `#[non_exhaustive]`、改类型
  （W2 设计稿 §10.13、审查 RT-06；主代理 2026-10-13 定）。
- **How to apply:** 预发布期间改信封的公开 API 不必再手动升版本，每个 alpha 都带一个新的 envelope 预发布版。
  正式版之后若改回独立的版本线，2026-10-06 的教训又成立：plan-crates 按「版本已存在即跳过」，改了公开 API
  却不升版本，主线会跳过 envelope、照常发布 aproxy，crates.io 上的 aproxy 依赖旧 envelope，
  `cargo install aproxy` 编译失败。发 format 前先核实共享版本已经发布且接口匹配，不要让独立工作流意外首发开发版本。
- **Evidence:** align-version.py 与三个 Cargo.toml 的依赖行；2026-10-13 在临时 worktree 里用 0.2.0-alpha.1
  跑对齐脚本，`cargo metadata --locked` 通过、`cargo package -p aproxy-envelope` 打出 0.2.0-alpha.1。
  2026-12-15，`cargo publish --dry-run --locked --allow-dirty -p aproxy-format` 从 registry 下载这两个
  0.2.1-alpha.1 依赖，成功编译 aproxy-format 0.2.0。
  **Recheck when:** 发布流程改变共享 crate 的对齐方式。

## 跨阶段扩展：心跳、stage/state、every_attempt（2026-10-06）

用户 2026-10-06 要求心跳可自定义、format 继续扩展、深入想清哪些决策点能交给 format。落地与取舍
（设计推敲过程见 git 历史里的 `.agents/plan/heartbeat-format-extension.md`，最后版本在删除它的提交之前）：

- 静态心跳 `keepalive_heartbeat` 只在 toml 层（协议相关、按实例）；校验规则 `config::heartbeat_problem`
  保证回放开始时客户端的 SSE 解析器停在事件边界，否则心跳会和第一个回放事件拼在一起。
- 信封加 `stage`（字符串，不用枚举：旧 format 遇到新阶段名照样能解析）、`request_id`、不透明 `state`
  （回信带上即替换，缺省 = 不变）。请求/心跳/响应转换器是不同进程，跨阶段状态只能经 aProxy 转交。
- `heartbeat_transform`：每拍 spawn 独立任务（drive 返回时会 drop 在途 future，persistent worker 被
  中途 drop 会被剔除）；上一拍没回来就发固定心跳（`in_flight`）；回放闸门 `replay_gate` 保证心跳不插进
  回放事件中间；回放开始后才回来的心跳丢弃。
- `[request_transform] every_attempt`：每次重试前用客户端原始请求再转换一次（`stage = "retry"` +
  `retry {attempt, status, error}`）。做成请求转换的开关而不是独立的 `retry_transform`：同一个程序处理
  两个阶段，官方 aproxy-format 按 `method` 区分请求/响应，零改动就会在每次重试换下一个 key。这次转换
  失败只沿用上一次的请求、不终止请求。
- 评估后**不做**的决策点：重试判定（format 能让请求停止重试 = 核心承诺取决于外部程序；确定性失败已有
  bounded_retry_paths）；按请求决定是否保活（唯一需求是 Gemini，用户定「gemini 不管」）；终态 error 事件
  渲染（极少发生，真需要时用静态模板，不为它拉起 format 进程）。
- 这些字段（stage/request_id/state/heartbeat/retry）随信封的 0.2.0 预发布版发布，版本规则见上文「信封
  crate 的版本」。
