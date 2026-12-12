//! Image validation, safe destination names and OS preview/save commands.
#[cfg(target_os = "windows")]
use crate::platform::shell_execute_open;
use crate::{codec, commands::write_bytes_atomically};
#[cfg(target_os = "macos")]
use crate::{commands::AtomicFlagReset, macos_window};
use std::path::{Path, PathBuf};
#[cfg(target_os = "macos")]
use std::sync::atomic::{AtomicBool, Ordering};
use tauri::Manager;

const MAX_DESKTOP_IMAGE_BYTES: usize = 32 * 1024 * 1024;
const PREVIEW_IMAGE_DIR_NAME: &str = "pi-n-image-preview";

fn decode_base64_image(input: &str) -> Result<Vec<u8>, String> {
    let trimmed = input.trim();
    let payload = if trimmed
        .get(..5)
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("data:"))
    {
        let (header, rest) = trimmed
            .split_once(',')
            .ok_or_else(|| "Invalid base64 image payload".to_string())?;
        if !header
            .rsplit_once(';')
            .is_some_and(|(_, enc)| enc.eq_ignore_ascii_case("base64"))
        {
            return Err("Invalid base64 image payload".to_string());
        }
        rest
    } else {
        trimmed
    };

    let bytes =
        codec::decode_base64(payload, true, MAX_DESKTOP_IMAGE_BYTES).map_err(
            |error| match error {
                codec::DecodeError::TooLarge => "Image exceeds maximum supported size (32 MiB)",
                codec::DecodeError::Invalid => "Invalid base64 image payload",
            },
        )?;
    if bytes.is_empty() {
        return Err("Invalid or empty base64 image payload".into());
    }
    Ok(bytes)
}

fn is_avif_bytes(bytes: &[u8]) -> bool {
    if bytes.len() < 12 || &bytes[4..8] != b"ftyp" {
        return false;
    }
    let major = &bytes[8..12];
    if major == b"avif" || major == b"avis" {
        return true;
    }
    let declared = u32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) as usize;
    let end = if declared == 0 {
        bytes.len()
    } else {
        declared.min(bytes.len())
    };
    end >= 20
        && bytes[16..end]
            .chunks_exact(4)
            .any(|brand| brand == b"avif" || brand == b"avis")
}

fn is_ico_bytes(bytes: &[u8]) -> bool {
    bytes.len() >= 6
        && bytes[0..4] == [0x00, 0x00, 0x01, 0x00]
        && u16::from_le_bytes([bytes[4], bytes[5]]) > 0
}

fn is_svg_bytes(bytes: &[u8]) -> bool {
    let Ok(text) = std::str::from_utf8(bytes) else {
        return false;
    };
    let mut rest = text.trim_start_matches('\u{feff}').trim_start();
    loop {
        if let Some(after) = rest.strip_prefix("<?") {
            let Some(end) = after.find("?>") else {
                return false;
            };
            rest = after[end + 2..].trim_start();
        } else if let Some(after) = rest.strip_prefix("<!--") {
            let Some(end) = after.find("-->") else {
                return false;
            };
            rest = after[end + 3..].trim_start();
        } else if rest
            .get(..9)
            .is_some_and(|prefix| prefix.eq_ignore_ascii_case("<!doctype"))
        {
            let Some(end) = rest.find('>') else {
                return false;
            };
            rest = rest[end + 1..].trim_start();
        } else {
            break;
        }
    }
    rest.get(..4)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("<svg"))
        && rest
            .as_bytes()
            .get(4)
            .is_some_and(|b| b.is_ascii_whitespace() || *b == b'>' || *b == b'/')
}

pub fn detect_desktop_image_extension(bytes: &[u8]) -> Result<&'static str, String> {
    if bytes.starts_with(b"\x89PNG\r\n\x1a\n") {
        Ok("png")
    } else if bytes.starts_with(b"\xff\xd8\xff") {
        Ok("jpg")
    } else if bytes.starts_with(b"GIF87a") || bytes.starts_with(b"GIF89a") {
        Ok("gif")
    } else if bytes.starts_with(b"RIFF") && bytes.get(8..12) == Some(b"WEBP") {
        Ok("webp")
    } else if bytes.starts_with(b"BM") {
        Ok("bmp")
    } else if is_avif_bytes(bytes) {
        Ok("avif")
    } else if is_ico_bytes(bytes) {
        Ok("ico")
    } else if is_svg_bytes(bytes) {
        Ok("svg")
    } else {
        Err("Unsupported or invalid image payload".to_string())
    }
}

fn is_windows_reserved_filename_stem(stem: &str) -> bool {
    let base = stem.split('.').next().unwrap_or(stem);
    matches!(
        base.to_ascii_uppercase().as_str(),
        "CON"
            | "PRN"
            | "AUX"
            | "NUL"
            | "COM1"
            | "COM2"
            | "COM3"
            | "COM4"
            | "COM5"
            | "COM6"
            | "COM7"
            | "COM8"
            | "COM9"
            | "LPT1"
            | "LPT2"
            | "LPT3"
            | "LPT4"
            | "LPT5"
            | "LPT6"
            | "LPT7"
            | "LPT8"
            | "LPT9"
    )
}

fn finalize_desktop_image_stem(raw_stem: &str) -> String {
    let truncated: String = raw_stem.chars().take(110).collect();
    let trimmed = truncated.trim_matches(|c: char| c.is_whitespace() || c == '.');
    if trimmed.is_empty() {
        "image".to_string()
    } else if is_windows_reserved_filename_stem(trimmed) {
        format!("image-{trimmed}")
    } else {
        trimmed.to_string()
    }
}

pub fn sanitize_desktop_image_filename(raw: Option<&str>, ext: &str) -> String {
    let base = raw
        .unwrap_or_default()
        .rsplit(['/', '\\'])
        .next()
        .unwrap_or_default()
        .trim();
    let cleaned: String = base
        .chars()
        .filter(|c| {
            !c.is_control() && !matches!(c, '/' | '\\' | ':' | '*' | '?' | '"' | '<' | '>' | '|')
        })
        .collect();
    let cleaned = cleaned.trim_matches(|c: char| c.is_whitespace() || c == '.');
    let valid_exts: &[&str] = match ext {
        "jpg" => &["jpg", "jpeg"],
        "png" => &["png"],
        "gif" => &["gif"],
        "webp" => &["webp"],
        "bmp" => &["bmp"],
        "avif" => &["avif"],
        "ico" => &["ico"],
        "svg" => &["svg"],
        _ => &[ext],
    };
    if cleaned.is_empty() {
        return format!("image.{ext}");
    }
    if let Some((stem, existing_ext)) = cleaned.rsplit_once('.') {
        let lower = existing_ext.to_ascii_lowercase();
        let trimmed_stem = stem.trim_matches(|c: char| c.is_whitespace() || c == '.');
        if !trimmed_stem.is_empty() && valid_exts.contains(&lower.as_str()) {
            let safe_stem = finalize_desktop_image_stem(trimmed_stem);
            return format!("{safe_stem}.{existing_ext}");
        }
        if !trimmed_stem.is_empty()
            && matches!(
                lower.as_str(),
                "png" | "jpg" | "jpeg" | "gif" | "webp" | "bmp" | "avif" | "ico" | "svg"
            )
        {
            let safe_stem = finalize_desktop_image_stem(trimmed_stem);
            return format!("{safe_stem}.{ext}");
        }
    }
    let safe_stem = finalize_desktop_image_stem(cleaned);
    format!("{safe_stem}.{ext}")
}

pub fn unique_destination_path(dir: &Path, filename: &str) -> PathBuf {
    let first = dir.join(filename);
    if !first.exists() {
        return first;
    }
    let (stem, ext) = match filename.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s, Some(e)),
        _ => (filename, None),
    };
    for index in 1..=10_000 {
        let candidate_name = match ext {
            Some(e) => format!("{stem} ({index}).{e}"),
            None => format!("{stem} ({index})"),
        };
        let candidate = dir.join(candidate_name);
        if !candidate.exists() {
            return candidate;
        }
    }
    let fallback_name = match ext {
        Some(e) => format!("{stem}-{}.{e}", uuid::Uuid::new_v4()),
        None => format!("{stem}-{}", uuid::Uuid::new_v4()),
    };
    dir.join(fallback_name)
}

fn prune_stale_preview_images(dir: &Path) {
    let Ok(entries) = std::fs::read_dir(dir) else {
        return;
    };
    let cutoff = std::time::Duration::from_secs(24 * 60 * 60);
    let now = std::time::SystemTime::now();
    for entry in entries.flatten() {
        let path = entry.path();
        if let Ok(meta) = entry.metadata() {
            if meta.is_file() {
                if let Ok(modified) = meta.modified() {
                    if now.duration_since(modified).is_ok_and(|age| age > cutoff) {
                        let _ = std::fs::remove_file(&path);
                    }
                }
            }
        }
    }
}

fn launch_local_file_with_system_app(path: &Path) -> Result<(), String> {
    #[cfg(target_os = "windows")]
    {
        shell_execute_open(
            &path.to_string_lossy(),
            "Failed to open image in system viewer",
        )
    }
    #[cfg(target_os = "macos")]
    {
        let open_bin = if Path::new("/usr/bin/open").is_file() {
            "/usr/bin/open"
        } else {
            "open"
        };
        let is_svg = path
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("svg"));
        if !is_svg {
            if let Ok(output) = std::process::Command::new(open_bin)
                .args(["-a", "Preview"])
                .arg(path)
                .stdin(std::process::Stdio::null())
                .output()
            {
                if output.status.success() {
                    return Ok(());
                }
            }
        }
        let output = std::process::Command::new(open_bin)
            .arg(path)
            .stdin(std::process::Stdio::null())
            .output()
            .map_err(|error| format!("Failed to open image in system viewer: {error}"))?;
        if !output.status.success() {
            let detail = String::from_utf8_lossy(&output.stderr).trim().to_string();
            return Err(if detail.is_empty() {
                format!(
                    "Failed to open image in system viewer (exit {})",
                    output.status
                )
            } else {
                format!("Failed to open image in system viewer: {detail}")
            });
        }
        Ok(())
    }
    #[cfg(all(not(target_os = "windows"), not(target_os = "macos")))]
    {
        let mut command = std::process::Command::new("xdg-open");
        command.arg(path);
        let mut child = command
            .stdin(std::process::Stdio::null())
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .spawn()
            .map_err(|error| format!("Failed to open image in system viewer: {error}"))?;
        std::thread::Builder::new()
            .name("pi-n-open-desktop-image".to_string())
            .spawn(move || {
                let _ = child.wait();
            })
            .map_err(|error| format!("Failed to monitor image viewer launch: {error}"))?;
        Ok(())
    }
}

#[tauri::command]
pub(crate) async fn save_desktop_image(
    app: tauri::AppHandle,
    window: tauri::WebviewWindow,
    data_base64: String,
    filename: Option<String>,
    prompt: Option<bool>,
) -> Result<Option<String>, String> {
    let download_dir = app.path().download_dir().ok().or_else(|| {
        app.path()
            .home_dir()
            .ok()
            .map(|home| home.join("Downloads"))
    });
    tauri::async_runtime::spawn_blocking(move || {
        let bytes = decode_base64_image(&data_base64)?;
        let ext = detect_desktop_image_extension(&bytes)?;
        let safe_name = sanitize_desktop_image_filename(filename.as_deref(), ext);

        #[cfg(target_os = "macos")]
        if prompt == Some(true) {
            static SAVE_IMAGE_PANEL_ACTIVE: AtomicBool = AtomicBool::new(false);
            if SAVE_IMAGE_PANEL_ACTIVE.swap(true, Ordering::AcqRel) {
                return Ok(None);
            }
            let _reset = AtomicFlagReset(&SAVE_IMAGE_PANEL_ACTIVE);
            let Some(chosen) =
                macos_window::choose_save_image_path(&window, &safe_name, download_dir.as_deref())
            else {
                return Ok(None);
            };
            write_bytes_atomically(&chosen, &bytes)?;
            return Ok(Some(chosen.to_string_lossy().into_owned()));
        }

        let _ = (&window, prompt);
        let dir = download_dir.ok_or_else(|| "Downloads directory is unavailable".to_string())?;
        std::fs::create_dir_all(&dir)
            .map_err(|error| format!("Cannot create Downloads directory: {error}"))?;
        let destination = unique_destination_path(&dir, &safe_name);
        write_bytes_atomically(&destination, &bytes)?;
        Ok(Some(destination.to_string_lossy().into_owned()))
    })
    .await
    .map_err(|error| format!("Image save task failed: {error}"))?
}

#[tauri::command]
pub(crate) async fn open_desktop_image(
    data_base64: String,
    filename: Option<String>,
) -> Result<(), String> {
    tauri::async_runtime::spawn_blocking(move || {
        let bytes = decode_base64_image(&data_base64)?;
        let ext = detect_desktop_image_extension(&bytes)?;
        let safe_name = sanitize_desktop_image_filename(filename.as_deref(), ext);
        let preview_dir = std::env::temp_dir().join(PREVIEW_IMAGE_DIR_NAME);
        std::fs::create_dir_all(&preview_dir)
            .map_err(|error| format!("Cannot create image preview directory: {error}"))?;
        prune_stale_preview_images(&preview_dir);
        let unique_prefix = &uuid::Uuid::new_v4().to_string()[..8];
        let preview_path = preview_dir.join(format!("{unique_prefix}-{safe_name}"));
        write_bytes_atomically(&preview_path, &bytes)?;
        launch_local_file_with_system_app(&preview_path)
    })
    .await
    .map_err(|error| format!("Image viewer task failed: {error}"))?
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn desktop_image_helpers_validate_decode_and_sanitize() {
        let png = b"\x89PNG\r\n\x1a\n\nhello";
        let decoded = decode_base64_image("data:image/png;base64,iVBORw0KGgoKaGVsbG8=").unwrap();
        assert_eq!(decoded, png);
        assert_eq!(detect_desktop_image_extension(&decoded).unwrap(), "png");
        assert!(detect_desktop_image_extension(b"plain text not image").is_err());
        // Multi-byte UTF-8 straddling byte indices 4 and 9 must not panic in SVG detection.
        assert!(detect_desktop_image_extension("<své>".as_bytes()).is_err());
        assert!(detect_desktop_image_extension("<!doctypé>".as_bytes()).is_err());
        assert_eq!(
            detect_desktop_image_extension(b"<svg xmlns=\"http://www.w3.org/2000/svg\"></svg>")
                .unwrap(),
            "svg"
        );

        assert_eq!(
            sanitize_desktop_image_filename(Some("artifacts/01-main-menu.png"), "png"),
            "01-main-menu.png"
        );
        assert_eq!(
            sanitize_desktop_image_filename(Some("../../../etc/passwd"), "png"),
            "passwd.png"
        );
        assert_eq!(
            sanitize_desktop_image_filename(Some("photo.png"), "jpg"),
            "photo.jpg"
        );
        assert_eq!(sanitize_desktop_image_filename(None, "webp"), "image.webp");
        assert_eq!(
            sanitize_desktop_image_filename(Some("foo   .png"), "png"),
            "foo.png"
        );
        assert_eq!(
            sanitize_desktop_image_filename(Some("CON.png"), "png"),
            "image-CON.png"
        );
        assert_eq!(
            sanitize_desktop_image_filename(Some("nul"), "webp"),
            "image-nul.webp"
        );
        assert_eq!(
            sanitize_desktop_image_filename(Some("COM1.preview.png"), "png"),
            "image-COM1.preview.png"
        );
        let long_name = format!("{}.png", "a".repeat(140));
        let sanitized_long = sanitize_desktop_image_filename(Some(&long_name), "png");
        assert!(sanitized_long.ends_with(".png"));
        assert!(sanitized_long.chars().count() <= 114);
        assert!(decode_base64_image("AA==AAAA").is_err());
        assert!(decode_base64_image("Zg").is_err());

        let temp = tempfile::tempdir().unwrap();
        let first = unique_destination_path(temp.path(), "shot.png");
        assert_eq!(first, temp.path().join("shot.png"));
        fs::write(&first, png).unwrap();
        let second = unique_destination_path(temp.path(), "shot.png");
        assert_eq!(second, temp.path().join("shot (1).png"));
    }
}
