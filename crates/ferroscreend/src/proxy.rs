// SPDX-License-Identifier: GPL-3.0-or-later
//! Forwarding to `FerroSpot` (#10): what passes the request gate
//! ([`crate::gate`]) is streamed to the configured upstream and nowhere else.
//!
//! - The screen key goes up as `Authorization` and is the only credential
//!   that does: the browser's own are removed, and so is `Set-Cookie` coming
//!   down, so the browser never holds anything `FerroSpot` accepts (FS-SR-2,
//!   FS-SR-9).
//! - One connection per request, to the configured host and port. Nothing
//!   here follows a redirect: a `3xx` goes back as it is (FS-SR-3).
//! - An `https` upstream's certificate is checked before anything is
//!   written to it ([`crate::tls`], FS-SR-4).
//! - No `CONNECT`, no `TRACE`, no protocol upgrade, hop-by-hop headers
//!   removed both ways.
//! - Bodies are streamed, never collected, so the event stream passes through
//!   as it arrives. Sizes, counts and times are bounded by [`Limits`]
//!   (FS-SR-11).
//! - An error is a fixed `FerroScreen` body, and a log line holds the method,
//!   the path and the reason only (FS-SR-12). A failure of the upstream also
//!   names its class, and a page load gets the fallback page instead
//!   ([`crate::fallback`], #12).

use std::io;
use std::path::Path;
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use axum::body::{Body, Bytes};
use axum::extract::{Request, State};
use axum::http::header::{self, HeaderMap, HeaderName, HeaderValue};
use axum::http::{Method, StatusCode};
use axum::response::Response;
use http_body_util::{BodyExt as _, LengthLimitError, Limited};
use hyper::body::Incoming;
use hyper_util::rt::TokioIo;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::sync::{OwnedSemaphorePermit, Semaphore};
use tokio::time::{Instant, timeout, timeout_at};

use crate::fallback::{self, Class, Health, Page};
use crate::gate;
use crate::key::{KeyCache, KeySource};
use crate::local_api::LocalApi;
use crate::tls::{self, Trust};

/// The helper's own pages and API (#11). Never forwarded.
const LOCAL: &str = "/_ferroscreen";

/// Hop-by-hop headers: they describe one connection, so neither side's reach
/// the other.
const HOP_BY_HOP: [&str; 9] = [
    "connection",
    "keep-alive",
    "proxy-authenticate",
    "proxy-authorization",
    "proxy-connection",
    "te",
    "trailer",
    "transfer-encoding",
    "upgrade",
];

/// Request headers the browser doesn't get to send upstream: credentials,
/// the names a client address or scheme is read from (`FerroSpot` believes
/// them from a trusted proxy), `Origin` (already checked by the gate, and it
/// names this listener, not `FerroSpot`), and what the proxy sets or answers
/// itself. Every `X-Forwarded-*` goes too.
const NOT_SENT_UP: [&str; 7] = [
    "authorization",
    "cookie",
    "host",
    "origin",
    "forwarded",
    "x-real-ip",
    "expect",
];

/// Response headers that never reach the browser. The last is the helper's
/// own: the fallback page reads it to tell a failure from an answer.
const NOT_SENT_DOWN: [&str; 3] = ["set-cookie", "set-cookie2", fallback::FAILURE_HEADER];

/// The bounds on what the page can hold open or queue (FS-SR-11).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Connecting to the upstream, the TLS handshake included.
    pub connect: Duration,
    /// From sending the request to the answer's status and headers.
    pub headers: Duration,
    /// Between two pieces of an answer's body.
    pub idle: Duration,
    /// A whole answer's body, except the event stream's.
    pub total: Duration,
    /// Between two pieces of the event stream. `FerroSpot` sends a heartbeat
    /// every 5 s, so a quiet stream is a dead one and the page reconnects.
    pub stream_idle: Duration,
    /// Request body, in bytes.
    pub body: usize,
    /// The read buffer for the answer's status line and headers, in bytes.
    /// hyper refuses a head once the buffer is full without holding all of
    /// it, so a head somewhat over this can still pass.
    pub head: usize,
    /// Requests being forwarded at once, event streams included.
    pub in_flight: usize,
    /// Event streams open at once.
    pub streams: usize,
    /// Connections to the listener open at once. Past that, new ones wait
    /// to be accepted.
    pub connections: usize,
    /// How long a connection to the listener may go with nothing read or
    /// written. Above every upstream limit, so it only ends idle ones.
    pub quiet: Duration,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            connect: Duration::from_secs(5),
            headers: Duration::from_secs(30),
            idle: Duration::from_secs(30),
            total: Duration::from_secs(300),
            stream_idle: Duration::from_secs(60),
            body: 1024 * 1024,
            head: 64 * 1024,
            in_flight: 32,
            streams: 4,
            connections: 64,
            quiet: Duration::from_secs(90),
        }
    }
}

/// Why a request that passed the gate got no answer from the upstream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    Local,
    NotForwarded,
    TooLarge,
    Busy,
    Certificate,
    Tls,
    /// The connection was refused.
    Refused,
    /// No route to the upstream: the screen has no network.
    NoRoute,
    /// The upstream's name didn't resolve.
    NoName,
    /// No answer in time, or the upstream's host didn't answer at all.
    Timeout,
    BadAnswer,
}

impl Failure {
    /// The fallback page's class for a failure of the upstream, or `None`
    /// when the request itself was the problem.
    #[must_use]
    pub fn class(self) -> Option<Class> {
        Some(match self {
            Self::Refused => Class::Refused,
            Self::NoRoute => Class::Network,
            Self::NoName => Class::Dns,
            Self::Timeout => Class::Timeout,
            Self::Certificate | Self::Tls => Class::Tls,
            Self::BadAnswer => Class::Wrong,
            Self::Local | Self::NotForwarded | Self::TooLarge | Self::Busy => return None,
        })
    }

    /// The low-level reason, for the page's Details. Fixed text.
    #[must_use]
    pub fn detail(self) -> &'static str {
        match self {
            Self::Refused => "connect: refused",
            Self::NoRoute => "connect: no route",
            Self::NoName => "dns: name not found",
            Self::Timeout => "connect: timed out",
            Self::Certificate => "tls: certificate not accepted",
            Self::Tls => "tls: handshake failed",
            Self::BadAnswer => "http: not an answer FerroScreen can use",
            Self::Local | Self::NotForwarded | Self::TooLarge | Self::Busy => self.parts().1,
        }
    }

    /// The status, the body's `error` field and its message. All fixed text:
    /// nothing from the request or the upstream is echoed.
    #[must_use]
    pub fn parts(self) -> (StatusCode, &'static str, &'static str) {
        use StatusCode as S;
        #[rustfmt::skip]
        let parts = match self {
            Self::Local => (S::NOT_FOUND, "not_found", "FerroScreen has no such page."),
            Self::NotForwarded => (S::NOT_IMPLEMENTED, "not_forwarded", "FerroScreen forwards plain requests only."),
            Self::TooLarge => (S::PAYLOAD_TOO_LARGE, "body_too_large", "The request is too large for a screen."),
            Self::Busy => (S::SERVICE_UNAVAILABLE, "too_busy", "FerroScreen has too many requests open."),
            Self::Timeout => (S::GATEWAY_TIMEOUT, "upstream_timeout", "FerroSpot took too long to answer."),
            Self::Certificate => (S::BAD_GATEWAY, "upstream_certificate", "FerroSpot's certificate wasn't accepted."),
            Self::Tls => (S::BAD_GATEWAY, "upstream_tls", "A secure connection to FerroSpot couldn't be set up."),
            Self::Refused | Self::NoRoute | Self::NoName => (S::BAD_GATEWAY, "upstream_unreachable", "FerroScreen can't reach FerroSpot."),
            Self::BadAnswer => (S::BAD_GATEWAY, "upstream_bad_answer", "FerroSpot's answer couldn't be passed on."),
        };
        parts
    }
}

/// The configured upstream, taken apart once.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Upstream {
    /// `host[:port]` as configured: the `Host` header `FerroSpot` checks.
    authority: String,
    /// `host:port` to connect to.
    connect: String,
    /// The path the upstream is mounted under, or empty.
    base: String,
}

impl Upstream {
    /// `url` is a validated `upstream` ([`crate::config`]).
    fn parse(url: &str) -> Self {
        let (https, rest) = match url.strip_prefix("https://") {
            Some(rest) => (true, rest),
            None => (false, url.strip_prefix("http://").unwrap_or(url)),
        };
        let (authority, base) = rest.split_at(rest.find('/').unwrap_or(rest.len()));
        let port = authority.rsplit(']').next().filter(|p| p.contains(':'));
        let connect = match (port, https) {
            (Some(_), _) => authority.to_owned(),
            (None, true) => format!("{authority}:443"),
            (None, false) => format!("{authority}:80"),
        };
        Self {
            authority: authority.to_owned(),
            connect,
            base: base.trim_end_matches('/').to_owned(),
        }
    }
}

/// The forwarding state shared by every request.
#[derive(Debug)]
pub struct Proxy {
    /// The configured URL, for the fallback page.
    url: String,
    upstream: Upstream,
    health: Mutex<Health>,
    /// For an `https` upstream. Without usable roots nothing is sent.
    tls: Option<Result<Trust, String>>,
    key: Arc<KeyCache>,
    limits: Limits,
    in_flight: Arc<Semaphore>,
    streams: Arc<Semaphore>,
}

impl Proxy {
    /// `upstream` is the config's validated URL, and `ca_file` its pinned
    /// CA, read here once. The key is read from `key` again whenever the
    /// file changes, so a screen paired later (#24) needs no restart.
    #[must_use]
    pub fn new(
        upstream: &str,
        ca_file: Option<&Path>,
        key: KeySource,
        limits: Limits,
    ) -> Arc<Self> {
        Arc::new(Self {
            url: upstream.to_owned(),
            upstream: Upstream::parse(upstream),
            health: Mutex::default(),
            tls: Trust::for_upstream(upstream, ca_file),
            key: Arc::new(KeyCache::new(key)),
            limits,
            in_flight: Arc::new(Semaphore::new(limits.in_flight)),
            streams: Arc::new(Semaphore::new(limits.streams)),
        })
    }

    #[must_use]
    pub fn limits(&self) -> &Limits {
        &self.limits
    }

    /// Applies `change` to the upstream's health and returns the result.
    fn health(&self, change: impl FnOnce(&mut Health)) -> Health {
        let mut health = self.health.lock().unwrap_or_else(PoisonError::into_inner);
        change(&mut health);
        *health
    }

    /// What an `https` upstream is checked against, or why it can't be.
    #[must_use]
    pub fn trust(&self) -> Option<Result<&str, &str>> {
        let trust = self.tls.as_ref()?.as_ref();
        Some(trust.map(Trust::summary).map_err(String::as_str))
    }

    async fn call(&self, request: Request) -> Result<Response, Failure> {
        let (parts, body) = request.into_parts();
        let path = parts.uri.path();
        if path == LOCAL || path.strip_prefix(LOCAL).is_some_and(|p| p.starts_with('/')) {
            return Err(Failure::Local);
        }
        // TRACE too: an upstream that echoes it would hand the key back.
        let method = &parts.method;
        if *method == Method::CONNECT
            || *method == Method::TRACE
            || parts.headers.contains_key(header::UPGRADE)
        {
            return Err(Failure::NotForwarded);
        }
        // Before the key is read: with no roots to check the certificate
        // against, nothing goes out.
        if matches!(self.tls, Some(Err(_))) {
            return Err(Failure::Tls);
        }
        let declared = parts.headers.get(header::CONTENT_LENGTH);
        let declared = declared.and_then(|v| v.to_str().ok()?.parse::<usize>().ok());
        if declared.is_some_and(|n| n > self.limits.body) {
            return Err(Failure::TooLarge);
        }
        // Nothing queues: over the bound is an error at once.
        let Ok(slot) = Arc::clone(&self.in_flight).try_acquire_owned() else {
            return Err(Failure::Busy);
        };

        // The path the gate matched, with the query as it came.
        let sent = parts.uri.path_and_query().map_or(path, |p| p.as_str());
        let target = format!("{}{sent}", self.upstream.base);
        let mut out = hyper::Request::new(Limited::new(body, self.limits.body));
        *out.uri_mut() = target.parse().map_err(|_| Failure::BadAnswer)?;
        *out.method_mut() = parts.method;
        let mut headers = parts.headers;
        strip_request(&mut headers);
        let host = HeaderValue::from_str(&self.upstream.authority);
        headers.insert(header::HOST, host.map_err(|_| Failure::BadAnswer)?);
        let cache = Arc::clone(&self.key);
        let key = tokio::task::spawn_blocking(move || cache.current()).await;
        // An unusable key file counts as no key: the request goes anonymously.
        // The log line holds the reason, never the value.
        let key = match key {
            Ok(Ok(key)) => key,
            Ok(Err(reason)) => {
                tracing::debug!("screen key not sent: {reason}");
                None
            }
            Err(_) => {
                tracing::debug!("screen key not sent: the read failed");
                None
            }
        };
        if let Some(key) = key {
            // Zeroized here; hyper's copy in the header isn't (docs/proxy.md).
            let bearer = zeroize::Zeroizing::new(format!("Bearer {}", key.expose()));
            let value = HeaderValue::from_str(&bearer);
            let mut value = value.map_err(|_| Failure::BadAnswer)?;
            value.set_sensitive(true);
            headers.insert(header::AUTHORIZATION, value);
        }
        *out.headers_mut() = headers;

        let answer = timeout(self.limits.headers, self.send(out)).await;
        let (mut head, body) = answer.map_err(|_| Failure::Timeout)??.into_parts();
        if head.status.is_informational() {
            return Err(Failure::BadAnswer);
        }
        strip_hop_by_hop(&mut head.headers);
        for name in NOT_SENT_DOWN {
            head.headers.remove(name);
        }
        let kind = head.headers.get(header::CONTENT_TYPE);
        let kind = kind.and_then(|v| v.to_str().ok()).unwrap_or_default();
        let kind = kind.trim_start().to_ascii_lowercase();
        let (stream_slot, idle, deadline) = if kind.starts_with("text/event-stream") {
            let Ok(slot) = Arc::clone(&self.streams).try_acquire_owned() else {
                return Err(Failure::Busy);
            };
            (Some(slot), self.limits.stream_idle, None)
        } else {
            let deadline = Instant::now() + self.limits.total;
            (None, self.limits.idle, Some(deadline))
        };
        let relay = Relay {
            body,
            idle,
            deadline,
            done: false,
            _slots: (slot, stream_slot),
        };
        // Passed on piece by piece as it arrives, never collected.
        let body = Body::from_stream(futures_util::stream::unfold(relay, Relay::next));
        let mut response = Response::new(body);
        *response.status_mut() = head.status;
        *response.headers_mut() = head.headers;
        Ok(response)
    }

    /// One new connection to the configured host and port, and one request on
    /// it. There is no pool, so the key can't ride a connection to anywhere
    /// else.
    async fn send(&self, request: Outgoing) -> Result<Answer, Failure> {
        let deadline = Instant::now() + self.limits.connect;
        let connecting = connect(&self.upstream.connect);
        let stream = timeout_at(deadline, connecting).await;
        let stream = stream.map_err(|_| Failure::Timeout)??;
        let _ = stream.set_nodelay(true);
        match &self.tls {
            None => self.exchange(stream, request).await,
            Some(Err(_)) => Err(Failure::Tls),
            Some(Ok(trust)) => {
                // The request, and the key in it, is written only after
                // the handshake: a certificate that isn't accepted sends
                // nothing (FS-SR-4).
                let stream = timeout_at(deadline, trust.connect(stream)).await;
                let stream = stream.map_err(|_| Failure::Timeout)?;
                let stream = stream.map_err(|e| tls_failure(&e))?;
                self.exchange(stream, request).await
            }
        }
    }

    async fn exchange<I>(&self, io: I, request: Outgoing) -> Result<Answer, Failure>
    where
        I: AsyncRead + AsyncWrite + Unpin + Send + 'static,
    {
        let (mut sender, connection) = hyper::client::conn::http1::Builder::new()
            .max_buf_size(self.limits.head)
            .handshake(TokioIo::new(io))
            .await
            .map_err(|_| Failure::BadAnswer)?;
        // Ends when the answer's body is finished or dropped.
        tokio::spawn(connection);
        let sent = sender.send_request(request).await;
        let failure = |e| {
            if too_large(&e) {
                Failure::TooLarge
            } else {
                Failure::BadAnswer
            }
        };
        sent.map_err(failure)
    }
}

/// Resolves `host:port` and connects to the first address that takes it.
/// Why it failed is kept apart for the fallback page: a name that doesn't
/// resolve, a refusal, or no route.
async fn connect(target: &str) -> Result<TcpStream, Failure> {
    let Ok(addrs) = tokio::net::lookup_host(target).await else {
        return Err(unresolved(fallback::addresses().is_empty()));
    };
    let mut failure = Failure::NoName;
    for addr in addrs {
        match TcpStream::connect(addr).await {
            Ok(stream) => return Ok(stream),
            Err(e) => failure = more_specific(failure, connect_failure(&e)),
        }
    }
    Err(failure)
}

/// A name that didn't resolve. Without an address of its own the screen
/// can't resolve anything: that is the network, not the name.
fn unresolved(offline: bool) -> Failure {
    if offline {
        Failure::NoRoute
    } else {
        Failure::NoName
    }
}

/// Why one address didn't take the connection. A host that doesn't answer
/// on the screen's own subnet (no ARP reply) gives "host unreachable": the
/// screen's network is fine, so that is the upstream not answering.
fn connect_failure(error: &io::Error) -> Failure {
    use io::ErrorKind as K;
    match error.kind() {
        K::HostUnreachable | K::TimedOut => Failure::Timeout,
        K::NetworkUnreachable | K::NetworkDown | K::AddrNotAvailable => Failure::NoRoute,
        _ => Failure::Refused,
    }
}

/// Of two addresses' failures, the one that says most about the upstream:
/// a refusal (something is there) over no answer over no route.
fn more_specific(a: Failure, b: Failure) -> Failure {
    let rank = |f| match f {
        Failure::Refused => 3,
        Failure::Timeout => 2,
        Failure::NoRoute => 1,
        _ => 0,
    };
    if rank(b) > rank(a) { b } else { a }
}

/// Why the handshake failed. The log line holds rustls's reason, which can
/// quote the certificate, so it is cut and stripped of control characters
/// (FS-SR-12).
fn tls_failure(error: &io::Error) -> Failure {
    let reason = error.to_string();
    let reason: String = reason
        .chars()
        .filter(|c| !c.is_control())
        .take(200)
        .collect();
    let msg = format!("upstream TLS handshake failed: {reason}");
    tracing::warn!("{msg}");
    if tls::refused_certificate(error) {
        Failure::Certificate
    } else {
        Failure::Tls
    }
}

/// Whether the request body went over [`Limits::body`] while streaming.
fn too_large(error: &(dyn std::error::Error + 'static)) -> bool {
    let mut current = Some(error);
    while let Some(e) = current {
        if e.is::<LengthLimitError>() {
            return true;
        }
        current = e.source();
    }
    false
}

/// Passes an answer's body on piece by piece, under its time limits. It
/// holds the request's slots until the body ends or the browser goes away.
struct Relay {
    body: Incoming,
    idle: Duration,
    deadline: Option<Instant>,
    done: bool,
    _slots: (OwnedSemaphorePermit, Option<OwnedSemaphorePermit>),
}

impl Relay {
    async fn next(mut self) -> Option<(io::Result<Bytes>, Self)> {
        while !self.done {
            let wait = Instant::now() + self.idle;
            let wait = self.deadline.map_or(wait, |d| d.min(wait));
            let piece = match timeout_at(wait, self.body.frame()).await {
                Ok(None) => break,
                Ok(Some(Ok(frame))) => match frame.into_data() {
                    Ok(data) => Ok(data),
                    // Trailers are not passed on.
                    Err(_) => continue,
                },
                // The connection to the browser is cut, so it sees a failed
                // load and not a short body that looks whole.
                Ok(Some(Err(_))) => Err(io::Error::other("upstream body failed")),
                Err(_) => Err(io::ErrorKind::TimedOut.into()),
            };
            self.done = piece.is_err();
            return Some((piece, self));
        }
        None
    }
}

type Outgoing = hyper::Request<Limited<Body>>;
type Answer = hyper::Response<Incoming>;

/// Removes the hop-by-hop headers, and any header `Connection` names.
fn strip_hop_by_hop(headers: &mut HeaderMap) {
    let named: Vec<HeaderName> = headers
        .get_all(header::CONNECTION)
        .iter()
        .filter_map(|v| v.to_str().ok())
        .flat_map(|v| v.split(','))
        .filter_map(|name| HeaderName::from_bytes(name.trim().as_bytes()).ok())
        .collect();
    for name in named {
        headers.remove(name);
    }
    for name in HOP_BY_HOP {
        headers.remove(name);
    }
}

fn strip_request(headers: &mut HeaderMap) {
    strip_hop_by_hop(headers);
    let forwarded = |n: &&HeaderName| n.as_str().starts_with("x-forwarded-");
    let forwarded: Vec<HeaderName> = headers.keys().filter(forwarded).cloned().collect();
    for name in forwarded {
        headers.remove(name);
    }
    for name in NOT_SENT_UP {
        headers.remove(name);
    }
}

/// What [`forward`] needs: the proxy, and the local state the fallback page
/// shows (screen name, night).
#[derive(Debug, Clone)]
pub struct Forward {
    pub proxy: Arc<Proxy>,
    pub local: LocalApi,
}

/// The handler behind the gate for everything that isn't the helper's own.
/// A page load the upstream couldn't answer gets the fallback page (#12);
/// any other request the JSON error, with the page's class in a header.
pub async fn forward(State(f): State<Forward>, request: Request) -> Response {
    let method = request.method().clone();
    let path = request.uri().path().replace(char::is_control, "");
    let page_load = fallback::is_page_load(&method, request.headers());
    let failure = match f.proxy.call(request).await {
        Ok(response) => {
            f.proxy.health(Health::answered);
            return response;
        }
        Err(failure) => failure,
    };
    let (status, code, message) = failure.parts();
    // Method, path and reason: no query, header or body (FS-SR-12).
    let msg = format!("not forwarded method={method} path={path} reason={code}");
    if status.is_server_error() {
        tracing::warn!("{msg}");
    } else {
        tracing::debug!("{msg}");
    }
    let Some(class) = failure.class() else {
        return gate::error_response(status, code, message);
    };
    let health = f.proxy.health(Health::failed);
    let mut response = if page_load {
        let page = Page::new(class, failure.detail(), &f.proxy.url, health, &f.local);
        fallback::response(status, &page.render(&fallback::Locale::EN))
    } else {
        gate::error_response(status, code, message)
    };
    let class = HeaderValue::from_static(class.key());
    response
        .headers_mut()
        .insert(fallback::FAILURE_HEADER, class);
    response
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn connect_errors_are_told_apart() {
        use io::ErrorKind as K;
        for (kind, want) in [
            (K::NetworkUnreachable, Failure::NoRoute),
            (K::NetworkDown, Failure::NoRoute),
            (K::HostUnreachable, Failure::Timeout),
            (K::TimedOut, Failure::Timeout),
            (K::ConnectionRefused, Failure::Refused),
            (K::ConnectionReset, Failure::Refused),
        ] {
            assert_eq!(connect_failure(&kind.into()), want, "{kind:?}");
        }
        // A powered-off hotspot on the screen's subnet isn't the network.
        let down = connect_failure(&K::HostUnreachable.into());
        assert_eq!(down.class(), Some(Class::Timeout));
        // Only the upstream's failures get the page, each with a fixed code.
        assert_eq!(Failure::Busy.class(), None);
        assert_eq!(Failure::Busy.detail(), "too_busy");
        assert_eq!(Failure::Tls.class(), Some(Class::Tls));
        assert_eq!(Failure::Tls.detail(), "tls: handshake failed");
    }

    #[test]
    fn the_most_specific_failure_across_addresses_wins() {
        use Failure::{NoName, NoRoute, Refused, Timeout};
        for (first, then, want) in [
            (Refused, NoRoute, Refused),
            (NoRoute, Refused, Refused),
            (Refused, Timeout, Refused),
            (Timeout, Refused, Refused),
            (Timeout, NoRoute, Timeout),
            (NoRoute, Timeout, Timeout),
        ] {
            let got = [first, then].into_iter().fold(NoName, more_specific);
            assert_eq!(got, want, "{first:?} then {then:?}");
        }
        // The first failure replaces the "no address" start.
        assert_eq!(more_specific(NoName, NoRoute), NoRoute);
    }

    #[test]
    fn an_unresolved_name_is_the_network_only_when_the_screen_is_offline() {
        assert_eq!(unresolved(true), Failure::NoRoute);
        assert_eq!(unresolved(true).class(), Some(Class::Network));
        assert_eq!(unresolved(false), Failure::NoName);
        assert_eq!(unresolved(false).class(), Some(Class::Dns));
    }

    #[test]
    fn the_upstream_url_is_taken_apart() {
        #[rustfmt::skip]
        let cases = [
            ("http://ferrospot.local", "ferrospot.local", "ferrospot.local:80", ""),
            ("http://127.0.0.1:8080", "127.0.0.1:8080", "127.0.0.1:8080", ""),
            ("https://hub.example/spot/a", "hub.example", "hub.example:443", "/spot/a"),
            ("http://[::1]", "[::1]", "[::1]:80", ""),
            ("https://[fd00::2]:8443/x", "[fd00::2]:8443", "[fd00::2]:8443", "/x"),
        ];
        for (url, authority, connect, base) in cases {
            let u = Upstream::parse(url);
            let got = (&*u.authority, &*u.connect, &*u.base);
            assert_eq!(got, (authority, connect, base), "{url}");
        }
    }
}
