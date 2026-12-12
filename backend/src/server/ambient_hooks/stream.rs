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
    pub stopped: AtomicBool,
}

impl Sink {
    pub fn read(&self, pipe: impl Read) {
        let mut input = BufReader::new(pipe);
        let mut line = Vec::new();
        while !self.stopped.load(Ordering::Acquire) {
            let event = match next_event(&mut input, &mut line) {
                Ok(Frame::End) => break,
                Ok(Frame::Event(event)) => event,
                Ok(Frame::Invalid) => {
                    eprintln!(
                        "Hook {}: expected one JSON event per stdout line (64 KiB maximum)",
                        self.id
                    );
                    continue;
                }
                Err(error) => {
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
                if WORKERS.load(Ordering::Acquire) >= WorkerSlot::LIMIT {
                    thread::sleep(Duration::from_millis(50));
                    continue;
                }
                let Some(service) = self.service.upgrade() else {
                    return;
                };
                let result = database(&self.root).map_err(internal).and_then(|db| {
                    receive_external(
                        db,
                        &service,
                        &self.id,
                        self.active.clone(),
                        &self.directory,
                        event.clone(),
                    )
                });
                match result {
                    Ok(_) => break,
                    Err((429, _)) => thread::sleep(Duration::from_millis(50)),
                    Err((code, _)) => {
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
    Invalid,
    End,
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
        Ok(value @ Value::Object(_)) => Frame::Event(value),
        _ => Frame::Invalid,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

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
