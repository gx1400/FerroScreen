// SPDX-License-Identifier: GPL-3.0-or-later
//! The local API under `/_ferroscreen/v1` (#11): what the proxied page may
//! ask of the helper, and nothing else (FS-SR-13). `docs/local-api.md` is the
//! contract.
//!
//! It sits behind the request gate like every route on the proxy listener
//! (FS-SR-7, 8). On top of that, a request that changes something needs the
//! listener's own `Origin` and the [`HEADER`]. No handler is given the screen
//! key, so no answer can hold it (FS-SR-2). Host actions, the network,
//! updates, the PIN and pairing never go here (FS-SR-15).

use std::net::SocketAddr;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};

use axum::Router;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get};
use serde_json::json;

use crate::config::Config;
use crate::display::Screen;

/// Everything below this path is answered here and never forwarded.
pub const PREFIX: &str = "/_ferroscreen";
/// A changing request must carry this header with the value `1`. A page on
/// another origin can't add it without a preflight, which the gate refuses.
pub const HEADER: &str = "x-ferroscreen";

/// Why the local API refused or failed a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApiError {
    OriginRequired,
    HeaderRequired,
    NotFound,
}

impl ApiError {
    #[must_use]
    pub fn status(self) -> StatusCode {
        match self {
            Self::OriginRequired | Self::HeaderRequired => StatusCode::FORBIDDEN,
            Self::NotFound => StatusCode::NOT_FOUND,
        }
    }

    /// A stable name for the body's `error` field.
    #[must_use]
    pub fn code(self) -> &'static str {
        match self {
            Self::OriginRequired => "origin_required",
            Self::HeaderRequired => "header_required",
            Self::NotFound => "not_found",
        }
    }

    fn message(self) -> &'static str {
        match self {
            Self::OriginRequired => "Only FerroScreen's own page can change this.",
            Self::HeaderRequired => "A change needs the X-FerroScreen header.",
            Self::NotFound => "FerroScreen has nothing at this address.",
        }
    }
}

impl IntoResponse for ApiError {
    /// The same fields as a gate refusal: fixed text, nothing from the request.
    fn into_response(self) -> Response {
        let body =
            json!({"source": "ferroscreen", "error": self.code(), "message": self.message()});
        reply(self.status(), &body)
    }
}

fn reply(status: StatusCode, body: &serde_json::Value) -> Response {
    let headers = [(header::CONTENT_TYPE, "application/json")];
    (status, headers, format!("{body}\n")).into_response()
}

#[derive(Debug)]
struct Inner {
    own: SocketAddr,
    /// Asked for what it can do; the controls come with the next part.
    screen: Option<Arc<dyn Screen>>,
    screen_name: Option<String>,
    paired: AtomicBool,
}

/// The local API's state. Cloning shares it.
#[derive(Debug, Clone)]
pub struct LocalApi(Arc<Inner>);

impl LocalApi {
    /// `own` is the listener's bound address, `paired` whether a screen key
    /// is stored, and `screen` the display backend if the box has one.
    #[must_use]
    pub fn new(
        own: SocketAddr,
        config: &Config,
        paired: bool,
        screen: Option<Arc<dyn Screen>>,
    ) -> Self {
        Self(Arc::new(Inner {
            own,
            screen,
            screen_name: config.screen_name.clone(),
            paired: AtomicBool::new(paired),
        }))
    }

    #[must_use]
    pub fn own(&self) -> SocketAddr {
        self.0.own
    }

    /// For pairing (#24), when a key is stored or removed.
    pub fn set_paired(&self, paired: bool) {
        self.0.paired.store(paired, Ordering::Relaxed);
    }

    /// Whether a changing request comes from the listener's own page: its
    /// `Origin`, once, and the custom header. The gate lets a request with
    /// no `Origin` through; a change is refused without one.
    fn may_change(&self, headers: &HeaderMap) -> Result<(), ApiError> {
        let once = |name: &str, want: &str| {
            let mut all = headers.get_all(name).iter();
            all.next().is_some_and(|v| v.as_bytes() == want.as_bytes()) && all.next().is_none()
        };
        if !once("origin", &format!("http://{}", self.0.own)) {
            Err(ApiError::OriginRequired)
        } else if !once(HEADER, "1") {
            Err(ApiError::HeaderRequired)
        } else {
            Ok(())
        }
    }
}

/// The local API's routes, to merge into the proxy listener's router inside
/// the gate. Unknown paths below [`PREFIX`] get the helper's `404`.
pub fn routes(api: LocalApi) -> Router {
    let v1 = |name: &str| format!("{PREFIX}/v1/{name}");
    Router::new()
        .route(&v1("info"), get(info))
        .route(PREFIX, any(not_found))
        .route(&format!("{PREFIX}/"), any(not_found))
        .route(&format!("{PREFIX}/{{*rest}}"), any(not_found))
        // On these routes only: what doesn't match one is the proxy's.
        .route_layer(axum::middleware::from_fn_with_state(api.clone(), guard))
        .with_state(api)
}

/// In front of every local route: anything but `GET` and `HEAD` must pass
/// [`LocalApi::may_change`], and no answer is cached.
async fn guard(State(api): State<LocalApi>, request: Request, next: Next) -> Response {
    let read = request.method() == Method::GET || request.method() == Method::HEAD;
    let mut response = match api.may_change(request.headers()) {
        Err(refusal) if !read => refusal.into_response(),
        _ => next.run(request).await,
    };
    let no_store = HeaderValue::from_static("no-store");
    response
        .headers_mut()
        .insert(header::CACHE_CONTROL, no_store);
    response
}

async fn not_found() -> ApiError {
    ApiError::NotFound
}

async fn info(State(api): State<LocalApi>) -> Response {
    let caps = api.0.screen.as_ref().map(|s| s.capabilities());
    // No upstream address, the key or the PIN here (FS-SR-13). `source`
    // tells the page the helper answered: FerroSpot serves its page with
    // `200` for every path outside `/api`, this prefix included.
    let body = json!({
        "source": "ferroscreen",
        "version": env!("CARGO_PKG_VERSION"),
        "screen_name": api.0.screen_name,
        "paired": api.0.paired.load(Ordering::Relaxed),
        // The key's public id and name, once pairing (#24) stores them.
        "key": null,
        "capabilities": {
            "backlight": caps.is_some_and(|c| c.brightness),
            "dpms": caps.is_some_and(|c| c.power),
            "night": false,
            "pin": false,
            "host": false,
            "network": false,
            "updates": false,
        },
    });
    reply(StatusCode::OK, &body)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::display::MockScreen;
    use crate::key::KeySource;
    use std::os::unix::fs::PermissionsExt as _;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    const TEST_KEY: &str = "fsk_local_api_test_key_81c3e07a";
    const V1: &str = "/_ferroscreen/v1";
    #[rustfmt::skip]
    const ALL: [ApiError; 3] = [
        ApiError::OriginRequired, ApiError::HeaderRequired, ApiError::NotFound,
    ];

    fn config(extra: &str) -> Config {
        let src = format!("upstream = \"http://spot.example:8080\"\n{extra}");
        crate::config::parse(&src).unwrap_or_else(|e| panic!("{e:?}"))
    }

    /// The whole listener (gate included) on a free port.
    async fn start(config: &Config, screen: Option<Arc<dyn Screen>>) -> (SocketAddr, LocalApi) {
        let any = "127.0.0.1:0".parse().unwrap_or_else(|e| panic!("{e}"));
        let listener = crate::bind(any).await.unwrap_or_else(|e| panic!("{e}"));
        let addr = listener.local_addr().unwrap_or_else(|e| panic!("{e}"));
        let api = LocalApi::new(addr, config, false, screen);
        let proxy =
            crate::proxy::Proxy::new(&config.upstream, KeySource::File("/nonexistent".into()));
        tokio::spawn(crate::serve(
            listener,
            api.clone(),
            proxy,
            std::future::pending(),
        ));
        (addr, api)
    }

    async fn mock(backlight: bool) -> (SocketAddr, Arc<MockScreen>) {
        let mock = Arc::new(MockScreen::new(backlight));
        let (addr, _) = start(&config(""), Some(mock.clone())).await;
        (addr, mock)
    }

    /// One raw request with `Host` set; `headers` are whole `Name: v\r\n` lines.
    async fn raw(addr: SocketAddr, method: &str, path: &str, headers: &str, body: &str) -> String {
        let mut s = tokio::net::TcpStream::connect(addr)
            .await
            .unwrap_or_else(|e| panic!("{e}"));
        let n = body.len();
        let head =
            format!("{method} {path} HTTP/1.1\r\nHost: {addr}\r\n{headers}Content-Length: {n}");
        let req = format!("{head}\r\nConnection: close\r\n\r\n{body}");
        s.write_all(req.as_bytes())
            .await
            .unwrap_or_else(|e| panic!("{e}"));
        let mut out = String::new();
        s.read_to_string(&mut out)
            .await
            .unwrap_or_else(|e| panic!("{e}"));
        out
    }

    /// The status with the `error` code or, on success, the body.
    fn outcome(response: &str) -> String {
        let status = response.get(9..12).unwrap_or("???");
        let body = response.split_once("\r\n\r\n").map_or("", |(_, b)| b);
        let json = serde_json::from_str::<serde_json::Value>(body).unwrap_or_default();
        let error = json.get("error").and_then(|e| e.as_str());
        format!("{status} {}", error.unwrap_or(body.trim_end()))
    }

    /// The headers of the listener's own page making a change.
    fn own(addr: SocketAddr) -> String {
        format!("Origin: http://{addr}\r\nX-FerroScreen: 1\r\n")
    }

    /// A `GET`, or with a body a `PUT` from the own page, of a `v1` path.
    async fn call(addr: SocketAddr, name: &str, body: &str) -> String {
        let path = format!("{V1}/{name}");
        let response = if body.is_empty() {
            raw(addr, "GET", &path, "", "").await
        } else {
            raw(addr, "PUT", &path, &own(addr), body).await
        };
        outcome(&response)
    }

    #[tokio::test]
    async fn info_describes_the_screen_and_no_answer_holds_the_key() {
        let d = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let key = d.path().join("key");
        std::fs::write(&key, TEST_KEY).unwrap_or_else(|e| panic!("{e}"));
        std::fs::set_permissions(&key, std::fs::Permissions::from_mode(0o600))
            .unwrap_or_else(|e| panic!("{e}"));
        let name = "screen_name = 'Shack \"A\"'";
        let cfg = config(&format!("{name}\nkey_file = \"{}\"\n", key.display()));
        let source = KeySource::select(&cfg.key_file, None);
        assert!(source.load().is_ok_and(|k| k.is_some()));
        let (addr, api) = start(&cfg, Some(Arc::new(MockScreen::new(true)))).await;
        let info = |caps: &str, paired: bool| {
            let caps = format!(
                "{{{caps},\"host\":false,\"network\":false,\"night\":false,\"pin\":false,\"updates\":false}}"
            );
            let rest = "\"screen_name\":\"Shack \\\"A\\\"\",\"source\":\"ferroscreen\"";
            let version = env!("CARGO_PKG_VERSION");
            format!(
                "200 {{\"capabilities\":{caps},\"key\":null,\"paired\":{paired},{rest},\"version\":\"{version}\"}}"
            )
        };
        let lit = r#""backlight":true,"dpms":true"#;
        assert_eq!(call(addr, "info", "").await, info(lit, false));
        // What the page checks to tell the helper from FerroSpot's page.
        let head = raw(addr, "GET", &format!("{V1}/info"), "", "").await;
        assert!(
            head.contains("content-type: application/json\r\n"),
            "{head}"
        );
        api.set_paired(source.describe().1 == Ok("ok"));
        assert_eq!(call(addr, "info", "").await, info(lit, true));
        let (hdmi, _) = mock(false).await;
        let hdmi = call(hdmi, "info", "").await;
        assert!(
            hdmi.contains(r#"{"backlight":false,"dpms":true,"#),
            "{hdmi}"
        );
        let (none, _) = start(&config(""), None).await;
        let none = call(none, "info", "").await;
        assert!(
            none.contains(r#"{"backlight":false,"dpms":false,"#),
            "{none}"
        );
        assert!(
            none.contains(r#""paired":false,"screen_name":null,"#),
            "{none}"
        );

        let mut seen = String::new();
        for name in ["info", "screen", "backlight", "night", "key", "nope"] {
            let path = format!("{V1}/{name}");
            for (method, headers) in [("GET", ""), ("PUT", &*own(addr)), ("PUT", "")] {
                seen += &raw(addr, method, &path, headers, "{\"mode\":\"key\"}").await;
            }
        }
        assert!(seen.len() > 2000 && !seen.contains(TEST_KEY), "{seen}");
        // Nor the upstream address (FS-SR-13).
        assert!(!seen.contains("spot.example"), "{seen}");
        let answers = seen.matches("HTTP/1.1 ").count();
        assert_eq!(seen.matches("cache-control: no-store").count(), answers);
    }

    #[tokio::test]
    async fn a_change_needs_the_own_origin_and_the_header() {
        let (addr, _mock) = mock(true).await;
        let origin = format!("Origin: http://{addr}\r\n");
        let other = format!("Origin: http://127.0.0.1:{}\r\n", addr.port() ^ 1);
        let flag = "X-FerroScreen: 1\r\n";
        #[rustfmt::skip]
        let cases = [
            (String::new(), "403 origin_required"),
            (flag.to_owned(), "403 origin_required"),
            (format!("{origin}{origin}{flag}"), "403 origin_required"),
            (origin.clone(), "403 header_required"),
            (format!("{origin}X-FerroScreen: 0\r\n"), "403 header_required"),
            (format!("{origin}X-FerroScreen: true\r\n"), "403 header_required"),
            (format!("{origin}{flag}{flag}"), "403 header_required"),
            // Another origin never gets past the gate (FS-SR-8).
            (format!("{other}{flag}"), "403 other_origin"),
            (format!("Origin: null\r\n{flag}"), "403 other_origin"),
            (format!("{origin}{flag}Sec-Fetch-Site: same-site\r\n"), "403 other_origin"),
        ];
        let on = r#"{"mode":"on"}"#;
        for (headers, want) in &cases {
            for (method, name) in [("PUT", "info"), ("POST", "pin"), ("DELETE", "nope")] {
                let got = raw(addr, method, &format!("{V1}/{name}"), headers, on).await;
                assert_eq!(outcome(&got), *want, "{method} {name} {headers}");
            }
        }
        // With both, the request reaches the route: `info` has no `PUT`.
        let ok = format!("{origin}{flag}Sec-Fetch-Site: same-origin\r\n");
        let put = raw(addr, "PUT", &format!("{V1}/info"), &ok, on).await;
        assert!(put.starts_with("HTTP/1.1 405"), "{put}");
        // Reading needs neither, and a page load from elsewhere may read.
        let nav = format!("{other}Sec-Fetch-Mode: navigate\r\nSec-Fetch-Dest: document\r\n");
        let read = raw(addr, "GET", &format!("{V1}/info"), &nav, "").await;
        assert!(read.starts_with("HTTP/1.1 200"), "{read}");
    }

    /// FS-SR-13 and 15: no host, network, update, PIN, pairing, key or
    /// upstream route, and the prefix never falls through to the proxy.
    #[tokio::test]
    async fn nothing_else_lives_under_the_prefix() {
        let (addr, _mock) = mock(true).await;
        #[rustfmt::skip]
        let paths = [
            "", "/", "/v1", "/v1/", "/v1/pin", "/v1/host", "/v1/host/restart", "/v1/network",
            "/v1/updates", "/v1/pair", "/v1/key", "/v1/upstream", "/v1/config", "/v1/info/key",
            "/v1/night", "/v1/screen", "/v1/backlight", "/v1/info/", "/v2/info", "/healthz", "/api/v1/status",
        ];
        for path in paths {
            let path = format!("{PREFIX}{path}");
            for method in ["GET", "POST", "PUT", "DELETE"] {
                let got = raw(addr, method, &path, &own(addr), "{}").await;
                assert_eq!(outcome(&got), "404 not_found", "{method} {path}");
            }
            let got = raw(addr, "POST", &path, "", "{}").await;
            assert_eq!(outcome(&got), "403 origin_required", "{path}");
        }
    }

    #[test]
    fn the_contract_doc_lists_every_error_and_limit() {
        let doc = include_str!("../../../docs/local-api.md");
        for e in ALL {
            let status = e.status().as_u16();
            let row = format!("| `{status}` | `{}` | {} |", e.code(), e.message());
            assert!(doc.contains(&row), "docs/local-api.md lacks: {row}");
        }
        assert!(doc.contains("`X-FerroScreen: 1`"));
        // FerroSpot serves its page with `200` outside `/api`: the page
        // detects the helper by `source`, never by a `404`.
        assert!(doc.contains(r#""source": "ferroscreen""#));
        assert!(!doc.contains("FerroSpot answers `404`"));
        assert!(!doc.contains("\"upstream\""));
        assert!(HEADER.eq_ignore_ascii_case("X-FerroScreen"));
    }
}
