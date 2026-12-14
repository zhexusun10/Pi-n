//! Opt-in local turn timings. Never serialize provider payloads, tool arguments,
//! prompt text, URLs or credentials. All offsets use the same monotonic clock.
use super::{host::TurnBinding, output_buffer, request_agent_kind, PiRequest, PiRole};
use serde_json::{json, Value};
use std::time::Instant;

pub(super) struct Timing {
    start: Instant,
    values: Value,
    inline_thinking: bool,
    pub(super) first_text_ms: Option<u64>,
    reported: bool,
}

impl Timing {
    pub(super) fn new(request: &PiRequest<'_>, binding: &TurnBinding) -> Self {
        let start = binding.launch_started;
        let elapsed = start.elapsed().as_millis() as u64;
        let mode = match request.role {
            PiRole::Planner => "planner",
            PiRole::NodeAgent if request_agent_kind(request) == Some("serial") => "direct",
            _ => "node",
        };
        let env = |name: &str| {
            request
                .environment
                .iter()
                .find(|(k, _)| *k == name)
                .map(|(_, v)| v)
        };
        Self {
            start,
            inline_thinking: false,
            first_text_ms: None,
            reported: false,
            values: json!({
                "turn": uuid::Uuid::new_v4(), "run": env("PI_N_ACTIVE_RUN_ID"),
                "execution": env("PI_N_NODE_EXECUTION_ID"), "mode": mode, "stage": binding.stage,
                "launchAt": crate::model::now().saturating_sub(elapsed), "launchMs": elapsed,
            }),
        }
    }

    pub(super) fn provider(&mut self, phase: &str) {
        if self.first_text_ms.is_some() {
            return;
        }
        let key = match phase {
            "provider_request" => "requestMs",
            "provider_headers" => "headersMs",
            "provider_stream" => "streamMs",
            _ => return,
        };
        if self.values[key].is_null() {
            let elapsed = self.start.elapsed().as_millis() as u64;
            self.values[key] = elapsed.into();
            eprintln!(
                "[Pi^n] [Timing] turn={} {phase}_ms={elapsed}",
                self.values["turn"]
            );
        }
    }

    pub(super) fn observe(&mut self, event: &mut Value) {
        if self.reported {
            return;
        }
        if self.first_text_ms.is_none() {
            if event["type"] == "message_start" || event["type"] == "message_end" {
                self.inline_thinking = false;
            }
            let Some(delta) = output_buffer::delta(event) else { return };
            let mut visible = false;
            let mut thinking = false;
            if event["assistantMessageEvent"]["type"] == "thinking_delta" {
                thinking = !delta.trim().is_empty();
            } else {
                crate::compact_transcript::visit_inline_text(delta, &mut self.inline_thinking, |part, hidden| {
                    if !part.trim().is_empty() {
                        if hidden { thinking = true; } else { visible = true; }
                    }
                });
            }
            let elapsed = self.start.elapsed().as_millis() as u64;
            if thinking && self.values["thinkingMs"].is_null() {
                self.values["thinkingMs"] = elapsed.into();
            }
            if visible {
                self.first_text_ms = Some(elapsed);
                self.values["textMs"] = elapsed.into();
                event["piNTiming"] = self.values.clone();
            }
        } else if event["type"] == "message_end"
            && event["message"]["role"] == "assistant"
        {
            // Settled projections can elide the first delta. Preserve the same
            // identity on its terminal record, not on later tool-loop replies.
            self.reported = true;
            let message = &event["message"];
            let usage = &message["usage"];
            let count = |key: &str| usage[key].as_u64().unwrap_or_default();
            let input = count("input")
                .saturating_add(count("cacheRead"))
                .saturating_add(count("cacheWrite"));
            let model = message["responseModel"]
                .as_str()
                .or_else(|| message["model"].as_str());
            // A per-process pseudonym permits grouping identical models without
            // logging provider/model labels (which can include private URLs).
            use std::hash::{BuildHasher, RandomState};
            static SALT: std::sync::OnceLock<RandomState> = std::sync::OnceLock::new();
            let group = SALT
                .get_or_init(RandomState::new)
                .hash_one((message["provider"].as_str(), model));
            eprintln!(
                "[Pi^n] [Timing] turn={} model_group={group:x} prompt_tokens={input} cache_read={}",
                self.values["turn"],
                count("cacheRead")
            );
            event["piNTiming"] = self.values.take();
        }
    }
}

#[test]
fn timing_waits_for_visible_text_after_inline_reasoning() {
    let mut clock = Timing {
        start: Instant::now(), values: json!({}), inline_thinking: false,
        first_text_ms: None, reported: false,
    };
    let mut observe = |delta: &str| {
        let mut event = json!({"type":"message_update", "assistantMessageEvent":{"type":"text_delta", "delta":delta}});
        clock.observe(&mut event);
        event["piNTiming"].take()
    };
    assert!(observe(" <think>reasoning").is_null());
    assert!(observe("still thinking").is_null());
    assert!(observe("</think>\n<thought>more").is_null());
    let marker = observe("</thought>answer");
    assert!(marker["thinkingMs"].is_u64());
    assert!(marker["textMs"].is_u64());
    assert!(observe("more answer").is_null());
}
