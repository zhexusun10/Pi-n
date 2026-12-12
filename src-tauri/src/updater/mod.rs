//! Updater key validation and override precedence.
fn decode_base64_std(input: &str) -> Result<Vec<u8>, &'static str> {
    let bytes =
        crate::codec::decode_base64(input, true, usize::MAX).map_err(|_| "invalid base64")?;
    if bytes.is_empty() {
        return Err("invalid base64 length");
    }
    Ok(bytes)
}

fn contains_secret_key_marker(text: &str) -> bool {
    let lowered = text.to_ascii_lowercase();
    lowered.contains("private key")
        || lowered.contains("secret key")
        || lowered.contains("encrypted secret")
}

/// Validates a Tauri base64-encoded 2-line Ed25519 minisign public key.
/// Rejects raw or base64-encoded secret/private keys, raw unencoded 2-line text,
/// and truncated or non-Ed25519 payloads without echoing candidate contents.
pub fn validate_minisign_pubkey(candidate: &str) -> Result<String, String> {
    let trimmed = candidate.trim();
    if trimmed.is_empty() {
        return Err("updater public key is empty".to_string());
    }
    if contains_secret_key_marker(trimmed) {
        return Err("refusing secret/private key material in updater public key".to_string());
    }
    if trimmed.starts_with("untrusted comment:") {
        return Err(
            "updater public key must be base64-encoded rather than raw 2-line minisign text"
                .to_string(),
        );
    }
    let decoded_bytes = decode_base64_std(trimmed)
        .map_err(|reason| format!("updater public key is not valid base64 ({reason})"))?;
    let decoded = String::from_utf8(decoded_bytes)
        .map_err(|_| "updater public key did not decode to valid UTF-8".to_string())?;
    if contains_secret_key_marker(&decoded) {
        return Err(
            "refusing base64-encoded secret/private key material in updater public key".to_string(),
        );
    }
    let lines: Vec<&str> = decoded
        .lines()
        .map(str::trim_end)
        .filter(|line| !line.is_empty())
        .collect();
    if lines.len() != 2 || !lines[0].starts_with("untrusted comment:") {
        return Err(
            "updater public key does not decode to a valid 2-line minisign public key".to_string(),
        );
    }
    let key_bytes = decode_base64_std(lines[1]).map_err(|reason| {
        format!("updater public key inner line is not valid base64 ({reason})")
    })?;
    if key_bytes.len() != 42 || &key_bytes[..2] != b"Ed" {
        return Err(
            "updater public key does not contain a valid 42-byte Ed25519 minisign key".to_string(),
        );
    }
    let compact: String = trimmed.chars().filter(|c| !c.is_whitespace()).collect();
    Ok(compact)
}

fn sanitize_updater_pubkey(candidate: &str) -> Option<&str> {
    let trimmed = candidate.trim();
    if trimmed.is_empty() {
        return None;
    }
    if contains_secret_key_marker(trimmed) {
        return None;
    }
    if let Ok(decoded_bytes) = decode_base64_std(trimmed) {
        if let Ok(decoded) = std::str::from_utf8(&decoded_bytes) {
            if contains_secret_key_marker(decoded) {
                return None;
            }
        }
    }
    Some(trimmed)
}

/// Resolves an optional compile-time or configured minisign public key.
/// Never accepts private/secret key material; empty/whitespace values stay unset
/// so unsigned builds start cleanly while signature verification still fails closed.
pub fn resolve_updater_pubkey(
    configured: &str,
    compile_time_override: Option<&str>,
) -> Option<String> {
    resolve_updater_pubkey_from_sources(configured, compile_time_override, None)
}

/// Resolves an updater public key across primary override, fallback override, and
/// `tauri.conf.json` configured key. Empty/whitespace overrides fall through instead
/// of shadowing later sources (for example when CI exports `PI_N_UPDATER_PUBKEY=""`).
pub fn resolve_updater_pubkey_from_sources(
    configured: &str,
    primary_override: Option<&str>,
    fallback_override: Option<&str>,
) -> Option<String> {
    primary_override
        .and_then(sanitize_updater_pubkey)
        .or_else(|| fallback_override.and_then(sanitize_updater_pubkey))
        .or_else(|| sanitize_updater_pubkey(configured))
        .map(str::to_owned)
}

fn compile_time_updater_pubkey() -> Option<String> {
    resolve_updater_pubkey_from_sources(
        "",
        option_env!("PI_N_UPDATER_PUBKEY"),
        option_env!("TAURI_UPDATER_PUBKEY"),
    )
}

#[cfg(desktop)]
pub(crate) fn setup(app: &tauri::App) -> tauri::Result<()> {
    let mut updater_builder = tauri_plugin_updater::Builder::new();
    if let Some(pubkey) = compile_time_updater_pubkey() {
        updater_builder = updater_builder.pubkey(pubkey);
    }
    app.handle().plugin(updater_builder.build())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_updater_pubkey_prefers_override_and_treats_blank_as_unsigned() {
        assert!(decode_base64_std("AA==AAAA").is_err());
        assert_eq!(resolve_updater_pubkey("", None), None);
        assert_eq!(resolve_updater_pubkey("   ", Some(" \n ")), None);
        assert_eq!(
            resolve_updater_pubkey("dW50cnVzdGVkIGNvbW1lbnQ=", None).as_deref(),
            Some("dW50cnVzdGVkIGNvbW1lbnQ=")
        );
        assert_eq!(
            resolve_updater_pubkey("old-key", Some("  new-key  ")).as_deref(),
            Some("new-key")
        );
        // Empty primary override (such as unset CI vars) must fall through to fallback/config.
        assert_eq!(
            resolve_updater_pubkey_from_sources("config-key", Some(""), Some("  fallback-key  "))
                .as_deref(),
            Some("fallback-key")
        );
        assert_eq!(
            resolve_updater_pubkey_from_sources("config-key", Some("  "), Some("")).as_deref(),
            Some("config-key")
        );
        // Never accept raw or base64-encoded private/secret key material in a public-key slot.
        assert_eq!(
            resolve_updater_pubkey_from_sources(
                "",
                Some("-----BEGIN PRIVATE KEY-----"),
                Some("untrusted comment: minisign encrypted secret key"),
            ),
            None
        );
        // Base64 of "untrusted comment: rsign encrypted secret key\nRWQf...\n" (Tauri CLI private key format).
        let base64_rsign_secret =
            "dW50cnVzdGVkIGNvbW1lbnQ6IHJzaWduIGVuY3J5cHRlZCBzZWNyZXQga2V5ClJXUWY2TFJDR0E5aTUzbWxZZWNPNEk9Cg==";
        assert_eq!(
            resolve_updater_pubkey_from_sources("", Some(base64_rsign_secret), None),
            None
        );
        assert!(validate_minisign_pubkey(base64_rsign_secret).is_err());

        // Valid base64-encoded 2-line 42-byte Ed25519 minisign public key passes strict validation.
        // Inner payload: "Ed" + 8-byte key id + 32-byte pubkey = 42 bytes -> base64 "RWQf6LRCGA9i53mlYecO4IzT51TGPpvWucNSCh1CBM0QTaLn73Y7GFO3"
        let valid_pubkey =
            "dW50cnVzdGVkIGNvbW1lbnQ6IG1pbmlzaWduIHB1YmxpYyBrZXk6IEY5NjJEQ0QyMjgyQTZFMzIKUldRZjZMUkNHQTlpNTNtbFllY080SXpUNTFUR1Bwdld1Y05TQ2gxQ0JNMFFUYUxuNzNZN0dGTzMK";
        assert_eq!(
            validate_minisign_pubkey(valid_pubkey).as_deref(),
            Ok(valid_pubkey)
        );
        // Raw (un-base64-encoded) 2-line public key is rejected with explicit guidance.
        assert!(
            validate_minisign_pubkey(
                "untrusted comment: minisign public key: F962DCD2282A6E32\nRWQf6LRCGA9i53mlYecO4IzT51TGPpvWucNSCh1CBM0QTaLn73Y7GFO3\n"
            )
            .unwrap_err()
            .contains("base64-encoded")
        );
        // Truncated/invalid Ed25519 key payload is rejected.
        assert!(validate_minisign_pubkey("dW50cnVzdGVkIGNvbW1lbnQ6IGJhZAoKQUFBQQo=").is_err());
    }
}
