//! Who is making a write, carried to the table's lifecycle hooks.
//!
//! A host (an API server handling a request, a desktop app acting for its
//! user) wraps the work in [`WriteContext::scope`]; every write awaited inside
//! it hands the context to its hooks through their `context` field. Vantage
//! doesn't interpret it: `principal` is whatever record the host identifies the
//! actor with, and `group` ties together everything one request or action run
//! caused.

use std::fmt;
use std::future::Future;
use std::net::IpAddr;

use indexmap::IndexMap;

tokio::task_local! {
    static CONTEXT: WriteContext;
}

/// Built with [`WriteContext::new`] and the `with_*` builders, so a field
/// added later (request data, say) doesn't break existing hosts.
#[derive(Clone, Debug, Default, PartialEq)]
#[non_exhaustive]
pub struct WriteContext {
    /// The actor, as a CBOR map (name plus attributes).
    pub principal: Option<ciborium::Value>,
    /// Shared by every write one request or action run causes.
    pub group: Option<String>,
    /// The request the write came in on, filled by the host at its entry point.
    pub request: Option<RequestContext>,
}

impl WriteContext {
    /// An empty context: no principal, no group.
    pub fn new() -> Self {
        Self::default()
    }

    pub fn with_principal(mut self, principal: ciborium::Value) -> Self {
        self.principal = Some(principal);
        self
    }

    pub fn with_group(mut self, group: impl Into<String>) -> Self {
        self.group = Some(group.into());
        self
    }

    pub fn with_request(mut self, request: RequestContext) -> Self {
        self.request = Some(request);
        self
    }

    /// Run `fut` with this context in scope.
    pub async fn scope<F: Future>(self, fut: F) -> F::Output {
        CONTEXT.scope(self, fut).await
    }

    /// The context in scope for the current task, if any.
    pub fn current() -> Option<WriteContext> {
        CONTEXT.try_with(|c| c.clone()).ok()
    }
}

/// Headers a host may copy into a [`RequestContext`]. Lowercase names. The
/// host enforces it: [`RequestContext::with_header`] stores whatever it is
/// given.
pub const REQUEST_HEADER_ALLOW_LIST: &[&str] = &[
    "user-agent",
    "referer",
    "accept-language",
    "x-posthog-distinct-id",
    "x-posthog-session-id",
];

/// The entry point a write came in through.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[non_exhaustive]
pub enum Transport {
    Ws,
    Rest,
    Mcp,
    Internal,
}

impl Transport {
    pub fn as_str(&self) -> &'static str {
        match self {
            Transport::Ws => "ws",
            Transport::Rest => "rest",
            Transport::Mcp => "mcp",
            Transport::Internal => "internal",
        }
    }
}

/// What the host saw of the request a write came in on. Built with
/// [`RequestContext::new`] and the `with_*` builders. `Debug` shows cookie
/// names only: their values are session credentials.
#[derive(Clone, PartialEq)]
#[non_exhaustive]
pub struct RequestContext {
    pub transport: Transport,
    pub ip: Option<IpAddr>,
    /// Keys are stored lowercase, so [`RequestContext::header`] ignores case.
    pub headers: IndexMap<String, String>,
    pub cookies: IndexMap<String, String>,
    country: Option<String>,
    client_headers: Vec<String>,
}

impl fmt::Debug for RequestContext {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        // Values stay out: a cookie is a session, a referer can carry a token.
        let masked = |map: &IndexMap<String, String>| -> Vec<String> {
            map.keys().map(|name| format!("{name}=***")).collect()
        };
        f.debug_struct("RequestContext")
            .field("transport", &self.transport)
            .field("ip", &self.ip)
            .field("country", &self.country)
            .field("headers", &masked(&self.headers))
            .field("cookies", &masked(&self.cookies))
            .finish()
    }
}

impl RequestContext {
    pub fn new(transport: Transport) -> Self {
        Self {
            transport,
            ip: None,
            headers: IndexMap::new(),
            cookies: IndexMap::new(),
            country: None,
            client_headers: Vec::new(),
        }
    }

    /// Set by `Backend::inbound`.
    ///
    /// The header names, beyond [`REQUEST_HEADER_ALLOW_LIST`], the API this
    /// request reached lets its scripts read (its `client_headers:`). Names are
    /// trimmed and lower-cased. A script reads a header only if it is on that
    /// list or this one, whatever [`RequestContext::headers`] holds.
    #[doc(hidden)]
    pub fn with_client_headers<I, S>(mut self, names: I) -> Self
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        self.client_headers = names
            .into_iter()
            .map(|name| name.as_ref().trim().to_ascii_lowercase())
            .filter(|name| !name.is_empty())
            .collect();
        self
    }

    /// Glue for `Backend::inbound`.
    #[doc(hidden)]
    pub fn client_headers(&self) -> &[String] {
        &self.client_headers
    }

    /// Stored in canonical form: an IPv4-mapped IPv6 address becomes the IPv4
    /// address it wraps, so one client has one text however a proxy wrote it.
    pub fn with_ip(mut self, ip: IpAddr) -> Self {
        self.ip = Some(ip.to_canonical());
        self
    }

    /// Set by `Backend::inbound`.
    ///
    /// The country the host's trusted proxy reported for [`RequestContext::ip`],
    /// trimmed and upper-cased; an empty one is no country.
    #[doc(hidden)]
    pub fn with_country(mut self, country: impl Into<String>) -> Self {
        let country: String = country.into();
        let country = country.trim().to_ascii_uppercase();
        self.country = (!country.is_empty()).then_some(country);
        self
    }

    /// The country as the host gave it; `None` when no trusted source did.
    pub fn country(&self) -> Option<&str> {
        self.country.as_deref()
    }

    pub fn with_header(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.headers
            .insert(name.into().to_ascii_lowercase(), value.into());
        self
    }

    pub fn with_cookie(mut self, name: impl Into<String>, value: impl Into<String>) -> Self {
        self.cookies.insert(name.into(), value.into());
        self
    }

    /// The header's value; the name is matched case-insensitively.
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .get(&name.to_ascii_lowercase())
            .map(String::as_str)
    }

    /// The cookie's value; the name must match exactly, as cookie names are
    /// case-sensitive (RFC 6265).
    pub fn cookie(&self, name: &str) -> Option<&str> {
        self.cookies.get(name).map(String::as_str)
    }
}
