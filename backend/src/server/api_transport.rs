//! HTTP receipts are ephemeral transport evidence, not durable Run state.
//! Tokens include this backend's epoch: a restart can never re-execute an old token.
use crate::api_contract::{
    ApiError, ApiErrorInfo, ErrorCode, OperationResponse, OperationState, OperationStatus,
};
use serde_json::{json, Value};
use sha1_checked::{Digest, Sha1};
use std::{
    collections::HashMap,
    sync::{Mutex, OnceLock},
    time::{SystemTime, UNIX_EPOCH},
};
use uuid::Uuid;

const RETENTION_MS: u64 = 15 * 60 * 1000;
const MAX_RECEIPTS: usize = 4096;
const MAX_RESULT_BYTES: usize = 8 * 1024 * 1024;
static INSTANCE: OnceLock<String> = OnceLock::new();
static RECEIPTS: OnceLock<Mutex<Receipts>> = OnceLock::new();
pub(super) fn instance() -> &'static str {
    INSTANCE.get_or_init(|| Uuid::new_v4().to_string())
}
fn now_ms() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_millis() as u64
}

pub(super) fn error_response(error: ApiError, request_id: &str) -> (u16, Value) {
    let info = ApiErrorInfo {
        code: error.code,
        status: Some(error.code.status()),
        message: error.message,
        retryable: error.code.retryable(),
        request_id: request_id.into(),
    };
    (
        info.code.status(),
        json!({"error":info.message,"errorInfo":info}),
    )
}

fn error(code: ErrorCode, message: &str, request_id: &str) -> (u16, Value) {
    error_response(ApiError::new(code, message), request_id)
}

struct Receipt {
    fingerprint: Vec<u8>,
    created: u64,
    cached_bytes: usize,
    state: ReceiptState,
}
enum ReceiptState {
    NotDispatched,
    Pending,
    Finished(Option<(u16, Value)>),
    Unknown,
}
#[derive(Default)]
struct Receipts {
    entries: HashMap<String, Receipt>,
    result_bytes: usize,
    retired_through: Option<u64>,
    last_sweep_ms: u64,
}

fn token_time(token: &str) -> Option<u64> {
    let mut parts = token.split(':');
    if parts.next()? != instance() {
        return None;
    }
    let timestamp = parts.next()?.parse::<u64>().ok()?;
    Uuid::parse_str(parts.next()?).ok()?;
    if parts.next().is_some() {
        return None;
    }
    Some(timestamp)
}

pub(super) enum Begin {
    New(ReceiptGuard),
    Reply(u16, Value),
}
pub(super) struct ReceiptGuard {
    token: String,
    finished: bool,
}
impl ReceiptGuard {
    /// Routing failed before dispatch. Keep the fingerprint, but allow one
    /// later, identical request to claim this token again.
    pub(super) fn not_dispatched(mut self) {
        if let Ok(mut receipts) = RECEIPTS.get_or_init(Default::default).lock() {
            if let Some(receipt) = receipts.entries.get_mut(&self.token) {
                receipt.state = ReceiptState::NotDispatched;
            }
        }
        self.finished = true;
    }

    pub(super) fn finish(self, status: u16, body: &Value) {
        let bytes = body.to_string().len();
        self.finish_with_size(status, body, bytes);
    }

    pub(super) fn finish_with_size(mut self, status: u16, body: &Value, bytes: usize) {
        if let Ok(mut receipts) = RECEIPTS.get_or_init(Default::default).lock() {
            receipts.finish(&self.token, status, body, bytes);
        }
        self.finished = true;
    }
}
impl Drop for ReceiptGuard {
    fn drop(&mut self) {
        if !self.finished {
            if let Ok(mut receipts) = RECEIPTS.get_or_init(Default::default).lock() {
                if let Some(receipt) = receipts.entries.get_mut(&self.token) {
                    receipt.state = ReceiptState::Unknown;
                }
            }
        }
    }
}

pub(super) fn begin(
    token: &str,
    command: &str,
    body: &Value,
    port: u16,
    request_id: &str,
) -> Begin {
    let now = now_ms();
    let Some(created) = token_time(token).filter(|time| {
        *time <= now.saturating_add(60_000) && now.saturating_sub(*time) < RETENTION_MS
    }) else {
        let (status, body) = error(ErrorCode::OperationOutcomeUnknown, "Operation belongs to a restarted backend or has expired; inspect current state before retrying", request_id);
        return Begin::Reply(status, body);
    };
    let mut hash = Sha1::new();
    hash.update(port.to_be_bytes());
    hash.update(command.as_bytes());
    hash.update([0]);
    hash.update(serde_json::to_vec(body).unwrap_or_default());
    let fingerprint = hash.try_finalize();
    if fingerprint.has_collision() {
        let (status, body) = error(
            ErrorCode::InvalidRequest,
            "Invalid operation fingerprint",
            request_id,
        );
        return Begin::Reply(status, body);
    }
    let fingerprint = fingerprint.hash();
    let mut receipts = RECEIPTS
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    match receipts.reserve(token, &fingerprint, created, now, request_id) {
        Ok(()) => Begin::New(ReceiptGuard {
            token: token.into(),
            finished: false,
        }),
        Err((status, body)) => Begin::Reply(status, body),
    }
}

impl Receipts {
    fn reserve(
        &mut self,
        token: &str,
        fingerprint: &[u8],
        created: u64,
        now: u64,
        request_id: &str,
    ) -> Result<(), (u16, Value)> {
        // Sweep expired receipts periodically or under capacity pressure rather
        // than scanning all entries (up to 4096) on every mutating request.
        if self.entries.len() >= MAX_RECEIPTS || now.saturating_sub(self.last_sweep_ms) >= 60_000 {
            let mut retained_bytes = 0;
            let mut retired = self.retired_through;
            self.entries.retain(|_, receipt| {
                let retain = matches!(receipt.state, ReceiptState::Pending)
                    || now.saturating_sub(receipt.created) < RETENTION_MS;
                if retain {
                    retained_bytes += receipt.cached_bytes;
                } else {
                    // A clock rollback or a request delayed after token_time()
                    // must not turn a forgotten completion into a new write.
                    retired = Some(retired.unwrap_or(0).max(receipt.created));
                }
                retain
            });
            self.retired_through = retired;
            self.result_bytes = retained_bytes;
            self.last_sweep_ms = now;
        }
        if let Some(receipt) = self.entries.get_mut(token) {
            let (status, body) = if receipt.fingerprint != &fingerprint[..] {
                error(
                    ErrorCode::IdempotencyConflict,
                    "Operation ID was already used for a different request",
                    request_id,
                )
            } else {
                match &receipt.state {
                    ReceiptState::NotDispatched => {
                        receipt.state = ReceiptState::Pending;
                        return Ok(());
                    }
                    ReceiptState::Finished(Some((status, body))) => (*status, body.clone()),
                    ReceiptState::Pending => error(
                        ErrorCode::OperationInProgress,
                        "Operation is still running; query operation_status",
                        request_id,
                    ),
                    _ => error(
                        ErrorCode::OperationOutcomeUnknown,
                        "Operation result is unavailable; inspect current state before retrying",
                        request_id,
                    ),
                }
            };
            return Err((status, body));
        }
        let retired = || {
            error(
                ErrorCode::OperationOutcomeUnknown,
                "Operation receipt was retired; inspect current state before retrying",
                request_id,
            )
        };
        if self.retired_through.is_some_and(|cutoff| created <= cutoff) {
            return Err(retired());
        }
        if self.entries.len() >= MAX_RECEIPTS {
            self.retire_completed(now);
            if self.retired_through.is_some_and(|cutoff| created <= cutoff) {
                return Err(retired());
            }
        }
        if self.entries.len() >= MAX_RECEIPTS {
            let (status, body) = error(
                ErrorCode::CapacityExceeded,
                "Too many operations; retry later",
                request_id,
            );
            return Err((status, body));
        }
        self.entries.insert(
            token.into(),
            Receipt {
                fingerprint: fingerprint.to_vec(),
                created,
                cached_bytes: 0,
                state: ReceiptState::Pending,
            },
        );
        Ok(())
    }

    fn retire_completed(&mut self, now: u64) {
        let mut times: Vec<_> = self
            .entries
            .values()
            .filter(|receipt| receipt.created <= now && !matches!(receipt.state, ReceiptState::Pending))
            .map(|receipt| receipt.created)
            .collect();
        if times.is_empty() {
            return;
        }
        times.sort_unstable();
        let cutoff = times[(MAX_RECEIPTS / 4).min(times.len()) - 1];
        // Once a receipt is forgotten, missing tokens through this issuance
        // time must remain unknown, never look like brand new operations.
        // Keep future-dated receipts until the clock catches up. Clamping their
        // timestamps here would let the original token bypass the watermark.
        // Keep pending receipts even below the watermark, and resolve retained
        // entries before consulting it so a late completion remains replayable.
        self.retired_through = Some(self.retired_through.unwrap_or(0).max(cutoff));
        self.entries.retain(|_, receipt| {
            matches!(receipt.state, ReceiptState::Pending) || receipt.created > cutoff
        });
        self.result_bytes = self
            .entries
            .values()
            .map(|receipt| receipt.cached_bytes)
            .sum();
    }

    fn finish(&mut self, token: &str, status: u16, body: &Value, bytes: usize) {
        let Some(receipt) = self.entries.get_mut(token) else {
            return;
        };
        self.result_bytes = self.result_bytes.saturating_sub(receipt.cached_bytes);
        let cached = if bytes <= 1024 * 1024 && self.result_bytes + bytes <= MAX_RESULT_BYTES {
            self.result_bytes += bytes;
            Some((status, body.clone()))
        } else {
            None
        };
        receipt.cached_bytes = if cached.is_some() { bytes } else { 0 };
        receipt.state = ReceiptState::Finished(cached);
    }
}

pub(super) fn operation_status(token: &str) -> Value {
    // No fallback to replay or durable Run mutation, even after a restart.
    let receipts = RECEIPTS
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let now = now_ms();
    let (state, response) = match receipts
        .entries
        .get(token)
        .filter(|receipt| {
            matches!(receipt.state, ReceiptState::Pending)
                || now.saturating_sub(receipt.created) < RETENTION_MS
        })
        .map(|receipt| &receipt.state)
    {
        Some(ReceiptState::NotDispatched) => (OperationState::NotDispatched, None),
        Some(ReceiptState::Pending) => (OperationState::Pending, None),
        Some(ReceiptState::Finished(response)) => (
            OperationState::Completed,
            response.as_ref().map(|(status, body)| OperationResponse {
                status: *status,
                body: body.clone(),
            }),
        ),
        _ => (OperationState::Unknown, None),
    };
    serde_json::to_value(OperationStatus {
        operation_id: token.into(),
        state,
        response,
    })
    .expect("JSON-only operation receipt")
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn api_contract_error_codes_are_independent_of_display_text() {
        use crate::model::{ExecutionFailure, FailureKind};
        let diagnostic = "already stale: Wait for database is poisoned, not found";
        for (failure, status, code, retryable) in [
            (ApiError::invalid(diagnostic), 400, "INVALID_REQUEST", false),
            (
                ApiError::invalid(ApiError::lookup_busy().message),
                400,
                "INVALID_REQUEST",
                false,
            ),
            (
                ApiError::invalid("Run not found"),
                400,
                "INVALID_REQUEST",
                false,
            ),
            (ApiError::missing("记录不存在"), 404, "NOT_FOUND", false),
            (
                ApiError::new(ErrorCode::RunLookupBusy, "正在加载"),
                503,
                "RUN_LOOKUP_BUSY",
                true,
            ),
            (
                ExecutionFailure::new(FailureKind::WorkspaceConflict, "版本已变化").into(),
                409,
                "CONFLICT",
                false,
            ),
            (
                ExecutionFailure::new(FailureKind::Persistence, "无法保存").into(),
                500,
                "INTERNAL_ERROR",
                false,
            ),
        ] {
            let message = failure.message.clone();
            let (http, body) = error_response(failure, "correlation");
            assert_eq!(http, status);
            assert_eq!(body["error"], message);
            assert_eq!(
                body["errorInfo"],
                json!({"code":code,"status":status,"message":message,
                "retryable":retryable,"requestId":"correlation"})
            );
        }
    }

    #[test]
    fn receipt_capacity_reclaims_completed_operations_without_replaying_retired_tokens() {
        let mut receipts = Receipts::default();
        let body = json!({"result": "completed"});
        let bytes = body.to_string().len();
        receipts.reserve("pending", &[1], 1, 1, "pending").unwrap();
        for i in 0..MAX_RECEIPTS + 16 {
            let token = format!("finished-{i}");
            let time = 2 + i as u64;
            receipts.reserve(&token, &[2], time, time, "new").unwrap();
            receipts.finish(&token, 200, &body, bytes);
        }
        let now = MAX_RECEIPTS as u64 + 100;
        let rejected = receipts
            .reserve("finished-0", &[2], 2, now, "retired")
            .unwrap_err();
        assert_eq!(rejected.1["errorInfo"]["code"], "OPERATION_OUTCOME_UNKNOWN");
        assert_eq!(
            receipts
                .reserve("delayed-old-id", &[3], 2, now, "delayed")
                .unwrap_err()
                .1["errorInfo"]["code"],
            "OPERATION_OUTCOME_UNKNOWN"
        );
        let pending = receipts
            .reserve("pending", &[1], 1, now, "pending-again")
            .unwrap_err();
        assert_eq!(pending.1["errorInfo"]["code"], "OPERATION_IN_PROGRESS");
        receipts.finish("pending", 200, &body, bytes);
        assert_eq!(
            receipts
                .reserve("pending", &[1], 1, now, "late-completion")
                .unwrap_err()
                .0,
            200
        );
        let last = format!("finished-{}", MAX_RECEIPTS + 15);
        assert_eq!(
            receipts
                .reserve(&last, &[2], now - 83, now, "replay")
                .unwrap_err()
                .0,
            200
        );
        assert!(receipts.entries.len() <= MAX_RECEIPTS);
        assert_eq!(
            receipts.result_bytes,
            receipts
                .entries
                .values()
                .map(|entry| entry.cached_bytes)
                .sum::<usize>()
        );
    }

    #[test]
    fn receipt_expiry_cannot_reopen_an_operation_after_clock_rollback() {
        let mut receipts = Receipts::default();
        let created = 100_000;
        receipts.reserve("old", &[1], created, created, "first").unwrap();
        receipts.finish("old", 200, &json!(true), 4);
        let later = created + RETENTION_MS;
        receipts.reserve("sweep", &[2], later, later, "sweep").unwrap();
        assert_eq!(receipts.result_bytes, 0);
        assert!(!receipts.entries.contains_key("old"));
        let retry = receipts.reserve("old", &[1], created, later - 1, "retry").unwrap_err();
        assert_eq!(retry.1["errorInfo"]["code"], "OPERATION_OUTCOME_UNKNOWN");
        receipts.reserve("fresh", &[3], later - 1, later - 1, "fresh").unwrap();
    }

    #[test]
    fn receipt_capacity_protects_future_tokens_until_the_clock_catches_up() {
        let mut receipts = Receipts::default();
        let now = 100_000;
        let created = now + 30_000;
        let body = json!({"result": true});
        let bytes = body.to_string().len();
        for i in 0..MAX_RECEIPTS {
            let token = i.to_string();
            receipts.reserve(&token, &[1], created, now, "new").unwrap();
            receipts.finish(&token, 200, &body, bytes);
        }
        let overflow = receipts.reserve("later", &[2], created + 1, now, "new").unwrap_err();
        assert_eq!(overflow.0, 429);
        assert_eq!(receipts.retired_through, None);
        assert_eq!(receipts.reserve("0", &[1], created, now, "retry"), Err((200, body)));
        assert_eq!(receipts.result_bytes, MAX_RECEIPTS * bytes);

        receipts.reserve("later", &[2], created + 1, created + 1, "new").unwrap();
        assert_eq!(receipts.result_bytes, 0);
        let retired = receipts.reserve("0", &[1], created, created + 1, "retry").unwrap_err();
        assert_eq!(retired.1["errorInfo"]["code"], "OPERATION_OUTCOME_UNKNOWN");
    }

    #[test]
    fn receipt_capacity_never_evicts_running_operations() {
        let mut receipts = Receipts::default();
        for i in 0..MAX_RECEIPTS {
            receipts
                .reserve(&i.to_string(), &[1], i as u64, i as u64, "pending")
                .unwrap();
        }
        let reply = receipts
            .reserve("overflow", &[1], 10000, 10000, "overflow")
            .unwrap_err();
        assert_eq!(reply.0, 429);
        assert_eq!(
            receipts
                .reserve("0", &[1], 0, 10000, "retry")
                .unwrap_err()
                .1["errorInfo"]["code"],
            "OPERATION_IN_PROGRESS"
        );
        assert_eq!(receipts.entries.len(), MAX_RECEIPTS);
    }

    fn token() -> String {
        format!("{}:{}:{}", instance(), now_ms(), Uuid::new_v4())
    }
    #[test]
    fn receipts_deduplicate_pending_and_completed_writes_and_reject_changed_payloads() {
        let token = token();
        let body = json!({"action":"approve"});
        let Begin::New(guard) = begin(&token, "control", &body, 1421, "first") else {
            panic!()
        };
        assert_eq!(operation_status(&token)["state"], "pending");
        assert!(matches!(
            begin(&token, "control", &body, 1421, "second"),
            Begin::Reply(409, _)
        ));
        guard.finish(200, &json!({"result":{"runId":"run"}}));
        assert!(matches!(
            begin(&token, "control", &body, 1421, "third"),
            Begin::Reply(200, _)
        ));
        assert!(matches!(
            begin(&token, "control", &json!({"action":"stop"}), 1421, "fourth"),
            Begin::Reply(409, _)
        ));
        assert_eq!(operation_status(&token)["state"], "completed");
    }
    #[test]
    fn run_lookup_retry_can_be_claimed_once_and_never_reopens_a_dispatched_write() {
        let token = token();
        let body = json!({"action":"pause"});
        let attempt = || begin(&token, "control", &body, 1421, "request");
        let Begin::New(first) = attempt() else {
            panic!()
        };
        first.not_dispatched();
        let Begin::New(retry) = attempt() else {
            panic!()
        };
        assert!(
            matches!(attempt(), Begin::Reply(409, ref info) if info["errorInfo"]["code"] == "OPERATION_IN_PROGRESS")
        );
        // The same error *from dispatch* has a final receipt. A status or
        // error-code match alone must never authorize replay of a mutation.
        let (status, busy) = error_response(ApiError::lookup_busy(), "request");
        retry.finish(status, &busy);
        assert!(matches!(attempt(), Begin::Reply(503, info) if info == busy));
        assert_eq!(operation_status(&token)["state"], "completed");
    }
    #[test]
    fn receipts_never_repeat_unknown_expired_or_restarted_operations() {
        let token = token();
        let Begin::New(guard) = begin(&token, "save_graph", &json!({}), 1421, "first") else {
            panic!()
        };
        drop(guard);
        assert_eq!(operation_status(&token)["state"], "unknown");
        assert!(matches!(
            begin(&token, "save_graph", &json!({}), 1421, "again"),
            Begin::Reply(409, _)
        ));
        for stale in [
            format!("{}:0:{}", instance(), Uuid::new_v4()),
            format!("{}:{}:{}", Uuid::new_v4(), now_ms(), Uuid::new_v4()),
        ] {
            assert!(matches!(
                begin(&stale, "save_graph", &json!({}), 1421, "stale"),
                Begin::Reply(409, _)
            ));
        }
    }
}
