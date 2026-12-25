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

use std::fmt::Write as _;
use std::io;
use std::net::SocketAddr;
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::body::Body;
use axum::extract::{Request, State};
use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::middleware::Next;
use axum::response::{IntoResponse, Response};
use axum::routing::{any, get};
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::json;
use tokio::sync::{OwnedSemaphorePermit, Semaphore, watch};
use tokio::time::{Instant, Interval, interval_at};

use crate::config::Config;
use crate::display::Screen;

/// Everything below this path is answered here and never forwarded.
pub const PREFIX: &str = "/_ferroscreen";
/// A changing request must carry this header with the value `1`. A page on
/// another origin can't add it without a preflight, which the gate refuses.
pub const HEADER: &str = "x-ferroscreen";
/// The lowest brightness the page can set, in percent, so it can't make the
/// screen unreadable (FS-SR-14). A lower request is raised to it.
pub const BACKLIGHT_FLOOR: u8 = 10;
/// The largest request body, in bytes (FS-SR-11). The longest valid one is
/// under 20.
pub const MAX_BODY: usize = 256;
/// Event streams open at once (FS-SR-11). A page holds one.
pub const MAX_STREAMS: usize = 4;
/// An event stream with nothing to report sends a `heartbeat` this often,
/// so the page can tell a quiet helper from a dead one. It is well under
/// the listener's quiet limit, which would otherwise end the connection.
pub const HEARTBEAT: Duration = Duration::from_secs(15);

/// Night mode as the page last set it. `Auto` follows the schedule (#20).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum NightMode {
    Auto,
    On,
    Off,
}

/// Why the local API refused or failed a request.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ApiError {
    OriginRequired,
    HeaderRequired,
    BadRequest,
    TooLarge,
    NotFound,
    NotAvailable,
    ScreenOffRefused,
    Busy,
    TooManyStreams,
    Backend,
}

impl ApiError {
    #[must_use]
    pub fn status(self) -> StatusCode {
        match self {
            Self::OriginRequired | Self::HeaderRequired | Self::ScreenOffRefused => {
                StatusCode::FORBIDDEN
            }
            Self::BadRequest => StatusCode::BAD_REQUEST,
            Self::TooLarge => StatusCode::PAYLOAD_TOO_LARGE,
            Self::NotFound | Self::NotAvailable => StatusCode::NOT_FOUND,
            Self::Busy | Self::TooManyStreams => StatusCode::SERVICE_UNAVAILABLE,
            Self::Backend => StatusCode::INTERNAL_SERVER_ERROR,
        }
    }

    /// A stable name for the body's `error` field.
    #[must_use]
    pub fn code(self) -> &'static str {
        match self {
            Self::OriginRequired => "origin_required",
            Self::HeaderRequired => "header_required",
            Self::BadRequest => "bad_request",
            Self::TooLarge => "too_large",
            Self::NotFound => "not_found",
            Self::NotAvailable => "not_available",
            Self::ScreenOffRefused => "screen_off_refused",
            Self::Busy => "busy",
            Self::TooManyStreams => "too_many_streams",
            Self::Backend => "backend_failed",
        }
    }

    fn message(self) -> &'static str {
        match self {
            Self::OriginRequired => "Only FerroScreen's own page can change this.",
            Self::HeaderRequired => "A change needs the X-FerroScreen header.",
            Self::BadRequest => "The body isn't the JSON this takes, or a value is out of range.",
            Self::TooLarge => "The body is too large.",
            Self::NotFound => "FerroScreen has nothing at this address.",
            Self::NotAvailable => "This screen has no such control.",
            Self::ScreenOffRefused => "The page can't turn the screen off yet.",
            Self::Busy => "The screen is still handling the last request.",
            Self::TooManyStreams => "Too many event streams are open.",
            Self::Backend => "The screen didn't take the change. See the FerroScreen log.",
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

/// The local state the page is told about on `events`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Live {
    /// Whether the screen is on, as the helper last read or set it. `None`
    /// until it has done either.
    screen: Option<bool>,
    night: NightMode,
    paired: bool,
}

#[derive(Debug)]
struct Inner {
    own: SocketAddr,
    screen: Option<Arc<dyn Screen>>,
    screen_name: Option<String>,
    /// A watch channel keeps the latest state only, so a stream that isn't
    /// read holds no queue of changes (FS-SR-11).
    live: watch::Sender<Live>,
    /// One display call at a time and none waiting (FS-SR-11).
    display: Arc<Semaphore>,
    streams: Arc<Semaphore>,
    heartbeat: Duration,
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
        Self::beating(own, config, paired, screen, HEARTBEAT)
    }

    /// [`Self::new`] with another heartbeat interval, for the tests.
    fn beating(
        own: SocketAddr,
        config: &Config,
        paired: bool,
        screen: Option<Arc<dyn Screen>>,
        heartbeat: Duration,
    ) -> Self {
        let live = Live {
            screen: None,
            night: NightMode::Auto,
            paired,
        };
        Self(Arc::new(Inner {
            own,
            screen,
            screen_name: config.screen_name.clone(),
            live: watch::Sender::new(live),
            display: Arc::new(Semaphore::new(1)),
            streams: Arc::new(Semaphore::new(MAX_STREAMS)),
            heartbeat,
        }))
    }

    #[must_use]
    pub fn own(&self) -> SocketAddr {
        self.0.own
    }

    /// The configured `screen_name`, for the helper's own pages.
    #[must_use]
    pub fn screen_name(&self) -> Option<&str> {
        self.0.screen_name.as_deref()
    }

    /// Whether night mode is on, for the helper's own pages.
    #[must_use]
    pub fn night_active(&self) -> bool {
        self.live().night == NightMode::On
    }

    /// For pairing (#24), when a key is stored or removed.
    pub fn set_paired(&self, paired: bool) {
        self.update(|live| live.paired = paired);
    }

    fn live(&self) -> Live {
        *self.0.live.borrow()
    }

    /// Changes the local state. Every open event stream then sends what
    /// differs from what it sent last; a change to the same value sends
    /// nothing.
    fn update(&self, change: impl FnOnce(&mut Live)) {
        self.0.live.send_if_modified(|live| {
            let before = *live;
            change(live);
            *live != before
        });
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

    /// Runs one blocking display call. While one runs, the next is refused
    /// instead of queued; the permit stays with the call even if the request
    /// that started it goes away.
    async fn display<T: Send + 'static>(
        &self,
        call: impl FnOnce(&dyn Screen) -> io::Result<T> + Send + 'static,
    ) -> Result<T, ApiError> {
        let screen = self.0.screen.clone().ok_or(ApiError::NotAvailable)?;
        let permit = Arc::clone(&self.0.display)
            .try_acquire_owned()
            .map_err(|_| ApiError::Busy)?;
        let done = tokio::task::spawn_blocking(move || {
            let _permit = permit;
            call(screen.as_ref())
        });
        match done.await.unwrap_or_else(|e| Err(io::Error::other(e))) {
            Ok(value) => Ok(value),
            Err(e) if e.kind() == io::ErrorKind::Unsupported => Err(ApiError::NotAvailable),
            Err(e) => {
                // The backend's own text: a device name, never request data.
                let msg = format!("display call failed: {e}");
                tracing::warn!("{msg}");
                Err(ApiError::Backend)
            }
        }
    }
}

/// The local API's routes, to merge into the proxy listener's router inside
/// the gate. Unknown paths below [`PREFIX`] get the helper's `404`.
pub fn routes(api: LocalApi) -> Router {
    let v1 = |name: &str| format!("{PREFIX}/v1/{name}");
    Router::new()
        .route(&v1("info"), get(info))
        .route(&v1("screen"), get(screen).put(set_screen))
        .route(&v1("backlight"), get(backlight).put(set_backlight))
        .route(&v1("night"), get(night).put(set_night))
        .route(&v1("events"), get(events))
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

/// The request body as one JSON object of type `T`.
async fn body<T: DeserializeOwned>(request: Request) -> Result<T, ApiError> {
    let bytes = axum::body::to_bytes(request.into_body(), MAX_BODY)
        .await
        .map_err(|_| ApiError::TooLarge)?;
    // serde would also take an array of the fields in order.
    if bytes.trim_ascii_start().first() != Some(&b'{') {
        return Err(ApiError::BadRequest);
    }
    serde_json::from_slice(&bytes).map_err(|_| ApiError::BadRequest)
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
        "paired": api.live().paired,
        // The key's public id and name, once pairing (#24) stores them.
        "key": null,
        "capabilities": {
            "backlight": caps.is_some_and(|c| c.brightness),
            // `false` on every box while `PUT screen` refuses `off`, so the
            // page shows no button that can only fail. #19 reports the backend.
            "dpms": false,
            "night": true,
            "pin": false,
            "host": false,
            "network": false,
            "updates": false,
        },
    });
    reply(StatusCode::OK, &body)
}

#[derive(Debug, Clone, Copy, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Power {
    On,
    Off,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ScreenBody {
    state: Power,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct BacklightBody {
    percent: u8,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct NightBody {
    mode: NightMode,
}

fn screen_json(on: bool) -> serde_json::Value {
    json!({ "state": if on { "on" } else { "off" } })
}

impl LocalApi {
    /// The answer for a screen state just read back, which also goes to the
    /// event streams.
    fn screen_reply(&self, on: bool) -> Response {
        self.update(|live| live.screen = Some(on));
        reply(StatusCode::OK, &screen_json(on))
    }
}

async fn screen(State(api): State<LocalApi>) -> Result<Response, ApiError> {
    let on = api.display(|s| s.is_on()).await?;
    Ok(api.screen_reply(on))
}

/// Turns the screen on. `off` is refused before the display is touched:
/// nothing in the helper wakes a blanked screen on a touch or a key until
/// #19, and the page must not be able to darken it for good (FS-SR-14).
/// #19 lifts the refusal in the change that adds the wake.
async fn set_screen(State(api): State<LocalApi>, request: Request) -> Result<Response, ApiError> {
    match body::<ScreenBody>(request).await?.state {
        Power::Off => Err(ApiError::ScreenOffRefused),
        Power::On => {
            let done = api.display(|s| s.set_on(true).and_then(|()| s.is_on()));
            Ok(api.screen_reply(done.await?))
        }
    }
}

fn backlight_reply(percent: u8) -> Response {
    let body = json!({ "percent": percent, "min": BACKLIGHT_FLOOR });
    reply(StatusCode::OK, &body)
}

async fn backlight(State(api): State<LocalApi>) -> Result<Response, ApiError> {
    api.display(|s| s.brightness()).await.map(backlight_reply)
}

async fn set_backlight(
    State(api): State<LocalApi>,
    request: Request,
) -> Result<Response, ApiError> {
    let percent = body::<BacklightBody>(request).await?.percent;
    if percent > 100 {
        return Err(ApiError::BadRequest);
    }
    let percent = percent.max(BACKLIGHT_FLOOR);
    let done = api.display(move |s| s.set_brightness(percent).and_then(|()| s.brightness()));
    done.await.map(backlight_reply)
}

/// Night is active when the page turned it on. `auto` stays inactive until
/// the schedule exists (#20).
fn night_json(mode: NightMode) -> serde_json::Value {
    json!({ "mode": mode, "active": mode == NightMode::On })
}

async fn night(State(api): State<LocalApi>) -> Response {
    reply(StatusCode::OK, &night_json(api.live().night))
}

async fn set_night(State(api): State<LocalApi>, request: Request) -> Result<Response, ApiError> {
    let mode = body::<NightBody>(request).await?.mode;
    api.update(|live| live.night = mode);
    Ok(reply(StatusCode::OK, &night_json(mode)))
}

/// What a stream sends when nothing changed for [`HEARTBEAT`].
const BEAT: &str = "event: heartbeat\ndata: {}\n\n";

/// The events that take a stream from `sent` to `now`: each part of the
/// state that differs, in full. With nothing sent yet that is all of it. The
/// data of `screen` and `night` is what their `GET` answers.
fn frames(sent: Option<Live>, now: Live) -> String {
    let mut out = String::new();
    let mut event = |name: &str, data: &serde_json::Value| {
        let _ = write!(out, "event: {name}\ndata: {data}\n\n");
    };
    // An unknown screen state (no backend, or not read yet) is not an event.
    if let Some(on) = now.screen
        && sent.and_then(|s| s.screen) != Some(on)
    {
        event("screen", &screen_json(on));
    }
    if sent.map(|s| s.night) != Some(now.night) {
        event("night", &night_json(now.night));
    }
    if sent.map(|s| s.paired) != Some(now.paired) {
        event("paired", &json!({ "paired": now.paired }));
    }
    out
}

/// One open event stream. It holds its slot until the connection goes away.
#[derive(Debug)]
struct Events {
    live: watch::Receiver<Live>,
    sent: Option<Live>,
    beat: Interval,
    _slot: OwnedSemaphorePermit,
}

impl Events {
    /// The next piece of the body: what changed, or a heartbeat when nothing
    /// did for a while. It ends only when the helper stops.
    async fn next(mut self) -> Option<(io::Result<String>, Self)> {
        loop {
            let now = *self.live.borrow_and_update();
            let changed = frames(self.sent, now);
            self.sent = Some(now);
            if !changed.is_empty() {
                self.beat.reset();
                return Some((Ok(changed), self));
            }
            tokio::select! {
                more = self.live.changed() => more.ok()?,
                _ = self.beat.tick() => return Some((Ok(BEAT.to_owned()), self)),
            }
        }
    }
}

/// `GET events`: the local state as server-sent events, first all of it and
/// then each change. Read-only, and bounded: [`MAX_STREAMS`] at once, and a
/// stream keeps the latest state, not a queue (FS-SR-11).
async fn events(State(api): State<LocalApi>) -> Result<Response, ApiError> {
    let slot = Arc::clone(&api.0.streams).try_acquire_owned();
    let slot = slot.map_err(|_| ApiError::TooManyStreams)?;
    // So the first events can say whether the screen is on. Read once: later
    // changes come from `GET` and `PUT screen`. No backend or a busy one
    // means no `screen` event yet.
    if api.live().screen.is_none()
        && let Ok(on) = api.display(|s| s.is_on()).await
    {
        api.update(|live| live.screen = Some(on));
    }
    let every = api.0.heartbeat;
    let events = Events {
        live: api.0.live.subscribe(),
        sent: None,
        beat: interval_at(Instant::now() + every, every),
        _slot: slot,
    };
    let body = Body::from_stream(futures_util::stream::unfold(events, Events::next));
    Ok(([(header::CONTENT_TYPE, "text/event-stream")], body).into_response())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::display::{Capabilities, MockScreen};
    use crate::key::KeySource;
    use std::os::unix::fs::PermissionsExt as _;
    use std::sync::{Mutex, PoisonError, mpsc};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::sync::mpsc::{UnboundedSender, unbounded_channel};

    const TEST_KEY: &str = "fsk_local_api_test_key_81c3e07a";
    const V1: &str = "/_ferroscreen/v1";
    const AUTO: &str = r#"200 {"active":false,"mode":"auto"}"#;
    const ON: &str = r#"200 {"active":true,"mode":"on"}"#;
    #[rustfmt::skip]
    const ALL: [ApiError; 10] = [
        ApiError::OriginRequired, ApiError::HeaderRequired, ApiError::BadRequest,
        ApiError::TooLarge, ApiError::NotFound, ApiError::NotAvailable,
        ApiError::ScreenOffRefused, ApiError::Busy, ApiError::TooManyStreams, ApiError::Backend,
    ];
    const NIGHT_AUTO: &str = r#"event: night|data: {"active":false,"mode":"auto"}"#;
    const UNPAIRED: &str = r#"event: paired|data: {"paired":false}"#;
    const SCREEN_OFF: &str = r#"{"state":"off"}"#;
    const SCREEN_ON: &str = r#"{"state":"on"}"#;
    const REFUSED: &str = "403 screen_off_refused";

    fn config(extra: &str) -> Config {
        let src = format!("upstream = \"http://spot.example:8080\"\n{extra}");
        crate::config::parse(&src).unwrap_or_else(|e| panic!("{e:?}"))
    }

    /// The whole listener (gate included) on a free port.
    async fn start(config: &Config, screen: Option<Arc<dyn Screen>>) -> (SocketAddr, LocalApi) {
        start_beating(config, screen, HEARTBEAT).await
    }

    /// [`start`] with the event streams' heartbeat every `beat`.
    async fn start_beating(
        config: &Config,
        screen: Option<Arc<dyn Screen>>,
        beat: Duration,
    ) -> (SocketAddr, LocalApi) {
        let any = "127.0.0.1:0".parse().unwrap_or_else(|e| panic!("{e}"));
        let listener = crate::bind(any).await.unwrap_or_else(|e| panic!("{e}"));
        let addr = listener.local_addr().unwrap_or_else(|e| panic!("{e}"));
        let api = LocalApi::beating(addr, config, false, screen, beat);
        let key = KeySource::File("/nonexistent".into());
        let limits = crate::proxy::Limits::default();
        let proxy = crate::proxy::Proxy::new(&config.upstream, None, key, limits);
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
                "{{{caps},\"host\":false,\"network\":false,\"night\":true,\"pin\":false,\"updates\":false}}"
            );
            let rest = "\"screen_name\":\"Shack \\\"A\\\"\",\"source\":\"ferroscreen\"";
            let version = env!("CARGO_PKG_VERSION");
            format!(
                "200 {{\"capabilities\":{caps},\"key\":null,\"paired\":{paired},{rest},\"version\":\"{version}\"}}"
            )
        };
        // `dpms` is `false` whatever the backend can do, until #19.
        let lit = r#""backlight":true,"dpms":false"#;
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
            hdmi.contains(r#"{"backlight":false,"dpms":false,"#),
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
    async fn the_controls_follow_the_requests() {
        let (addr, mock) = mock(true).await;
        #[rustfmt::skip]
        let steps = [
            ("screen", "", r#"200 {"state":"on"}"#),
            ("screen", SCREEN_ON, r#"200 {"state":"on"}"#),
            ("backlight", "", r#"200 {"min":10,"percent":100}"#),
            ("backlight", r#"{"percent":40}"#, r#"200 {"min":10,"percent":40}"#),
            ("backlight", "", r#"200 {"min":10,"percent":40}"#),
            // The floor: a lower request is raised to it, and the answer says so.
            ("backlight", r#"{"percent":0}"#, r#"200 {"min":10,"percent":10}"#),
            ("backlight", r#"{"percent":9}"#, r#"200 {"min":10,"percent":10}"#),
            ("backlight", r#"{"percent":11}"#, r#"200 {"min":10,"percent":11}"#),
            ("backlight", r#"{"percent":100}"#, r#"200 {"min":10,"percent":100}"#),
            ("night", "", AUTO),
            ("night", r#"{"mode":"on"}"#, ON),
            ("night", "", ON),
            ("night", r#"{"mode":"off"}"#, r#"200 {"active":false,"mode":"off"}"#),
            ("night", r#" { "mode" : "auto" } "#, AUTO),
        ];
        for (name, body, want) in steps {
            assert_eq!(call(addr, name, body).await, want, "{name} {body}");
        }
        assert_eq!(mock.is_on().ok(), Some(true));
        assert_eq!(mock.brightness().ok(), Some(100));
    }

    /// FS-SR-14: until the helper can wake the screen (#19), the page can't
    /// turn it off. It can still read the state and turn it on.
    #[tokio::test]
    async fn the_page_cannot_turn_the_screen_off() {
        let (addr, mock) = mock(true).await;
        assert_eq!(call(addr, "screen", SCREEN_OFF).await, REFUSED);
        assert_eq!(mock.is_on().ok(), Some(true));
        assert_eq!(call(addr, "screen", "").await, r#"200 {"state":"on"}"#);
        // The change rule comes first, and the refusal has the usual fields.
        let path = format!("{V1}/screen");
        let bare = raw(addr, "PUT", &path, "", SCREEN_OFF).await;
        assert_eq!(outcome(&bare), "403 origin_required");
        let full = raw(addr, "PUT", &path, &own(addr), SCREEN_OFF).await;
        assert!(full.contains(r#""source":"ferroscreen""#), "{full}");
        assert!(full.contains("cache-control: no-store"), "{full}");
        assert_eq!(mock.is_on().ok(), Some(true));
        // A screen that is off some other way (`ferroscreend --screen off`)
        // reads as off, and the page can turn it on.
        assert!(mock.set_on(false).is_ok());
        assert_eq!(call(addr, "screen", "").await, r#"200 {"state":"off"}"#);
        assert_eq!(call(addr, "screen", SCREEN_OFF).await, REFUSED);
        assert_eq!(
            call(addr, "screen", SCREEN_ON).await,
            r#"200 {"state":"on"}"#
        );
        assert_eq!(mock.is_on().ok(), Some(true));
    }

    #[tokio::test]
    async fn bad_values_change_nothing() {
        let (addr, mock) = mock(true).await;
        assert!(
            call(addr, "backlight", r#"{"percent":55}"#)
                .await
                .starts_with("200")
        );
        #[rustfmt::skip]
        let bad = [
            ("screen", r#"{"state":"dim"}"#), ("screen", r#"{"state":"OFF"}"#),
            ("screen", r#"{"state":false}"#), ("screen", "{}"), ("screen", r#"["off"]"#),
            ("screen", r#"{"state":"off","for":9}"#),
            ("backlight", r#"{"percent":101}"#), ("backlight", r#"{"percent":255}"#),
            ("backlight", r#"{"percent":256}"#), ("backlight", r#"{"percent":-1}"#),
            ("backlight", r#"{"percent":40.5}"#), ("backlight", r#"{"percent":"40"}"#),
            ("backlight", r#"{"percent":null}"#), ("backlight", "[40]"), ("backlight", "40"),
            ("backlight", r#"{"percent":40,"percent":41}"#),
            ("night", r#"{"mode":"dusk"}"#), ("night", r#"{"mode":"ON"}"#),
            ("night", r#"{"mode":1}"#), ("night", r#"{"mode":null}"#), ("night", "{}"),
            ("night", "on"), ("night", r#""on""#), ("night", r#"["on"]"#),
            ("night", r#"{"mode":"on","until":"07:00"}"#), ("night", r#"{"mode":"on"}{}"#),
            ("night", r#"{"mode":"on","mode":"off"}"#), ("night", r#"{"mode":"on""#),
        ];
        for (name, body) in bad {
            assert_eq!(
                call(addr, name, body).await,
                "400 bad_request",
                "{name} {body}"
            );
        }
        // A `PUT` with no body at all.
        let empty = raw(addr, "PUT", &format!("{V1}/night"), &own(addr), "").await;
        assert_eq!(outcome(&empty), "400 bad_request");
        assert_eq!(mock.is_on().ok(), Some(true));
        assert_eq!(mock.brightness().ok(), Some(55));
        assert_eq!(call(addr, "night", "").await, AUTO);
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
            for (method, name) in [("PUT", "night"), ("POST", "night"), ("DELETE", "info")] {
                let got = raw(addr, method, &format!("{V1}/{name}"), headers, on).await;
                assert_eq!(outcome(&got), *want, "{method} {name} {headers}");
            }
        }
        assert_eq!(call(addr, "night", "").await, AUTO);
        // With both, only `PUT` is a change the API has.
        let ok = format!("{origin}{flag}Sec-Fetch-Site: same-origin\r\n");
        let post = raw(addr, "POST", &format!("{V1}/night"), &ok, on).await;
        assert!(post.starts_with("HTTP/1.1 405"), "{post}");
        let put = raw(addr, "PUT", &format!("{V1}/night"), &ok, on).await;
        assert_eq!(outcome(&put), ON);
        // Reading needs neither, and a page load from elsewhere may read.
        let nav = format!("{other}Sec-Fetch-Mode: navigate\r\nSec-Fetch-Dest: document\r\n");
        let read = raw(addr, "GET", &format!("{V1}/night"), &nav, "").await;
        assert_eq!(outcome(&read), ON);
    }

    #[tokio::test]
    async fn the_body_is_bounded() {
        let (addr, _mock) = mock(true).await;
        let padded = |len: usize| format!("{:<len$}", r#"{"mode":"on"}"#);
        assert_eq!(padded(MAX_BODY).len(), MAX_BODY);
        assert_eq!(
            call(addr, "night", &padded(MAX_BODY + 1)).await,
            "413 too_large"
        );
        assert_eq!(call(addr, "night", "").await, AUTO);
        assert_eq!(call(addr, "night", &padded(MAX_BODY)).await, ON);
    }

    /// FS-SR-13 and 15: no host, network, update, PIN, pairing, key or
    /// upstream route, and the prefix never falls through to the proxy.
    #[tokio::test]
    async fn nothing_else_lives_under_the_prefix() {
        let (addr, _mock) = mock(true).await;
        #[rustfmt::skip]
        let paths = [
            "", "/", "/v1", "/v1/", "/v1/pin", "/v1/host", "/v1/host/restart", "/v1/network",
            "/v1/updates", "/v1/pair", "/v1/key", "/v1/upstream", "/v1/config", "/v1/info/",
            "/v1/info/key", "/v1/night/", "/v2/info", "/healthz", "/api/v1/status",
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

    #[tokio::test]
    async fn a_box_without_the_backend_has_no_such_control() {
        let (none, _) = start(&config(""), None).await;
        let (hdmi, _) = mock(false).await;
        let dim = r#"{"percent":40}"#;
        #[rustfmt::skip]
        let cases = [
            (none, "screen", ""), (none, "screen", SCREEN_ON), (none, "backlight", ""),
            (none, "backlight", dim), (hdmi, "backlight", ""), (hdmi, "backlight", dim),
        ];
        for (addr, name, body) in cases {
            assert_eq!(
                call(addr, name, body).await,
                "404 not_available",
                "{name} {body}"
            );
        }
        assert_eq!(
            call(hdmi, "screen", SCREEN_ON).await,
            r#"200 {"state":"on"}"#
        );
        // `off` is refused before the backend is asked, so on every box.
        for addr in [none, hdmi] {
            assert_eq!(call(addr, "screen", SCREEN_OFF).await, REFUSED);
        }
        assert_eq!(call(none, "night", r#"{"mode":"on"}"#).await, ON);
    }

    /// A screen whose `set_on` waits for the test and whose backlight fails.
    #[derive(Debug)]
    struct Stuck {
        entered: UnboundedSender<()>,
        release: Mutex<mpsc::Receiver<()>>,
    }

    #[rustfmt::skip]
    impl Screen for Stuck {
        fn describe(&self) -> String { "stuck".into() }
        fn capabilities(&self) -> Capabilities { Capabilities { brightness: true, power: true } }
        fn brightness(&self) -> io::Result<u8> { Err(io::Error::other("backlight `panel-name` broke")) }
        fn set_brightness(&self, _: u8) -> io::Result<()> { self.brightness().map(drop) }
        fn is_on(&self) -> io::Result<bool> { Ok(true) }
        fn set_on(&self, _: bool) -> io::Result<()> {
            let _ = self.entered.send(());
            let release = self.release.lock().unwrap_or_else(PoisonError::into_inner);
            release.recv().map_err(io::Error::other)
        }
    }

    #[tokio::test]
    async fn one_display_call_at_a_time_and_a_failure_names_nothing() {
        let (entered, mut waiting) = unbounded_channel();
        let (release, held) = mpsc::channel();
        let held = Mutex::new(held);
        let stuck: Arc<dyn Screen> = Arc::new(Stuck {
            entered,
            release: held,
        });
        assert!(stuck.describe() == "stuck" && stuck.capabilities().power);
        let (addr, _) = start(&config(""), Some(stuck)).await;
        let on = SCREEN_ON;
        let first = tokio::spawn(async move { call(addr, "screen", on).await });
        assert_eq!(waiting.recv().await, Some(()));
        // FS-SR-11: while one call runs, the next is refused, not queued.
        for (name, body) in [("screen", ""), ("screen", on), ("backlight", "")] {
            assert_eq!(call(addr, name, body).await, "503 busy", "{name} {body}");
        }
        // The refusal of `off` takes no display call, so it isn't `busy`.
        assert_eq!(call(addr, "screen", SCREEN_OFF).await, REFUSED);
        assert_eq!(call(addr, "night", "").await, AUTO);
        assert!(release.send(()).is_ok());
        assert_eq!(first.await.ok().as_deref(), Some(r#"200 {"state":"on"}"#));

        for (method, headers, body) in [("GET", "", ""), ("PUT", &*own(addr), r#"{"percent":40}"#)]
        {
            let got = raw(addr, method, &format!("{V1}/backlight"), headers, body).await;
            assert_eq!(outcome(&got), "500 backend_failed");
            assert!(!got.contains("panel-name"), "{got}");
        }
        // The other end of the channel is gone: the call fails, the permit returns.
        drop(release);
        assert_eq!(call(addr, "screen", on).await, "500 backend_failed");
        assert_eq!(call(addr, "screen", "").await, r#"200 {"state":"on"}"#);
    }

    /// An open `GET events`, read piece by piece.
    struct Stream {
        socket: tokio::net::TcpStream,
        seen: String,
    }

    impl Stream {
        /// Sends the request and reads the answer's head, which it returns.
        async fn open(addr: SocketAddr) -> (Self, String) {
            let socket = tokio::net::TcpStream::connect(addr).await;
            let mut socket = socket.unwrap_or_else(|e| panic!("{e}"));
            let request = format!("GET {V1}/events HTTP/1.1\r\nHost: {addr}\r\n\r\n");
            let sent = socket.write_all(request.as_bytes()).await;
            sent.unwrap_or_else(|e| panic!("{e}"));
            let seen = String::new();
            let mut stream = Self { socket, seen };
            let head = stream.until("\r\n\r\n").await;
            (stream, head)
        }

        /// Reads until `end` has arrived; what came up to and with it.
        async fn until(&mut self, end: &str) -> String {
            let mut buf = [0_u8; 1024];
            loop {
                if let Some(at) = self.seen.find(end) {
                    let rest = self.seen.split_off(at + end.len());
                    return std::mem::replace(&mut self.seen, rest);
                }
                let read = self.socket.read(&mut buf);
                let read = tokio::time::timeout(Duration::from_secs(10), read).await;
                let n = read.map_or(0, |r| r.unwrap_or(0));
                assert!(n > 0, "the stream ended or stalled after: {}", self.seen);
                self.seen += &String::from_utf8_lossy(&buf[..n]);
            }
        }

        /// The events up to and with the next `last` one, as
        /// `event: name|data: json`, without the chunk framing.
        async fn events(&mut self, last: &str) -> Vec<String> {
            let text =
                self.until(&format!("event: {last}\ndata: ")).await + &self.until("\n\n").await;
            let lines = text.lines().filter(|l| l.contains(": "));
            let lines: Vec<&str> = lines.collect();
            lines.chunks(2).map(|pair| pair.join("|")).collect()
        }
    }

    #[tokio::test]
    async fn events_open_with_the_state_and_then_send_each_change() {
        let (addr, api) = start(&config(""), Some(Arc::new(MockScreen::new(true)))).await;
        let mock = api.0.screen.clone().unwrap_or_else(|| panic!("no screen"));
        let (mut stream, head) = Stream::open(addr).await;
        assert!(head.starts_with("HTTP/1.1 200"), "{head}");
        assert!(
            head.contains("content-type: text/event-stream\r\n"),
            "{head}"
        );
        assert!(head.contains("cache-control: no-store\r\n"), "{head}");
        let screen_on = r#"event: screen|data: {"state":"on"}"#;
        assert_eq!(
            stream.events("paired").await,
            [screen_on, NIGHT_AUTO, UNPAIRED]
        );

        assert_eq!(call(addr, "night", r#"{"mode":"on"}"#).await, ON);
        let night_on = r#"event: night|data: {"active":true,"mode":"on"}"#;
        assert_eq!(stream.events("night").await, [night_on]);
        // The same value again is no event: the next one is the pairing.
        assert_eq!(call(addr, "night", r#"{"mode":"on"}"#).await, ON);
        api.set_paired(true);
        let paired = r#"event: paired|data: {"paired":true}"#;
        assert_eq!(stream.events("paired").await, [paired]);
        // A screen turned off outside the helper shows once it is read.
        assert!(mock.set_on(false).is_ok());
        assert_eq!(call(addr, "screen", "").await, r#"200 {"state":"off"}"#);
        let screen_off = r#"event: screen|data: {"state":"off"}"#;
        assert_eq!(stream.events("screen").await, [screen_off]);
        assert_eq!(
            call(addr, "screen", SCREEN_ON).await,
            r#"200 {"state":"on"}"#
        );
        assert_eq!(stream.events("screen").await, [screen_on]);

        // A second stream opens with the state as it is now.
        let (mut second, _) = Stream::open(addr).await;
        assert_eq!(second.events("paired").await, [screen_on, night_on, paired]);
        // Reading only: there is nothing to change here.
        let put = raw(addr, "PUT", &format!("{V1}/events"), &own(addr), "{}").await;
        assert!(put.starts_with("HTTP/1.1 405"), "{put}");
        // A box with no display backend has no `screen` event.
        let (none, _) = start(&config(""), None).await;
        let (mut none, _) = Stream::open(none).await;
        assert_eq!(none.events("paired").await, [NIGHT_AUTO, UNPAIRED]);
    }

    #[tokio::test]
    async fn a_quiet_stream_sends_heartbeats() {
        let beat = Duration::from_millis(40);
        let (addr, api) = start_beating(&config(""), None, beat).await;
        let (mut stream, _) = Stream::open(addr).await;
        let beat = "event: heartbeat|data: {}";
        assert_eq!(
            stream.events("heartbeat").await,
            [NIGHT_AUTO, UNPAIRED, beat]
        );
        assert_eq!(stream.events("heartbeat").await, [beat]);
        api.set_paired(true);
        let got = stream.events("paired").await;
        assert_eq!(
            got.last().map(String::as_str),
            Some(r#"event: paired|data: {"paired":true}"#)
        );
    }

    /// FS-SR-11: the open streams are bounded, and a slot comes back when
    /// its connection closes.
    #[tokio::test]
    async fn the_event_streams_are_bounded() {
        let beat = Duration::from_millis(40);
        let (addr, _) = start_beating(&config(""), None, beat).await;
        let mut open = Vec::new();
        for _ in 0..MAX_STREAMS {
            let (stream, head) = Stream::open(addr).await;
            assert!(head.starts_with("HTTP/1.1 200"), "{head}");
            open.push(stream);
        }
        for _ in 0..2 {
            assert_eq!(call(addr, "events", "").await, "503 too_many_streams");
        }
        // Only the streams are full: the rest of the API still answers.
        assert_eq!(call(addr, "night", "").await, AUTO);
        open.pop();
        let again = async {
            loop {
                let (stream, head) = Stream::open(addr).await;
                if head.starts_with("HTTP/1.1 200") {
                    return stream;
                }
                tokio::time::sleep(beat).await;
            }
        };
        let again = tokio::time::timeout(Duration::from_secs(10), again).await;
        assert!(again.is_ok(), "the closed stream's slot never came back");
        assert_eq!(call(addr, "events", "").await, "503 too_many_streams");
    }

    /// A stream holds the latest state, not a list of changes: what happened
    /// while it wasn't read comes out as one event per part that differs.
    #[test]
    fn a_stream_sends_what_differs_and_queues_nothing() {
        let was = Live {
            screen: None,
            night: NightMode::Auto,
            paired: false,
        };
        assert_eq!(frames(Some(was), was), "");
        let now = Live {
            screen: Some(false),
            night: NightMode::Off,
            paired: false,
        };
        let want = "event: screen\ndata: {\"state\":\"off\"}\n\n\
                    event: night\ndata: {\"active\":false,\"mode\":\"off\"}\n\n";
        assert_eq!(frames(Some(was), now), want);
        assert_eq!(
            frames(
                Some(now),
                Live {
                    screen: None,
                    ..now
                }
            ),
            ""
        );
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build();
        let rt = rt.unwrap_or_else(|e| panic!("{e}"));
        let _in_rt = rt.enter();
        let (tx, live) = watch::channel(was);
        let slot = Arc::new(Semaphore::new(1)).try_acquire_owned();
        let slot = slot.unwrap_or_else(|e| panic!("{e}"));
        let beat = interval_at(Instant::now() + HEARTBEAT, HEARTBEAT);
        let events = Events {
            live,
            sent: Some(was),
            beat,
            _slot: slot,
        };
        // Many changes before the stream is read: one piece, the last state.
        for night in [NightMode::On, NightMode::Auto, NightMode::Off] {
            tx.send_modify(|live| live.night = night);
        }
        let (piece, events) = rt
            .block_on(events.next())
            .unwrap_or_else(|| panic!("ended"));
        assert_eq!(
            piece.ok().as_deref(),
            Some("event: night\ndata: {\"active\":false,\"mode\":\"off\"}\n\n")
        );
        // The stream ends when the helper's state is gone.
        drop(tx);
        assert!(rt.block_on(events.next()).is_none());
    }

    #[test]
    fn the_contract_doc_lists_every_error_and_limit() {
        let doc = include_str!("../../../docs/local-api.md");
        for e in ALL {
            let status = e.status().as_u16();
            let row = format!("| `{status}` | `{}` | {} |", e.code(), e.message());
            assert!(doc.contains(&row), "docs/local-api.md lacks: {row}");
        }
        let floor = format!("below {BACKLIGHT_FLOOR} is raised to {BACKLIGHT_FLOOR}");
        let needles = [
            "`X-FerroScreen: 1`".to_owned(),
            format!("{MAX_BODY} bytes"),
            floor,
            format!("at most {MAX_STREAMS} at once"),
            format!("every {} s", HEARTBEAT.as_secs()),
        ];
        for needle in needles {
            assert!(doc.contains(&needle), "docs/local-api.md lacks: {needle}");
        }
        // FerroSpot serves its page with `200` outside `/api`: the page
        // detects the helper by `source`, never by a `404`.
        assert!(doc.contains(r#""source": "ferroscreen""#));
        assert!(!doc.contains("FerroSpot answers `404`"));
        assert!(!doc.contains("\"upstream\""));
        assert!(HEADER.eq_ignore_ascii_case("X-FerroScreen"));
    }
}
