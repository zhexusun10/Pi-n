//! Cheap selectors run before admission. User-defined conditions run only in
//! the worker that owns the durable receipt, never under a Run or SQLite lock.
use super::{inputs::Input, internal, trigger_script::Context};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use std::time::Duration;

#[derive(Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub(super) enum Events {
    One(String),
    Any(Vec<String>),
}

impl Events {
    pub(super) fn patterns(&self) -> &[String] {
        match self {
            Self::One(pattern) => std::slice::from_ref(pattern),
            Self::Any(patterns) => patterns,
        }
    }

    pub(super) fn validate(&self, builtin: bool) -> Result<(), String> {
        if self.patterns().is_empty() {
            return Err("wakeEvent requires at least one event type or pattern".into());
        }
        for pattern in self.patterns() {
            if pattern.trim().is_empty() {
                return Err("Empty wakeEvent pattern".into());
            }
            if builtin && !matches(pattern, internal::EVENT) {
                return Err(format!(
                    "Unknown internal event {pattern}; expected {}",
                    internal::EVENT
                ));
            }
        }
        Ok(())
    }

    pub(super) fn accepts(&self, kind: &str) -> bool {
        !kind.trim().is_empty() && self.patterns().iter().any(|pattern| matches(pattern, kind))
    }
}

// '*' matches any substring (including dots). All other characters are literal.
// Consume non-overlapping fragments in order without recursive backtracking.
pub(super) fn matches(pattern: &str, kind: &str) -> bool {
    let Some((prefix, rest)) = pattern.split_once('*') else {
        return pattern == kind;
    };
    let Some(mut tail) = kind.strip_prefix(prefix) else {
        return false;
    };
    let mut parts = rest.rsplitn(2, '*');
    let suffix = parts.next().unwrap_or_default();
    let Some(middle) = tail.strip_suffix(suffix) else {
        return false;
    };
    tail = middle;
    if let Some(fragments) = parts.next() {
        for part in fragments.split('*').filter(|s| !s.is_empty()) {
            let Some((_, remaining)) = tail.split_once(part) else {
                return false;
            };
            tail = remaining;
        }
    }
    true
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(untagged)]
pub(super) enum Condition {
    Script(String),
    Input(Input),
}

impl Condition {
    pub(super) fn validate(&self) -> Result<(), String> {
        match self {
            Self::Script(path) if path.trim().is_empty() || path.contains('\0') => {
                Err("Invalid condition script path".into())
            }
            Self::Script(_) => Ok(()),
            Self::Input(input) => input.validate("condition"),
        }
    }

    pub(super) fn needs_log(&self) -> bool {
        !matches!(self, Self::Input(Input::File { .. }))
    }

    /// Only explicit JSON false is a normal skip. A failed process, truncated
    /// output, malformed JSON or a missing verdict must not authorize a wake.
    pub(super) fn evaluate(&self, context: &Context<'_>) -> Result<Option<Value>, String> {
        let output = match self {
            Self::Script(path) => context.script_output(path),
            Self::Input(input) => input.verdict(context, Duration::from_secs(120)),
        }
        .map_err(|e| format!("condition: {e}"))?;
        let result: Value = serde_json::from_slice(super::json_document(output.as_bytes()))
            .map_err(|_| {
                "condition must return JSON true, false, or an object with boolean match"
            })?;
        match result
            .as_bool()
            .or_else(|| result.get("match").and_then(Value::as_bool))
        {
            Some(true) => Ok(Some(result)),
            Some(false) => Ok(None),
            None => Err("condition requires a boolean verdict".into()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::server::ambient_hooks::{Definition, HookEvent};
    use serde_json::json;
    use std::fs;

    #[test]
    fn ambient_wake_patterns_are_anchored_and_filters_remain_conjunctive() {
        for (pattern, kind, expected) in [
            ("*", "任意.事件", true),
            ("*", "  ", false),
            ("ci.*", "ci.", true),
            ("ci.*", "ciXdone", false),
            ("ci.*", "xci.done", false),
            ("ci.*.failed", "ci.a.b.failed", true),
            ("ci.*.failed", "ci.a.failed.next", false),
            ("*a**b*", "abc", true),
            ("*a*b*", "ba", false),
            ("ab*bc", "abc", false),
            ("条目*完成", "条目甲完成", true),
            ("build", "BUILD", false),
        ] {
            assert_eq!(
                Events::One(pattern.into()).accepts(kind),
                expected,
                "{pattern} vs {kind}"
            );
        }
        let mut manifest = json!({"name":"Check", "wakeEvent":["ci.*", "queue.done"], "matchFields":{"mode":"fast"},"dynamicPrompt":"Inspect"});
        let def: Definition = serde_json::from_value(manifest.clone()).unwrap();
        def.validate().unwrap();
        for (kind, mode, ok) in [
            ("ci.job", "fast", true),
            ("queue.done", "fast", true),
            ("ci.job", "slow", false),
            ("queue.next", "fast", false),
        ] {
            let event: HookEvent =
                serde_json::from_value(json!({"id":"1","type":kind,"payload":{"mode":mode}}))
                    .unwrap();
            assert_eq!(def.matches_event(&event), ok);
        }
        for invalid in [json!([]), json!(["*", " "]), json!("  ")] {
            manifest["wakeEvent"] = invalid;
            assert!(serde_json::from_value::<Definition>(manifest.clone())
                .unwrap()
                .validate()
                .is_err());
        }
    }

    #[test]
    fn ambient_wake_condition_handles_file_and_program_and_never_trusts_truthy_strings() {
        let dir = tempfile::tempdir().unwrap();
        let context = Context {
            project: dir.path().to_str().unwrap(),
            directory: dir.path(),
            event: r#"{"id":"test","type":"job","payload":{"n":7}}"#,
            source_log: None,
        };
        let gate: Condition = serde_json::from_value(json!({"file":"enabled.json"})).unwrap();
        assert!(gate.evaluate(&context).is_err());
        for invalid in ["", "yes", "1", "\"false\"", "{}", "{\"match\":\"true\"}"] {
            fs::write(dir.path().join("enabled.json"), invalid).unwrap();
            assert!(gate.evaluate(&context).is_err());
        }
        fs::write(dir.path().join("enabled.json"), "\u{feff}false\r\n").unwrap();
        assert_eq!(gate.evaluate(&context).unwrap(), None);
        fs::write(dir.path().join("enabled.json"), "true").unwrap();
        assert_eq!(gate.evaluate(&context).unwrap(), Some(json!(true)));
        let command: Condition = serde_json::from_value(json!({
            "program":"node",
            "args":["-e","const e=JSON.parse(require('fs').readFileSync(0,'utf8'));console.log(JSON.stringify({match:e.payload.n>5,n:e.payload.n}));"]
        })).unwrap();
        assert_eq!(
            command.evaluate(&context).unwrap(),
            Some(json!({"match":true,"n":7}))
        );
        let failed: Condition = serde_json::from_value(
            json!({"program":"node","args":["-e","console.log(true);process.exitCode=1"]}),
        )
        .unwrap();
        assert!(failed.evaluate(&context).is_err());
    }
}
