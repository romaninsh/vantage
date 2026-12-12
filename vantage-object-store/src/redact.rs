//! Keeps signatures and tokens out of `Debug` output and errors.
//!
//! The secret key itself never leaves the signer. What can leak is what
//! it produces: a presigned link's signature, a session token, or a GCS
//! resumable session's `upload_id`, each of which grants access until it
//! expires.

const HIDDEN_PARAMS: &[&str] = &["x-amz-signature", "x-amz-security-token", "upload_id"];

/// `url` with the values of its signature and token parameters replaced.
pub(crate) fn redact_url(url: &str) -> String {
    let Some((base, query)) = url.split_once('?') else {
        return url.to_string();
    };
    let query = query
        .split('&')
        .map(|pair| match pair.split_once('=') {
            Some((k, _)) if HIDDEN_PARAMS.contains(&k.to_ascii_lowercase().as_str()) => {
                format!("{k}=REDACTED")
            }
            _ => pair.to_string(),
        })
        .collect::<Vec<_>>()
        .join("&");
    format!("{base}?{query}")
}
