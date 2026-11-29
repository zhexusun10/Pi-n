use crate::file_changes::operations::{ToolEvidence, FIELD, INCOMPLETE};
use serde_json::{json, Value};
use std::{path::PathBuf, sync::mpsc::Sender};

const TITLE: &str = "pi-n:tool-file-evidence:v1";
const MAX_REQUEST_BYTES: usize = 256 * 1024;

pub(super) struct EvidenceBridge {
    root: PathBuf,
    evidence: ToolEvidence,
}

impl EvidenceBridge {
    pub(super) fn new(root: PathBuf) -> Self {
        Self {
            root,
            evidence: ToolEvidence::default(),
        }
    }

    pub(super) fn insert_result(&mut self, event: &mut Value) {
        if event["type"] != "tool_execution_end" {
            return;
        }
        if let Some(id) = event["toolCallId"].as_str() {
            // Failed Bash calls can still have completed earlier commands in
            // the same invocation. Failed write/edit calls stay uncommitted.
            let failed = event["isError"] == true || event["result"]["isError"] == true;
            if failed && matches!(event["toolName"].as_str(), Some("write" | "edit")) {
                self.evidence.discard(id);
            } else {
                let complete = self.evidence.take_complete(id);
                let observations = self.evidence.take(id);
                if !complete
                    && matches!(event["toolName"].as_str(), Some("bash" | "write" | "edit"))
                {
                    event[INCOMPLETE] = true.into();
                }
                if let Some(observations) = observations {
                    event[FIELD] = observations;
                }
            }
        }
    }

    fn sample(&mut self, message: &str) -> Option<()> {
        if message.len() > MAX_REQUEST_BYTES {
            return None;
        }
        let request: Value = serde_json::from_str(message).ok()?;
        let id = request["id"]
            .as_str()
            .filter(|id| !id.is_empty() && id.len() <= 512)?;
        match request["phase"].as_str()? {
            "begin" => {
                let tool = request["tool"]
                    .as_str()
                    .filter(|tool| matches!(*tool, "bash" | "write" | "edit"))?;
                self.evidence.begin(&self.root, id, tool, &request["args"]);
            }
            "finish" => self.evidence.finish(&self.root, id),
            "discard" => self.evidence.discard(id),
            _ => return None,
        }
        Some(())
    }
}

pub(super) fn handle_request(
    evidence: Option<&mut EvidenceBridge>,
    event: &Value,
    sender: Option<&Sender<String>>,
) -> bool {
    if event["type"] != "extension_ui_request"
        || event["method"] != "confirm"
        || event["title"] != TITLE
    {
        return false;
    }
    let observed = evidence
        .zip(event["message"].as_str())
        .and_then(|(bridge, message)| bridge.sample(message))
        .is_some();
    if let (Some(sender), Some(id)) = (sender, event["id"].as_str()) {
        let _ = sender.send(
            json!({ "type":"extension_ui_response", "id":id, "confirmed":observed }).to_string(),
        );
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::file_changes::{
        file_diff::{compute_transcript_file_diff, DiffLineKind},
        parse_jsonl_file_changes,
    };
    use std::{fs, sync::mpsc};

    #[test]
    fn tool_file_evidence_drives_summary_and_diff_with_delayed_tool_events() {
        let root = tempfile::tempdir().unwrap();
        let root_path = root.path();
        let mut bridge = EvidenceBridge::new(root_path.to_owned());
        let (sender, receiver) = mpsc::channel();
        let mut transcript = String::new();
        let file = root_path.join("notes.txt");
        fs::write(&file, "user edit made after run start\n").unwrap();

        for (id, contents) in [
            ("noop", None),
            ("first", Some("user edit made after run start\nfirst\n")),
            (
                "second",
                Some("user edit made after run start\nfirst\nsecond\n"),
            ),
        ] {
            let args = json!({ "command": "sed -i s/nomatch/replace/ notes.txt" });
            for phase in ["begin", "finish"] {
                if phase == "finish" {
                    if let Some(contents) = contents {
                        fs::write(&file, contents).unwrap();
                    }
                }
                let request = json!({ "type":"extension_ui_request", "method":"confirm", "title":TITLE, "id":"transport",
                    "message":json!({"phase":phase, "id":id, "tool":"bash", "args":args}).to_string() });
                assert!(handle_request(Some(&mut bridge), &request, Some(&sender)));
                let reply: Value = serde_json::from_str(&receiver.recv().unwrap()).unwrap();
                assert_eq!(reply["confirmed"], true);
            }
            let start = json!({"type":"tool_execution_start", "toolCallId":id, "toolName":"bash", "args":args});
            let mut end = json!({"type":"tool_execution_end", "toolCallId":id, "toolName":"bash", "isError": id == "second"});
            bridge.insert_result(&mut end);
            use std::fmt::Write;
            writeln!(transcript, "{start}\n{end}").unwrap();
        }
        fs::write(&file, "later user edit\n").unwrap();
        let root = root_path.to_str().unwrap();
        let summary = parse_jsonl_file_changes(&transcript, "task", "exec", root, root, false);
        assert_eq!(
            (
                summary.total_files,
                summary.total_additions,
                summary.total_deletions
            ),
            (1, 2, 0)
        );
        let diff =
            compute_transcript_file_diff(&transcript, "notes.txt", root, root, false, 100).unwrap();
        let added: Vec<_> = diff
            .lines
            .iter()
            .filter(|line| line.kind == DiffLineKind::Added)
            .map(|line| line.text.as_str())
            .collect();
        assert_eq!(added, ["first", "second"]);
    }

    #[test]
    fn direct_net_replays_only_the_final_observed_change() {
        use std::fmt::Write;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_str().unwrap();
        let file = dir.path().join("notes.txt");
        let base: String = (1..=1000).map(|n| format!("line {n}\n")).collect();
        fs::write(&file, &base).unwrap();
        let sparse = base
            .replace("line 1\n", "first\n")
            .replace("line 1000\n", "last\n");
        let final_edit = base.replace("line 1000\n", "last\n");
        let mut bridge = EvidenceBridge::new(dir.path().to_owned());
        let mut log = String::new();
        for (id, text, expected) in [
            ("one", sparse.as_str(), 2),
            ("two", final_edit.as_str(), 1),
            ("undo", &base, 0),
        ] {
            let args = json!({"path":"notes.txt"});
            bridge.evidence.begin(dir.path(), id, "write", &args);
            fs::write(&file, text).unwrap();
            bridge.evidence.finish(dir.path(), id);
            let mut end = json!({"type":"tool_execution_end","toolName":"write","toolCallId":id});
            bridge.insert_result(&mut end);
            writeln!(log, "{end}").unwrap();
            let rows = parse_jsonl_file_changes(&log, "node", "exec", root, root, false);
            assert!(!rows.incomplete);
            assert_eq!(
                (rows.total_files, rows.total_additions),
                (usize::from(expected != 0), expected)
            );
            let diff = compute_transcript_file_diff(&log, "notes.txt", root, root, false, 1500);
            assert_eq!(diff.is_some(), expected != 0);
            if let Some(diff) = diff {
                let count = |kind| diff.lines.iter().filter(|line| line.kind == kind).count();
                assert_eq!(count(DiffLineKind::Added), expected);
                assert_eq!(count(DiffLineKind::Removed), expected);
                assert_eq!(count(DiffLineKind::Removed), rows.total_deletions);
            }
        }
    }

    #[test]
    fn direct_net_removes_temporary_file_and_marks_opaque_script_coverage() {
        use std::fmt::Write;
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path().to_str().unwrap();
        let file = dir.path().join("notes.txt");
        let mut bridge = EvidenceBridge::new(dir.path().to_owned());
        let mut log = String::new();
        for (id, tool, args) in [
            ("create", "write", json!({"path":"notes.txt"})),
            ("remove", "bash", json!({"command":"rm notes.txt"})),
            ("script", "bash", json!({"command":"sh generate.sh"})),
        ] {
            bridge.evidence.begin(dir.path(), id, tool, &args);
            match id {
                "create" => fs::write(&file, "temporary").unwrap(),
                "remove" => fs::remove_file(&file).unwrap(),
                _ => fs::write(dir.path().join("generated.txt"), "generated").unwrap(),
            }
            bridge.evidence.finish(dir.path(), id);
            let mut end = json!({"type":"tool_execution_end","toolName":tool,"toolCallId":id});
            bridge.insert_result(&mut end);
            writeln!(log, "{end}").unwrap();
            let rows = parse_jsonl_file_changes(&log, "node", "exec", root, root, false);
            assert_eq!(rows.incomplete, id == "script");
            assert_eq!(rows.total_files, usize::from(id == "create"));
        }
        assert!(compute_transcript_file_diff(&log, "notes.txt", root, root, false, 100).is_none());
    }

    #[test]
    fn discarded_write_cannot_bridge_two_successful_changes() {
        use std::fmt::Write;
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("notes.txt");
        let root = dir.path().to_str().unwrap();
        for middle_failed in [true, false] {
            fs::write(&file, "base\n").unwrap();
            let mut bridge = EvidenceBridge::new(dir.path().to_owned());
            let mut log = String::new();
            let args = json!({"path":"notes.txt"});
            for (id, text) in [
                ("first", "base\nfirst\n"),
                ("middle", "base\nfirst\npartial\n"),
                ("last", "base\nfirst\npartial\nlast\n"),
            ] {
                bridge.evidence.begin(dir.path(), id, "write", &args);
                fs::write(&file, text).unwrap();
                bridge.evidence.finish(dir.path(), id);
            }
            // Even if the results arrive after all samples, only accepted
            // writes belong in the net diff. No result may resample the file.
            for id in ["first", "middle", "last"] {
                let mut end = json!({"type":"tool_execution_end", "toolName":"write",
                    "toolCallId":id, "isError":middle_failed && id == "middle"});
                bridge.insert_result(&mut end);
                writeln!(log, "{end}").unwrap();
            }
            let summary = parse_jsonl_file_changes(&log, "node", "exec", root, root, false);
            let expected: &[&str] = if middle_failed {
                &["first", "last"]
            } else {
                &["first", "partial", "last"]
            };
            assert_eq!(summary.total_additions, expected.len());
            assert_eq!(summary.incomplete, middle_failed);
            let diff =
                compute_transcript_file_diff(&log, "notes.txt", root, root, false, 100).unwrap();
            let added: Vec<_> = diff.lines.iter()
                .filter(|line| line.kind == DiffLineKind::Added)
                .map(|line| line.text.as_str())
                .collect();
            assert_eq!(added, expected);
        }
    }

    #[test]
    fn failed_write_does_not_add_summary_or_diff_rows() {
        let root = tempfile::tempdir().unwrap();
        let file = root.path().join("notes.txt");
        fs::write(&file, "before\n").unwrap();
        let mut bridge = EvidenceBridge::new(root.path().to_owned());
        let args = json!({ "path": "notes.txt", "content": "after\n" });
        assert!(bridge
            .sample(
                &json!({ "phase": "begin", "id": "failed", "tool": "write", "args": args })
                    .to_string()
            )
            .is_some());
        fs::write(&file, "partial\n").unwrap();
        assert!(bridge
            .sample(&json!({ "phase": "finish", "id": "failed" }).to_string())
            .is_some());

        let start = json!({ "type": "tool_execution_start", "toolCallId": "failed", "toolName": "write", "args": args });
        let mut end = json!({ "type": "tool_execution_end", "toolCallId": "failed", "toolName": "write", "isError": true });
        bridge.insert_result(&mut end);
        let transcript = format!("{start}\n{end}\n");
        let root = root.path().to_str().unwrap();
        assert!(
            parse_jsonl_file_changes(&transcript, "task", "exec", root, root, false).is_empty()
        );
        assert!(
            compute_transcript_file_diff(&transcript, "notes.txt", root, root, false, 100)
                .is_none()
        );
    }
}
