use std::fmt;

use url::Url;
use vantage_core::{Result, error};

use crate::key::encode_key;

/// How requests are authorised.
#[derive(Clone)]
pub enum Auth {
    /// SigV4 with an access key and secret: S3, MinIO, or GCS HMAC keys.
    Keys {
        access_key: String,
        secret_key: String,
    },
    /// A Google access token from the environment. GCS only.
    Identity,
}

impl fmt::Debug for Auth {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Auth::Keys { access_key, .. } => f
                .debug_struct("Keys")
                .field("access_key", access_key)
                .field("secret_key", &"REDACTED")
                .finish(),
            Auth::Identity => f.write_str("Identity"),
        }
    }
}

/// One bucket. `url` is the bucket's address: `https://storage.googleapis.com/<bucket>`,
/// `http://localhost:9000/<bucket>` (path style) or
/// `https://<bucket>.s3.<region>.amazonaws.com` (virtual-host style).
/// `region` may be `auto`: `auto` for GCS, the region in an AWS host name,
/// else `us-east-1`.
#[derive(Clone, Debug)]
pub struct StoreConfig {
    pub url: String,
    pub auth: Auth,
    pub region: String,
}

const GCS_HOST: &str = "storage.googleapis.com";

/// `url` for an error message, without the user info it may carry: a
/// password must never reach a log.
fn shown_url(url: &str, parsed: Option<&Url>) -> String {
    match parsed {
        Some(parsed) => {
            let mut shown = parsed.clone();
            // Both fail only for a url that can't have user info anyway.
            let _ = shown.set_username("");
            let _ = shown.set_password(None);
            shown.to_string()
        }
        None if url.contains('@') => "(not shown: unparsed, with an `@`)".to_string(),
        None => url.to_string(),
    }
}

#[derive(Clone, Debug)]
pub(crate) struct Endpoint {
    scheme: String,
    /// The host name alone, as the url parser read it.
    hostname: String,
    /// Host with a non-default port, as it goes in the `Host` header.
    pub(crate) host: String,
    pub(crate) bucket: String,
    pub(crate) path_style: bool,
    /// The host is GCS's own, exactly: `storage.googleapis.com`, or
    /// `<bucket>.storage.googleapis.com` for this url's bucket.
    pub(crate) gcs: bool,
}

impl Endpoint {
    /// A host that starts with `<bucket>.s3.`, `<bucket>.s3-` or is
    /// `<bucket>.storage.googleapis.com` is virtual-host style; anything
    /// else is path style and needs the bucket as its only path segment.
    ///
    /// The url is read by the parser reqwest uses, and every request url is
    /// built from its parts, so the host checked here is the host a request
    /// goes to.
    pub(crate) fn parse(url: &str) -> Result<Self> {
        let parsed = Url::parse(url);
        let shown = shown_url(url, parsed.as_ref().ok());
        let fail = |why: &str| {
            Err(error!(
                "Object store url refused",
                url = shown.clone(),
                reason = why
            ))
        };
        let Ok(parsed) = parsed else {
            return fail("not a url");
        };
        let scheme = parsed.scheme().to_string();
        if scheme != "http" && scheme != "https" {
            return fail("scheme must be http or https");
        }
        if !parsed.username().is_empty()
            || parsed.password().is_some()
            || parsed.query().is_some()
            || parsed.fragment().is_some()
        {
            return fail("a bucket url takes no query, fragment or user info");
        }
        let hostname = match parsed.host_str() {
            Some(h) if !h.is_empty() => h.to_string(),
            _ => return fail("no host"),
        };
        // `port()` is `None` for the scheme's default port, so `:443` and
        // `:80` drop out and the signed host matches the one sent.
        let host = match parsed.port() {
            Some(port) => format!("{hostname}:{port}"),
            None => hostname.clone(),
        };
        let path = parsed.path().trim_start_matches('/').trim_end_matches('/');

        let (bucket, path_style) = if !path.is_empty() {
            if path.contains('/') {
                return fail("the path must be the bucket name alone");
            }
            (path.to_string(), true)
        } else {
            let virtual_host = host.split_once('.').filter(|(_, domain)| {
                domain.starts_with("s3.") || domain.starts_with("s3-") || *domain == GCS_HOST
            });
            match virtual_host {
                Some((bucket, _)) => (bucket.to_string(), false),
                None => return fail("names no bucket"),
            }
        };
        let valid = bucket.bytes().all(|b| {
            b.is_ascii_lowercase() || b.is_ascii_digit() || matches!(b, b'-' | b'.' | b'_')
        });
        if bucket.is_empty() || !valid {
            return fail("bucket name must be lowercase letters, digits, '-', '.' or '_'");
        }
        let gcs = if path_style {
            host == GCS_HOST
        } else {
            host == format!("{bucket}.{GCS_HOST}")
        };
        Ok(Endpoint {
            scheme,
            hostname,
            host,
            bucket,
            path_style,
            gcs,
        })
    }

    pub(crate) fn is_https(&self) -> bool {
        self.scheme == "https"
    }

    pub(crate) fn bucket_url(&self) -> String {
        if self.path_style {
            format!("{}://{}/{}", self.scheme, self.host, self.bucket)
        } else {
            format!("{}://{}", self.scheme, self.host)
        }
    }

    pub(crate) fn object_url(&self, key: &str) -> String {
        format!("{}/{}", self.bucket_url(), encode_key(key))
    }

    /// The path an `x-amz-copy-source` header names.
    pub(crate) fn copy_source(&self, key: &str) -> String {
        format!("/{}/{}", self.bucket, encode_key(key))
    }

    pub(crate) fn resolve_region(&self, region: &str) -> String {
        if !region.is_empty() && region != "auto" {
            return region.to_string();
        }
        if self.gcs {
            return "auto".to_string();
        }
        // `<bucket>.s3.<region>.amazonaws.com` or `s3.<region>.amazonaws.com`.
        let labels: Vec<&str> = self.hostname.split('.').collect();
        if let Some(i) = labels.iter().position(|l| *l == "s3")
            && labels.len() == i + 4
            && labels[i + 2] == "amazonaws"
        {
            return labels[i + 1].to_string();
        }
        "us-east-1".to_string()
    }
}
