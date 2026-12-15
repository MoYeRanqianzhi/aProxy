//! 尝试循环：一个请求从请求转换、逐次发往上游、判定，到把结果交给客户端的全过程。
//!
//! 只有一个循环（[`run_attempts`]），两种「出口」（[`Responder`]）决定结果怎样交给客户端：
//! - [`Responder::Buffered`]（不保活）：拿到可交付的结果之前不向客户端写任何字节，成功后一次性
//!   保真回放。客户端断开时 hyper drop 掉整个 handler future（连同在途的上游请求），这里不用
//!   自己感知（计费保护的第 3 层）。
//! - [`Responder::Keepalive`]：经提交点三态机交付（见 keepalive 模块）。等待期间按节拍发心跳，
//!   一个间隔内没有可提交的结果就先提交骨架头；客户端断开即返回。
//!
//! 每次尝试的结果由 [`classify`] 归成一种 [`Outcome`]——成功、重试、受限路径用尽、两种确定性的
//! 本地失败——各出口按 Outcome 收场。判定与「最近错误」的文案因此只有一份。

use super::*;
use crate::config::file::Stage;
use crate::history::{Phase, Recorder, SentHead};
use std::pin::{Pin, pin};

/// 从 forward_once 的完整响应里拆出、要交付给客户端的一份上游响应。
pub(super) struct UpstreamResponse {
    pub(super) status: StatusCode,
    /// 已过滤 hop-by-hop 的待透传头
    pub(super) headers: HeaderMap,
    /// 原始 reqwest 头：流式嗅探用
    pub(super) raw_headers: reqwest::header::HeaderMap,
    pub(super) body: SpooledBody,
}

/// 一次尝试的判定结果。
pub(super) enum Outcome {
    /// 可以交付：成功的上游响应
    Deliver(UpstreamResponse),
    /// 需要重试。`failure` 是这次没成功的原因，记进实例的「最近错误」（status 与界面里
    /// 看得到）。`rule` 是让它接着重试的那条重试规则的序号（从 1 起）：命中了规则、还没到它
    /// 给的次数，或者命中的是豁免；没有规则命中（按默认无限重试）时为 None。
    /// `response_bytes` 是这次尝试从上游收到的响应体字节数
    Retry {
        failure: AttemptFailure,
        rule: Option<usize>,
        response_bytes: u64,
        /// 有响应的失败也可被 decide 选择原样返回。
        response: Option<UpstreamResponse>,
        /// 实体没读完时，供 decide 和 retry 观察的头；不能冒充完整响应。
        partial_head: Option<Box<(StatusCode, HeaderMap)>>,
    },
    /// 一条重试规则给的尝试次数用完了：不再重试，交付这次失败的响应——客户端拿到真实的
    /// 404 自行处理，好过永远等不到终态（compact 事故，见记忆 bounded-retry-paths）。
    /// `rule` 为命中规则的序号（从 1 起）；None 表示本请求的覆盖给出了上限。
    Exhausted {
        response: UpstreamResponse,
        failure: AttemptFailure,
        rule: Option<usize>,
    },
    /// 上游响应体超出 spool 上限：确定性失败，重试无意义
    TooLarge,
    /// 本地磁盘缓存读写失败：确定性失败。带着出问题的是哪一步与原因
    SpoolFailed(StorageOp, String),
}

/// 先由 `needs_retry_response` 判定失败（状态码、错误体、流内错误事件），再决定
/// 重试上限。只有确实要看正文的规则才进入等待；此时照常保活，客户端离开返回 None。
///
/// 规则只封顶「上游有响应」的失败：网络错误是真正的瞬时类，仍然无限重试，而且它没有响应
/// 可供交付。第一条全部条件匹配的规则生效：第 N 次尝试失败且 N ≥ 它的 `max_attempts` 就停；
/// `max_attempts = 0` 的规则是豁免——它命中了，排在后面的规则就不再看，照常重试。
async fn classify(
    attempt: u32,
    result: ForwardResult,
    rules: &[(usize, &CompiledRetryRule)],
    override_max: Option<u32>,
    secrets: &aproxy_ipc::redact::Secrets,
    r: &mut Responder,
) -> Option<Outcome> {
    Some(match result {
        ForwardResult::NetworkError(failure, partial_head) => Outcome::Retry {
            partial_head,
            response_bytes: failure.received_bytes(),
            response: None,
            failure,
            rule: None,
        },
        ForwardResult::TooLarge => Outcome::TooLarge,
        ForwardResult::SpoolFailed(op, e) => Outcome::SpoolFailed(op, e),
        ForwardResult::Response {
            status,
            headers,
            raw_headers,
            body,
            disk_scan,
        } => {
            let failed =
                needs_retry_response(attempt, &status, &raw_headers, &body, &disk_scan, secrets);
            let response = UpstreamResponse {
                status,
                headers,
                raw_headers,
                body,
            };
            if !failed {
                return Some(Outcome::Deliver(response));
            }
            let failure = AttemptFailure::response(status);
            let limit = if let Some(max) = override_max {
                Some((None, max))
            } else {
                // 路径已按原始请求预筛。只在第一个状态候选需要正文时才离开同步路径，
                // 否则即使后面还有正文规则，也不会为它读盘、解码或提交保活头。
                let first = rules
                    .iter()
                    .position(|(_, rule)| rule.matches_status(status));
                match first.map(|i| &rules[i..]) {
                    None => None,
                    Some([(i, rule), ..]) if rule.body.is_none() => {
                        Some((Some(*i), rule.max_attempts))
                    }
                    Some(candidates) => {
                        let check = match_retry_body(&response, candidates);
                        // 2xx 非 SSE 可能按上限直接透传真实 JSON。决定下一次尝试之前，
                        // 不能因为等待匹配就把上游读体时暂缓的心跳提交成 SSE。
                        let preserve = status.is_success() && !is_event_stream(&response.headers);
                        r.wait_after_head(pin!(check), preserve, "retry body")
                            .await?
                            .map(|(i, max)| (Some(i), max))
                    }
                }
            };
            match limit {
                Some((rule, max)) if max > 0 && attempt >= max => Outcome::Exhausted {
                    response,
                    failure,
                    rule,
                },
                // 进入下一轮时 body 随 response 一起 Drop：磁盘临时文件删除
                matched => Outcome::Retry {
                    failure,
                    rule: matched.and_then(|(rule, _)| rule),
                    // 这次尝试收到了完整的响应体，只是内容算失败
                    response_bytes: response.body.len(),
                    response: Some(response),
                    partial_head: None,
                },
            }
        }
    })
}

/// 尝试循环的出口：结果怎样交给客户端（见模块文档）。
pub(super) enum Responder {
    Buffered {
        /// 循环交出的响应；每条出口路径都会设上（Buffered 不会因客户端断开提前返回）
        out: Option<Response>,
    },
    Keepalive {
        sink: KeepaliveSink,
        /// 整个请求共用一个节拍：既是「一个间隔内仍无可提交的结果就提交骨架」的计时器，
        /// 也是提交后的心跳节拍
        ticker: Option<tokio::time::Interval>,
        /// 上游真实的 SSE 响应头能不能先行提交：转换能改头，决定也可能否决整次响应。
        real_head_allowed: bool,
    },
}

/// 保活出口等待上游响应头时用的通知（status 与已过滤的头）
type HeadTx = tokio::sync::oneshot::Sender<(StatusCode, HeaderMap)>;
type HeadRx = tokio::sync::oneshot::Receiver<(StatusCode, HeaderMap)>;

impl Responder {
    pub(super) fn buffered() -> Self {
        Self::Buffered { out: None }
    }

    /// 保活出口：`resp_tx` 是 handler 正在等的 oneshot。首个 tick 在请求开始一个间隔之后；
    /// 被长回放、慢客户端耽搁后不补发积压的 tick（Delay）。
    pub(super) fn keepalive(
        state: &AppState,
        resp_tx: tokio::sync::oneshot::Sender<Response>,
        rec: Recorder,
        enabled: bool,
    ) -> Self {
        let interval = state.config.keepalive_interval();
        Self::Keepalive {
            sink: KeepaliveSink::Pending {
                resp_tx: Some(resp_tx),
                skeleton_due: false,
                beat: Heartbeat {
                    fixed: Bytes::copy_from_slice(state.config.keepalive_heartbeat()),
                    dynamic: None,
                    stream_commit: state.has_format(Stage::Stream).then(Default::default),
                    rec,
                },
            },
            ticker: enabled.then(|| Self::ticker(interval)),
            // 不能用某个旧 worker 的 hello 排除成功咨询：其他会话可以在上游体到齐前重新握手。
            real_head_allowed: !state.has_format(Stage::Response)
                && !state.has_format(Stage::Decide)
                && !state.has_format(Stage::Stream),
        }
    }

    /// 从改变间隔的时刻重新计时，不把之前累积的心跳挤在一起。
    fn ticker(interval: Duration) -> tokio::time::Interval {
        let mut t = tokio::time::interval_at(tokio::time::Instant::now() + interval, interval);
        t.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        t
    }

    /// 每层回信到达后、处理下一层之前更新未提交的出口；已提交的流不能再换帧格式。
    pub(super) fn configure_beats(&mut self, cfg: &Config, accept: bool, body_stream: bool) {
        let Self::Keepalive {
            sink: KeepaliveSink::Pending {
                beat, skeleton_due, ..
            },
            ticker,
            ..
        } = self
        else {
            return;
        };
        let triggered = match cfg.keepalive_trigger.as_deref() {
            Some("always") => true,
            Some("accept") => accept,
            Some("body_stream") => body_stream,
            _ => accept || body_stream,
        };
        let interval = cfg.keepalive_interval();
        let enabled = !cfg.forward_only_enabled() && triggered && !interval.is_zero();
        if ticker.as_ref().map(|t| t.period()) != enabled.then_some(interval) {
            *ticker = enabled.then(|| Self::ticker(interval));
            *skeleton_due = false;
            beat.rec.set_keepalive(enabled);
        }
        beat.fixed = Bytes::copy_from_slice(cfg.keepalive_heartbeat());
    }

    /// 已经向客户端提交了响应头（只有保活出口会提交）：此后 status 与响应头不能再改，
    /// 只能往 SSE 体里写
    pub(super) fn is_committed(&self) -> bool {
        match self {
            Self::Buffered { .. } => false,
            Self::Keepalive { sink, .. } => sink.is_committed(),
        }
    }

    /// 等 `fut` 完成。None = 客户端已断开（只有保活出口会感知到；结束等待就丢弃操作，
    /// 关闭在途的上游连接）。保活出口在等待期间照常心跳或提交骨架头；`head_rx` 是本次尝试的
    /// 响应头通知，见 [`Responder::head_channel`]。
    ///
    /// 在创建操作的地方用 `pin!`，整个等待链只传指针。若进了 async fn 才固定，状态机既要
    /// 容纳传进来的大 future，又要给固定后的它留位置；最大的分支会撑大每个请求，包括没走
    /// 该分支的。逐层按值传还会让调试构建的 poll 栈帧叠到 Windows 的 1 MiB 主线程栈之外。
    pub(super) async fn wait<F: std::future::Future>(
        &mut self,
        fut: Pin<&mut F>,
        head_rx: Option<HeadRx>,
        during: &str,
    ) -> Option<F::Output> {
        match self {
            Self::Buffered { .. } => Some(fut.await),
            Self::Keepalive {
                sink,
                ticker,
                real_head_allowed,
            } => match ticker {
                Some(ticker) => drive(sink, ticker, fut, head_rx, *real_head_allowed, during).await,
                None => tokio::select! {result=fut => Some(result), _=sink.client_gone() => None},
            },
        }
    }

    /// 已确认的非 SSE 成功保留原媒体类型直到被否决。暂停的是提交而非断开检测；
    /// 积欠的骨架心跳保留给可能发生的下一次尝试，而不是写进这个响应。
    async fn wait_after_head<F: std::future::Future>(
        &mut self,
        fut: Pin<&mut F>,
        preserve_non_sse: bool,
        during: &str,
    ) -> Option<F::Output> {
        // 两条分支都借用同一份操作，尤其不要把整个转换 future 再按值传进 wait。
        if preserve_non_sse
            && let Self::Keepalive { sink, .. } = self
            && !sink.is_committed()
        {
            tokio::select! {result=fut => Some(result), _=sink.client_gone() => None}
        } else {
            self.wait(fut, None, during).await
        }
    }

    /// 本次尝试要不要上游响应头的通知：保活出口在提交之前要（可提交的上游真实头先行提交、
    /// 「2xx 非 SSE」暂停骨架提交，见 drive），其余情况不要
    fn head_channel(&self) -> (Option<HeadTx>, Option<HeadRx>) {
        match self {
            Self::Keepalive {
                sink,
                ticker: Some(_),
                ..
            } if !sink.is_committed() => {
                let (tx, rx) = tokio::sync::oneshot::channel();
                (Some(tx), Some(rx))
            }
            _ => (None, None),
        }
    }

    /// 只有当前还在发送保活心跳时才覆盖上游编码；层间视图与实际发送使用同一判定。
    pub(super) fn needs_identity_encoding(&self) -> bool {
        matches!(
            self,
            Self::Keepalive {
                ticker: Some(_),
                ..
            }
        )
    }

    /// 发往上游的请求头的出口要求：保活出口会往响应体里插心跳注释，只有未压缩的体才能这样
    /// 插（往 gzip / br 流里插明文，客户端解压必坏），所以要求上游以 identity 编码回应。客户端
    /// 照旧拿到合法响应（未压缩永远是可接受的编码），代价只是上游到本机这一段多传些字节。
    /// 放在请求转换之后，覆盖 format 可能写入的同名头（override_headers 里配的同名头也被覆盖，
    /// 启动时 server.rs 会 warn 一次）。
    fn prepare_upstream_headers(&self, headers: &mut HeaderMap) {
        if self.needs_identity_encoding() {
            headers.insert(
                http::header::ACCEPT_ENCODING,
                HeaderValue::from_static("identity"),
            );
        }
    }

    /// 配置了心跳转换时，保活出口改由心跳转换器逐拍生成心跳（请求转换完成之后才有它要的请求）
    fn arm_dynamic_heartbeat(&mut self, state: &AppState, req: &OutboundRequest) {
        if let Self::Keepalive { sink, .. } = self
            && state.has_format(Stage::Heartbeat)
        {
            sink.arm_dynamic_heartbeat(Arc::new(DynamicHeartbeat {
                pools: state.formats.clone(),
                ctx: req.ctx.as_ref().expect("format context").clone(),
                last: Default::default(),
                seq: Default::default(),
                attempt: Default::default(),
                pending: Default::default(),
                warned: Default::default(),
            }));
        }
    }

    /// 告诉动态心跳当前是第几次上游尝试
    fn note_attempt(&self, attempt: u32) {
        if let Self::Keepalive { sink, .. } = self {
            sink.note_attempt(attempt);
        }
    }

    /// 尚未提交时交出完整响应（保活出口：客户端已断开时随之丢弃）
    pub(super) fn respond(&mut self, resp: Response) {
        match self {
            Self::Buffered { out } => *out = Some(resp),
            Self::Keepalive { sink, .. } => sink.respond(resp),
        }
    }

    /// 只有成功读到回放体时才交出上游响应及其放弃码；本地读盘失败有自己的错误响应。
    pub(super) fn respond_replay(
        &mut self,
        result: Result<Response, Terminal>,
        trace: &RequestTrace,
        give_up: Option<&str>,
    ) {
        let response = match result {
            Ok(mut response) => {
                if let Some(code) = give_up {
                    mark_given_up(response.headers_mut(), code, trace);
                }
                response
            }
            Err(t) => t.into_response(trace),
        };
        self.respond(response);
    }

    /// 往已提交的响应体里写一块。false = 客户端已断开
    pub(super) async fn send(&mut self, chunk: Result<Bytes, std::io::Error>) -> bool {
        match self {
            Self::Buffered { .. } => false,
            Self::Keepalive { sink, .. } => sink.send(chunk).await,
        }
    }

    /// 终态：尚未提交 → JSON 错误响应；已提交 → SSE 终态 error 事件（状态行已发出、不可
    /// 再改，客户端借此明确知道代理放弃了这条请求，而不是永远等下去）。两者是同一个 JSON
    pub(super) async fn finish(&mut self, terminal: Terminal, trace: &RequestTrace) {
        if self.is_committed() {
            self.send(Ok(terminal.sse_event(trace))).await;
        } else {
            self.respond(terminal.into_response(trace));
        }
    }

    pub(super) fn log_client_gone(&self, during: &str) {
        if let Self::Keepalive { sink, .. } = self {
            sink.log_client_gone(during);
        }
    }

    /// 不保活出口交出的响应。每条出口路径都会设上；万一漏了，给客户端一个明确的 500，
    /// 而不是让连接悬空
    pub(super) fn into_response(self, trace: &RequestTrace) -> Response {
        match self {
            Self::Buffered { out: Some(resp) } => resp,
            _ => {
                tracing::error!(code = %"internal", "attempt loop ended without a response");
                Terminal::internal("the attempt loop ended without a response").into_response(trace)
            }
        }
    }
}

/// 把要发往上游的请求行与头交给请求历史，返回入库的那一份（发出的请求不变时，各次尝试
/// 共用它）。只留真正发出去的头：逐跳头在发送时会被剥掉。
pub(super) fn sent_head(rec: &Recorder, req: &OutboundRequest) -> Option<Arc<SentHead>> {
    rec.sent_head(
        req.method.as_str(),
        &req.target_url,
        req.headers
            .iter()
            .filter(|(name, _)| !is_hop_header(name.as_str()))
            .map(|(name, value)| (name.as_str(), value.as_bytes())),
    )
}

/// 在请求历史里记下第 `attempt` 次尝试开始。`same_body` 为假（这次发出的体与上一次不同）
/// 时把体也交过去：内存里的整块交，不拷贝；落盘的在阻塞线程池里读。
pub(super) fn record_try(
    rec: &Recorder,
    attempt: u32,
    sent: Option<&Arc<SentHead>>,
    same_body: bool,
    req: &OutboundRequest,
) {
    let raw = request_encoding(&req.headers, req.ctx.is_some());
    let encoding = request_history_encoding(raw.as_deref(), req.ctx.is_some());
    let Some(mut history) = rec.try_started(attempt, sent, same_body, encoding) else {
        return;
    };
    match req.sent_body() {
        RequestBody::Memory(bytes) => history.feed(bytes),
        RequestBody::Disk { path, .. } => {
            // 现在就把文件打开：请求结束时它会被删掉，已经打开的句柄照样读得完
            let Ok(mut file) = std::fs::File::open(path) else {
                return;
            };
            tokio::task::spawn_blocking(move || {
                use std::io::Read as _;
                while history.is_live() {
                    let mut block = vec![0u8; 64 * 1024];
                    match file.read(&mut block) {
                        Ok(n) if n > 0 => {
                            block.truncate(n);
                            history.feed(&Bytes::from(block));
                        }
                        _ => break,
                    }
                }
            });
        }
    }
}

/// 请求方向的终态不依赖交付方式；保活已提交时发事件，否则保留程序的状态、头和正文。
pub(super) async fn finish_chain_stop(
    state: &AppState,
    r: &mut Responder,
    trace: &RequestTrace,
    req: &OutboundRequest,
    attempt: u32,
    client_head: bool,
    stop: (Terminal, Option<ProgramResponse>),
) {
    let (t, custom) = stop;
    let rec = &trace.rec;
    t.record_in(&state.stats);
    record_try(rec, attempt, None, true, req);
    rec.try_ended(attempt, 0, Some(t.for_history()));
    if let Some((response, mut headers)) = custom {
        rec.settle(crate::history::Outcome::FormatResponse, Some(t.code()));
        let bytes = Bytes::from(response.body.into_bytes().unwrap_or_default());
        if r.is_committed() {
            decide::committed_terminal(
                state,
                r,
                trace,
                attempt,
                t,
                &headers,
                SpooledBody::Memory(bytes),
            )
            .await;
        } else if let Ok(status) = StatusCode::from_u16(response.status) {
            mark_given_up(&mut headers, t.code(), trace);
            if delivers_body(client_head, status) {
                rec.response_bytes(bytes.len() as u64);
            }
            r.respond(build_response(status, headers, bytes));
        }
    } else {
        r.finish(t, trace).await;
    }
}

/// 收集还没给出结果就被丢弃时，保留已读的字节；客户端取消不算上游故障。
struct GatherAttempt<'a> {
    rec: &'a Recorder,
    attempt: u32,
    received: u64,
    finished: bool,
}

impl Drop for GatherAttempt<'_> {
    fn drop(&mut self) {
        if !self.finished {
            self.rec.try_ended(self.attempt, self.received, None);
        }
    }
}

/// 一个请求的全部尝试：请求转换 → 逐次发往上游并判定 → 按出口收场。返回时结果已交给
/// `r`（不保活出口取 [`Responder::into_response`]），或客户端已断开。`trace` 是这个请求的
/// 标识与尝试计数，终态的错误体要带。
///
/// 请求转换也经 `r.wait` 驱动：保活出口里它同样处在心跳节拍内——format 慢（timeout_secs = 0
/// 时没有上界）时客户端照样在一个间隔后收到骨架头与心跳，而不是在拿到任何字节之前干等。
pub(super) async fn run_attempts(
    state: &AppState,
    req: OutboundRequest,
    mut pending: Option<ClientUpload>,
    path_and_query: &str,
    max_spool_bytes: usize,
    r: &mut Responder,
    mut trace: RequestTrace,
) {
    // 规则对客户端的原始路径判定（在请求转换之前）：哪些端点受限是用户按客户端发出的
    // 请求写的，format 改写 URL 不影响它
    let rules = state.retry_rules_for(path_and_query);
    let rec = trace.rec.clone();
    let client_head = req.method == http::Method::HEAD;
    let mut req = req;
    let needs_chain = state.has_format(Stage::Request) || state.has_format(Stage::Retry);
    let mut local = (needs_chain || state.has_format(Stage::Decide)).then(|| state.clone());
    let mut chain = if needs_chain {
        Some(RequestChain::new(&req))
    } else {
        None
    };
    r.arm_dynamic_heartbeat(state, &req);
    r.prepare_upstream_headers(&mut req.headers);
    log_proxied_request(&state.history, &req.method, path_and_query, &req.target_url);
    let mut sent = sent_head(&rec, &req);
    let mut same_body = request_encoding(&req.headers, req.ctx.is_some()).as_deref()
        == req.client_encoding.as_ref();
    let started = trace.decide_started;
    let mut upgrade = false;
    let mut next_delay = None;
    let mut reroute = true;
    let mut attempt: u32 = 0;
    // 「重试中」的计数守卫：第二次尝试开始时拿到，交付之前放掉；别的出口随函数返回丢弃
    let mut retrying: Option<crate::daemon::Counted> = None;
    loop {
        if std::mem::take(&mut upgrade) {
            let cfg = Arc::make_mut(
                &mut local
                    .as_mut()
                    .expect("decide has request-local config")
                    .config,
            );
            cfg.forward_only = Some(false);
            if let Some(chain) = &mut chain {
                chain.delivery_chosen = true;
            }
            rec.set_delivery(false, true);
            state
                .stats
                .upgraded_total
                .fetch_add(1, AtomicOrdering::Relaxed);
            r.configure_beats(cfg, req.client_accept, req.body_stream.unwrap_or(false));
        }
        attempt += 1;
        r.note_attempt(attempt);
        if attempt > 1 {
            // 每轮重试刷新活动时间戳：last_activity_secs 的语义是「最近一次收到请求或仍在
            // 处理」——长退避可能超过 idle_timeout_secs，不刷新的话无限重试中的实例会被
            // stop idle / status --idle 误判为闲置并强退，恰恰杀掉最需要「不中断」保障的
            // 实例（M1）。放在重试轮开头而非退避之后：退避等待期间的实例也视为活跃。
            state.touch_activity();
            state.stats.note_retry();
            // 从第二次尝试起算「重试中」，直到交付或放弃
            if retrying.is_none() {
                retrying = Some(state.stats.begin_retrying());
            }
            let delay = next_delay.take().unwrap_or_else(|| {
                retry::delay_for_attempt(
                    attempt - 1,
                    local
                        .as_ref()
                        .unwrap_or(state)
                        .config
                        .max_retry_backoff_secs,
                )
            });
            rec.backoff(delay);
            if delay.is_zero() {
                tracing::warn!(attempt, "Retrying immediately");
                // 进程池关闭后取位可立即失败；零退避的连续失败也要把执行机会还给停机与断连任务。
                tokio::task::consume_budget().await;
            } else {
                tracing::warn!(attempt, delay_ms = delay.as_millis() as u64, "Retry delay");
                if r.wait(pin!(tokio::time::sleep(delay)), None, "Waiting for backoff")
                    .await
                    .is_none()
                {
                    return;
                }
                rec.finish_backoff();
            }
        }

        let mut failed = None;
        if reroute && let (Some(c), Some(local)) = (chain.as_mut(), local.as_mut()) {
            rec.phase(Phase::Transforming);
            match c.run(local, &mut req, attempt, r, &mut pending).await {
                Err(ChainError::Disconnected) => return,
                Ok(changed) => {
                    r.prepare_upstream_headers(&mut req.headers);
                    sent = sent_head(&rec, &req);
                    same_body = !changed;
                }
                Err(ChainError::Retry(f)) => failed = Some(f),
                Err(ChainError::Stop(stop)) => {
                    finish_chain_stop(state, r, &trace, &req, attempt, client_head, *stop).await;
                    return;
                }
            }
        }
        let state = local.as_ref().unwrap_or(state);
        let forward = state.config.forward_only_enabled();
        // 改为 retry 后必须保留原体；程序替换了正文时也要把客户端上传读完并检查容量。
        if (!forward || req.replacement.is_some())
            && let Some(upload) = pending.take()
        {
            let Some(result) = r
                .wait(
                    pin!(upload.buffer(state, &mut req, &rec)),
                    None,
                    "client upload",
                )
                .await
            else {
                return;
            };
            if let Err(t) = result {
                r.finish(t, &trace).await;
                return;
            }
            if let Some(c) = &mut chain {
                c.body_stream = req.body_stream;
            }
            r.configure_beats(
                &state.config,
                req.client_accept,
                req.body_stream.unwrap_or(false),
            );
            r.prepare_upstream_headers(&mut req.headers);
            sent = sent_head(&rec, &req);
        }
        if forward
            && failed.is_none()
            && let Some(upload) = pending.take()
        {
            trace.attempts += 1;
            let live = forward_only_proxy(
                state.clone(),
                &req.method,
                &req.target_url,
                &req.headers,
                upload,
                req.ctx.take(),
                &trace,
                attempt,
            );
            finish_forward(r, pin!(live), &trace).await;
            return;
        }
        record_try(
            &rec,
            attempt,
            if failed.is_none() {
                sent.as_ref()
            } else {
                None
            },
            same_body,
            &req,
        );
        same_body = true;
        let chain_failed = failed.is_some();
        let result = if let Some(f) = failed {
            ForwardResult::NetworkError(f, None)
        } else {
            trace.attempts += 1;
            let (head_tx, head_rx) = r.head_channel();
            let Some(head) = r
                .wait(
                    pin!(send_prepared(state, &req, &rec, attempt)),
                    None,
                    "upstream head",
                )
                .await
            else {
                return;
            };
            match head {
                Ok(resp)
                    if forward
                        && (!retry::is_retryable_status(resp.status().as_u16())
                            || started.is_none()) =>
                {
                    // 只在可能升级的响应链上设交接点。直通响应在交付前读错时直接返回终态。
                    let (tx, failure) = if started.is_some()
                        && resp.status().is_success()
                        && (state.has_format(Stage::Response) || state.has_format(Stage::Stream))
                    {
                        let (tx, rx) = tokio::sync::oneshot::channel();
                        (Some(tx), Some(rx))
                    } else {
                        (None, None)
                    };
                    // 外层 open 可以无限等待。整包层一旦报告上游中断，马上释放未交付的链；
                    // 若两边同时就绪，已经送达的错误仍先于响应头；交付之后则关闭这条回路。
                    let delivery = async {
                        let mut stream = pin!(forward_response(
                            state.clone(),
                            &req.method,
                            &req.target_url,
                            req.ctx.as_ref(),
                            &trace,
                            attempt,
                            resp,
                            tx,
                        ));
                        if let Some(mut rx) = failure {
                            tokio::select! {
                                biased;
                                outcome = &mut rx => if let Ok(f) = outcome { return Err(f); },
                                response = &mut stream => {
                                    rx.close();
                                    if let Ok(f) = rx.try_recv() { return Err(f); }
                                    return Ok(response);
                                }
                            }
                        }
                        Ok(stream.await)
                    };
                    let result = r.wait(pin!(delivery), None, "forward response").await;
                    match result {
                        None => return,
                        Some(Err(f)) => f,
                        Some(Ok(response)) => {
                            match response {
                                Ok(resp) => r.respond(resp),
                                Err(t) => r.finish(t, &trace).await,
                            }
                            return;
                        }
                    }
                }
                Ok(resp) => {
                    let mut progress = GatherAttempt {
                        rec: &rec,
                        attempt,
                        received: 0,
                        finished: false,
                    };
                    let gather = gather_response(
                        state,
                        resp,
                        max_spool_bytes,
                        head_tx,
                        &rec,
                        attempt,
                        &mut progress.received,
                    );
                    let Some(result) = r.wait(pin!(gather), head_rx, "upstream body").await else {
                        return;
                    };
                    progress.finished = true;
                    result
                }
                Err(f) => *f,
            }
        };
        let override_max = chain
            .as_ref()
            .and_then(|c| c.max_attempts)
            .filter(|_| !forward);
        let Some(mut outcome) = classify(
            attempt,
            result,
            if forward { &[] } else { &rules },
            override_max,
            state.history.secrets(),
            r,
        )
        .await
        else {
            return;
        };
        let mut voted_by = None;
        let mut explicit_reroute = None;
        reroute = true;
        if let Some(started) = started {
            // 投票可能一直等到客户端断开：已知事实先落到记录，不造一张还没投出的票。
            match &outcome {
                Outcome::Deliver(v) => rec.try_ended(attempt, v.body.len(), None),
                Outcome::Retry {
                    failure,
                    response_bytes,
                    ..
                } => rec.try_ended(attempt, *response_bytes, Some(failure.for_history())),
                Outcome::Exhausted {
                    response, failure, ..
                } => rec.try_ended(attempt, response.body.len(), Some(failure.for_history())),
                Outcome::TooLarge | Outcome::SpoolFailed(..) => (),
            }
            let query = decide::consult(state, &req, &outcome, attempt, started, override_max);
            let preserve_non_sse =
                matches!(&outcome, Outcome::Deliver(v) if !is_event_stream(&v.headers));
            let Some(votes) = r
                .wait_after_head(pin!(query), preserve_non_sse, "format decide")
                .await
            else {
                return;
            };
            let votes = match votes {
                Ok(v) => v,
                Err(t) => {
                    t.record_in(&state.stats);
                    r.finish(t, &trace).await;
                    return;
                }
            };
            explicit_reroute = votes.reroute;
            reroute = chain_failed || votes.reroute.unwrap_or(true);
            if let Some(verdict) = votes.decision {
                let (original, partial_head, previous, received) = match outcome {
                    Outcome::Retry {
                        response,
                        failure,
                        response_bytes,
                        partial_head,
                        ..
                    } => (response, partial_head, Some(failure), response_bytes),
                    Outcome::Exhausted {
                        response, failure, ..
                    } => {
                        let len = response.body.len();
                        (Some(response), None, Some(failure), len)
                    }
                    Outcome::Deliver(r) => {
                        let len = r.body.len();
                        (Some(r), None, None, len)
                    }
                    _ => unreachable!("local terminal outcomes are not submitted to decide"),
                };
                let name = match &verdict {
                    decide::Verdict::Stop { name, .. } | decide::Verdict::Retry { name, .. } => {
                        name
                    }
                };
                let by = format!("format:{name}");
                let retry = matches!(verdict, decide::Verdict::Retry { .. });
                if !retry
                    && previous.is_none()
                    && matches!(verdict, decide::Verdict::Stop { patch: None, .. })
                {
                    tracing::info!(
                        attempt,
                        by,
                        decision = "stop",
                        reason = "accepted the successful response",
                        "format decided attempt"
                    );
                    rec.decided_with_reroute(attempt, by, false, explicit_reroute);
                    outcome = Outcome::Deliver(original.expect("successful upstream response"));
                } else {
                    let failure = previous.unwrap_or_else(|| {
                        let mut f = AttemptFailure::new(
                            "format_decision",
                            super::failure_text::decision(aproxy_ipc::i18n::Lang::En, name),
                            serde_json::json!({"format":name}),
                        );
                        f.status = original.as_ref().map(|r| r.status.as_u16());
                        f
                    });
                    match verdict {
                        decide::Verdict::Retry { delay, .. } => {
                            upgrade = forward;
                            next_delay = delay;
                            voted_by = Some(by);
                            outcome = Outcome::Retry {
                                response: original,
                                partial_head,
                                failure,
                                rule: None,
                                response_bytes: received,
                            };
                        }
                        decide::Verdict::Stop { name, patch } => {
                            tracing::info!(attempt,by,decision="stop",code=failure.code,reason=%failure.message,"format decided attempt");
                            if forward && patch.is_none() {
                                finish_forward_failure(
                                    state,
                                    r,
                                    &trace,
                                    attempt,
                                    original,
                                    &failure,
                                    received,
                                    chain_failed,
                                    by,
                                    explicit_reroute,
                                )
                                .await;
                                return;
                            }
                            let terminal = Terminal::retry_stopped(&name, &failure);
                            rec.try_ended(attempt, received, Some(failure.for_history()));
                            rec.decided_with_reroute(attempt, by, false, explicit_reroute);
                            failure.record_in(&state.stats);
                            terminal.record_in(&state.stats);
                            decide::finish(
                                state,
                                r,
                                &trace,
                                attempt,
                                terminal,
                                original,
                                patch,
                                client_head,
                            )
                            .await;
                            return;
                        }
                    }
                }
            }
        }
        match outcome {
            Outcome::Retry {
                failure,
                rule,
                response_bytes,
                response,
                partial_head,
            } => {
                if forward && voted_by.is_none() {
                    finish_forward_failure(
                        state,
                        r,
                        &trace,
                        attempt,
                        response,
                        &failure,
                        response_bytes,
                        chain_failed,
                        "default".into(),
                        explicit_reroute,
                    )
                    .await;
                    return;
                }
                if chain.is_some() || state.has_format(Stage::Heartbeat) {
                    let mut f = aproxy_envelope::Failure::new(failure.code.into());
                    f.details = Some(failure.details.clone());
                    if let Some(c) = &mut chain {
                        c.last = Some(f.clone());
                        c.last_response = if reroute && state.has_format(Stage::Retry) {
                            // retry 观察上游原头；decide 所见的解码预览不改变长度或编码元数据。
                            response
                                .as_ref()
                                .map(|r| (r.status, &r.raw_headers))
                                .or_else(|| partial_head.as_deref().map(|(s, h)| (*s, h)))
                                .map(|(status, headers)| {
                                    let mut table = crate::transform::headers_to_btreemap(headers);
                                    if let Some(len) = headers
                                        .get(http::header::CONTENT_LENGTH)
                                        .and_then(|v| v.to_str().ok())
                                    {
                                        table.insert("content-length".into(), len.into());
                                    }
                                    aproxy_envelope::ResponseHead::new(status.as_u16(), table)
                                })
                        } else {
                            None
                        };
                    }
                    if let Responder::Keepalive { sink, .. } = r {
                        let beat = match sink {
                            KeepaliveSink::Committed { beat, .. }
                            | KeepaliveSink::Pending { beat, .. } => beat,
                        };
                        if let Some(d) = &beat.dynamic {
                            *d.last.lock().unwrap() = Some(f);
                        }
                    }
                }
                if voted_by.is_none()
                    && let Some(c) = &chain
                    && c.max_attempts.is_some_and(|n| n != 0 && attempt >= n)
                {
                    let t = Terminal::retry_exhausted("override", attempt, &failure);
                    failure.record_in(&state.stats);
                    t.record_in(&state.stats);
                    rec.try_ended(attempt, response_bytes, Some(failure.for_history()));
                    tracing::warn!(
                        attempt,
                        by = "override",
                        decision = "stop",
                        code = failure.code,
                        reason = %failure.message,
                        "retry attempt limit reached"
                    );
                    rec.decided_with_reroute(attempt, "override".into(), false, explicit_reroute);
                    r.finish(t, &trace).await;
                    return;
                }
                failure.record_in(&state.stats);
                rec.try_ended(attempt, response_bytes, Some(failure.for_history()));
                // 谁让它接着重试的：命中的重试规则，或者默认的无限重试
                let by = voted_by.unwrap_or_else(|| {
                    rule.map_or_else(
                        || {
                            if override_max.is_some() {
                                "override"
                            } else {
                                "default"
                            }
                            .into()
                        },
                        |rule| format!("rule:{rule}"),
                    )
                });
                tracing::warn!(
                    attempt,
                    by,
                    decision = "retry",
                    code = %failure.code,
                    details = %serde_json::Value::Object(failure.details.clone()),
                    reason = %failure.message,
                    "Upstream attempt failed; retrying"
                );
                rec.decided_with_reroute(attempt, by, true, explicit_reroute);
                // 需要重试时不在这里提交——保活出口的提交只由节拍与可提交的上游响应头推动，
                // 下一轮尝试很快成功时客户端仍拿到上游真实头
            }
            Outcome::Deliver(response) => {
                rec.try_ended(attempt, response.body.len(), None);
                // 回放期间它不再是「重试中」；经过重试才成功的算救回一个
                if retrying.take().is_some() {
                    state.stats.note_rescued();
                }
                deliver(state, r, &req, &trace, attempt, response, max_spool_bytes).await;
                return;
            }
            Outcome::Exhausted {
                response,
                failure,
                rule,
            } => {
                let status = response.status;
                // `details.by` 说明是谁给的次数：第几条重试规则
                let by = rule.map_or_else(|| "override".into(), |i| format!("rule:{i}"));
                let terminal = Terminal::retry_exhausted(&by, attempt, &failure);
                rec.try_ended(attempt, response.body.len(), Some(failure.for_history()));
                // 这次尝试也是一次失败的尝试；随后的终态成为「最近一次失败」
                failure.record_in(&state.stats);
                terminal.record_in(&state.stats);
                tracing::warn!(attempt, code = %terminal.code(), last_code = failure.code, status = %status, by, decision = "stop", reason = %failure.message, "retry attempt limit reached");
                rec.decided_with_reroute(attempt, by, false, explicit_reroute);
                if !r.is_committed() {
                    // 尚未向客户端写出任何字节：原样交付最后一次失败响应（状态码与体保真），
                    // 只加两个头，让调用方分得清「aproxy 已经放弃」与上游的普通回应
                    let UpstreamResponse {
                        status,
                        headers,
                        raw_headers,
                        body,
                    } = response;
                    rec.phase(Phase::Replaying);
                    if matches!(body, SpooledBody::Memory(_)) {
                        rec.response_bytes(body.len());
                    }
                    // 客户端拿到的是上游的失败响应原样，不是 aproxy 自产的错误体
                    rec.settle(
                        crate::history::Outcome::UpstreamError,
                        Some(terminal.code()),
                    );
                    let response = replay_failure_as_is(
                        ReplayFailure::new(state, &rec, attempt),
                        status,
                        headers,
                        &raw_headers,
                        body,
                    )
                    .await;
                    r.respond_replay(response, &trace, Some(terminal.code()));
                } else {
                    // 已提交：状态行已发出，真实 status 与头无法交付，以终态 error 事件收场
                    drop(response);
                    r.send(Ok(terminal.sse_event(&trace))).await;
                }
                return;
            }
            Outcome::TooLarge => {
                rec.try_ended(attempt, 0, None);
                let terminal = Terminal::response_too_large(max_spool_bytes);
                terminal.record_in(&state.stats);
                tracing::error!(
                    attempt,
                    code = %terminal.code(),
                    "Upstream response body exceeded the spool limit; ending retries"
                );
                r.finish(terminal, &trace).await;
                return;
            }
            Outcome::SpoolFailed(op, e) => {
                let terminal = Terminal::local_storage_failed(op, &e);
                rec.try_ended(
                    attempt,
                    0,
                    (op == StorageOp::ReadRequest).then(|| terminal.for_history()),
                );
                terminal.record_in(&state.stats);
                tracing::error!(attempt, code = %terminal.code(), error = %e, "Local spool failure; ending retries");
                r.finish(terminal, &trace).await;
                return;
            }
        }
    }
}

/// forward 一定在提交前选定；只在等待上游或转换时监测客户端断开，不启动保活。
async fn finish_forward(
    r: &mut Responder,
    response: Pin<&mut impl std::future::Future<Output = Result<Response, Terminal>>>,
    trace: &RequestTrace,
) {
    let Some(response) = r.wait(response, None, "forward response").await else {
        return;
    };
    match response {
        Err(t) => r.finish(t, trace).await,
        Ok(resp) => r.respond(resp),
    }
}

/// 没有升级的失败仍是一次仅转发：有完整响应不加代理头，无响应才把失败翻成 502。
#[allow(clippy::too_many_arguments)]
async fn finish_forward_failure(
    state: &AppState,
    r: &mut Responder,
    trace: &RequestTrace,
    attempt: u32,
    original: Option<UpstreamResponse>,
    failure: &AttemptFailure,
    received: u64,
    chain_failed: bool,
    by: String,
    reroute: Option<bool>,
) {
    let rec = &trace.rec;
    rec.try_ended(attempt, received, Some(failure.for_history()));
    rec.decided_with_reroute(attempt, by, false, reroute);
    failure.record_in(&state.stats);
    if let Some(v) = original {
        rec.settle(
            crate::history::Outcome::UpstreamError,
            Some("upstream_failed"),
        );
        rec.phase(Phase::Forwarding);
        if matches!(v.body, SpooledBody::Memory(_)) {
            rec.response_bytes(v.body.len());
        }
        let response = replay_failure_as_is(
            ReplayFailure::new(state, rec, attempt),
            v.status,
            v.headers,
            &v.raw_headers,
            v.body,
        )
        .await;
        r.respond_replay(response, trace, None);
    } else {
        let t = if chain_failed {
            Terminal::new(
                "format_failed",
                failure.message.clone(),
                failure.details.clone().into(),
            )
        } else {
            Terminal::upstream_failed(failure)
        };
        t.record_in(&state.stats);
        r.finish(t, trace).await;
    }
}

/// 交付一次成功的上游响应：先交响应转换器（若配置；失败时透传原样），再按出口交付。
///
/// 响应转换放在提交判定之前，并尽量经 `r.wait` 驱动：format 转换期间照常心跳、一个间隔到点
/// 仍未提交就先提交骨架头（timeout_secs = 0 时转换耗时没有上界，不能让客户端在这段时间收不到
/// 任何字节）。例外是「尚未提交 + 上游回的是 2xx 非 SSE」：骨架是 SSE、心跳是 SSE 注释，此时
/// 提交会把非 SSE 的响应改坏（与 drive 的「2xx 非 SSE 暂停骨架提交」同一道理），只能直接等转换
/// 完成。不保活出口永远不会提交，所以总是直接等。
async fn deliver(
    state: &AppState,
    r: &mut Responder,
    req: &OutboundRequest,
    trace: &RequestTrace,
    logical_attempt: u32,
    response: UpstreamResponse,
    max_spool_bytes: usize,
) {
    let attempt = trace.attempts;
    let UpstreamResponse {
        status,
        headers,
        raw_headers,
        body,
    } = response;
    if let Responder::Keepalive { sink, .. } = r {
        sink.cancel_dynamic();
    }
    let upstream_sse = is_event_stream(&headers);
    let rec = &trace.rec;
    let replay = ReplayFailure::new(state, rec, logical_attempt);
    if state.has_format(Stage::Stream) {
        rec.phase(Phase::Transforming);
        let meta =
            aproxy_envelope::RequestMeta::new(req.method.to_string(), req.target_url.clone());
        let committed = match &*r {
            Responder::Keepalive {
                sink: KeepaliveSink::Pending { beat, .. } | KeepaliveSink::Committed { beat, .. },
                ..
            } => beat.stream_commit.clone(),
            Responder::Buffered { .. } => None,
        };
        let setup = streams::chain(
            state,
            req.ctx.as_ref().expect("format context"),
            &meta,
            logical_attempt,
            &trace.upstream_join,
            committed,
            status,
            headers,
            streams::Content::Saved(body),
        );
        let result = r
            .wait_after_head(pin!(setup), !upstream_sse, "stream open")
            .await;
        let Some(result) = result else { return };
        let result = match result {
            Ok(output) => {
                // 已按当前头选择表示；打开回放文件期间不能再改成另一种提交方式。
                let finish = output.response(state, r.is_committed(), logical_attempt);
                let Some(response) = r.wait_after_head(pin!(finish), true, "stream replay").await
                else {
                    return;
                };
                response
            }
            Err(t) => Err(t),
        };
        match result {
            Ok(response) if !r.is_committed() => {
                rec.phase(Phase::Replaying);
                r.respond(response);
            }
            Ok(response) => {
                rec.phase(Phase::Replaying);
                let mut stream = response.into_body().into_data_stream();
                // 等流层下一块期间也要观察断开；不能等卡住的程序再产出一块才释放上游。
                let Responder::Keepalive { sink, .. } = r else {
                    unreachable!()
                };
                while let Some(chunk) =
                    tokio::select! {biased; _=sink.client_gone()=>None, item=stream.next()=>item}
                {
                    if !sink.send(chunk.map_err(std::io::Error::other)).await {
                        break;
                    }
                }
            }
            Err(t) => {
                if t.is_replay_read_failure() {
                    if r.is_committed() {
                        replay.abort(r, &t).await;
                        return;
                    }
                    replay.record(&t, false);
                } else {
                    t.record_in(&state.stats);
                }
                r.finish(t, trace).await;
            }
        }
        return;
    }
    if state.has_format(Stage::Response) {
        rec.phase(Phase::Transforming);
    }
    let transform = transform_response_if_configured(state, req, status, headers, body);
    let transformed = r
        .wait_after_head(pin!(transform), !upstream_sse, "response transformation")
        .await;
    let Some((status, headers, body)) = transformed else {
        return;
    };
    if !r.is_committed() {
        // 提交前就成功：保真快速路径（上游 status 与转换后的响应头）
        rec.phase(Phase::Replaying);
        if matches!(body, SpooledBody::Memory(_)) {
            rec.response_bytes(body.len());
        }
        let resp = replay_transformed(replay, status, headers, &raw_headers, body).await;
        r.respond_replay(resp, trace, None);
        return;
    }

    // 已提交（只有保活出口会走到这里）：状态行与响应头不可再改——format 对 headers 的改写
    // 无效，仅 body 转换生效
    if !is_event_stream(&headers) {
        // 不撤回、照常回放：客户端已在等这个响应，丢掉成功结果只会更糟。日志给出可行动的
        // 配置建议
        tracing::warn!(
            attempt,
            content_type = %headers
                .get(http::header::CONTENT_TYPE)
                .and_then(|v| v.to_str().ok())
                .unwrap_or("-"),
            "Replaying a successful non-SSE body on an already committed text/event-stream response; headers cannot be changed. If the upstream returns non-SSE streams such as NDJSON for stream:true and often needs retries, set keepalive_trigger = \"accept\" for this instance."
        );
    }
    let body = match encoding_to_undo(&headers) {
        None => body,
        Some(encoding) => {
            // 已提交的响应头里不带 content-encoding，上游无视 identity 仍压缩了响应时只能解码
            // 后回放；解码大体可能耗时，同样在心跳节拍内进行
            let decode = decode_for_committed_replay(
                body,
                encoding.clone(),
                state.spool_dir.clone(),
                max_spool_bytes,
            );
            let Some(decoded) = r.wait(pin!(decode), None, "decoding before replay").await else {
                return;
            };
            match decoded {
                Ok(decoded) => {
                    tracing::info!(
                        attempt,
                        encoding = %encoding,
                        "Upstream sent compressed data despite identity; decoded it before replay because committed keepalive headers have no content-encoding"
                    );
                    decoded
                }
                Err(ReplayDecodeError::Read(error)) => {
                    replay.abort(r, &ReplayFailure::terminal(&error)).await;
                    return;
                }
                Err(ReplayDecodeError::Decode(e)) => {
                    let terminal = Terminal::decode_failed(&encoding, state.history.secrets());
                    terminal.record_in(&state.stats);
                    tracing::warn!(
                        attempt,
                        code = %terminal.code(),
                        encoding = %encoding,
                        error = %e,
                        "Could not decode compressed upstream data for the committed stream; ending with a terminal error event"
                    );
                    r.send(Ok(terminal.sse_event(trace))).await;
                    return;
                }
            }
        }
    };
    tracing::info!(
        attempt,
        status = %status,
        bytes = body.len(),
        "Upstream succeeded; replaying to the committed keepalive response"
    );
    // 空 body 直接结束流，不注入任何上游未发送的字节
    if body.is_empty() {
        return;
    }
    rec.phase(Phase::Replaying);
    replay.send(r, body).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 没有正文候选的判定必须第一轮 poll 就返回，连运行时也不需要。
    fn classify(
        attempt: u32,
        result: ForwardResult,
        rules: &[(usize, &CompiledRetryRule)],
        override_max: Option<u32>,
        secrets: &aproxy_ipc::redact::Secrets,
    ) -> Outcome {
        use futures_util::FutureExt as _;
        super::classify(
            attempt,
            result,
            rules,
            override_max,
            secrets,
            &mut Responder::Buffered { out: None },
        )
        .now_or_never()
        .expect("classification should not wait")
        .unwrap()
    }

    fn response(status: u16, body: &'static str) -> ForwardResult {
        ForwardResult::Response {
            status: StatusCode::from_u16(status).unwrap(),
            headers: HeaderMap::new(),
            raw_headers: reqwest::header::HeaderMap::new(),
            body: SpooledBody::Memory(Bytes::from_static(body.as_bytes())),
            disk_scan: None,
        }
    }

    #[test]
    fn success_is_delivered() {
        let out = classify(
            1,
            response(200, r#"{"id":"msg_1"}"#),
            &[],
            None,
            &Default::default(),
        );
        assert!(matches!(out, Outcome::Deliver(r) if r.status == 200));
    }

    #[test]
    fn error_status_and_error_content_are_retried() {
        let out = classify(
            1,
            response(503, "overloaded"),
            &[],
            None,
            &Default::default(),
        );
        assert!(matches!(
            out,
            Outcome::Retry { ref failure, .. }
                if failure.code == "upstream_status" && failure.status == Some(503)
        ));
        // 200 但内容是错误：同样重试
        let out = classify(
            1,
            response(
                200,
                r#"{"type":"error","error":{"type":"overloaded_error"}}"#,
            ),
            &[],
            None,
            &Default::default(),
        );
        // 状态码是成功的，失败在体里：记的是另一个码
        assert!(matches!(
            out,
            Outcome::Retry { ref failure, .. }
                if failure.code == "upstream_error_body" && failure.status == Some(200)
        ));
    }

    fn rule(status: Option<&[u16]>, max_attempts: u32) -> CompiledRetryRule {
        CompiledRetryRule {
            path: None,
            status: status.map(<[u16]>::to_vec),
            body: None,
            max_attempts,
        }
    }

    #[test]
    fn network_errors_are_retried_without_limit_even_under_a_rule() {
        let limit = rule(None, 3);
        for attempt in [1, 3, 100] {
            let out = classify(
                attempt,
                ForwardResult::NetworkError(
                    AttemptFailure::connect_failed("connection refused".into()),
                    None,
                ),
                &[(1, &limit)],
                None,
                &Default::default(),
            );
            assert!(
                matches!(
                    out,
                    Outcome::Retry { ref failure, .. }
                        if failure.code == "upstream_connect_failed"
                            && failure.message.contains("connection refused")
                ),
                "第 {attempt} 次"
            );
        }
    }

    #[test]
    fn a_rule_stops_at_its_attempt_limit() {
        let limit = rule(None, 3);
        let rules = [(1, &limit)];
        for attempt in 1..3 {
            let out = classify(
                attempt,
                response(404, "not found"),
                &rules,
                None,
                &Default::default(),
            );
            assert!(matches!(out, Outcome::Retry { .. }), "第 {attempt} 次");
        }
        let out = classify(
            3,
            response(404, "not found"),
            &rules,
            None,
            &Default::default(),
        );
        assert!(matches!(
            out,
            Outcome::Exhausted { response, failure, rule: Some(1) }
                if response.status == 404 && failure.status == Some(404)
        ));
        // 计数口径是尝试序号：已经超过上限的尝试同样停
        let out = classify(
            7,
            response(404, "not found"),
            &rules,
            None,
            &Default::default(),
        );
        assert!(matches!(out, Outcome::Exhausted { .. }));
        // 没有规则时不封顶
        let out = classify(
            13,
            response(404, "not found"),
            &[],
            None,
            &Default::default(),
        );
        assert!(matches!(out, Outcome::Retry { .. }));
        // 规则不改变成功的响应
        let out = classify(9, response(200, "{}"), &rules, None, &Default::default());
        assert!(matches!(out, Outcome::Deliver(_)));
    }

    /// 无须正文时不能排队进阻塞池，也不能让后面的正文条件改变先匹配的规则或请求覆盖。
    #[test]
    fn retry_body_is_lazy_and_never_turns_success_into_failure() {
        let mut body = rule(Some(&[503]), 1);
        body.body = Some(Arc::new(regex::Regex::new("overloaded").unwrap()));
        let cap = rule(None, 2);
        let check = |status, rules: &[(usize, &CompiledRetryRule)], limit| {
            classify(
                2,
                response(status, "overloaded"),
                rules,
                limit,
                &Default::default(),
            )
        };
        assert!(matches!(
            check(503, &[(1, &body)], Some(0)),
            Outcome::Retry { rule: None, .. }
        ));
        assert!(matches!(
            check(503, &[(1, &cap), (2, &body)], None),
            Outcome::Exhausted { rule: Some(1), .. }
        ));
        assert!(matches!(
            check(500, &[(1, &body), (2, &cap)], None),
            Outcome::Exhausted { rule: Some(2), .. }
        ));
        body.status = None;
        assert!(matches!(
            check(200, &[(1, &body)], None),
            Outcome::Deliver(_)
        ));
    }

    /// 第一条状态码也匹配的规则生效；`max_attempts = 0` 的规则是豁免，挡住后面的宽规则。
    #[test]
    fn the_first_matching_rule_decides() {
        let exempt_429 = rule(Some(&[429]), 0);
        let only_404 = rule(Some(&[404, 410]), 1);
        let wide = rule(None, 2);
        // 序号是规则在整张表里的位置，不是在这个子集里的位置
        let rules = [(2, &exempt_429), (3, &only_404), (5, &wide)];

        // 429 命中豁免：永远重试，不落到宽规则上
        let out = classify(
            50,
            response(429, "slow down"),
            &rules,
            None,
            &Default::default(),
        );
        assert!(matches!(out, Outcome::Retry { .. }));
        // 404 命中第二条：第 1 次就停
        let out = classify(1, response(404, "nope"), &rules, None, &Default::default());
        assert!(matches!(out, Outcome::Exhausted { rule: Some(3), .. }));
        // 其余状态码落到宽规则：第 2 次停
        let out = classify(1, response(500, "boom"), &rules, None, &Default::default());
        assert!(matches!(out, Outcome::Retry { .. }));
        let out = classify(2, response(500, "boom"), &rules, None, &Default::default());
        assert!(matches!(out, Outcome::Exhausted { rule: Some(5), .. }));
        // 200 但内容是错误：状态码是 200，同样按规则匹配
        let body = r#"{"type":"error","error":{"type":"overloaded_error"}}"#;
        let out = classify(2, response(200, body), &rules, None, &Default::default());
        assert!(matches!(
            out,
            Outcome::Exhausted { rule: Some(5), ref failure, .. } if failure.code == "upstream_error_body"
        ));
    }

    #[test]
    fn local_spool_failures_end_the_request() {
        assert!(matches!(
            classify(1, ForwardResult::TooLarge, &[], None, &Default::default()),
            Outcome::TooLarge
        ));
        assert!(matches!(
            classify(
                1,
                ForwardResult::SpoolFailed(StorageOp::WriteResponse, "disk full".into()),
                &[], None, &Default::default()
            ),
            Outcome::SpoolFailed(StorageOp::WriteResponse, e) if e == "disk full"
        ));
    }
}
