//! Hand-rolled AWS Signature V4 for HTTP requests.
//!
//! Implements the algorithm documented at
//! <https://docs.aws.amazon.com/general/latest/gr/sigv4-signing.html> in
//! three forms: [`sign_v4`] hashes the body, [`sign_v4_with_payload_hash`]
//! takes the hash from the caller (`UNSIGNED-PAYLOAD` for a stream), and
//! [`presign_v4`] moves the signature into the query string. Chunked
//! (`STREAMING-*`) signing is not implemented.
//!
//! The fixtures from AWS's docs in `tests/sign.rs` are the correctness
//! backstop. Don't change this file without re-running them.

use std::time::{SystemTime, UNIX_EPOCH};

use hmac::{Hmac, Mac};
use sha2::{Digest, Sha256};
use vantage_core::Result;
use vantage_core::error;

type HmacSha256 = Hmac<Sha256>;

/// One signed-header pair returned by `sign_v4`. The caller folds these
/// onto the outgoing request alongside whatever it was already sending.
#[derive(Clone, Debug)]
pub struct SignedHeader {
    pub name: String,
    pub value: String,
}

/// Sign an AWS request, returning the headers SigV4 requires —
/// `Authorization`, `X-Amz-Date`, and (for temporary creds)
/// `X-Amz-Security-Token`.
///
/// `request_headers` are the headers that go on the wire AND get signed.
/// `body` is the raw request body bytes (or empty for GET).
/// `time` is passed in (not read from the wall clock) so test fixtures
/// can pin a specific instant and assert byte-equivalence.
#[allow(clippy::too_many_arguments)]
pub fn sign_v4(
    access_key: &str,
    secret_key: &str,
    session_token: Option<&str>,
    region: &str,
    service: &str,
    method: &str,
    url: &str,
    request_headers: &[(String, String)],
    body: &[u8],
    time: SystemTime,
) -> Result<Vec<SignedHeader>> {
    let body_sha = hex::encode(Sha256::digest(body));
    sign_with_headers(
        access_key,
        secret_key,
        session_token,
        region,
        service,
        method,
        url,
        request_headers,
        &body_sha,
        false,
        time,
    )
}

/// [`sign_v4`] with the payload hash given by the caller instead of
/// computed from a body: `UNSIGNED-PAYLOAD` lets S3 accept a body that is
/// streamed and never held in memory. The hash also goes out as the
/// `x-amz-content-sha256` header, which S3 requires and which is signed.
#[allow(clippy::too_many_arguments)]
pub fn sign_v4_with_payload_hash(
    access_key: &str,
    secret_key: &str,
    session_token: Option<&str>,
    region: &str,
    service: &str,
    method: &str,
    url: &str,
    request_headers: &[(String, String)],
    payload_hash: &str,
    time: SystemTime,
) -> Result<Vec<SignedHeader>> {
    sign_with_headers(
        access_key,
        secret_key,
        session_token,
        region,
        service,
        method,
        url,
        request_headers,
        payload_hash,
        true,
        time,
    )
}

/// Query-string SigV4: returns `url` with the `X-Amz-*` parameters and the
/// signature appended, so anyone holding the URL can make the request
/// until `expires_secs` (1 s to 7 days) runs out. The payload is never
/// signed. `signed_headers` must hold every header the eventual request
/// sends and wants covered — at least `host`.
#[allow(clippy::too_many_arguments)]
pub fn presign_v4(
    access_key: &str,
    secret_key: &str,
    session_token: Option<&str>,
    region: &str,
    service: &str,
    method: &str,
    url: &str,
    signed_headers: &[(String, String)],
    expires_secs: u64,
    time: SystemTime,
) -> Result<String> {
    if !(1..=MAX_PRESIGN_EXPIRES_SECS).contains(&expires_secs) {
        return Err(error!(
            "Presigned URL expiry must be between 1 and 604800 seconds",
            expires_secs = expires_secs
        ));
    }
    let (date, datetime) = format_amz_date(time)?;
    let credential_scope = format!("{date}/{region}/{service}/aws4_request");
    let (canonical_headers, signed_headers_list) = canonicalise_headers(signed_headers.to_vec());

    let mut params = vec![
        ("X-Amz-Algorithm", "AWS4-HMAC-SHA256".to_string()),
        (
            "X-Amz-Credential",
            format!("{access_key}/{credential_scope}"),
        ),
        ("X-Amz-Date", datetime.clone()),
        ("X-Amz-Expires", expires_secs.to_string()),
        ("X-Amz-SignedHeaders", signed_headers_list.clone()),
    ];
    if let Some(tok) = session_token {
        params.push(("X-Amz-Security-Token", tok.to_string()));
    }
    let extra: String = params
        .iter()
        .map(|(k, v)| format!("{k}={}", sigv4_encode(v)))
        .collect::<Vec<_>>()
        .join("&");
    let (base, existing_query) = match url.split_once('?') {
        Some((base, q)) if !q.is_empty() => (base, Some(q)),
        Some((base, _)) => (base, None),
        None => (url, None),
    };
    let unsigned_url = match existing_query {
        Some(q) => format!("{base}?{q}&{extra}"),
        None => format!("{base}?{extra}"),
    };
    let (path, query) = parse_url_path_query(&unsigned_url)?;

    let canonical_request = format!(
        "{method}\n{path}\n{query}\n{canonical_headers}\n{signed_headers_list}\nUNSIGNED-PAYLOAD",
        method = method.to_ascii_uppercase(),
    );
    let signature = signature(
        secret_key,
        &date,
        region,
        service,
        &datetime,
        &credential_scope,
        &canonical_request,
    )?;
    Ok(format!("{base}?{query}&X-Amz-Signature={signature}"))
}

const MAX_PRESIGN_EXPIRES_SECS: u64 = 604_800;

/// Header-form signing shared by [`sign_v4`] and
/// [`sign_v4_with_payload_hash`]. `send_content_hash` adds (and signs)
/// `x-amz-content-sha256`; [`sign_v4`] leaves it off so the JSON and
/// Query transports keep signing exactly what they did before.
#[allow(clippy::too_many_arguments)]
fn sign_with_headers(
    access_key: &str,
    secret_key: &str,
    session_token: Option<&str>,
    region: &str,
    service: &str,
    method: &str,
    url: &str,
    request_headers: &[(String, String)],
    payload_hash: &str,
    send_content_hash: bool,
    time: SystemTime,
) -> Result<Vec<SignedHeader>> {
    let (date, datetime) = format_amz_date(time)?;
    let credential_scope = format!("{date}/{region}/{service}/aws4_request");

    // The headers we sign must include x-amz-date — we add it ourselves
    // rather than asking the caller to.
    let mut headers = request_headers.to_vec();
    headers.push(("x-amz-date".to_string(), datetime.clone()));
    if let Some(tok) = session_token {
        headers.push(("x-amz-security-token".to_string(), tok.to_string()));
    }
    if send_content_hash {
        headers.push(("x-amz-content-sha256".to_string(), payload_hash.to_string()));
    }
    let (canonical_headers, signed_headers_list) = canonicalise_headers(headers);

    let (path, query) = parse_url_path_query(url)?;
    let canonical_request = format!(
        "{method}\n{path}\n{query}\n{canonical_headers}\n{signed_headers_list}\n{payload_hash}",
        method = method.to_ascii_uppercase(),
    );
    let signature = signature(
        secret_key,
        &date,
        region,
        service,
        &datetime,
        &credential_scope,
        &canonical_request,
    )?;

    let authorization = format!(
        "AWS4-HMAC-SHA256 \
         Credential={access_key}/{credential_scope}, \
         SignedHeaders={signed_headers_list}, \
         Signature={signature}"
    );

    let mut out = vec![
        SignedHeader {
            name: "Authorization".into(),
            value: authorization,
        },
        SignedHeader {
            name: "X-Amz-Date".into(),
            value: datetime,
        },
    ];
    if let Some(tok) = session_token {
        out.push(SignedHeader {
            name: "X-Amz-Security-Token".into(),
            value: tok.to_string(),
        });
    }
    if send_content_hash {
        out.push(SignedHeader {
            name: "x-amz-content-sha256".into(),
            value: payload_hash.to_string(),
        });
    }
    Ok(out)
}

/// Returns `(canonical headers block, signed-headers list)`: names
/// lowercased, values trimmed, sorted by name.
fn canonicalise_headers(headers: Vec<(String, String)>) -> (String, String) {
    let mut headers: Vec<(String, String)> = headers
        .into_iter()
        .map(|(k, v)| (k.to_ascii_lowercase(), v.trim().to_string()))
        .collect();
    headers.sort_by(|a, b| a.0.cmp(&b.0));
    let canonical = headers.iter().map(|(k, v)| format!("{k}:{v}\n")).collect();
    let list = headers
        .iter()
        .map(|(k, _)| k.as_str())
        .collect::<Vec<_>>()
        .join(";");
    (canonical, list)
}

/// String to sign, then the HMAC chain over (date, region, service,
/// "aws4_request"), then the hex signature.
fn signature(
    secret_key: &str,
    date: &str,
    region: &str,
    service: &str,
    datetime: &str,
    credential_scope: &str,
    canonical_request: &str,
) -> Result<String> {
    let crq_hash = hex::encode(Sha256::digest(canonical_request.as_bytes()));
    let string_to_sign = format!("AWS4-HMAC-SHA256\n{datetime}\n{credential_scope}\n{crq_hash}");

    let k_secret = format!("AWS4{secret_key}");
    let k_date = hmac_sha256(k_secret.as_bytes(), date.as_bytes())?;
    let k_region = hmac_sha256(&k_date, region.as_bytes())?;
    let k_service = hmac_sha256(&k_region, service.as_bytes())?;
    let k_signing = hmac_sha256(&k_service, b"aws4_request")?;
    Ok(hex::encode(hmac_sha256(
        &k_signing,
        string_to_sign.as_bytes(),
    )?))
}

fn hmac_sha256(key: &[u8], data: &[u8]) -> Result<Vec<u8>> {
    let mut mac = HmacSha256::new_from_slice(key)
        .map_err(|e| error!("HMAC key length invalid", detail = e))?;
    mac.update(data);
    Ok(mac.finalize().into_bytes().to_vec())
}

/// Returns `(YYYYMMDD, YYYYMMDDTHHMMSSZ)`.
fn format_amz_date(time: SystemTime) -> Result<(String, String)> {
    let secs = time
        .duration_since(UNIX_EPOCH)
        .map_err(|e| error!("System time before unix epoch", detail = e))?
        .as_secs() as i64;

    // Hand-roll civil time from epoch — keeps us off `chrono`/`time` for one fn.
    let (y, mo, d, h, mi, s) = epoch_to_utc(secs);
    let date = format!("{y:04}{mo:02}{d:02}");
    let datetime = format!("{y:04}{mo:02}{d:02}T{h:02}{mi:02}{s:02}Z");
    Ok((date, datetime))
}

/// Convert UNIX seconds to `(year, month, day, hour, minute, second)` UTC.
/// Howard Hinnant's days_from_civil algorithm, inverted.
fn epoch_to_utc(secs: i64) -> (i32, u32, u32, u32, u32, u32) {
    let days = secs.div_euclid(86_400);
    let time_of_day = secs.rem_euclid(86_400) as u32;
    let h = time_of_day / 3600;
    let mi = (time_of_day % 3600) / 60;
    let s = time_of_day % 60;

    // Days from 1970-01-01 → civil date (Hinnant).
    let z = days + 719_468;
    let era = if z >= 0 { z } else { z - 146_096 } / 146_097;
    let doe = (z - era * 146_097) as u32;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe as i32 + era as i32 * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = if m <= 2 { y + 1 } else { y };

    (y, m, d, h, mi, s)
}

/// Pull path + canonical query string out of a URL. Both are SigV4
/// canonical-form (path stays as-is, query keys are sorted, values are
/// percent-encoded).
fn parse_url_path_query(url: &str) -> Result<(String, String)> {
    let after_scheme = url
        .split_once("://")
        .map(|(_, rest)| rest)
        .ok_or_else(|| error!("URL missing scheme", url = url))?;
    let path_and_query = after_scheme
        .split_once('/')
        .map(|(_, rest)| rest)
        .unwrap_or("");
    let (path_raw, query_raw) = match path_and_query.split_once('?') {
        Some((p, q)) => (p, q),
        None => (path_and_query, ""),
    };

    let path = if path_raw.is_empty() {
        "/".to_string()
    } else {
        format!("/{path_raw}")
    };

    // Canonicalise the query string: split into (key, value) pairs,
    // NORMALIZE each side (percent-decode, then re-encode per the SigV4
    // unreserved alphabet), sort by encoded key+value, rejoin with `&`.
    //
    // The decode step makes this idempotent for callers that hand us a
    // wire-ready URL whose values are already percent-encoded (the
    // REST-XML transport does): without it, an encoded `%2F` would be
    // re-encoded to `%252F` and the signature would cover different
    // bytes than the ones AWS canonicalises from the wire.
    let mut pairs: Vec<(String, String)> = Vec::new();
    if !query_raw.is_empty() {
        for kv in query_raw.split('&') {
            let (k, v) = match kv.split_once('=') {
                Some((k, v)) => (k, v),
                None => (kv, ""),
            };
            pairs.push((
                sigv4_encode(&percent_decode(k)),
                sigv4_encode(&percent_decode(v)),
            ));
        }
        pairs.sort();
    }
    let query = pairs
        .iter()
        .map(|(k, v)| format!("{k}={v}"))
        .collect::<Vec<_>>()
        .join("&");

    Ok((path, query))
}

/// Percent-decode a query component. Malformed escapes (`%` not
/// followed by two hex digits) pass through literally, so raw
/// (never-encoded) input round-trips unchanged.
fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%'
            && let (Some(hi), Some(lo)) = (
                bytes.get(i + 1).and_then(|b| (*b as char).to_digit(16)),
                bytes.get(i + 2).and_then(|b| (*b as char).to_digit(16)),
            )
        {
            out.push((hi * 16 + lo) as u8);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

/// Percent-encode per the SigV4 unreserved alphabet
/// (`A-Z a-z 0-9 - _ . ~`). Everything else, including `/` in query
/// values, becomes `%XX`.
fn sigv4_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for &b in s.as_bytes() {
        let unreserved = b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~');
        if unreserved {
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
    fn epoch_round_trip_known_dates() {
        // 2015-08-30T12:36:00Z = 1_440_938_160
        assert_eq!(epoch_to_utc(1_440_938_160), (2015, 8, 30, 12, 36, 0));
        // 1970-01-01T00:00:00Z
        assert_eq!(epoch_to_utc(0), (1970, 1, 1, 0, 0, 0));
        // 2000-02-29T12:00:00Z (leap year via 400-year rule)
        assert_eq!(epoch_to_utc(951_825_600), (2000, 2, 29, 12, 0, 0));
    }

    #[test]
    fn url_with_no_path_yields_root() {
        let (p, q) = parse_url_path_query("https://logs.eu-west-2.amazonaws.com/").unwrap();
        assert_eq!(p, "/");
        assert_eq!(q, "");
    }

    #[test]
    fn query_string_is_canonicalised() {
        // Order of keys gets sorted, values are passed through.
        let (_p, q) =
            parse_url_path_query("https://example.com/?Param2=value2&Param1=value1").unwrap();
        assert_eq!(q, "Param1=value1&Param2=value2");
    }

    /// Regression: a wire-ready URL (values already percent-encoded, as the
    /// REST-XML transport builds) and a raw URL must canonicalise to the SAME
    /// query — no double-encoding of `%` into `%25`. This is the S3
    /// `prefix=a/b/` case: the signature must cover `%2F`, not `%252F`.
    #[test]
    fn encoded_and_raw_query_values_canonicalise_identically() {
        let (_p, enc) = parse_url_path_query(
            "https://s3.us-east-1.amazonaws.com/bucket?list-type=2&prefix=csv%2Fby_year%2F",
        )
        .unwrap();
        let (_p, raw) = parse_url_path_query(
            "https://s3.us-east-1.amazonaws.com/bucket?list-type=2&prefix=csv/by_year/",
        )
        .unwrap();
        assert_eq!(enc, raw);
        assert_eq!(enc, "list-type=2&prefix=csv%2Fby_year%2F");
    }

    #[test]
    fn percent_decode_passes_malformed_escapes_through() {
        assert_eq!(percent_decode("a%2Fb"), "a/b");
        assert_eq!(percent_decode("100%"), "100%");
        assert_eq!(percent_decode("%GG"), "%GG");
        assert_eq!(percent_decode("plain"), "plain");
    }
}
