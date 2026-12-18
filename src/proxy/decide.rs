//! decide 只对已经完成的尝试投票，不接管客户端连接，也不改写上游历史。
use super::*;
use crate::config::file::Stage;
use crate::decode::{PREVIEW_BYTES, read_preview};
use aproxy_envelope as wire;

/// 投票程序可以指定重试等待或客户端的终态补丁。按链序，决定与 reroute 各保留第一票。
pub(super) enum Verdict {
    /// 判定本次未成功，由普通尝试循环负责重放请求。
    Retry {
        /// 已脱敏的配置名，用于日志、记录和终态详情。
        name: String,
        /// 只有明确给了等待时间才覆盖当前退避。
        delay: Option<Duration>,
    },
    /// 停止咨询；空补丁与显式的空响应不能混为一谈。
    Stop {
        /// 真正投下停止票的层，而不是随后负责转发的实例。
        name: String,
        /// 原补丁以及只解析一次的可选替换头表。
        patch: Option<(wire::ResponsePatch, Option<HeaderMap>)>,
    },
}
/// 本次咨询的两项独立结果；不表态时沿用配置和重试段的默认行为。
#[derive(Default)]
pub(super) struct Votes {
    /// 没有投票时保持原来的分类和上限。
    pub(super) decision: Option<Verdict>,
    /// 与决定独立；失败停在链内时这一票不能令游标跳过失败层。
    pub(super) reroute: Option<bool>,
}

/// 完整响应和半截响应的管道表都来自同一套多值头与编码规则。
pub(super) fn response_view(status: StatusCode, headers: &HeaderMap) -> wire::Response {
    let mut response = wire::Response::new(status.as_u16());
    response.headers = crate::transform::headers_to_btreemap(headers);
    response
}

/// 读取上游副本而不是拿走随后要交付的 spool。原始体始终留给停止透传或正常交付。
async fn observed(upstream: &UpstreamResponse) -> Option<wire::ObservedResponse> {
    let mut r = response_view(upstream.status, &upstream.headers);
    let encoding = request_encoding(&upstream.headers, true);
    let encoding = encoding
        .as_deref()
        .map(|v| v.to_str())
        .transpose()
        .ok()
        .map(|v| v.unwrap_or("").to_owned());
    let len = upstream.body.len();
    let (cancel, alive) = tokio::sync::oneshot::channel::<()>();
    let task = match &upstream.body {
        SpooledBody::Memory(b) => {
            let bytes = b.clone();
            tokio::task::spawn_blocking(move || {
                read_preview(
                    std::io::Cursor::new(bytes),
                    len,
                    encoding.as_deref(),
                    |_| cancel.is_closed(),
                )
            })
        }
        SpooledBody::Disk { path, .. } => {
            let file = tokio::fs::File::open(path).await.ok()?.into_std().await;
            tokio::task::spawn_blocking(move || {
                read_preview(file, len, encoding.as_deref(), |_| cancel.is_closed())
            })
        }
    };
    let (body, skipped, decoded) = task.await.ok()??;
    drop(alive);
    if decoded {
        r.headers.remove("content-encoding");
    }
    r.body = if decoded {
        wire::Body::from_bytes(body)
    } else {
        wire::Body::Binary(body)
    };
    let mut observed = wire::ObservedResponse::new(r);
    observed.truncated = Some((skipped != 0).then_some(skipped));
    Some(observed)
}

/// 保存本次输入的实际响应与错误；本地存储/大小的硬终态不是可由格式程序替代的上游尝试判定。
pub(super) async fn consult(
    state: &AppState,
    req: &OutboundRequest,
    outcome: &Outcome,
    attempt: u32,
    started: tokio::time::Instant,
    limit: Option<u32>,
) -> Result<Votes, Terminal> {
    use wire::Decision::{Retry, Stop};
    let mut votes = Votes::default();
    let (action, rule, failure, response) = match outcome {
        Outcome::Retry {
            failure,
            rule,
            response,
            ..
        } => (
            if limit.is_some_and(|n| n > 0 && attempt >= n) {
                Stop
            } else {
                Retry
            },
            *rule,
            Some(failure),
            response.as_ref(),
        ),
        Outcome::Exhausted {
            failure,
            rule,
            response,
        } => (Stop, *rule, Some(failure), Some(response)),
        Outcome::Deliver(response) => (Stop, None, None, Some(response)),
        Outcome::TooLarge | Outcome::SpoolFailed(..) => return Ok(votes),
    };
    let by = rule.map_or_else(
        || {
            if failure.is_some() && limit.is_some() {
                "override"
            } else {
                "default"
            }
            .to_owned()
        },
        |i| format!("rule:{i}"),
    );
    let forward = state.config.forward_only_enabled();
    let mut fallback = if forward {
        wire::Fallback::new(Stop, "default".into())
    } else {
        wire::Fallback::new(action, by)
    };
    // 即使本次兜底是停止，程序仍可投重试票；它需要知道重试原本应等待多久。
    fallback.delay_ms = Some(
        retry::delay_for_attempt(attempt, state.config.max_retry_backoff_secs)
            .as_millis()
            .min(u128::from(u64::MAX)) as u64,
    );
    let ctx = req.ctx.as_ref().expect("format context");
    let mut preview = None;
    for (layer, pool) in state
        .formats
        .iter()
        .enumerate()
        .filter(|(_, p)| p.entry.has_stage(Stage::Decide))
    {
        let supports_success =
            |h: &wire::HelloReply| h.features.iter().any(|f| f == "decide.success");
        if failure.is_none()
            && !pool
                .negotiated
                .lock()
                .unwrap()
                .as_deref()
                .is_some_and(supports_success)
        {
            continue;
        }
        let name = &pool.entry.name;
        let safe = state.history.secrets().replace(name);
        let turn = match pool.turn(false).await {
            Ok(turn) => turn,
            Err(e) => {
                tracing::warn!(format=%safe,error=%e,"decide unavailable; no vote");
                continue;
            }
        };
        if failure.is_none() && !supports_success(turn.hello()) {
            turn.unused().await;
            continue;
        }
        if let Outcome::Retry {
            partial_head: Some(head),
            ..
        } = outcome
            && preview.is_none()
        {
            let r = response_view(head.0, &head.1);
            preview = Some(wire::ObservedResponse::new(r));
        }
        if let Some(response) = response
            && preview.is_none()
        {
            preview = observed(response).await;
            if preview.is_none() {
                turn.unused().await;
                tracing::warn!(format=%safe,"could not prepare decide response; using fallback");
                break;
            }
        }
        let need = turn
            .hello()
            .request_body
            .get("decide")
            .unwrap_or(&wire::BodyNeed::None);
        let body = if *need == wire::BodyNeed::Full {
            let bytes = match req.sent_body() {
                RequestBody::Memory(b) => b.to_vec(),
                RequestBody::Disk { path, .. } => match tokio::fs::read(path).await {
                    Ok(b) => b,
                    Err(e) => {
                        turn.unused().await;
                        return Err(Terminal::local_storage_failed(
                            StorageOp::ReadRequest,
                            &e.to_string(),
                        ));
                    }
                },
            };
            wire::Body::from_bytes(bytes)
        } else {
            wire::Body::Absent
        };
        let mut msg = wire::DecideMessage::new(
            ctx.body_context(name, need),
            attempt,
            started.elapsed().as_millis() as u64,
            if forward {
                wire::Delivery::Forward
            } else {
                wire::Delivery::Retry
            },
            if failure.is_some() {
                "failure"
            } else {
                "success"
            }
            .into(),
            wire::DecideRequest::new(
                wire::RequestMeta::new(req.method.to_string(), req.target_url.clone()),
                body,
            ),
            fallback.clone(),
        );
        msg.client = Some(ctx.wire_client());
        msg.failure = failure.map(|f| {
            let mut x = wire::Failure::new(f.code.into());
            x.details = Some(f.details.clone());
            x
        });
        msg.response = preview.clone();
        let (reply, headers) = match turn
            .send(wire::Stage::Decide(msg), pool.entry.decide_timeout_secs)
            .await
        {
            Ok(r) => r,
            Err(e) => {
                tracing::warn!(format=%safe,error=%e,"decide failed; no vote");
                continue;
            }
        };
        if let wire::ReportField::Present(report) = reply.report {
            ctx.rec
                .format_report((layer, name), "decide", Some(attempt), report);
        }
        ctx.absorb(name, reply.state);
        if reply.fail.is_some() {
            continue;
        }
        if votes.reroute.is_none() {
            votes.reroute = reply.reroute;
        }
        if votes.decision.is_none() {
            votes.decision = reply.decision.and_then(|d| {
                Some(match d {
                    Retry => Verdict::Retry {
                        name: safe,
                        delay: reply.delay_ms.map(|d| Duration::from_millis(d.millis())),
                    },
                    Stop => Verdict::Stop {
                        name: safe,
                        patch: reply.response.map(|p| (p, headers)),
                    },
                    _ => return None,
                })
            });
        }
        if matches!(votes.decision, Some(Verdict::Stop { .. }))
            || (votes.decision.is_some()
                && (votes.reroute.is_some() || !state.has_format(Stage::Retry)))
        {
            break;
        }
    }
    Ok(votes)
}

/// 决定阶段的响应补丁应用于真实上游体，而不是给程序看的有界预览。停止以后不进响应转换链。
#[allow(clippy::too_many_arguments)]
pub(super) async fn finish(
    state: &AppState,
    r: &mut Responder,
    trace: &RequestTrace,
    attempt: u32,
    terminal: Terminal,
    response: Option<UpstreamResponse>,
    patch: Option<(wire::ResponsePatch, Option<HeaderMap>)>,
    client_head: bool,
) {
    let supplied = patch.is_some();
    if !supplied && (response.is_none() || r.is_committed()) {
        r.finish(terminal, trace).await;
        return;
    }
    let mut response = response.unwrap_or_else(|| UpstreamResponse {
        status: StatusCode::BAD_GATEWAY,
        headers: HeaderMap::new(),
        raw_headers: HeaderMap::new(),
        body: SpooledBody::Memory(Bytes::new()),
    });
    if let Some((patch, headers)) = patch {
        if let Some(status) = patch.status {
            response.status = StatusCode::from_u16(status).expect("validated response status");
        }
        if let Some(bytes) = patch.body.into_bytes() {
            response.body = SpooledBody::Memory(bytes.into());
            response.headers.remove(http::header::CONTENT_ENCODING);
            response.headers.remove(http::header::CONTENT_LENGTH);
        }
        if let Some(headers) = headers {
            response.headers = headers;
        }
    }
    let rec = &trace.rec;
    rec.settle(
        if supplied {
            crate::history::Outcome::FormatResponse
        } else {
            crate::history::Outcome::UpstreamError
        },
        Some(terminal.code()),
    );
    rec.phase(crate::history::Phase::Replaying);
    if !r.is_committed() {
        if delivers_body(client_head, response.status)
            && matches!(response.body, SpooledBody::Memory(_))
        {
            rec.response_bytes(response.body.len());
        }
        let out = replay_failure_as_is(
            ReplayFailure::new(state, rec, attempt),
            response.status,
            response.headers,
            &response.raw_headers,
            response.body,
        )
        .await;
        r.respond_replay(out, trace, Some(terminal.code()));
        return;
    }
    committed_terminal(
        state,
        r,
        trace,
        attempt,
        terminal,
        &response.headers,
        response.body,
    )
    .await;
}

/// 头已提交时各阶段遵守同一条规则：完整解码 SSE、限长解码 JSON，否则只写标准错误事件。
pub(super) async fn committed_terminal(
    state: &AppState,
    r: &mut Responder,
    trace: &RequestTrace,
    attempt: u32,
    terminal: Terminal,
    headers: &HeaderMap,
    raw: SpooledBody,
) {
    let rec = &trace.rec;
    let replay = ReplayFailure::new(state, rec, attempt);
    let sse = is_event_stream(headers);
    let body = if let Some(enc) = encoding_to_undo(headers) {
        if !format_encoding_depth_allowed(&enc) {
            r.finish(terminal, trace).await;
            return;
        }
        let limit = if sse {
            spool_limit_bytes(&state.config)
        } else {
            PREVIEW_BYTES
        };
        let decode = decode_for_committed_replay(raw, enc, state.spool_dir.clone(), limit);
        match r
            .wait(std::pin::pin!(decode), None, "decode terminal response")
            .await
        {
            Some(Ok(body)) => body,
            Some(Err(ReplayDecodeError::Read(error))) => {
                replay.abort(r, &ReplayFailure::terminal(&error)).await;
                return;
            }
            Some(Err(ReplayDecodeError::Decode(_))) => {
                r.finish(terminal, trace).await;
                return;
            }
            None => return,
        }
    } else {
        raw
    };
    // 磁盘上的原体可能用了零压缩；传输长度不是 JSON 的长度。只在解码后决定是否读取这个单值。
    if !sse && body.len() > PREVIEW_BYTES as u64 {
        r.finish(terminal, trace).await;
        return;
    }
    if sse {
        replay.send(r, body).await;
    } else {
        let bytes = match &body {
            SpooledBody::Memory(b) => Ok(b.clone()),
            SpooledBody::Disk { path, len } => {
                async {
                    let mut file = tokio::fs::File::open(path).await?;
                    let mut bytes = vec![0; *len as usize];
                    file.read_exact(&mut bytes).await?;
                    Ok(Bytes::from(bytes))
                }
                .await
            }
        };
        let bytes = match bytes {
            Ok(bytes) => bytes,
            Err(error) => {
                replay.abort(r, &ReplayFailure::terminal(&error)).await;
                return;
            }
        };
        if let Some(event) = terminal_json_event(&bytes) {
            let len = event.len();
            if r.send(Ok(event)).await {
                rec.response_bytes(len as u64);
            }
        } else {
            r.finish(terminal, trace).await;
        }
    }
}
