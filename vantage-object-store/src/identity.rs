//! Google access tokens for `auth: identity`.
//!
//! The metadata server first (Cloud Run, GCE), else the Application
//! Default Credentials file of type `authorized_user` (`gcloud auth
//! application-default login`). A token is reused until 60 s before it
//! expires. Tokens, refresh tokens and client secrets never reach an error
//! or `Debug`.

use std::fmt;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use serde_json::Value;
use tokio::sync::Mutex;
use vantage_core::{Result, VantageError, error};

use crate::key::uri_encode;

const METADATA_URL: &str =
    "http://169.254.169.254/computeMetadata/v1/instance/service-accounts/default/token";
const TOKEN_URL: &str = "https://oauth2.googleapis.com/token";
/// A token this close to expiry is fetched again.
const EXPIRY_MARGIN: Duration = Duration::from_secs(60);
/// Off Google Cloud the metadata address doesn't refuse, it hangs.
const METADATA_CONNECT_TIMEOUT: Duration = Duration::from_millis(500);

#[doc(hidden)]
pub struct TokenSource {
    metadata_url: Option<String>,
    /// `None`: `GOOGLE_APPLICATION_CREDENTIALS`, else gcloud's default path.
    adc_path: Option<PathBuf>,
    token_url: String,
    /// Short connect timeout, for the metadata server only.
    metadata_http: reqwest::Client,
    http: reqwest::Client,
    /// Set once the metadata server has answered: from then on its
    /// failures are its own, never a reason to try the ADC file.
    metadata_seen: AtomicBool,
    /// Set when the first probe never connected (not on Google Cloud):
    /// the cause, kept for the error when the ADC file fails too. The
    /// metadata server isn't asked again.
    metadata_absent: OnceLock<String>,
    cached: Mutex<Option<(String, Instant)>>,
}

impl fmt::Debug for TokenSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("TokenSource").finish_non_exhaustive()
    }
}

impl TokenSource {
    pub(crate) fn new() -> Result<Self> {
        Self::with_endpoints(Some(METADATA_URL.to_string()), None, TOKEN_URL.to_string())
    }

    pub(crate) fn with_endpoints(
        metadata_url: Option<String>,
        adc_path: Option<PathBuf>,
        token_url: String,
    ) -> Result<Self> {
        let build = |b: reqwest::ClientBuilder| {
            b.timeout(Duration::from_secs(10))
                .build()
                .map_err(|e| error!("Token HTTP client failed to build", detail = e))
        };
        Ok(TokenSource {
            metadata_url,
            adc_path,
            token_url,
            metadata_http: build(
                reqwest::Client::builder().connect_timeout(METADATA_CONNECT_TIMEOUT),
            )?,
            http: build(reqwest::Client::builder())?,
            metadata_seen: AtomicBool::new(false),
            metadata_absent: OnceLock::new(),
            cached: Mutex::new(None),
        })
    }

    pub async fn token(&self) -> Result<String> {
        let mut cached = self.cached.lock().await;
        if let Some((token, expires)) = cached.as_ref()
            && Instant::now() + EXPIRY_MARGIN < *expires
        {
            return Ok(token.clone());
        }
        let (token, ttl) = self.fetch().await?;
        *cached = Some((token.clone(), Instant::now() + ttl));
        Ok(token)
    }

    /// The metadata server, unless a first probe found none; then the
    /// ADC file. Only "never connected on the first probe" counts as "not
    /// on Google Cloud". Any later failure, or one after connecting, is
    /// the metadata server's error, retried on the next call; the ADC file
    /// (absent on Cloud Run) would only hide it.
    async fn fetch(&self) -> Result<(String, Duration)> {
        if let Some(url) = &self.metadata_url
            && self.metadata_absent.get().is_none()
        {
            match self
                .metadata_http
                .get(url)
                .header("Metadata-Flavor", "Google")
                .send()
                .await
            {
                Ok(resp) => {
                    self.metadata_seen.store(true, Ordering::Relaxed);
                    let status = resp.status();
                    let body = resp.text().await.map_err(|e| metadata_failed(&e))?;
                    if !status.is_success() {
                        return Err(token_error("metadata server", status.as_u16(), &body));
                    }
                    return parse_token(&body, "metadata server");
                }
                Err(e) if e.is_connect() && !self.metadata_seen.load(Ordering::Relaxed) => {
                    let _ = self.metadata_absent.set(root_cause(&e));
                }
                Err(e) => return Err(metadata_failed(&e)),
            }
        }
        self.exchange_adc().await.map_err(|mut err| {
            if let Some(cause) = self.metadata_absent.get() {
                err.context
                    .insert("metadata_server".to_string(), cause.clone());
            }
            err
        })
    }

    async fn exchange_adc(&self) -> Result<(String, Duration)> {
        let path = match &self.adc_path {
            Some(p) => p.clone(),
            None => default_adc_path()?,
        };
        let text = tokio::fs::read_to_string(&path).await.map_err(|e| {
            error!(
                "No Google credentials: no metadata server and no Application Default Credentials file; run `gcloud auth application-default login`",
                path = path.display().to_string(),
                detail = e.kind()
            )
            .mark_forbidden()
        })?;
        let adc: Value = serde_json::from_str(&text).map_err(|_| {
            error!(
                "Application Default Credentials file is not valid JSON",
                path = path.display().to_string()
            )
        })?;
        let kind = adc.get("type").and_then(Value::as_str).unwrap_or("");
        if kind == "service_account" {
            return Err(error!(
                "a service-account key file is not supported; use the metadata server or `gcloud auth application-default login`",
                path = path.display().to_string()
            )
            .mark_unsupported());
        }
        if kind != "authorized_user" {
            return Err(error!(
                "Application Default Credentials type is not supported",
                path = path.display().to_string(),
                kind = kind
            )
            .mark_unsupported());
        }
        let field = |name: &str| {
            adc.get(name).and_then(Value::as_str).ok_or_else(|| {
                error!(
                    "Application Default Credentials file lacks a field",
                    path = path.display().to_string(),
                    field = name
                )
            })
        };
        let form = format!(
            "grant_type=refresh_token&client_id={}&client_secret={}&refresh_token={}",
            uri_encode(field("client_id")?),
            uri_encode(field("client_secret")?),
            uri_encode(field("refresh_token")?),
        );
        let resp = self
            .http
            .post(&self.token_url)
            .header("Content-Type", "application/x-www-form-urlencoded")
            .body(form)
            .send()
            .await
            .map_err(|e| {
                error!("Google token exchange failed", cause = root_cause(&e)).mark_unavailable()
            })?;
        let status = resp.status();
        let body = resp.text().await.unwrap_or_default();
        if !status.is_success() {
            return Err(token_error("token endpoint", status.as_u16(), &body));
        }
        parse_token(&body, "token endpoint")
    }
}

/// reqwest only says "error sending request"; the innermost cause is a
/// hyper or I/O error and carries nothing secret.
fn root_cause(e: &reqwest::Error) -> String {
    let mut cause: &dyn std::error::Error = e;
    while let Some(next) = cause.source() {
        cause = next;
    }
    cause.to_string()
}

fn metadata_failed(e: &reqwest::Error) -> VantageError {
    error!(
        "The metadata server failed to issue a token",
        cause = root_cause(e)
    )
    .mark_unavailable()
}

fn default_adc_path() -> Result<PathBuf> {
    if let Ok(p) = std::env::var("GOOGLE_APPLICATION_CREDENTIALS") {
        return Ok(PathBuf::from(p));
    }
    let base = if cfg!(windows) {
        std::env::var("APPDATA").map(|d| PathBuf::from(d).join("gcloud"))
    } else {
        std::env::var("HOME").map(|h| PathBuf::from(h).join(".config/gcloud"))
    };
    base.map(|b| b.join("application_default_credentials.json"))
        .map_err(|_| error!("No home folder to find Application Default Credentials in"))
}

fn parse_token(body: &str, from: &str) -> Result<(String, Duration)> {
    let json: Value = serde_json::from_str(body)
        .map_err(|_| error!("Google token response is not JSON", from = from))?;
    let token = json
        .get("access_token")
        .and_then(Value::as_str)
        .ok_or_else(|| error!("Google token response has no access_token", from = from))?;
    let ttl = json
        .get("expires_in")
        .and_then(Value::as_u64)
        .ok_or_else(|| error!("Google token response has no expires_in", from = from))?;
    Ok((token.to_string(), Duration::from_secs(ttl)))
}

/// Only the OAuth error code and description: neither carries a secret.
fn token_error(from: &str, status: u16, body: &str) -> VantageError {
    let json: Value = serde_json::from_str(body).unwrap_or(Value::Null);
    let code = json.get("error").and_then(Value::as_str).unwrap_or("");
    let description = json
        .get("error_description")
        .and_then(Value::as_str)
        .unwrap_or("");
    let err = error!(
        "Google refused to issue a token",
        from = from,
        status = status,
        error = code,
        description = description
    );
    if matches!(status, 400 | 401 | 403) {
        err.mark_forbidden()
    } else {
        err.mark_unavailable()
    }
}
