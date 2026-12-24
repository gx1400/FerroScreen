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
//! - No `CONNECT`, no `TRACE`, no protocol upgrade, hop-by-hop headers
//!   removed both ways.
//! - Bodies are streamed, never collected, so the event stream passes through
//!   as it arrives.
//! - An error is a fixed `FerroScreen` body, and a log line holds the method,
//!   the path and the reason only (FS-SR-12).

use std::sync::Arc;

use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::header::{self, HeaderMap, HeaderName, HeaderValue};
use axum::http::{Method, StatusCode};
use axum::response::Response;
use hyper::body::Incoming;
use hyper_util::rt::TokioIo;
use tokio::net::TcpStream;

use crate::gate;
use crate::key::KeySource;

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

/// Response headers that never reach the browser.
const NOT_SENT_DOWN: [&str; 2] = ["set-cookie", "set-cookie2"];

/// Why a request that passed the gate got no answer from the upstream.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Failure {
    Local,
    NotForwarded,
    NoTls,
    Unreachable,
    BadAnswer,
}

impl Failure {
    /// The status, the body's `error` field and its message. All fixed text:
    /// nothing from the request or the upstream is echoed.
    #[must_use]
    pub fn parts(self) -> (StatusCode, &'static str, &'static str) {
        use StatusCode as S;
        #[rustfmt::skip]
        let parts = match self {
            Self::Local => (S::NOT_FOUND, "not_found", "FerroScreen has no such page."),
            Self::NotForwarded => (S::NOT_IMPLEMENTED, "not_forwarded", "FerroScreen forwards plain requests only."),
            Self::NoTls => (S::BAD_GATEWAY, "upstream_https", "FerroScreen can't reach an https FerroSpot yet."),
            Self::Unreachable => (S::BAD_GATEWAY, "upstream_unreachable", "FerroScreen can't reach FerroSpot."),
            Self::BadAnswer => (S::BAD_GATEWAY, "upstream_bad_answer", "FerroSpot's answer couldn't be passed on."),
        };
        parts
    }
}

/// The configured upstream, taken apart once.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Upstream {
    https: bool,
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
            https,
            authority: authority.to_owned(),
            connect,
            base: base.trim_end_matches('/').to_owned(),
        }
    }
}

/// The forwarding state shared by every request.
#[derive(Debug)]
pub struct Proxy {
    upstream: Upstream,
    key: KeySource,
}

impl Proxy {
    /// `upstream` is the config's validated URL. The key is read from `key`
    /// for each request, so a screen paired later (#24) needs no restart.
    #[must_use]
    pub fn new(upstream: &str, key: KeySource) -> Arc<Self> {
        let upstream = Upstream::parse(upstream);
        Arc::new(Self { upstream, key })
    }

    /// Whether the upstream is `https`, which this part can't reach yet.
    #[must_use]
    pub fn needs_tls(&self) -> bool {
        self.upstream.https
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
        // Before the key is read: it never goes out in the clear to a server
        // that was configured as https.
        if self.upstream.https {
            return Err(Failure::NoTls);
        }

        // The path the gate matched, with the query as it came.
        let sent = parts.uri.path_and_query().map_or(path, |p| p.as_str());
        let target = format!("{}{sent}", self.upstream.base);
        let mut out = hyper::Request::new(body);
        *out.uri_mut() = target.parse().map_err(|_| Failure::BadAnswer)?;
        *out.method_mut() = parts.method;
        let mut headers = parts.headers;
        strip_request(&mut headers);
        let host = HeaderValue::from_str(&self.upstream.authority);
        headers.insert(header::HOST, host.map_err(|_| Failure::Unreachable)?);
        let source = self.key.clone();
        let key = tokio::task::spawn_blocking(move || source.load()).await;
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
            let value = HeaderValue::from_str(&format!("Bearer {}", key.expose()));
            let mut value = value.map_err(|_| Failure::BadAnswer)?;
            value.set_sensitive(true);
            headers.insert(header::AUTHORIZATION, value);
        }
        *out.headers_mut() = headers;

        let (mut head, body) = self.send(out).await?.into_parts();
        if head.status.is_informational() {
            return Err(Failure::BadAnswer);
        }
        strip_hop_by_hop(&mut head.headers);
        for name in NOT_SENT_DOWN {
            head.headers.remove(name);
        }
        // Passed on piece by piece as it arrives, never collected.
        let mut response = Response::new(Body::new(body));
        *response.status_mut() = head.status;
        *response.headers_mut() = head.headers;
        Ok(response)
    }

    /// One new connection to the configured host and port, and one request on
    /// it. There is no pool, so the key can't ride a connection to anywhere
    /// else.
    async fn send(&self, request: hyper::Request<Body>) -> Result<Answer, Failure> {
        let stream = TcpStream::connect(&self.upstream.connect).await;
        let stream = stream.map_err(|_| Failure::Unreachable)?;
        let _ = stream.set_nodelay(true);
        let (mut sender, connection) = hyper::client::conn::http1::Builder::new()
            .handshake(TokioIo::new(stream))
            .await
            .map_err(|_| Failure::BadAnswer)?;
        // Ends when the answer's body is finished or dropped.
        tokio::spawn(connection);
        let sent = sender.send_request(request).await;
        sent.map_err(|_| Failure::BadAnswer)
    }
}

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

/// The handler behind the gate for everything that isn't the helper's own.
pub async fn forward(State(proxy): State<Arc<Proxy>>, request: Request) -> Response {
    let method = request.method().clone();
    let path = request.uri().path().replace(char::is_control, "");
    match proxy.call(request).await {
        Ok(response) => response,
        Err(failure) => {
            let (status, code, message) = failure.parts();
            // Method, path and reason: no query, header or body (FS-SR-12).
            let msg = format!("not forwarded method={method} path={path} reason={code}");
            if status.is_server_error() {
                tracing::warn!("{msg}");
            } else {
                tracing::debug!("{msg}");
            }
            gate::error_response(status, code, message)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_upstream_url_is_taken_apart() {
        #[rustfmt::skip]
        let cases = [
            ("http://ferrospot.local", false, "ferrospot.local", "ferrospot.local:80", ""),
            ("http://127.0.0.1:8080", false, "127.0.0.1:8080", "127.0.0.1:8080", ""),
            ("https://hub.example/spot/a", true, "hub.example", "hub.example:443", "/spot/a"),
            ("http://[::1]", false, "[::1]", "[::1]:80", ""),
            ("https://[fd00::2]:8443/x", true, "[fd00::2]:8443", "[fd00::2]:8443", "/x"),
        ];
        for (url, https, authority, connect, base) in cases {
            let u = Upstream::parse(url);
            let got = (u.https, &*u.authority, &*u.connect, &*u.base);
            assert_eq!(got, (https, authority, connect, base), "{url}");
        }
    }
}
