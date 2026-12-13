//! Opt-in JSON Lines transport for a supervised listener. The receiver already
//! knows the Hook, so the program needs neither a URL nor a bearer token.
use super::*;
use std::time::Duration;

pub(super) struct Sink {
    pub service: Weak<Service>,
    pub root: PathBuf,
    pub directory: PathBuf,
    pub id: String,
    pub active: ActiveHook,
    // Compare the exact published encoding without reserializing on each line.
    pub snapshot: String,
    pub stopped: AtomicBool,
}

impl Sink {
    pub fn read(&self, pipe: impl Read, observation: &listeners::Observation) {
        let mut input = BufReader::new(pipe);
        let mut line = Vec::new();
        while !self.stopped.load(Ordering::Acquire) {
            let (event, finish) = match next_event(&mut input, &mut line) {
                Ok(Frame::End) => {
                    if !self.stopped.load(Ordering::Acquire) {
                        observation.input(&self.id, Some("stdout-closed"));
                    }
                    break;
                }
                Ok(Frame::Event(event)) => (Some(event), false),
                Ok(Frame::Finish(event)) => (event, true),
                Ok(Frame::Invalid) => {
                    observation.input(&self.id, Some("invalid-line"));
                    eprintln!(
                        "Hook {}: expected one JSON event per stdout line (64 KiB maximum)",
                        self.id
                    );
                    continue;
                }
                Err(error) => {
                    observation.input(&self.id, Some("read-failed"));
                    eprintln!("Hook {}: cannot read listener stdout: {error}", self.id);
                    break;
                }
            };
            // A 429 rolls back the receipt. Pause this pipe rather than dropping
            // events or building an unbounded queue. Already claimed events use
            // exactly the same deduplication key as an independent HTTP sender.
            while !self.stopped.load(Ordering::Acquire) {
                // Avoid opening a database connection for every busy retry.
                // receive() still acquires the actual slot atomically.
                if event.is_some() && WORKERS.load(Ordering::Acquire) >= WorkerSlot::LIMIT {
                    thread::sleep(Duration::from_millis(50));
                    continue;
                }
                let Some(service) = self.service.upgrade() else {
                    return;
                };
                let result = database(&self.root).map_err(internal).and_then(|mut db| {
                    let Some(event) = &event else {
                        let permit = completion::Permit::reserve(&self.id)?;
                        return permit
                            .commit(&mut db, &self.root, &self.directory, &self.snapshot, None)
                            .map(|_| (200, Value::Null))
                            .map_err(internal);
                    };
                    receive_external(
                        db,
                        &service,
                        &self.id,
                        self.active.clone(),
                        &self.snapshot,
                        &self.directory,
                        event.clone(),
                        finish,
                    )
                });
                match result {
                    Ok((code, _)) => {
                        observation.input(&self.id, None);
                        if event.is_none() {
                            return;
                        }
                        // Keep the supervisor from restarting a producer that
                        // exited immediately after its final line. Failed
                        // deliveries release the permit and can be retried.
                        if finish && code == 202 {
                            while !self.stopped.load(Ordering::Acquire)
                                && completion::pending(&self.id)
                            {
                                thread::sleep(Duration::from_millis(25));
                            }
                        }
                        break;
                    }
                    Err((429, _)) => thread::sleep(Duration::from_millis(50)),
                    Err((code, reason)) => {
                        let issue = match (code, reason.as_str()) {
                            (409, "Event id reused with different content") => "id-conflict",
                            (403, _) => "reserved",
                            _ => "rejected",
                        };
                        observation.input(&self.id, Some(issue));
                        // Never log the event or the contents of a malformed line.
                        eprintln!("Hook {}: listener event rejected ({code})", self.id);
                        break;
                    }
                }
            }
        }
    }
}

enum Frame {
    Event(Value),
    Finish(Option<Value>),
    Invalid,
    End,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Finish {
    finished: bool,
    #[serde(default)]
    event: Option<Map<String, Value>>,
}

// A crashed producer's incomplete last line isn't an event. Discard the entire
// oversized record, even if its tail happens to contain another valid object.
fn next_event(input: &mut impl BufRead, line: &mut Vec<u8>) -> std::io::Result<Frame> {
    line.clear();
    let len = input
        .take((EXTERNAL_LIMIT + 2) as u64)
        .read_until(b'\n', line)?;
    if len == 0 {
        return Ok(Frame::End);
    }
    if line.last() != Some(&b'\n') {
        input.skip_until(b'\n')?;
        return Ok(Frame::Invalid);
    }
    line.pop();
    if line.last() == Some(&b'\r') {
        line.pop();
    }
    if line.len() > EXTERNAL_LIMIT {
        return Ok(Frame::Invalid);
    }
    Ok(match serde_json::from_slice(line) {
        // A control line is distinct from the event envelope. A field named
        // finished in an event payload remains ordinary untrusted data.
        Ok(Value::Object(fields)) if fields.contains_key("finished") => {
            // Reject duplicate fields as well as extra keys. A malformed final
            // event must never turn into an immediate silent stop.
            match serde_json::from_slice::<Finish>(line) {
                Ok(Finish {
                    finished: true,
                    event: Some(event),
                }) => Frame::Finish(Some(Value::Object(event))),
                Ok(Finish {
                    finished: true,
                    event: None,
                }) if !fields.contains_key("event") => Frame::Finish(None),
                _ => Frame::Invalid,
            }
        }
        Ok(value @ Value::Object(_)) => Frame::Event(value),
        _ => Frame::Invalid,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ambient_pipe_finish_requires_explicit_control_line() {
        let frame =
            |s: &str| next_event(&mut format!("{s}\n").as_bytes(), &mut Vec::new()).unwrap();
        assert!(matches!(frame(r#"{"finished":true}"#), Frame::Finish(None)));
        assert!(matches!(
            frame(r#"{"id":"x","type":"job","payload":{"finished":true}}"#),
            Frame::Event(_)
        ));
        for bad in [
            r#"{"finished":false}"#,
            r#"{"finished":"true"}"#,
            r#"{"finished":true,"event":null}"#,
            r#"{"finished":true,"event":[]}"#,
            r#"{"finished":false,"finished":true}"#,
            r#"{"finished":true,"id":"oops"}"#,
        ] {
            assert!(matches!(frame(bad), Frame::Invalid), "{bad}");
        }
    }

    #[test]
    fn ambient_pipe_framing_is_bounded_and_recovers_after_bad_lines() {
        let json = r#"{"type":"job","id":"一","payload":{}}"#;
        let bytes = format!(
            "{}{}\r\n{}{}\nnot-json\n{json}\n{json}",
            " ".repeat(EXTERNAL_LIMIT - json.len()),
            json,
            " ".repeat(EXTERNAL_LIMIT + 4),
            json
        );
        let mut input = BufReader::with_capacity(3, bytes.as_bytes());
        let mut line = Vec::new();
        for valid in [true, false, false, true, false] {
            match next_event(&mut input, &mut line).unwrap() {
                Frame::Event(item) if valid => assert_eq!(item["id"], "一"),
                Frame::Invalid if !valid => (),
                _ => panic!("unexpected stdout frame"),
            }
            assert!(line.len() <= EXTERNAL_LIMIT + 2);
        }
        assert!(matches!(
            next_event(&mut input, &mut line).unwrap(),
            Frame::End
        ));
    }
}
