use std::fmt;
use std::io;
use std::pin::Pin;
use std::sync::{Arc, Mutex};
use std::task::{Context as TaskContext, Poll, ready};
use std::time::{Duration, SystemTime};

use bytes::Bytes;
use chrono::{DateTime, Utc};
use http_body::{Body as HttpBody, Frame, SizeHint};
use reqwest::header::HeaderMap;
use reqwest::{Method, Response, StatusCode};
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt, ReadBuf};
use vantage_api_pool::{is_retryable_status, is_transient_reqwest_error};
use vantage_aws::sign::{presign_v4, sign_v4_with_payload_hash};
use vantage_core::{Context, Result, VantageError, error};

use crate::config::{Auth, Endpoint, StoreConfig};
use crate::identity::TokenSource;
use crate::key::{check_key, uri_encode};
use crate::listing::{ListPage, ObjectMeta, parse_list, unquote};
use crate::redact::redact_url;

/// SHA-256 of an empty body.
const EMPTY_SHA256: &str = "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855";
const UNSIGNED_PAYLOAD: &str = "UNSIGNED-PAYLOAD";
/// Bytes read from a `put_from` reader per frame.
const PUT_CHUNK: usize = 64 * 1024;
/// S3's cap on one listing page.
const MAX_LIST_KEYS: usize = 1000;
/// Resumable uploads start through the JSON API, which can fix the
/// upload's length and type up front; the XML API can't.
const GCS_UPLOAD_URL: &str = "https://storage.googleapis.com/upload/storage/v1/b";

/// A client for one bucket. Cheap to clone.
#[derive(Clone)]
pub struct ObjectStore {
    inner: Arc<Inner>,
}

struct Inner {
    endpoint: Endpoint,
    auth: Auth,
    region: String,
    http: reqwest::Client,
    /// Set for `Auth::Identity`.
    tokens: Option<TokenSource>,
}

impl fmt::Debug for ObjectStore {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ObjectStore")
            .field("bucket_url", &self.inner.endpoint.bucket_url())
            .field("auth", &self.inner.auth)
            .field("region", &self.inner.region)
            .finish()
    }
}

/// A one-shot upload: PUT the body to `url`, sending `headers` as they are.
#[derive(Clone)]
pub struct UploadLink {
    pub url: String,
    pub method: String,
    pub headers: Vec<(String, String)>,
}

impl fmt::Debug for UploadLink {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("UploadLink")
            .field("url", &redact_url(&self.url))
            .field("method", &self.method)
            .field("headers", &self.headers)
            .finish()
    }
}

#[derive(Clone, Debug)]
pub struct PutOptions {
    pub content_type: String,
    pub cache_control: Option<String>,
}

impl ObjectStore {
    /// Fails when the url names no bucket, or `Auth::Identity` points
    /// anywhere but GCS over https.
    pub fn new(config: StoreConfig) -> Result<Self> {
        let endpoint = Endpoint::parse(&config.url)?;
        if matches!(config.auth, Auth::Identity) && !endpoint.gcs {
            return Err(error!(
                "auth: identity works only against Google Cloud Storage",
                host = endpoint.host
            )
            .mark_incorrect_usage());
        }
        if matches!(config.auth, Auth::Identity) && !endpoint.is_https() {
            return Err(error!(
                "auth: identity needs an https url: a bearer token is never sent in cleartext",
                host = endpoint.host
            )
            .mark_incorrect_usage());
        }
        let region = endpoint.resolve_region(&config.region);
        let http = reqwest::Client::builder()
            .build()
            .map_err(|e| error!("Object store HTTP client failed to build", detail = e))?;
        let tokens = match config.auth {
            Auth::Identity => Some(TokenSource::new()?),
            Auth::Keys { .. } => None,
        };
        Ok(ObjectStore {
            inner: Arc::new(Inner {
                endpoint,
                auth: config.auth,
                region,
                http,
                tokens,
            }),
        })
    }

    /// The name of an `x-amz-*` request header in the current auth mode:
    /// with a Google token, GCS's XML API takes the `x-goog-*` twin.
    fn vendor_header(&self, amz_name: &str) -> String {
        if self.inner.tokens.is_some() {
            amz_name.replacen("x-amz-", "x-goog-", 1)
        } else {
            amz_name.to_string()
        }
    }

    /// One page of the keys under `prefix`, in ascending key order.
    /// `after` is the `next` of the previous page.
    pub async fn list(&self, prefix: &str, after: Option<&str>, limit: usize) -> Result<ListPage> {
        let mut url = format!(
            "{}?list-type=2&max-keys={}",
            self.inner.endpoint.bucket_url(),
            limit.clamp(1, MAX_LIST_KEYS)
        );
        if !prefix.is_empty() {
            url.push_str(&format!("&prefix={}", uri_encode(prefix)));
        }
        if let Some(token) = after {
            url.push_str(&format!("&continuation-token={}", uri_encode(token)));
        }
        let resp = self
            .send(Method::GET, &url, prefix, vec![], EMPTY_SHA256, None)
            .await?;
        let resp = check_status(resp, "list", prefix).await?;
        let body = resp
            .text()
            .await
            .map_err(|e| send_error(e, "list", prefix))?;
        parse_list(&body)
    }

    /// The object's metadata, or `None` when there is no such object.
    pub async fn head(&self, key: &str) -> Result<Option<ObjectMeta>> {
        check_key(key)?;
        let url = self.inner.endpoint.object_url(key);
        let resp = self
            .send(Method::HEAD, &url, key, vec![], EMPTY_SHA256, None)
            .await?;
        if resp.status() == StatusCode::NOT_FOUND {
            return Ok(None);
        }
        let resp = check_status(resp, "head", key).await?;
        meta_from_headers(key, resp.headers()).map(Some)
    }

    /// Streams the object into `out`. A missing object is a not-found error.
    pub async fn get_to<W: AsyncWrite + Unpin + Send>(
        &self,
        key: &str,
        out: &mut W,
    ) -> Result<ObjectMeta> {
        check_key(key)?;
        let url = self.inner.endpoint.object_url(key);
        let resp = self
            .send(Method::GET, &url, key, vec![], EMPTY_SHA256, None)
            .await?;
        let mut resp = check_status(resp, "get", key).await?;
        let meta = meta_from_headers(key, resp.headers())?;
        let mut written: u64 = 0;
        while let Some(chunk) = resp.chunk().await.map_err(|e| send_error(e, "get", key))? {
            out.write_all(&chunk)
                .await
                .context(error!("Writing a downloaded object failed", key = key))?;
            written += chunk.len() as u64;
        }
        out.flush()
            .await
            .context(error!("Writing a downloaded object failed", key = key))?;
        if written != meta.size {
            return Err(error!(
                "Object download ended early",
                key = key,
                expected = meta.size,
                received = written
            )
            .mark_unavailable());
        }
        Ok(meta)
    }

    /// Streams exactly `size` bytes from `body` into the object. The
    /// payload is not hashed (`UNSIGNED-PAYLOAD`), so nothing is
    /// buffered. A reader that ends early or holds more than `size`
    /// bytes fails the call before the last byte is sent, so the store
    /// keeps no object.
    pub async fn put_from<R: AsyncRead + Unpin + Send + 'static>(
        &self,
        key: &str,
        body: R,
        size: u64,
        opts: PutOptions,
    ) -> Result<ObjectMeta> {
        check_key(key)?;
        let url = self.inner.endpoint.object_url(key);
        let mut headers = vec![
            ("content-type".to_string(), opts.content_type.clone()),
            ("content-length".to_string(), size.to_string()),
        ];
        if let Some(cc) = &opts.cache_control {
            headers.push(("cache-control".to_string(), cc.clone()));
        }
        let body = reqwest::Body::wrap(ReaderBody::new(body, size));
        let resp = self
            .send(
                Method::PUT,
                &url,
                key,
                headers,
                UNSIGNED_PAYLOAD,
                Some(body),
            )
            .await?;
        check_status(resp, "put", key).await?;
        self.head_after_write(key).await
    }

    /// Copies `from` to `to` inside the bucket; no bytes pass through
    /// here. The content type is kept. With `cache_control`, the copy
    /// carries that `Cache-Control` instead of the source's.
    pub async fn copy(
        &self,
        from: &str,
        to: &str,
        cache_control: Option<&str>,
    ) -> Result<ObjectMeta> {
        check_key(from)?;
        check_key(to)?;
        let mut headers = vec![(
            self.vendor_header("x-amz-copy-source"),
            self.inner.endpoint.copy_source(from),
        )];
        if let Some(cc) = cache_control {
            // REPLACE drops every stored header not sent again, so the
            // source's type is read first and sent along.
            let source = self
                .head(from)
                .await?
                .ok_or_else(|| error!("Copy source does not exist", key = from).mark_not_found())?;
            headers.push((
                self.vendor_header("x-amz-metadata-directive"),
                "REPLACE".to_string(),
            ));
            headers.push(("cache-control".to_string(), cc.to_string()));
            if let Some(ct) = source.content_type {
                headers.push(("content-type".to_string(), ct));
            }
        }
        let url = self.inner.endpoint.object_url(to);
        // GCS answers 411 without it, and hyper doesn't add it for an
        // empty body.
        headers.push(("content-length".to_string(), "0".to_string()));
        let resp = self
            .send(Method::PUT, &url, to, headers, EMPTY_SHA256, None)
            .await?;
        let resp = check_status(resp, "copy", from).await?;
        // A copy can fail after the 200 is sent; the error is then the body.
        let body = resp.text().await.map_err(|e| send_error(e, "copy", from))?;
        if body.contains("<Error>") {
            return Err(store_error("copy", from, 200, &body));
        }
        self.head_after_write(to).await
    }

    /// Deletes the object. A missing object is not an error.
    pub async fn delete(&self, key: &str) -> Result<()> {
        check_key(key)?;
        let url = self.inner.endpoint.object_url(key);
        let resp = self
            .send(Method::DELETE, &url, key, vec![], EMPTY_SHA256, None)
            .await?;
        if resp.status() == StatusCode::NOT_FOUND {
            return Ok(());
        }
        check_status(resp, "delete", key).await?;
        Ok(())
    }

    /// A link that lets anyone PUT exactly `size` bytes of `content_type`
    /// to `key`, with `headers` sent as returned.
    ///
    /// With keys it is a SigV4 presigned PUT with both headers signed,
    /// valid for `expires`. With a Google identity it is a resumable-upload
    /// session started with the length and type declared; GCS keeps a
    /// session for a week, so `expires` is not honoured there.
    ///
    /// `origin` is the site whose page will send the PUT (its `Origin`
    /// header), `None` when no browser does. GCS answers a session's PUT
    /// with CORS headers only if the session was started with it. A link
    /// signed with keys ignores it: the bucket's CORS rule decides there.
    pub async fn presign_put(
        &self,
        key: &str,
        content_type: &str,
        size: u64,
        expires: Duration,
        origin: Option<&str>,
    ) -> Result<UploadLink> {
        check_key(key)?;
        let Auth::Keys {
            access_key,
            secret_key,
        } = &self.inner.auth
        else {
            return self.start_resumable(key, content_type, size, origin).await;
        };
        let headers = vec![
            ("Content-Type".to_string(), content_type.to_string()),
            ("Content-Length".to_string(), size.to_string()),
        ];
        let mut signed = headers.clone();
        signed.push(("host".to_string(), self.inner.endpoint.host.clone()));
        let url = presign_v4(
            access_key,
            secret_key,
            None,
            &self.inner.region,
            "s3",
            "PUT",
            &self.inner.endpoint.object_url(key),
            &signed,
            expires.as_secs(),
            SystemTime::now(),
        )?;
        Ok(UploadLink {
            url,
            method: "PUT".to_string(),
            headers,
        })
    }

    async fn start_resumable(
        &self,
        key: &str,
        content_type: &str,
        size: u64,
        origin: Option<&str>,
    ) -> Result<UploadLink> {
        let url = format!(
            "{GCS_UPLOAD_URL}/{}/o?uploadType=resumable&name={}",
            self.inner.endpoint.bucket,
            uri_encode(key)
        );
        let metadata = serde_json::json!({ "contentType": content_type }).to_string();
        let mut headers = vec![
            (
                "content-type".to_string(),
                "application/json; charset=UTF-8".to_string(),
            ),
            (
                "x-upload-content-type".to_string(),
                content_type.to_string(),
            ),
            ("x-upload-content-length".to_string(), size.to_string()),
        ];
        headers.extend(origin.map(|origin| ("origin".to_string(), origin.to_string())));
        let resp = self
            .send(
                Method::POST,
                &url,
                key,
                headers,
                EMPTY_SHA256,
                Some(reqwest::Body::from(metadata)),
            )
            .await?;
        let resp = check_status(resp, "presign_put", key).await?;
        let session = resp
            .headers()
            .get("location")
            .and_then(|v| v.to_str().ok())
            .ok_or_else(|| error!("GCS started an upload without a session address", key = key))?
            .to_string();
        Ok(UploadLink {
            url: session,
            method: "PUT".to_string(),
            headers: vec![
                ("Content-Type".to_string(), content_type.to_string()),
                ("Content-Length".to_string(), size.to_string()),
            ],
        })
    }

    async fn head_after_write(&self, key: &str) -> Result<ObjectMeta> {
        self.head(key).await?.ok_or_else(|| {
            error!("Object is missing right after it was written", key = key).mark_unavailable()
        })
    }

    /// Authorises and sends one request: SigV4 with keys (`headers` are
    /// sent and signed), a bearer token with a Google identity.
    /// `subject` (a key or prefix) names the request in errors, which
    /// never carry the url.
    async fn send(
        &self,
        method: Method,
        url: &str,
        subject: &str,
        headers: Vec<(String, String)>,
        payload_hash: &str,
        body: Option<reqwest::Body>,
    ) -> Result<Response> {
        let auth_headers: Vec<(String, String)> = match (&self.inner.auth, &self.inner.tokens) {
            (
                Auth::Keys {
                    access_key,
                    secret_key,
                },
                _,
            ) => {
                let mut to_sign = headers.clone();
                to_sign.push(("host".to_string(), url_host(url).to_string()));
                sign_v4_with_payload_hash(
                    access_key,
                    secret_key,
                    None,
                    &self.inner.region,
                    "s3",
                    method.as_str(),
                    url,
                    &to_sign,
                    payload_hash,
                    SystemTime::now(),
                )?
                .into_iter()
                .map(|h| (h.name, h.value))
                .collect()
            }
            (Auth::Identity, Some(tokens)) => {
                let token = tokens.token().await?;
                vec![("authorization".to_string(), format!("Bearer {token}"))]
            }
            (Auth::Identity, None) => {
                return Err(error!("auth: identity has no token source").mark_incorrect_usage());
            }
        };

        let op = method.as_str().to_ascii_lowercase();
        let mut req = self.inner.http.request(method, url);
        for (name, value) in headers.into_iter().chain(auth_headers) {
            req = req.header(name, value);
        }
        if let Some(body) = body {
            req = req.body(body);
        }
        req.send().await.map_err(|e| send_error(e, &op, subject))
    }
}

/// `host[:port]` of a url, as the `Host` header carries it.
fn url_host(url: &str) -> &str {
    let rest = url.split_once("://").map_or(url, |(_, r)| r);
    rest.split(['/', '?']).next().unwrap_or(rest)
}

/// A request that got no response. The url is dropped from the source,
/// since a presigned one would carry its signature. reqwest's own message
/// is only "error sending request", so the innermost cause goes into the
/// context; it is a hyper or I/O error and carries no url.
fn send_error(e: reqwest::Error, op: &str, subject: &str) -> VantageError {
    let transient = is_transient_reqwest_error(&e);
    let mut cause: &dyn std::error::Error = &e;
    while let Some(next) = cause.source() {
        cause = next;
    }
    let cause_text = cause.to_string();
    // ReaderBody's size checks: the caller's mistake, not worth a retry.
    let wrong_size = cause_text.contains("declared size");
    let err = Err::<(), _>(e.without_url())
        .context(error!(
            "Object store request failed",
            op = op,
            key = subject,
            cause = cause_text
        ))
        .unwrap_err();
    if wrong_size {
        err.mark_invalid_value()
    } else if transient {
        err.mark_unavailable()
    } else {
        err
    }
}

async fn check_status(resp: Response, op: &str, subject: &str) -> Result<Response> {
    let status = resp.status();
    if status.is_success() {
        return Ok(resp);
    }
    let body = resp.text().await.unwrap_or_default();
    Err(store_error(op, subject, status.as_u16(), &body))
}

fn store_error(op: &str, subject: &str, status: u16, body: &str) -> VantageError {
    let json = serde_json::from_str::<serde_json::Value>(body).ok();
    // GCS's JSON API: {"error": {"code": 400, "message": "…"}}.
    let json_message = json
        .as_ref()
        .and_then(|j| j.pointer("/error/message"))
        .and_then(|m| m.as_str())
        .map(str::to_string);
    let code = xml_field(body, "Code").unwrap_or_default();
    let message = xml_field(body, "Message")
        .or(json_message)
        .unwrap_or_default();
    let err = error!(
        "Object store refused the request",
        op = op,
        key = subject,
        status = status,
        code = code,
        message = message
    );
    match status {
        404 => err.mark_not_found(),
        401 | 403 => err.mark_forbidden(),
        s if is_retryable_status(s) || code == "SlowDown" => err.mark_unavailable(),
        _ => err,
    }
}

fn xml_field(body: &str, name: &str) -> Option<String> {
    let open = format!("<{name}>");
    let start = body.find(&open)? + open.len();
    let end = body[start..].find(&format!("</{name}>"))?;
    Some(body[start..start + end].trim().to_string())
}

fn meta_from_headers(key: &str, headers: &HeaderMap) -> Result<ObjectMeta> {
    let get = |name: &str| headers.get(name).and_then(|v| v.to_str().ok());
    let size = get("content-length")
        .and_then(|v| v.parse().ok())
        .ok_or_else(|| error!("Object response has no Content-Length", key = key))?;
    let modified = get("last-modified")
        .and_then(|v| DateTime::parse_from_rfc2822(v).ok())
        .ok_or_else(|| error!("Object response has no valid Last-Modified", key = key))?
        .with_timezone(&Utc);
    Ok(ObjectMeta {
        key: key.to_string(),
        size,
        content_type: get("content-type").map(str::to_string),
        etag: unquote(get("etag").unwrap_or("")),
        modified,
    })
}

/// A reader as a request body of exactly `remaining` bytes, read
/// `PUT_CHUNK` at a time. The mutex only makes the body `Sync`, which
/// reqwest asks for; it is never contended.
///
/// The frame that completes the declared size is held back until a
/// one-byte read shows the reader is at its end. Once the last declared
/// byte is out, hyper stops polling the body, so this is the only point
/// where a longer reader can still fail the request before the store
/// commits a truncated object.
struct ReaderBody<R> {
    reader: Mutex<R>,
    buf: Box<[u8]>,
    /// Bytes not yet read from the reader.
    remaining: u64,
    /// The last frame, read but not yet sent.
    held: Option<Bytes>,
    done: bool,
}

impl<R> ReaderBody<R> {
    fn new(reader: R, size: u64) -> Self {
        ReaderBody {
            reader: Mutex::new(reader),
            buf: vec![0; PUT_CHUNK].into_boxed_slice(),
            remaining: size,
            // A zero-size body has nothing to send but still gets its
            // end-of-reader check.
            held: (size == 0).then(Bytes::new),
            done: false,
        }
    }
}

impl<R: AsyncRead + Unpin + Send + 'static> HttpBody for ReaderBody<R> {
    type Data = Bytes;
    type Error = io::Error;

    fn poll_frame(
        self: Pin<&mut Self>,
        cx: &mut TaskContext<'_>,
    ) -> Poll<Option<std::result::Result<Frame<Bytes>, io::Error>>> {
        let this = self.get_mut();
        if this.done {
            return Poll::Ready(None);
        }
        let reader = this
            .reader
            .get_mut()
            .unwrap_or_else(|poisoned| poisoned.into_inner());

        if this.held.is_none() {
            let want = this.buf.len().min(this.remaining as usize);
            let mut rb = ReadBuf::new(&mut this.buf[..want]);
            ready!(Pin::new(&mut *reader).poll_read(cx, &mut rb))?;
            let n = rb.filled().len();
            if n == 0 {
                this.done = true;
                return Poll::Ready(Some(Err(io::Error::new(
                    io::ErrorKind::UnexpectedEof,
                    format!(
                        "the reader ended {} bytes short of the declared size",
                        this.remaining
                    ),
                ))));
            }
            this.remaining -= n as u64;
            let frame = Bytes::copy_from_slice(&this.buf[..n]);
            if this.remaining > 0 {
                return Poll::Ready(Some(Ok(Frame::data(frame))));
            }
            this.held = Some(frame);
        }

        // Every declared byte is read; the reader must be at its end
        // before the last frame goes out.
        let mut probe = [0u8; 1];
        let mut rb = ReadBuf::new(&mut probe);
        ready!(Pin::new(reader).poll_read(cx, &mut rb))?;
        this.done = true;
        let last = this.held.take().unwrap_or_default();
        if !rb.filled().is_empty() {
            return Poll::Ready(Some(Err(io::Error::new(
                io::ErrorKind::InvalidData,
                "the reader holds more bytes than the declared size",
            ))));
        }
        if last.is_empty() {
            return Poll::Ready(None);
        }
        Poll::Ready(Some(Ok(Frame::data(last))))
    }

    fn is_end_stream(&self) -> bool {
        self.done
    }

    fn size_hint(&self) -> SizeHint {
        let held = self.held.as_ref().map_or(0, |b| b.len() as u64);
        SizeHint::with_exact(self.remaining + held)
    }
}
