use vantage_core::{Result, error};

/// S3's limit on a key's length in bytes.
const MAX_KEY_BYTES: usize = 1024;

/// Refuses a key that is empty, starts or ends with `/`, has an empty,
/// `.` or `..` segment, contains a control character (NUL included), or is longer
/// than 1024 bytes.
pub fn check_key(key: &str) -> Result<()> {
    let refuse =
        |why: &str| Err(error!("Object key refused", key = key, reason = why).mark_invalid_value());
    if key.is_empty() {
        return refuse("empty");
    }
    if key.len() > MAX_KEY_BYTES {
        return refuse("longer than 1024 bytes");
    }
    if key.starts_with('/') {
        return refuse("starts with /");
    }
    if key.chars().any(char::is_control) {
        return refuse("contains a control character");
    }
    for segment in key.split('/') {
        if segment.is_empty() {
            return refuse("has an empty segment");
        }
        // The url crate resolves `.` and `..` in a path, so such a key
        // would reach a different object than the one named.
        if segment == ".." || segment == "." {
            return refuse("has a . or .. segment");
        }
    }
    Ok(())
}

/// A key as a URL path: each segment percent-encoded with the SigV4
/// rules, `/` kept between segments.
pub(crate) fn encode_key(key: &str) -> String {
    key.split('/').map(uri_encode).collect::<Vec<_>>().join("/")
}

/// Percent-encodes everything but `A-Z a-z 0-9 - _ . ~`. Space is `%20`.
pub(crate) fn uri_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for &b in s.as_bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn segments_are_encoded_and_slashes_kept() {
        assert_eq!(encode_key("a b/c+d/é.jpg"), "a%20b/c%2Bd/%C3%A9.jpg");
    }
}
