//! Sending a table's inserts: the `api.insert` block lowered to one request
//! shape against a [`RestApi`].

mod template;

use std::io::Write;
use std::sync::Arc;
use std::time::Duration;

use ciborium::Value as CborValue;
use flate2::Compression;
use flate2::write::GzEncoder;
use indexmap::IndexMap;
use reqwest::Method;
use serde_json::Value;
use uuid::Uuid;
use vantage_api_pool::is_retryable_status;
use vantage_api_pool::resilient::{CallPolicy, ErrorKind};
use vantage_core::{Context as _, Result, VantageError, error};
use vantage_types::{PlainDialect, Record, record_to_json};

use self::template::BodyTemplate;
use super::RestApi;
use super::api::join_base_path;
use super::vista::spec::{ApiInsertBlock, Encoding};
use crate::redact::{MASK, Redaction};
use crate::transport::client_error;

/// An insert target: where a table's records are POSTed and which statuses
/// count as success. Built by [`RestApi::insert_endpoint`].
#[derive(Clone)]
pub struct RestInsertEndpoint {
    api: RestApi,
    /// The table the inserts are for, named in log lines.
    table: String,
    path: String,
    query: Vec<(String, String)>,
    accept: Vec<u16>,
    batch: usize,
    group_by: Option<String>,
    body: Option<BodyTemplate>,
    encoding: Option<Encoding>,
    idempotency_key: Option<String>,
    idempotent: bool,
    secrets: IndexMap<String, String>,
}

/// `name` up to its query string, which may carry a secret.
fn without_query(name: &str) -> &str {
    name.split('?').next().unwrap_or_default()
}

impl std::fmt::Debug for RestInsertEndpoint {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let redaction = self.redaction();
        let query: Vec<String> = self
            .query
            .iter()
            .map(|(name, _)| format!("{name}={MASK}"))
            .collect();
        f.debug_struct("RestInsertEndpoint")
            .field("api", &self.api)
            .field("table", &redaction.text(without_query(&self.table)))
            .field("path", &redaction.text(without_query(&self.path)))
            .field("query", &query)
            .field("accept", &self.accept)
            .field("batch", &self.batch)
            .field("group_by", &self.group_by)
            .field("body", &self.body)
            .field("encoding", &self.encoding)
            .field("idempotency_key", &self.idempotency_key)
            .field("idempotent", &self.idempotent)
            .field("secrets", &self.secrets.keys().collect::<Vec<_>>())
            .finish()
    }
}

/// A request ready to send: the exact bytes and the headers that go with
/// them.
#[derive(Debug)]
struct RenderedRequest {
    body: Vec<u8>,
    headers: Vec<(String, String)>,
}

/// A failed attempt and what it says about trying again.
struct Failure {
    error: VantageError,
    retryable: bool,
    retry_after: Option<Duration>,
    /// A 429: the server refused before acting, so a repeat is safe even on
    /// a table that never declared one.
    rate_limited: bool,
    /// The status the server answered; none for a transport error.
    status: Option<u16>,
}

/// How the API took an insert. The endpoint's answer body is not read, so
/// `Stored` means a success status other than 202 on an unbatched target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Delivered {
    Stored,
    Queued,
}

/// Attempts per request, the first included.
const MAX_ATTEMPTS: usize = 5;
/// The wait before the first retry; it doubles for each one after.
const BASE_BACKOFF: Duration = Duration::from_secs(1);
/// The longest a server's `Retry-After` is obeyed.
const RETRY_AFTER_CAP: Duration = Duration::from_secs(30);

/// The `api.insert` target a table's own copy of the data source carries,
/// built once with the table.
#[derive(Clone, Debug)]
pub(crate) struct TableInsert {
    pub(crate) endpoint: RestInsertEndpoint,
}

impl RestApi {
    /// A copy of this data source for one table: it carries that table's
    /// insert settings, and refuses every read when `read` is false.
    pub(crate) fn for_table(&self, insert: Option<TableInsert>, read: bool) -> Self {
        let mut api = self.clone();
        api.insert = insert.map(Arc::new);
        api.readable = read;
        api
    }

    pub(crate) fn has_insert(&self) -> bool {
        self.insert.is_some()
    }

    pub(crate) fn is_readable(&self) -> bool {
        self.readable
    }

    /// The configured insert target, or an unsupported error when the table
    /// has no `api.insert`.
    pub(crate) fn table_insert(&self) -> Result<RestInsertEndpoint> {
        match &self.insert {
            Some(t) => Ok(t.endpoint.clone()),
            None => Err(error!("REST table has no api.insert block").mark_unsupported()),
        }
    }

    /// The insert target for `block` over the table at `endpoint`. The block's
    /// `path` replaces `endpoint` when set. Fails unless the method is `POST`.
    pub fn insert_endpoint(
        &self,
        block: &ApiInsertBlock,
        endpoint: &str,
    ) -> Result<RestInsertEndpoint> {
        if !block.method.eq_ignore_ascii_case("POST") {
            return Err(error!(
                "api.insert.method must be POST",
                method = block.method.as_str()
            ));
        }
        if block.batch == 0 {
            return Err(error!("api.insert.batch must be at least 1"));
        }
        let body = block
            .body
            .as_deref()
            .map(BodyTemplate::compile)
            .transpose()?;
        Ok(RestInsertEndpoint {
            api: self.clone(),
            table: endpoint.to_string(),
            path: block.path.clone().unwrap_or_else(|| endpoint.to_string()),
            query: block
                .query
                .iter()
                .map(|(k, v)| (k.clone(), v.clone()))
                .collect(),
            accept: block.accept.clone(),
            batch: block.batch,
            group_by: block.group_by.clone(),
            body,
            encoding: block.encoding,
            idempotency_key: block.idempotency_key.clone(),
            idempotent: block.idempotent,
            secrets: IndexMap::new(),
        })
    }
}

impl RestInsertEndpoint {
    /// Names the table in log lines; [`RestApi::insert_endpoint`] names it
    /// after the endpoint.
    pub(crate) fn for_table_named(mut self, table: &str) -> Self {
        self.table = table.to_string();
        self
    }

    /// The secrets the body template reads as `secret.<name>`. They are
    /// bound as data, never substituted into the template source.
    pub fn with_secrets(mut self, secrets: IndexMap<String, String>) -> Self {
        self.secrets = secrets;
        self
    }

    /// Every credential this target can send: the data source's query
    /// auth, each `api.insert.query` value (any of them may be a key) and
    /// the body secrets.
    fn redaction(&self) -> Redaction {
        let redaction = self
            .query
            .iter()
            .fold(self.api.redaction(), |r, (name, value)| {
                r.param(name.clone()).value(value.clone())
            });
        self.secrets
            .values()
            .fold(redaction, |r, secret| r.value(secret.clone()))
    }

    /// [`Self::send_with_ids`] with a fresh UUIDv7 per record.
    pub async fn send(&self, records: &[Record<CborValue>]) -> Result<()> {
        self.deliver_records(records).await.map(|_| ())
    }

    /// [`Self::send`], saying whether the API confirmed storing the records.
    pub(crate) async fn deliver_records(&self, records: &[Record<CborValue>]) -> Result<Delivered> {
        let ids: Vec<Uuid> = records.iter().map(|_| Uuid::now_v7()).collect();
        self.deliver_with_ids(records, &ids).await
    }

    /// POST `records` in requests of at most `batch` records, never mixing
    /// two `group_by` values. Stops at the first failure.
    ///
    /// `ids` holds one id per record, in order. With `idempotency_key` set,
    /// each request carries its first record's id in that header. A request
    /// is rendered once and its bytes are reused on every retry; retries
    /// happen only when `idempotency_key` or `idempotent` says a repeat is
    /// safe, or the server answered 429 (it refused before acting).
    pub async fn send_with_ids(&self, records: &[Record<CborValue>], ids: &[Uuid]) -> Result<()> {
        self.deliver_with_ids(records, ids).await.map(|_| ())
    }

    /// The body of [`Self::send_with_ids`]. `Queued` when any request was
    /// answered 202 or with a non-2xx status listed in `accept`, or when the
    /// target batches: none of those say the record was stored.
    async fn deliver_with_ids(
        &self,
        records: &[Record<CborValue>],
        ids: &[Uuid],
    ) -> Result<Delivered> {
        if records.len() != ids.len() {
            return Err(error!(
                "Insert needs one id per record",
                records = records.len(),
                ids = ids.len()
            ));
        }
        let records: Vec<(Value, Uuid)> = records
            .iter()
            .zip(ids)
            .map(|(r, id)| (record_to_json(&PlainDialect, r.clone()), *id))
            .collect();
        let redaction = self.redaction();
        let mut delivered = if self.batch > 1 {
            Delivered::Queued
        } else {
            Delivered::Stored
        };
        for chunk in self.chunks(&records) {
            let rendered = self.render(&chunk, &redaction)?;
            if self.deliver(&rendered, &redaction).await? == Delivered::Queued {
                delivered = Delivered::Queued;
            }
        }
        Ok(delivered)
    }

    /// Requests in order of each group's first appearance; records keep
    /// their input order within a group.
    fn chunks(&self, records: &[(Value, Uuid)]) -> Vec<Vec<(Value, Uuid)>> {
        let mut groups: IndexMap<String, Vec<(Value, Uuid)>> = IndexMap::new();
        for entry in records {
            let key = match &self.group_by {
                Some(field) => entry.0.get(field).unwrap_or(&Value::Null).to_string(),
                None => String::new(),
            };
            groups.entry(key).or_default().push(entry.clone());
        }
        groups
            .into_values()
            .flat_map(|group| {
                group
                    .chunks(self.batch)
                    .map(<[(Value, Uuid)]>::to_vec)
                    .collect::<Vec<_>>()
            })
            .collect()
    }

    fn render(&self, chunk: &[(Value, Uuid)], redaction: &Redaction) -> Result<RenderedRequest> {
        let records: Vec<Value> = chunk.iter().map(|(record, _)| record.clone()).collect();
        let records = records.as_slice();
        let body = match &self.body {
            Some(template) => template.render(records, &self.secrets, redaction)?,
            None if self.batch == 1 => records[0].clone(),
            None => Value::Array(records.to_vec()),
        };
        let bytes = serde_json::to_vec(&body)
            .map_err(|e| error!("Insert body is not valid JSON", reason = e.to_string()))?;
        let mut headers = vec![("content-type".to_string(), "application/json".to_string())];
        if let (Some(name), Some((_, first))) = (&self.idempotency_key, chunk.first()) {
            headers.push((name.clone(), first.to_string()));
        }
        let bytes = match self.encoding {
            Some(Encoding::Gzip) => {
                headers.push(("content-encoding".to_string(), "gzip".to_string()));
                let mut gz = GzEncoder::new(Vec::new(), Compression::default());
                gz.write_all(&bytes)
                    .and_then(|()| gz.finish())
                    .map_err(|e| error!("Insert body gzip failed", reason = e.to_string()))?
            }
            None => bytes,
        };
        Ok(RenderedRequest {
            body: bytes,
            headers,
        })
    }

    /// Whether a failed request may be sent again: only when the table
    /// declared the repeat safe.
    fn repeatable(&self) -> bool {
        self.idempotent || self.idempotency_key.is_some()
    }

    /// POST one rendered request, resending the same bytes on a retryable
    /// failure until [`MAX_ATTEMPTS`] are spent. The pool makes a single
    /// attempt per call, so the attempt cap, the back-off and the
    /// `Retry-After` ceiling are decided here.
    async fn deliver(&self, request: &RenderedRequest, redaction: &Redaction) -> Result<Delivered> {
        let path = self.request_path();
        let headers: Vec<(&str, &str)> = request
            .headers
            .iter()
            .map(|(name, value)| (name.as_str(), value.as_str()))
            .collect();
        let policy = CallPolicy::background();
        let mut attempt = 1;
        loop {
            let failure = match self
                .attempt(&policy, &path, &headers, request.body.clone(), redaction)
                .await?
            {
                Ok(delivered) => return Ok(delivered),
                Err(failure) => failure,
            };
            let repeatable = self.repeatable() || failure.rate_limited;
            if failure.retryable && !repeatable {
                // The request may have landed. Wrapped, so the error is no
                // longer `Unavailable`, the kind a caller retries.
                return Err(failure.error).context(error!(
                    "REST insert failed and is not retried: the table declares \
                     neither idempotent nor idempotency_key",
                    table = self.label(redaction)
                ));
            }
            if !failure.retryable || attempt >= MAX_ATTEMPTS {
                return Err(failure.error);
            }
            let delay = match failure.retry_after {
                Some(asked) => asked.min(RETRY_AFTER_CAP),
                None => BASE_BACKOFF * 2u32.pow(attempt as u32 - 1),
            };
            attempt += 1;
            // A server holding us back is worth a line: the wait adds up.
            if failure.rate_limited || failure.retry_after.is_some() {
                self.log_held_back(&failure, delay, attempt, redaction);
            }
            tokio::time::sleep(delay).await;
        }
    }

    /// The table's name for log lines and errors, which redaction doesn't
    /// otherwise cover: the path when unnamed, without a query string, and
    /// with every registered secret masked.
    fn label(&self, redaction: &Redaction) -> String {
        let name = match self.table.is_empty() {
            true => &self.path,
            false => &self.table,
        };
        redaction.text(without_query(name))
    }

    /// `email_out: 429 from api.mailtrap.io, retrying in 16 s (attempt 2)`.
    fn log_held_back(
        &self,
        failure: &Failure,
        delay: Duration,
        attempt: usize,
        redaction: &Redaction,
    ) {
        let host = reqwest::Url::parse(self.api.base_url())
            .ok()
            .and_then(|url| url.host_str().map(str::to_string))
            .unwrap_or_default();
        let answer = failure
            .status
            .map_or_else(|| "Retry-After".to_string(), |s| s.to_string());
        let wait = if delay < Duration::from_secs(1) {
            format!("{} ms", delay.as_millis())
        } else {
            format!("{} s", delay.as_secs())
        };
        let table = self.label(redaction);
        tracing::info!(
            target: "vantage_api_client::rest",
            table,
            attempt,
            wait_ms = delay.as_millis() as u64,
            "{table}: {answer} from {host}, retrying in {wait} (attempt {attempt})",
        );
    }

    /// One request. `Ok` says how the API took it; a failure says whether a
    /// repeat may help and what delay the server asked for.
    async fn attempt(
        &self,
        policy: &CallPolicy,
        path: &str,
        headers: &[(&str, &str)],
        body: Vec<u8>,
        redaction: &Redaction,
    ) -> Result<std::result::Result<Delivered, Failure>> {
        let answer = self
            .api
            .http_request_with_policy(policy, Method::POST, path, headers, Some(body), redaction)
            .await?;
        let shown = self
            .api
            .shown_url(&join_base_path(self.api.base_url(), path));
        let response = match answer {
            Ok(response) => response,
            Err(e) => {
                if let ErrorKind::Status(status) = e.kind
                    && self.accept.contains(&status)
                {
                    return Ok(Ok(Delivered::Queued));
                }
                let retryable = !e.is_final();
                let retry_after = e.retry_after;
                let rate_limited = matches!(e.kind, ErrorKind::Status(429));
                let status = match e.kind {
                    ErrorKind::Status(status) => Some(status),
                    _ => None,
                };
                return Ok(Err(Failure {
                    error: client_error(e, "REST insert failed", &shown, redaction),
                    retryable,
                    retry_after,
                    rate_limited,
                    status,
                }));
            }
        };
        let status = response.status().as_u16();
        if self.accept.is_empty() || self.accept.contains(&status) {
            return Ok(Ok(if status == 202 {
                Delivered::Queued
            } else {
                Delivered::Stored
            }));
        }
        Ok(Err(Failure {
            error: error!(
                "REST insert answered a status the table does not accept",
                path = redaction.url(&self.api.shown_url(path)),
                status = status
            ),
            retryable: is_retryable_status(status),
            retry_after: None,
            rate_limited: status == 429,
            status: Some(status),
        }))
    }

    fn request_path(&self) -> String {
        if self.query.is_empty() {
            return self.path.clone();
        }
        let query = self
            .query
            .iter()
            .map(|(k, v)| format!("{}={}", urlencoding::encode(k), urlencoding::encode(v)))
            .collect::<Vec<_>>()
            .join("&");
        let joiner = if self.path.contains('?') { '&' } else { '?' };
        format!("{}{joiner}{query}", self.path)
    }
}
