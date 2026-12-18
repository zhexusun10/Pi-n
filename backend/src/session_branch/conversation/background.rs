//! A fork walks exactly one selected prefix. Match Pi's hidden Bash deliveries
//! to earlier receipts on that path, without copying custom messages to the UI.
use super::*;

#[derive(Default)]
pub(super) struct BackgroundCalls(HashMap<String, String>);

impl BackgroundCalls {
    pub(super) fn receipt(&mut self, msg: &Value) {
        if msg["toolName"] != "bash" || msg["isError"] == true {
            return;
        }
        if let (Some(job), Some(call)) =
            (msg["details"]["jobId"].as_str(), msg["toolCallId"].as_str())
        {
            if !job.is_empty() && !call.is_empty() {
                self.0.insert(job.into(), call.into());
            }
        }
    }

    pub(super) fn completion(&mut self, raw: &str) -> Option<Value> {
        if self.0.is_empty() || !raw.contains("bash-background-result") {
            return None;
        }
        let entry: Value = serde_json::from_str(raw).ok()?;
        if entry["customType"] != "bash-background-result" || entry["display"] != false {
            return None;
        }
        let job = entry["details"]["jobId"].as_str()?;
        let call = self.0.get(job)?;
        let frame = &entry["details"]["piNBashResult"];
        let mut end = if frame.is_null() {
            legacy_result(&entry, job)?
        } else {
            if frame["type"] != "pi_n_bash_result" || frame["toolCallId"] != *call {
                return None;
            }
            let result = &frame["result"];
            let details = &result["details"];
            let status = details["bashStatus"].as_str()?;
            if !matches!(status, "completed" | "failed" | "timed_out" | "cancelled") {
                return None;
            }
            // Rebuild the same small display payload. No arbitrary extension
            // metadata, command arguments or file evidence crosses a fork.
            json!({
                "durationMs":frame["durationMs"].as_u64(), "isError":status != "completed",
                "result":{
                    "content":[{"type":"text","text":result["content"][0]["text"].as_str()?}],
                    "details":{"bashStatus":status, "exitCode":details["exitCode"].as_i64(),
                        "truncation":{"truncated":details["truncation"]["truncated"].as_bool()?}},
                }
            })
        };
        end["type"] = "tool_execution_end".into();
        end["toolName"] = "bash".into();
        end["toolCallId"] = self.0.remove(job)?.into();
        Some(end)
    }
}

// Older entries have only the bounded plugin envelope. Read the exit code
// from its header, never from command output, and unescape exactly once.
fn legacy_result(entry: &Value, job: &str) -> Option<Value> {
    let (header, body) = entry["content"]
        .as_str()?
        .strip_prefix(&format!("<background-result id=\"{job}\""))?
        .strip_suffix("\n</background-result>")?
        .split_once(">\n")?;
    let code = if header.is_empty() {
        None
    } else {
        Some(
            header
                .strip_prefix(" exit_code=\"")?
                .strip_suffix('"')?
                .parse::<i64>()
                .ok()?,
        )
    };
    let path = entry["details"]["fullOutputPath"].as_str();
    let body = if path.is_some() && body.starts_with("Command: ") {
        body.split_once('\n')?
            .1
            .strip_prefix("Full output: ")?
            .split_once('\n')?
            .1
    } else {
        body
    };
    let mut text = body
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&");
    if let Some(path) = path {
        text.push_str("\n\nFull output: ");
        text.push_str(path);
    }
    let failed = code != Some(0);
    let mut result = json!({
        "isError":failed, "result":{"content":[{"type":"text", "text":text}],
            "details":{"bashStatus":if failed { "failed" } else { "completed" }, "exitCode":code}},
    });
    if body == "[Job details truncated]" {
        result["result"]["details"]["truncation"] = json!({"truncated":true});
    }
    Some(result)
}
