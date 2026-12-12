//! Bound what reaches the conversation, not what an author can search on disk.
//! Control JSON is never parsed from a preview. Output files are separate from
//! private localData and connection.json so restricted Runs can read just results.
use super::*;
use std::io::{Read, Write};

pub(super) const COMMAND: usize = 20 * 1024;
const TEXT: usize = 50 * 1024;

#[derive(Clone, Copy)]
pub(super) enum Kind {
    Command,
    Text,
    Control,
    Diagnostic,
}

fn spill(directory: &Path) -> Result<tempfile::NamedTempFile, String> {
    let dir = directory.join("outputs");
    crate::path_safety::real_child_path(directory, &dir, false)?;
    fs::create_dir_all(&dir).map_err(|e| e.to_string())?;
    crate::path_safety::real_child_path(directory, &dir, false)?;
    tempfile::Builder::new()
        .prefix("hook-")
        .suffix(".txt")
        .tempfile_in(&dir)
        .map_err(|e| e.to_string())
}

pub(super) fn capture(
    mut reader: impl Read,
    directory: &Path,
    kind: Kind,
) -> Result<(String, bool), String> {
    let limit = match kind {
        Kind::Command | Kind::Diagnostic => COMMAND,
        Kind::Text => TEXT,
        Kind::Control => prompt::LIMIT,
    };
    let mut preview = Vec::new();
    let mut file = None;
    let mut total = 0u64;
    let mut chunk = [0u8; 8192];
    let mut partial = 0;
    loop {
        let read = reader
            .read(&mut chunk[partial..])
            .map_err(|e| e.to_string())?;
        if read == 0 {
            if partial != 0 {
                return Err("Expected UTF-8 text".into());
            }
            break;
        }
        let size = partial + read;
        // Validate the whole input, not just the visible prefix. Carry a split
        // UTF-8 scalar to the next read rather than replacing it or losing bytes.
        let mut n = size;
        if matches!(kind, Kind::Text) {
            if let Err(error) = std::str::from_utf8(&chunk[..size]) {
                if error.error_len().is_some() {
                    return Err("Expected UTF-8 text".into());
                }
                n = error.valid_up_to();
            }
        }
        total += n as u64;
        if total > limit as u64 && file.is_none() {
            match kind {
                // Keep draining a child pipe even when its response is invalid.
                Kind::Control | Kind::Diagnostic => {
                    preview.extend_from_slice(&chunk[..limit - preview.len()]);
                    std::io::copy(&mut reader, &mut std::io::sink()).map_err(|e| e.to_string())?;
                    if matches!(kind, Kind::Control) {
                        return Err("Hook control JSON exceeds 8 MiB".into());
                    }
                    return Ok((String::from_utf8_lossy(&preview).into_owned(), true));
                }
                _ => {
                    let mut full = spill(directory)?;
                    full.write_all(&preview).map_err(|e| e.to_string())?;
                    file = Some(full);
                }
            }
        }
        if let Some(full) = &mut file {
            full.write_all(&chunk[..n]).map_err(|e| e.to_string())?;
        }
        if matches!(kind, Kind::Command) {
            // As in Pi's shell tool, keep the end (usually the actual failure).
            preview.extend_from_slice(&chunk[..n]);
            if preview.len() > limit {
                preview.drain(..preview.len() - limit);
            }
        } else {
            preview.extend_from_slice(&chunk[..n.min(limit - preview.len())]);
        }
        partial = size - n;
        chunk.copy_within(n..size, 0);
    }
    let Some(full) = file else {
        let text = if matches!(kind, Kind::Command | Kind::Diagnostic) {
            String::from_utf8_lossy(&preview).into_owned()
        } else {
            String::from_utf8(preview).map_err(|_| "Expected UTF-8 text")?
        };
        return Ok((text, false));
    };
    let path = crate::native::host_path(full.path());
    let note = format!(
        "\n[Truncated; full output ({total} bytes), read or grep: {}]",
        path.display()
    );
    let room = limit.saturating_sub(note.len());
    let bytes = if matches!(kind, Kind::Command) {
        let mut start = preview.len().saturating_sub(room);
        while start < preview.len() && preview[start] & 0xc0 == 0x80 {
            start += 1;
        }
        &preview[start..]
    } else {
        let mut end = room.min(preview.len());
        while end > 0 && end < preview.len() && preview[end] & 0xc0 == 0x80 {
            end -= 1;
        }
        &preview[..end]
    };
    let text = if matches!(kind, Kind::Command) {
        String::from_utf8_lossy(bytes).into_owned()
    } else {
        std::str::from_utf8(bytes)
            .map_err(|_| "Expected UTF-8 text")?
            .to_owned()
    };
    full.keep().map_err(|e| e.to_string())?;
    Ok((text + &note, true))
}

pub(super) fn message(directory: &Path, text: String) -> Result<String, String> {
    if text.len() <= TEXT {
        return Ok(text);
    }
    capture(text.as_bytes(), directory, Kind::Text).map(|r| r.0)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn ambient_compact_previews_keep_utf8_and_the_entire_original() {
        let tmp = tempfile::tempdir().unwrap();
        let dir = tmp.path();
        for (kind, limit) in [(Kind::Command, COMMAND), (Kind::Text, TEXT)] {
            let exact = "!".repeat(limit);
            assert_eq!(
                capture(exact.as_bytes(), dir, kind).unwrap(),
                (exact, false)
            );
            let original = format!("start{}end", "中文😃".repeat(12000));
            let (preview, truncated) = capture(original.as_bytes(), dir, kind).unwrap();
            assert!(truncated && !preview.contains('�') && preview.len() <= limit);
            assert_eq!(preview.starts_with("start"), matches!(kind, Kind::Text));
            assert_eq!(preview.contains("end\n["), matches!(kind, Kind::Command));
            let path = Path::new(
                preview
                    .split_once("grep: ")
                    .unwrap()
                    .1
                    .strip_suffix(']')
                    .unwrap(),
            );
            assert!(path.is_absolute() && path.starts_with(dir.join("outputs")));
            assert_eq!(fs::read_to_string(path).unwrap(), original);
        }
        let mut binary = vec![b'a'; TEXT + 9000];
        binary.push(0xff);
        assert!(capture(binary.as_slice(), dir, Kind::Text).is_err());
        assert_eq!(fs::read_dir(dir.join("outputs")).unwrap().count(), 2);
        let json = format!("{{\"prompt\":\"{}\"}}", "a".repeat(TEXT + 1));
        assert_eq!(
            capture(json.as_bytes(), dir, Kind::Control).unwrap(),
            (json, false)
        );
        assert!(capture(
            std::io::repeat(b' ').take((prompt::LIMIT + 1) as u64),
            dir,
            Kind::Control
        )
        .is_err());
    }
}
