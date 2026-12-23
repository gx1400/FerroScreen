// SPDX-License-Identifier: GPL-3.0-or-later
//! The request gate in front of everything the proxy listener serves (#10).
//! It runs before a key is read or a request forwarded, and refuses:
//!
//! 1. a path that isn't in canonical form, so the path that is matched is the
//!    path that is sent (FS-SR-10);
//! 2. the deny list: what a screen never does, whatever its key allows
//!    (FS-FR-11, FS-SR-10). `docs/proxy.md` carries the same list.

use std::fmt::Write as _;

use axum::extract::Request;
use axum::http::{Method, StatusCode, Uri, header};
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
    Path,
    Denied,
}

impl Refusal {
    #[must_use]
    pub fn status(self) -> StatusCode {
        match self {
            Self::Path => StatusCode::BAD_REQUEST,
            Self::Denied => StatusCode::FORBIDDEN,
        }
    }

    /// A stable name for the body's `error` field and the log.
    #[must_use]
    pub fn code(self) -> &'static str {
        match self {
            Self::Path => "path_not_canonical",
            Self::Denied => "not_on_a_screen",
        }
    }

    fn message(self) -> &'static str {
        match self {
            Self::Path => "FerroScreen refuses a path that isn't in plain form.",
            Self::Denied => "A screen can't do this. Sign in to FerroSpot in a browser.",
        }
    }
}

impl IntoResponse for Refusal {
    /// The `FerroScreen` error body. Both texts are fixed, so nothing from the
    /// request is echoed.
    fn into_response(self) -> Response {
        let body = format!(
            "{{\"source\":\"ferroscreen\",\"error\":\"{}\",\"message\":\"{}\"}}\n",
            self.code(),
            self.message()
        );
        let headers = [
            (header::CONTENT_TYPE, "application/json"),
            (header::CACHE_CONTROL, "no-store"),
        ];
        (self.status(), headers, body).into_response()
    }
}

/// Every check, in order.
pub fn check(method: &Method, uri: &Uri) -> Result<(), Refusal> {
    if !is_canonical(uri.path()) {
        Err(Refusal::Path)
    } else if denied(method, uri.path()).is_some() {
        Err(Refusal::Denied)
    } else {
        Ok(())
    }
}

/// The middleware around every route on the proxy listener.
pub async fn layer(request: Request, next: Next) -> Response {
    match check(request.method(), request.uri()) {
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

    const PATH: Option<Refusal> = Some(Refusal::Path);
    const DENY: Option<Refusal> = Some(Refusal::Denied);

    #[track_caller]
    fn expect(want: Option<Refusal>, method: &str, target: &str) {
        let uri: Uri = target.parse().unwrap_or_else(|e| panic!("{target}: {e}"));
        let m = Method::from_bytes(method.as_bytes()).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(check(&m, &uri).err(), want, "{method} {target}");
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
        for (r, want) in [(Refusal::Path, 400), (Refusal::Denied, 403)] {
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
