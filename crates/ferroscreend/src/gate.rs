// SPDX-License-Identifier: GPL-3.0-or-later
//! The request gate in front of everything the proxy listener serves (#10).
//! It runs before a key is read or a request forwarded, and refuses:
//!
//! 1. a peer that isn't loopback (FS-SR-7);
//! 2. a `Host` that isn't the listener's own address and port, and a request
//!    from another origin, which stops other browsers' pages and DNS
//!    rebinding (FS-SR-8);
//! 3. a path that isn't in canonical form, so the path that is matched is the
//!    path that is sent (FS-SR-10);
//! 4. the deny list: what a screen never does, whatever its key allows
//!    (FS-FR-11, FS-SR-10). `docs/proxy.md` carries the same list.

use std::fmt::Write as _;
use std::net::SocketAddr;

use axum::extract::{ConnectInfo, Request, State};
use axum::http::{HeaderMap, Method, StatusCode, Uri, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};

/// Which request methods a [`Rule`] covers.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Methods {
    Any,
    /// `GET` and `HEAD`.
    Read,
    Post,
    /// Everything but `GET` and `HEAD`.
    Write,
}

impl Methods {
    fn covers(self, method: &Method) -> bool {
        let read = method == Method::GET || method == Method::HEAD;
        match self {
            Self::Any => true,
            Self::Read => read,
            Self::Post => method == Method::POST,
            Self::Write => !read,
        }
    }

    fn label(self) -> &'static str {
        match self {
            Self::Any => "any",
            Self::Read => "`GET`, `HEAD`",
            Self::Post => "`POST`",
            Self::Write => "any but `GET`, `HEAD`",
        }
    }
}

/// One row of a method and path table. #26's PIN lock uses the same matcher.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Rule {
    pub methods: Methods,
    /// Lower case, no trailing slash.
    pub path: &'static str,
    /// Also covers every path below `path`.
    pub subtree: bool,
    pub why: &'static str,
}

impl Rule {
    /// Whether the rule covers this request. `path` is a canonical path
    /// ([`is_canonical`]). ASCII case and one trailing slash are ignored:
    /// `FerroSpot` routes neither, so this only ever refuses more.
    #[must_use]
    pub fn matches(&self, method: &Method, path: &str) -> bool {
        if !self.methods.covers(method) {
            return false;
        }
        let path = path.to_ascii_lowercase();
        let path = match path.strip_suffix('/') {
            Some(p) if !p.is_empty() => p,
            _ => path.as_str(),
        };
        path == self.path
            || (self.subtree
                && path
                    .strip_prefix(self.path)
                    .is_some_and(|rest| rest.starts_with('/')))
    }
}

const fn rule(methods: Methods, path: &'static str, subtree: bool, why: &'static str) -> Rule {
    Rule {
        methods,
        path,
        subtree,
        why,
    }
}

use Methods::{Any, Post, Read, Write};

/// The deny list (FS-FR-11, the decision on #4): accounts and API keys,
/// secrets, and RF settings. Everything else is left to the key's scopes.
/// Rows marked *reserved* name routes `FerroSpot` doesn't have yet
/// (gx1400/FerroSpot#183, #12, #14, #244); the names are refused ahead of time.
#[rustfmt::skip]
pub const DENIED: &[Rule] = &[
    rule(Any, "/api/v1/auth", true, "Accounts: sign-in, first-run setup, security settings"),
    rule(Any, "/api/v1/users", true, "Accounts (reserved)"),
    rule(Any, "/api/v1/accounts", true, "Accounts (reserved)"),
    rule(Any, "/api/v1/keys", true, "API keys (reserved)"),
    rule(Any, "/api/v1/hubs", true, "Hub links (reserved)"),
    rule(Any, "/api/v1/screens", true, "Other screens' keys: listing and revoking (reserved)"),
    rule(Write, "/api/v1/config", false, "Secrets and RF settings: every setting is saved here"),
    rule(Any, "/api/v1/backup", true, "Secrets: a backup holds them (reserved)"),
    rule(Any, "/api/v1/restore", true, "Secrets: a restore replaces them (reserved)"),
    rule(Any, "/api/v1/firmware", true, "RF: modem firmware flashing (reserved)"),
    rule(Any, "/api/v1/modem/firmware", true, "RF: modem firmware flashing (reserved)"),
];

/// What stays allowed inside a refused subtree. Checked first.
pub const ALLOWED: &[Rule] = &[
    rule(
        Read,
        "/api/v1/auth/session",
        false,
        "The page asks who it is",
    ),
    rule(
        Post,
        "/api/v1/screens/pair",
        true,
        "The screen's own pairing (reserved)",
    ),
];

/// The deny-list row that refuses this request, if any.
#[must_use]
pub fn denied(method: &Method, path: &str) -> Option<&'static Rule> {
    if ALLOWED.iter().any(|r| r.matches(method, path)) {
        return None;
    }
    DENIED.iter().find(|r| r.matches(method, path))
}

/// Both tables as the Markdown that `docs/proxy.md` must contain (a test
/// compares them).
#[must_use]
pub fn tables_markdown() -> String {
    let mut out = String::new();
    for (title, rules) in [("Refused", DENIED), ("Still allowed", ALLOWED)] {
        let _ = writeln!(out, "| {title} | Methods | Why |\n|---|---|---|");
        for r in rules {
            let below = if r.subtree { " and below" } else { "" };
            let _ = writeln!(
                out,
                "| `{}`{below} | {} | {} |",
                r.path,
                r.methods.label(),
                r.why
            );
        }
        out.push('\n');
    }
    out
}

/// Whether a request path is in the one form the gate accepts: it starts with
/// `/`, has no empty, `.` or `..` segment (one trailing slash is fine), no
/// backslash, space or control character, and percent-escapes only for a space
/// or a non-ASCII byte. Anything else could be read differently by the
/// matcher and by `FerroSpot`, so it is refused, not repaired.
#[must_use]
pub fn is_canonical(path: &str) -> bool {
    let Some(rest) = path.strip_prefix('/') else {
        return false;
    };
    let mut segments = rest.split('/').peekable();
    while let Some(segment) = segments.next() {
        let last = segments.peek().is_none();
        if segment == "." || segment == ".." || (segment.is_empty() && !last) {
            return false;
        }
    }
    let bytes = path.as_bytes();
    let mut i = 0;
    while let Some(&b) = bytes.get(i) {
        if b == b'%' {
            let escaped = bytes
                .get(i + 1..i + 3)
                .and_then(|h| std::str::from_utf8(h).ok())
                .and_then(|h| u8::from_str_radix(h, 16).ok());
            if !escaped.is_some_and(|v| v == b' ' || v >= 0x80) {
                return false;
            }
            i += 3;
        } else if b == b'\\' || b <= b' ' || b == 0x7f {
            return false;
        } else {
            i += 1;
        }
    }
    true
}

/// Why the gate refused a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    Peer,
    Host,
    Origin,
    Path,
    Denied,
}

impl Refusal {
    #[must_use]
    pub fn status(self) -> StatusCode {
        match self {
            Self::Path => StatusCode::BAD_REQUEST,
            _ => StatusCode::FORBIDDEN,
        }
    }

    /// A stable name for the body's `error` field and the log.
    #[must_use]
    pub fn code(self) -> &'static str {
        match self {
            Self::Peer => "peer_not_local",
            Self::Host => "wrong_host",
            Self::Origin => "other_origin",
            Self::Path => "path_not_canonical",
            Self::Denied => "not_on_a_screen",
        }
    }

    fn message(self) -> &'static str {
        match self {
            Self::Peer => "FerroScreen only answers this screen's own browser.",
            Self::Host => "FerroScreen only answers on its own address.",
            Self::Origin => "FerroScreen only answers its own page.",
            Self::Path => "FerroScreen refuses a path that isn't in plain form.",
            Self::Denied => "A screen can't do this. Sign in to FerroSpot in a browser.",
        }
    }
}

/// The `FerroScreen` error body, also used by [`crate::proxy`]. Callers pass
/// fixed text only, so nothing from a request or an upstream is echoed.
pub(crate) fn error_response(status: StatusCode, code: &str, message: &str) -> Response {
    let body =
        format!("{{\"source\":\"ferroscreen\",\"error\":\"{code}\",\"message\":\"{message}\"}}\n");
    let headers = [
        (header::CONTENT_TYPE, "application/json"),
        (header::CACHE_CONTROL, "no-store"),
    ];
    (status, headers, body).into_response()
}

impl IntoResponse for Refusal {
    fn into_response(self) -> Response {
        error_response(self.status(), self.code(), self.message())
    }
}

/// `Host` must be the listener's own literal address and port, once, and a
/// request line that names a host must name the same one.
fn host_is_own(own: &str, uri: &Uri, headers: &HeaderMap) -> bool {
    let mut hosts = headers.get_all(header::HOST).iter();
    let once =
        hosts.next().is_some_and(|h| h.as_bytes() == own.as_bytes()) && hosts.next().is_none();
    once && uri.authority().is_none_or(|a| a.as_str() == own)
}

/// No `Origin` but the listener's own, and no `Sec-Fetch-Site` but
/// `same-origin` or `none`. The one exception is a top-level page load by
/// `GET`, so the helper's two origins can link to each other; no `GET`
/// changes anything.
fn origin_is_own(own: &str, method: &Method, headers: &HeaderMap) -> bool {
    let is = |name: &str, value: &str| headers.get(name).is_some_and(|v| *v == value);
    if method == Method::GET && is("sec-fetch-mode", "navigate") && is("sec-fetch-dest", "document")
    {
        return true;
    }
    let own_origin = format!("http://{own}");
    let mut origins = headers.get_all(header::ORIGIN).iter();
    let mut sites = headers.get_all("sec-fetch-site").iter();
    origins.all(|o| o.as_bytes() == own_origin.as_bytes())
        && sites.all(|s| *s == "same-origin" || *s == "none")
}

/// Every check, in order. `own` is the listener's bound address and `peer`
/// the other end of the connection.
pub fn check(
    own: SocketAddr,
    peer: SocketAddr,
    method: &Method,
    uri: &Uri,
    headers: &HeaderMap,
) -> Result<(), Refusal> {
    let own = own.to_string();
    if !peer.ip().is_loopback() {
        Err(Refusal::Peer)
    } else if !host_is_own(&own, uri, headers) {
        Err(Refusal::Host)
    } else if !origin_is_own(&own, method, headers) {
        Err(Refusal::Origin)
    } else if !is_canonical(uri.path()) {
        Err(Refusal::Path)
    } else if denied(method, uri.path()).is_some() {
        Err(Refusal::Denied)
    } else {
        Ok(())
    }
}

/// The middleware around every route on the proxy listener.
pub async fn layer(
    State(own): State<SocketAddr>,
    ConnectInfo(peer): ConnectInfo<SocketAddr>,
    request: Request,
    next: Next,
) -> Response {
    let (method, uri, headers) = (request.method(), request.uri(), request.headers());
    match check(own, peer, method, uri, headers) {
        Ok(()) => next.run(request).await,
        Err(refusal) => {
            // The reason only: no path, query or header reaches the log.
            let msg = format!("request refused reason={}", refusal.code());
            tracing::debug!("{msg}");
            refusal.into_response()
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::http::HeaderValue;

    type Headers<'a> = &'a [(&'static str, &'static str)];
    const OWN: &str = "127.0.0.1:7391";
    const HOST: Option<Refusal> = Some(Refusal::Host);
    const ORIGIN: Option<Refusal> = Some(Refusal::Origin);
    const PATH: Option<Refusal> = Some(Refusal::Path);
    const DENY: Option<Refusal> = Some(Refusal::Denied);

    fn run(own: &str, peer: &str, method: &str, target: &str, h: Headers) -> Option<Refusal> {
        let addr = |s: &str| s.parse::<SocketAddr>().unwrap_or_else(|e| panic!("{e}"));
        let mut map = HeaderMap::new();
        for (n, v) in h {
            map.append(*n, HeaderValue::from_static(v));
        }
        let uri: Uri = target.parse().unwrap_or_else(|e| panic!("{target}: {e}"));
        let m = Method::from_bytes(method.as_bytes()).unwrap_or_else(|e| panic!("{e}"));
        check(addr(own), addr(peer), &m, &uri, &map).err()
    }

    /// A request from a loopback peer, with the right `Host` unless `headers`
    /// has one.
    #[track_caller]
    fn with(headers: Headers, want: Option<Refusal>, method: &str, target: &str) {
        let mut all = headers.to_vec();
        if !headers.iter().any(|(n, _)| *n == "host") {
            all.push(("host", OWN));
        }
        let got = run(OWN, "127.0.0.1:5", method, target, &all);
        assert_eq!(got, want, "{method} {target} {headers:?}");
    }

    #[track_caller]
    fn expect(want: Option<Refusal>, method: &str, target: &str) {
        with(&[], want, method, target);
    }

    #[test]
    fn peer_must_be_loopback() {
        let host = [("host", OWN)];
        for peer in ["127.0.0.1:1", "127.9.9.9:1", "[::1]:1"] {
            assert_eq!(run(OWN, peer, "GET", "/screen", &host), None, "{peer}");
        }
        for peer in ["192.168.1.20:1", "[::ffff:127.0.0.1]:1", "[fe80::1]:1"] {
            let got = run(OWN, peer, "GET", "/screen", &host);
            assert_eq!(got, Some(Refusal::Peer), "{peer}");
        }
    }

    #[test]
    fn host_must_be_the_listeners_own() {
        expect(None, "GET", "/screen");
        let wrong = "localhost:7391 127.0.0.1 127.0.0.1:80 127.0.0.2:7391 evil.example:7391";
        for host in wrong.split(' ').chain(["[::1]:7391"]) {
            with(&[("host", host)], HOST, "GET", "/screen");
        }
        // Two Host headers, whichever comes first; and none at all.
        with(
            &[("host", OWN), ("host", "evil.example")],
            HOST,
            "GET",
            "/screen",
        );
        with(
            &[("host", "evil.example"), ("host", OWN)],
            HOST,
            "GET",
            "/screen",
        );
        assert_eq!(run(OWN, OWN, "GET", "/screen", &[]), HOST);
        // An absolute request line must name the same host.
        expect(None, "GET", "http://127.0.0.1:7391/screen");
        expect(HOST, "GET", "http://evil.example/screen");
        // An IPv6 listener answers to its own name.
        let v6 = [("host", "[::1]:7391")];
        assert_eq!(run("[::1]:7391", "[::1]:5", "GET", "/screen", &v6), None);
    }

    #[test]
    fn other_origins_are_refused() {
        let own = ("origin", "http://127.0.0.1:7391");
        let same = ("sec-fetch-site", "same-origin");
        with(&[own, same], None, "POST", "/api/v1/links/ysf");
        with(&[same], None, "GET", "/api/v1/status");
        with(&[("sec-fetch-site", "none")], None, "GET", "/screen");
        for bad in [
            ("origin", "http://evil.example"),
            ("origin", "null"),
            ("origin", "https://127.0.0.1:7391"),
            ("origin", "http://127.0.0.1:7392"),
            ("origin", "http://localhost:7391"),
            ("sec-fetch-site", "cross-site"),
            ("sec-fetch-site", "same-site"),
            ("sec-fetch-site", "something-new"),
        ] {
            with(&[bad], ORIGIN, "GET", "/api/v1/status");
            with(&[bad], ORIGIN, "POST", "/api/v1/links/ysf");
            // A foreign value doesn't hide behind the right ones.
            with(&[own, same, bad], ORIGIN, "POST", "/api/v1/links/ysf");
        }
    }

    #[test]
    fn only_a_top_level_get_may_come_from_elsewhere() {
        let site = ("sec-fetch-site", "same-site");
        let cross = ("sec-fetch-site", "cross-site");
        let nav = ("sec-fetch-mode", "navigate");
        let doc = ("sec-fetch-dest", "document");
        let evil = ("origin", "http://evil.example");
        with(&[site, nav, doc], None, "GET", "/screen");
        with(&[cross, nav, doc, evil], None, "GET", "/screen");
        // Not a GET, not a navigation, or a frame: refused.
        with(&[site, nav, doc], ORIGIN, "POST", "/screen");
        with(&[site, nav, doc], ORIGIN, "HEAD", "/screen");
        with(
            &[site, ("sec-fetch-mode", "cors"), doc],
            ORIGIN,
            "GET",
            "/screen",
        );
        with(
            &[site, nav, ("sec-fetch-dest", "iframe")],
            ORIGIN,
            "GET",
            "/screen",
        );
        with(&[site, nav], ORIGIN, "GET", "/screen");
        // The exception never covers the Host check, the path or the deny list.
        with(
            &[("host", "evil.example"), cross, nav, doc],
            HOST,
            "GET",
            "/screen",
        );
        with(&[cross, nav, doc], PATH, "GET", "/a//b");
        with(&[cross, nav, doc], DENY, "GET", "/api/v1/auth/settings");
    }

    #[test]
    fn canonical_paths() {
        let ok = "/ /screen /screen/ /assets/index-AbC123.js /api/v1/services/mmdvm-host/restart \
                  /a/.b/c..d/... /caf%C3%A9/a%20b /~x/a_b;c=d:e@f";
        for path in ok.split(' ') {
            assert!(is_canonical(path), "{path}");
        }
        // Empty and dot segments; escapes for `.`, `/`, `\`, a letter, control
        // characters, `?`, `#` and `%`; and broken escapes.
        let bad = "* screen // //api/v1/config /api//v1/config /api/v1/config// /api/./v1 \
                   /api/v1/. /api/v1/x/../config /api/v1/.. /api/v1/%2e%2e/config \
                   /api/v1/%2E/config /api/v1%2Fconfig /api/v1%5Cconfig /api/v1\\config \
                   /api/v1/%63onfig /api/v1/config%00 /api/v1/config%0a /api/v1/config%3Fx \
                   /api/v1/config%23 /api/v1/%252e%252e/config /api/v1/config% \
                   /api/v1/config%2 /api/v1/config%zz /api/v1/config%+1 /a\tb /a\u{7f}";
        for path in bad.split(' ').chain(["", "/a b"]) {
            assert!(!is_canonical(path), "{path:?}");
        }
    }

    #[test]
    fn a_rule_matches_its_methods_and_path() {
        let (r, post) = (rule(Post, "/a", true, ""), Method::POST);
        assert!(r.matches(&post, "/a") && r.matches(&post, "/A/") && r.matches(&post, "/a/b/"));
        assert!(!r.matches(&Method::GET, "/a") && !r.matches(&post, "/ab"));
        assert!(!r.matches(&post, "/") && !rule(Post, "/a", false, "").matches(&post, "/a/b"));
    }

    /// Every deny-list row, in the forms an attacker would try.
    #[test]
    fn every_deny_row_refuses() {
        for r in DENIED {
            let method = if r.methods == Write { "PUT" } else { "GET" };
            let (path, upper) = (r.path, r.path.to_uppercase());
            expect(DENY, method, path);
            expect(DENY, method, &format!("{path}/"));
            expect(DENY, method, &upper);
            if r.subtree {
                expect(DENY, method, &format!("{path}/x"));
                expect(DENY, method, &format!("{upper}/x/y/"));
            }
            // Encoded and non-canonical spellings never reach the matcher.
            let (head, last) = path.rsplit_once('/').unwrap_or_else(|| panic!("{path}"));
            expect(PATH, method, &format!("{head}/x/../{last}"));
            expect(PATH, method, &format!("{head}//{last}"));
            expect(PATH, method, &format!("{head}/./{last}"));
            expect(PATH, method, &format!("{head}%2F{last}"));
            let escaped = format!("{head}/%{:02x}{}", last.as_bytes()[0], &last[1..]);
            expect(PATH, method, &escaped);
            // A longer name is another route.
            expect(None, method, &format!("{path}x"));
        }
    }

    /// The acceptance on #10 by example. The query string changes nothing.
    #[test]
    fn the_deny_list_by_example() {
        let refused = "POST /api/v1/auth/login, POST /api/v1/auth/setup, \
                       POST /api/v1/auth/logout, GET /api/v1/auth/settings, \
                       PUT /api/v1/auth/settings, POST /api/v1/auth/session, \
                       GET /api/v1/auth/session/x, GET /api/v1/auth, POST /api/v1/users, \
                       DELETE /api/v1/keys/abc, POST /api/v1/hubs/pair, GET /api/v1/screens, \
                       DELETE /api/v1/screens/abc, GET /api/v1/screens/pair, \
                       PUT /api/v1/config, PUT /API/V1/Config/, PATCH /api/v1/config, \
                       POST /api/v1/config, DELETE /api/v1/config, OPTIONS /api/v1/config, \
                       GET /api/v1/backup, POST /api/v1/restore, \
                       POST /api/v1/firmware/flash, POST /api/v1/modem/firmware";
        // What the decision on #4 leaves to the key's scopes.
        let passed = "GET /, GET /screen, GET /assets/index-AbC123.js, GET /api/v1/status, \
                      GET /api/v1/stream, GET /api/v1/auth/session, HEAD /api/v1/auth/session, \
                      GET /api/v1/config, HEAD /api/v1/config, GET /api/v1/config/schema, \
                      POST /api/v1/config/validate, GET /api/v1/configx, GET /api/v1/system, \
                      POST /api/v1/services/mmdvm-host/restart, POST /api/v1/links/ysf, \
                      POST /api/v1/about/check-update, GET /api/v1/modem/ports, \
                      POST /api/v1/screens/pair, POST /api/v1/screens/pair/abc123, \
                      GET /_ferroscreen/v1/info";
        for (want, list) in [(DENY, refused), (None, passed)] {
            for (method, path) in list.split(", ").filter_map(|r| r.split_once(' ')) {
                expect(want, method, path);
                expect(want, method, &format!("{path}?x=/../../screen"));
            }
        }
    }

    #[test]
    fn refusals_have_a_ferroscreen_body() {
        use Refusal::{Denied, Host, Origin, Path, Peer};
        for (r, want) in [
            (Peer, 403),
            (Host, 403),
            (Origin, 403),
            (Path, 400),
            (Denied, 403),
        ] {
            assert!(!r.message().contains(['"', '\\']), "{r:?}");
            let response = r.into_response();
            assert_eq!(response.status().as_u16(), want, "{r:?}");
            let kind = response.headers().get(header::CONTENT_TYPE);
            assert_eq!(
                kind.map(HeaderValue::as_bytes),
                Some(&b"application/json"[..])
            );
        }
    }

    /// FS-SR-10: the list in `docs/` is the list in code.
    #[test]
    fn docs_carry_the_same_tables() {
        let (doc, tables) = (include_str!("../../../docs/proxy.md"), tables_markdown());
        assert!(
            doc.contains(&tables),
            "docs/proxy.md must contain:\n{tables}"
        );
        assert_eq!(tables.lines().count(), DENIED.len() + ALLOWED.len() + 6);
    }
}
