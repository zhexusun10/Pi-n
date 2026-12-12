//! Correlate delivery evidence by execution and request, never by user text.
use super::{EventKind, Snapshot};
use serde::{Deserialize, Serialize};

#[derive(Clone, Copy, Debug, Eq, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum DeliveryStatus {
    Queued,
    Accepted,
    Consumed,
    Handled,
    Failed,
    Withdrawn,
    Unknown,
}

impl DeliveryStatus {
    pub(crate) fn response(event: &serde_json::Value) -> Option<(&str, Self, Option<String>)> {
        if event["type"] != "response" || event["command"] != "prompt" {
            return None;
        }
        let status = if event["success"] != true {
            Self::Failed
        } else {
            match event["data"]["disposition"].as_str() {
                Some("queued") => Self::Queued,
                Some("handled") => Self::Handled,
                _ => Self::Accepted,
            }
        };
        Some((
            event["id"].as_str()?,
            status,
            event["error"].as_str().map(str::to_owned),
        ))
    }

    pub(crate) fn as_str(self) -> &'static str {
        match self {
            Self::Queued => "queued",
            Self::Accepted => "accepted",
            Self::Consumed => "consumed",
            Self::Handled => "handled",
            Self::Failed => "failed",
            Self::Withdrawn => "withdrawn",
            Self::Unknown => "unknown",
        }
    }

    fn terminal(self) -> bool {
        matches!(
            self,
            Self::Consumed | Self::Handled | Self::Failed | Self::Withdrawn
        )
    }
}

impl Snapshot {
    /// End-to-end latency to the durable receipt, not just the pipe write.
    pub(crate) fn trace_delivery(&self, event: &super::Event) {
        let (id, status, role) = match &event.kind {
            EventKind::NodeSteerStatus {
                request_id, status, ..
            } => (request_id, status.as_str(), "execution"),
            EventKind::PlannerSteerStatus {
                request_id, status, ..
            } => (request_id, status.as_str(), "planner"),
            _ => return,
        };
        let sent = self.events.iter().rev().find(|prior| match &prior.kind {
            EventKind::Steered {
                request_id: Some(key),
                ..
            } => role == "execution" && key == id,
            EventKind::PlannerSteerSubmitted { request_id, .. } => {
                role == "planner" && request_id == id
            }
            _ => false,
        });
        if let Some(sent) = sent {
            let elapsed = super::now().saturating_sub(sent.timestamp);
            let metric = match status {
                "consumed" => "steer_consumption_ms",
                "accepted" | "handled" | "queued" | "failed" => "steer_ack_ms",
                _ => "steer_status_ms",
            };
            eprintln!("[Pi^n] [Delivery] role={role} status={status} {metric}={elapsed}");
        }
    }

    /// Only inspect complete engine records. Streamed evidence and the display
    /// record that proves it are appended in the same SQLite transaction.
    pub(crate) fn with_delivery_evidence(&self, mut batch: Vec<EventKind>) -> Vec<EventKind> {
        let mut evidence = Vec::new();
        for event in &batch {
            match event {
                EventKind::Output { execution_id, text }
                    if text.starts_with('{')
                        && (text.contains("\"piNRequestId\"") || text.contains("\"response\"")) =>
                {
                    let Ok(frame) = serde_json::from_str::<serde_json::Value>(text) else {
                        continue;
                    };
                    let (id, status, error) = if let Some(reply) = DeliveryStatus::response(&frame)
                    {
                        reply
                    } else if frame["type"] == "message_start" && frame["message"]["role"] == "user"
                    {
                        let Some(id) = frame["piNRequestId"].as_str() else {
                            continue;
                        };
                        (id, DeliveryStatus::Consumed, None)
                    } else {
                        continue;
                    };
                    let previous = evidence
                        .iter()
                        .rev()
                        .chain(self.events.iter().rev().map(|e| &e.kind))
                        .find_map(|kind| match kind {
                            EventKind::NodeSteerStatus {
                                execution_id: target,
                                request_id,
                                status,
                                ..
                            } if target == execution_id && request_id == id => Some(Some(*status)),
                            EventKind::Steered {
                                execution_id: target,
                                request_id: Some(request_id),
                                ..
                            } if target == execution_id && request_id == id => Some(None),
                            _ => None,
                        });
                    let Some(previous) = previous else { continue };
                    if previous == Some(status)
                        || (previous.is_some_and(DeliveryStatus::terminal)
                            && status != DeliveryStatus::Consumed)
                    {
                        continue;
                    }
                    evidence.push(EventKind::NodeSteerStatus {
                        execution_id: execution_id.clone(),
                        request_id: id.into(),
                        status,
                        error,
                    });
                }
                EventKind::Finished { execution_id, .. }
                | EventKind::Failed {
                    execution_id: Some(execution_id),
                    ..
                }
                | EventKind::MergerFinished { execution_id, .. }
                | EventKind::MergerFailed { execution_id, .. } => {
                    let mut seen = evidence
                        .iter()
                        .filter_map(|e| match e {
                            EventKind::NodeSteerStatus {
                                execution_id: target,
                                request_id,
                                ..
                            } if target == execution_id => Some(request_id.clone()),
                            _ => None,
                        })
                        .collect::<std::collections::BTreeSet<_>>();
                    for record in self.events.iter().rev() {
                        match &record.kind {
                            EventKind::NodeSteerStatus {
                                execution_id: target,
                                request_id,
                                ..
                            } if target == execution_id => {
                                seen.insert(request_id.clone());
                            }
                            EventKind::Steered {
                                execution_id: target,
                                request_id: Some(request_id),
                                ..
                            } if target == execution_id && !seen.contains(request_id) => {
                                evidence.push(EventKind::NodeSteerStatus {
                                    execution_id: execution_id.clone(),
                                    request_id: request_id.clone(),
                                    status: DeliveryStatus::Unknown,
                                    error: None,
                                });
                            }
                            EventKind::Started { execution, .. }
                            | EventKind::MergerStarted { execution }
                                if execution.id == *execution_id =>
                            {
                                break
                            }
                            _ => {}
                        }
                    }
                }
                _ => {}
            }
        }
        if evidence.is_empty() {
            return batch;
        }
        // Keep terminal events adjacent to their feedback/block barriers.
        evidence.append(&mut batch);
        evidence
    }
}
