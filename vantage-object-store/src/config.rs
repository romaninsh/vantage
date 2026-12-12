use std::fmt;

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

#[derive(Clone, Debug)]
pub(crate) struct Endpoint {
    scheme: String,
    /// Host with the port, as it goes in the `Host` header.
    pub(crate) host: String,
    pub(crate) bucket: String,
    pub(crate) path_style: bool,
    pub(crate) gcs: bool,
}

impl Endpoint {
    /// A host that starts with `<bucket>.s3.`, `<bucket>.s3-` or is
    /// `<bucket>.storage.googleapis.com` is virtual-host style; anything
    /// else is path style and needs the bucket as its only path segment.
    pub(crate) fn parse(url: &str) -> Result<Self> {
        let fail = |why: &str| Err(error!("Object store url refused", url = url, reason = why));
        let Some((scheme, rest)) = url.split_once("://") else {
            return fail("no scheme");
        };
        let scheme = scheme.to_ascii_lowercase();
        if scheme != "http" && scheme != "https" {
            return fail("scheme must be http or https");
        }
        if rest.contains(['?', '#', '@']) {
            return fail("a bucket url takes no query, fragment or user info");
        }
        let (host, path) = rest.split_once('/').unwrap_or((rest, ""));
        let host = host.to_ascii_lowercase();
        if host.is_empty() {
            return fail("no host");
        }
        let gcs = host == "storage.googleapis.com" || host.ends_with(".storage.googleapis.com");
        let path = path.trim_end_matches('/');

        let (bucket, path_style) = if !path.is_empty() {
            if path.contains('/') {
                return fail("the path must be the bucket name alone");
            }
            (path.to_string(), true)
        } else {
            let virtual_host = host.split_once('.').filter(|(_, domain)| {
                domain.starts_with("s3.")
                    || domain.starts_with("s3-")
                    || *domain == "storage.googleapis.com"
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
        Ok(Endpoint {
            scheme,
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
        let labels: Vec<&str> = self.host.split('.').collect();
        if let Some(i) = labels.iter().position(|l| *l == "s3")
            && labels.len() == i + 4
            && labels[i + 2] == "amazonaws"
        {
            return labels[i + 1].to_string();
        }
        "us-east-1".to_string()
    }
}
