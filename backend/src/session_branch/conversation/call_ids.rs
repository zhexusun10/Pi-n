//! Providers may reuse a call ID across turns. A fork's display log spans
//! the entire selected branch, including jobs that outlive their original turn.
use super::*;
use std::{borrow::Cow, collections::VecDeque};

#[derive(Default)]
pub(super) struct DisplayIds {
    seen: HashSet<String>,
    pending: HashMap<String, VecDeque<String>>,
}

impl DisplayIds {
    fn allocate(&mut self, raw: &str) -> String {
        // Match the live projection. Only Pi children use /<ordinal> suffixes.
        let nested = raw.rsplit_once('/').is_some_and(|(_, tail)| {
            !tail.is_empty() && tail.bytes().all(|b| b.is_ascii_digit())
        });
        let mut id = if nested {
            Uuid::new_v4().to_string()
        } else {
            raw.to_owned()
        };
        while !self.seen.insert(id.clone()) {
            id = Uuid::new_v4().to_string();
        }
        id
    }

    pub(super) fn assistant(&mut self, line: &mut Cow<'_, str>) -> Result<(), String> {
        // A previous aborted reply can leave declarations without a result.
        self.pending.clear();
        if !line.contains("\"toolCall\"") {
            return Ok(());
        }
        let mut display: Value = serde_json::from_str(line).map_err(|e| e.to_string())?;
        let mut changed = false;
        if let Some(parts) = display["message"]["content"].as_array_mut() {
            for part in parts.iter_mut().filter(|part| part["type"] == "toolCall") {
                let Some(raw) = part["id"].as_str().filter(|s| !s.is_empty()) else {
                    continue;
                };
                let id = self.allocate(raw);
                // Pi persists parallel tool results in declaration order.
                self.pending
                    .entry(raw.into())
                    .or_default()
                    .push_back(id.clone());
                if id != raw {
                    part["id"] = id.into();
                    changed = true;
                }
            }
        }
        if changed {
            *line = Cow::Owned(display.to_string());
        }
        Ok(())
    }

    pub(super) fn result(&mut self, raw: &str) -> String {
        if raw.is_empty() {
            return String::new();
        }
        self.pending
            .get_mut(raw)
            .and_then(VecDeque::pop_front)
            .unwrap_or_else(|| self.allocate(raw))
    }
}

pub(super) fn remap_result(msg: &mut Value, raw: &str, display: &str) {
    msg["toolCallId"] = display.into();
    // Pi encodes the whole ancestry in each child ID. Leave tool arguments
    // and output untouched, even when they happen to contain that same ID.
    for field in ["nestedCalls", "details"] {
        if field == "details" && msg["toolName"] != "codemode" {
            continue;
        }
        let Some(calls) = msg
            .get_mut(field)
            .and_then(|record| record.get_mut("calls"))
            .and_then(Value::as_array_mut)
        else {
            continue;
        };
        for call in calls {
            if let Some(suffix) = call["id"]
                .as_str()
                .and_then(|s| s.strip_prefix(raw))
                .filter(|s| s.starts_with('/'))
            {
                call["id"] = format!("{display}{suffix}").into();
            }
        }
    }
}
