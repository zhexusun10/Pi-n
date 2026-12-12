//! Standard Base64 for attachments, desktop previews and updater keys.
#[derive(Debug, Eq, PartialEq)]
pub enum DecodeError {
    Invalid,
    TooLarge,
}

/// Ignore ASCII whitespace without allocating a second copy of the input.
/// If padding is supplied it must be complete, even for unpadded attachments.
pub fn decode_base64(
    input: &str,
    require_padding: bool,
    limit: usize,
) -> Result<Vec<u8>, DecodeError> {
    let mut out = Vec::with_capacity((input.len() / 4).saturating_mul(3).min(limit));
    let mut bits = 0;
    let mut buffer = 0u32;
    let mut padding = 0;
    for byte in input.bytes().filter(|b| !b.is_ascii_whitespace()) {
        if byte == b'=' && padding < 2 {
            padding += 1;
            continue;
        }
        if padding != 0 {
            return Err(DecodeError::Invalid);
        }
        let digit = match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' => 62,
            b'/' => 63,
            _ => return Err(DecodeError::Invalid),
        };
        buffer = (buffer << 6) | u32::from(digit);
        bits += 6;
        if bits >= 8 {
            if out.len() == limit {
                return Err(DecodeError::TooLarge);
            }
            bits -= 8;
            out.push((buffer >> bits) as u8);
        }
    }
    // A final group of two or three digits leaves four or two zero bits.
    if bits == 6
        || buffer & ((1 << bits) - 1) != 0
        || ((require_padding || padding != 0) && padding != bits / 2)
    {
        return Err(DecodeError::Invalid);
    }
    Ok(out)
}

pub fn encode_base64_std(input: &[u8]) -> String {
    const TABLE: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::with_capacity(input.len().div_ceil(3) * 4);
    for chunk in input.chunks(3) {
        let b0 = chunk[0] as u32;
        let b1 = if chunk.len() > 1 { chunk[1] as u32 } else { 0 };
        let b2 = if chunk.len() > 2 { chunk[2] as u32 } else { 0 };
        let n = (b0 << 16) | (b1 << 8) | b2;
        out.push(TABLE[((n >> 18) & 0x3f) as usize] as char);
        out.push(TABLE[((n >> 12) & 0x3f) as usize] as char);
        if chunk.len() > 1 {
            out.push(TABLE[((n >> 6) & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
        if chunk.len() > 2 {
            out.push(TABLE[(n & 0x3f) as usize] as char);
        } else {
            out.push('=');
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn base64_limits_and_padding_are_independent() {
        assert_eq!(decode_base64(" Z m8=\n", true, 2).unwrap(), b"fo");
        assert_eq!(decode_base64("Zm8=", true, 1), Err(DecodeError::TooLarge));
        assert_eq!(decode_base64("Zm8", false, 2).unwrap(), b"fo");
        assert_eq!(decode_base64("Zm8", true, 2), Err(DecodeError::Invalid));
        for invalid in [
            "Z", "Zg=", "Zg===", "Z=8=", "Zh==", "Zm9=", "Zg==AA==", "===",
        ] {
            assert_eq!(decode_base64(invalid, false, 32), Err(DecodeError::Invalid));
        }
    }
}
