// SPDX-License-Identifier: GPL-3.0-or-later
//! `ferroscreend`: the loopback helper between the screen's kiosk browser and
//! `FerroSpot` (#9). It loads the config, binds the loopback listener, and
//! forwards what passes the request gate to `FerroSpot` (#10).

pub mod config;
pub mod conn;
pub mod display;
pub mod fallback;
pub mod gate;
pub mod key;
pub mod local_api;
pub mod proxy;
pub mod tls;

use std::ffi::OsString;
use std::fmt::Write as _;
use std::future::{Future, IntoFuture as _};
use std::io;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use axum::Router;
use axum::routing::get;
use axum::serve::ListenerExt as _;
use tokio::net::TcpListener;

use crate::config::Config;
use crate::display::Screen;
use crate::key::KeySource;
use crate::local_api::LocalApi;
use crate::proxy::{Limits, Proxy};

/// Where display backends are looked for: the backlight class dir, and
/// `PATH` for `wlopm`. Tests point both at fakes.
#[derive(Debug, Clone)]
pub struct DisplayHost {
    pub sysfs: PathBuf,
    pub path_var: Option<OsString>,
}

impl DisplayHost {
    #[must_use]
    pub fn system() -> Self {
        Self {
            sysfs: display::SYSFS_BACKLIGHT.into(),
            path_var: std::env::var_os("PATH"),
        }
    }

    pub fn select(&self, config: &Config) -> io::Result<Option<Box<dyn Screen>>> {
        display::select(
            config.backlight_device.as_deref(),
            config.output.as_deref(),
            &self.sysfs,
            self.path_var.as_deref(),
        )
    }

    /// The backend and its state, or why there is none. Never fatal: the
    /// screen works without brightness control (FS-FR-9 hides it).
    #[must_use]
    pub fn report(&self, config: &Config) -> String {
        match self.select(config) {
            Ok(Some(s)) => format!("{} ({})", s.describe(), display::state(s.as_ref())),
            Ok(None) => "none (no backlight and no wlopm)".into(),
            Err(e) => format!("unavailable ({e})"),
        }
    }
}

/// A one-shot display change from the command line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DisplayAction {
    Brightness(u8),
    Power(bool),
}

fn load_or_report(path: &Path, out: &mut String) -> Option<Config> {
    config::load(path)
        .map_err(|errors| {
            for e in errors {
                let _ = writeln!(out, "error: {e}");
            }
        })
        .ok()
}

/// Applies `action` to the selected backend: the report and whether it
/// worked.
#[must_use]
pub fn display_action(path: &Path, host: &DisplayHost, action: DisplayAction) -> (String, bool) {
    let mut out = String::new();
    let Some(config) = load_or_report(path, &mut out) else {
        return (out, false);
    };
    let screen = match host.select(&config) {
        Ok(Some(s)) => s,
        Ok(None) => return ("error: no backlight and no wlopm\n".into(), false),
        Err(e) => return (format!("error: {e}\n"), false),
    };
    let done = match action {
        DisplayAction::Brightness(p) => screen.set_brightness(p),
        DisplayAction::Power(on) => screen.set_on(on),
    };
    match done {
        Ok(()) => {
            let state = display::state(screen.as_ref());
            (format!("{}: {state}\n", screen.describe()), true)
        }
        Err(e) => (format!("error: {}: {e}\n", screen.describe()), false),
    }
}

/// Log filter variable, e.g. `FERROSCREEN_LOG=debug`.
pub const LOG_ENV: &str = "FERROSCREEN_LOG";

/// Sets up structured logs on stderr. Under systemd (`JOURNAL_STREAM` set)
/// journald adds the timestamp, so the line leaves it out.
///
/// Nothing in this crate logs request headers, the key or the PIN (FS-NFR-9);
/// `tests/cli.rs` checks a full run's output for the test key.
pub fn init_logging() {
    let filter = tracing_subscriber::EnvFilter::try_from_env(LOG_ENV)
        .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info"));
    let fmt = tracing_subscriber::fmt()
        .with_env_filter(filter)
        .with_writer(io::stderr)
        .with_ansi(false)
        .with_target(false);
    if std::env::var_os("JOURNAL_STREAM").is_some() {
        fmt.without_time().init();
    } else {
        fmt.init();
    }
}

/// The `--check-config` report and whether everything is usable.
#[must_use]
pub fn check_config(
    path: &Path,
    credentials_dir: Option<&Path>,
    host: &DisplayHost,
) -> (String, bool) {
    let mut out = format!("config: {}\n", path.display());
    let Some(config) = load_or_report(path, &mut out) else {
        return (out, false);
    };
    let (source, state) = KeySource::select(&config.key_file, credentials_dir).describe();
    let _ = writeln!(out, "upstream: {}", config.upstream);
    let _ = writeln!(out, "listen: {}", config.listen);
    let name = config.screen_name.as_deref().unwrap_or("(not set)");
    let _ = writeln!(out, "screen_name: {name}");
    let _ = writeln!(out, "display: {}", host.report(&config));
    let trust = tls::Trust::for_upstream(&config.upstream, config.upstream_ca_file.as_deref());
    let trusted = trust.as_ref().is_none_or(Result::is_ok);
    if let Some(trust) = trust {
        let roots = trust.map_or_else(|e| e, |t| t.summary().to_owned());
        let _ = writeln!(out, "tls: {roots}");
    }
    let ok = state.is_ok();
    let state = state.map_or_else(|e| e, str::to_owned);
    let _ = writeln!(out, "key: {source} ({state})");
    if !ok {
        out.push_str("error: the key can't be used\n");
    }
    if !trusted {
        out.push_str("error: the https upstream's certificate can't be checked\n");
    }
    if ok && trusted {
        out.push_str("ok\n");
    }
    (out, ok && trusted)
}

/// Binds the listener, refusing any non-loopback address even if a caller
/// skipped config validation (FS-NFR-16).
pub async fn bind(addr: SocketAddr) -> io::Result<TcpListener> {
    if !addr.ip().is_loopback() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            format!("refusing to listen on {addr}: loopback only"),
        ));
    }
    TcpListener::bind(addr).await
}

/// The routes on the proxy origin, all behind the request gate (FS-SR-7, 8,
/// 10): a health check and the local API (#11). Whatever else passes the
/// gate is forwarded to the upstream.
pub fn router(local: LocalApi, proxy: Arc<Proxy>) -> Router {
    let own = local.own();
    let forward = proxy::Forward {
        proxy,
        local: local.clone(),
    };
    Router::new()
        .route("/healthz", get(|| async { "ok\n" }))
        .fallback(proxy::forward)
        .with_state(forward)
        .merge(local_api::routes(local))
        .layer(axum::middleware::from_fn_with_state(own, gate::layer))
}

/// How long open requests get to finish after `shutdown`. An event stream
/// never ends by itself, so without this a stop would wait on it for good.
pub const SHUTDOWN_GRACE: Duration = Duration::from_secs(1);

/// Serves until `shutdown` resolves, then for at most [`SHUTDOWN_GRACE`].
/// `local` must be made for the listener's bound address.
pub async fn serve(
    listener: TcpListener,
    local: LocalApi,
    proxy: Arc<Proxy>,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> io::Result<()> {
    if local.own() != listener.local_addr()? {
        let msg = "the local API was made for another address";
        return Err(io::Error::new(io::ErrorKind::InvalidInput, msg));
    }
    let limits = proxy.limits();
    let listener = conn::Bounded::new(listener, limits.connections, limits.quiet);
    // axum offers the peer address for a `TapIo` listener, so this one is
    // tapped with nothing to do.
    let listener = listener.tap_io(|_: &mut conn::Conn| {});
    // The gate needs the peer address, so the service is made per connection.
    let app = router(local, proxy);
    let app = app.into_make_service_with_connect_info::<SocketAddr>();
    let (stopping, stopped) = tokio::sync::oneshot::channel::<()>();
    let server = axum::serve(listener, app).with_graceful_shutdown(async move {
        shutdown.await;
        let _ = stopping.send(());
    });
    let grace = async {
        let _ = stopped.await;
        tokio::time::sleep(SHUTDOWN_GRACE).await;
    };
    tokio::select! {
        done = server.into_future() => done,
        () = grace => Ok(()),
    }
}

/// Runs the daemon with a validated config until SIGTERM or SIGINT.
pub async fn run(
    config: Config,
    credentials_dir: Option<&Path>,
    host: &DisplayHost,
) -> io::Result<()> {
    let (source, state) = KeySource::select(&config.key_file, credentials_dir).describe();
    // A key others can read, or one that can't be read, stops the start
    // (FS-SR-1); `--check-config` in `ExecStartPre` says the same.
    let state = state.map_err(|why| {
        io::Error::other(format!("the screen key can't be used: {source}: {why}"))
    })?;
    let paired = state == "ok";
    let msg = format!(
        "config loaded upstream={} key_source=\"{source}\" key={state}",
        config.upstream
    );
    tracing::info!("{msg}");
    let msg = format!("display backend=\"{}\"", host.report(&config));
    tracing::info!("{msg}");
    let key = KeySource::select(&config.key_file, credentials_dir);
    let ca_file = config.upstream_ca_file.as_deref();
    let proxy = Proxy::new(&config.upstream, ca_file, key, Limits::default());
    match proxy.trust() {
        Some(Ok(roots)) => {
            let msg = format!("https upstream checked against {roots}");
            tracing::info!("{msg}");
        }
        // The helper still starts, for its own pages; requests get 502.
        Some(Err(why)) => {
            let msg = format!("the https upstream can't be reached, nothing is sent: {why}");
            tracing::error!("{msg}");
        }
        None => {}
    }
    let listener = bind(config.listen).await?;
    let own = listener.local_addr()?;
    let msg = format!("listening addr={own}");
    tracing::info!("{msg}");
    // A broken backend was reported above; the screen runs without one.
    let screen = host.select(&config).ok().flatten().map(Arc::from);
    let local = LocalApi::new(own, &config, paired, screen);
    serve(listener, local, proxy, shutdown_signal()).await?;
    tracing::info!("stopped");
    Ok(())
}

async fn shutdown_signal() {
    use tokio::signal::unix::{SignalKind, signal};
    match (
        signal(SignalKind::terminate()),
        signal(SignalKind::interrupt()),
    ) {
        (Ok(mut term), Ok(mut int)) => {
            tokio::select! {
                _ = term.recv() => {}
                _ = int.recv() => {}
            }
        }
        _ => std::future::pending().await,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    /// A local API with no display backend, for a listener on `own`.
    fn local(own: SocketAddr) -> LocalApi {
        let config = config::parse("upstream = \"http://a\"\n").unwrap_or_else(|e| panic!("{e:?}"));
        LocalApi::new(own, &config, false, None)
    }

    async fn get(addr: SocketAddr, path: &str) -> String {
        send(addr, &format!("GET {path}"), &format!("Host: {addr}")).await
    }

    /// One raw request, so the path and headers arrive exactly as written.
    async fn send(addr: SocketAddr, line: &str, headers: &str) -> String {
        let mut s = tokio::net::TcpStream::connect(addr)
            .await
            .unwrap_or_else(|e| panic!("{e}"));
        let req = format!("{line} HTTP/1.1\r\n{headers}\r\nConnection: close\r\n\r\n");
        s.write_all(req.as_bytes())
            .await
            .unwrap_or_else(|e| panic!("{e}"));
        let mut out = String::new();
        s.read_to_string(&mut out)
            .await
            .unwrap_or_else(|e| panic!("{e}"));
        out
    }

    /// A proxy whose upstream is a port nothing listens on: what passes the
    /// gate gets `502 upstream_unreachable`.
    fn dead_proxy() -> Arc<Proxy> {
        let free = std::net::TcpListener::bind("127.0.0.1:0")
            .and_then(|l| l.local_addr())
            .unwrap_or_else(|e| panic!("{e}"));
        let key = KeySource::File("/nonexistent/key".into());
        Proxy::new(&format!("http://{free}"), None, key, Limits::default())
    }

    #[tokio::test]
    async fn serves_healthz_itself_and_forwards_the_rest() {
        let listener = bind("127.0.0.1:0".parse().unwrap_or_else(|e| panic!("{e}")))
            .await
            .unwrap_or_else(|e| panic!("{e}"));
        let addr = listener.local_addr().unwrap_or_else(|e| panic!("{e}"));
        let other = "127.0.0.1:1".parse().unwrap_or_else(|e| panic!("{e}"));
        let wrong = serve(listener, local(other), dead_proxy(), std::future::pending()).await;
        assert_eq!(
            wrong.err().map(|e| e.kind()),
            Some(io::ErrorKind::InvalidInput)
        );
        let listener = bind(addr).await.unwrap_or_else(|e| panic!("{e}"));
        let (tx, rx) = tokio::sync::oneshot::channel::<()>();
        let server = tokio::spawn(serve(listener, local(addr), dead_proxy(), async {
            let _ = rx.await;
        }));
        let health = get(addr, "/healthz").await;
        assert!(
            health.starts_with("HTTP/1.1 200") && health.ends_with("ok\n"),
            "{health}"
        );
        assert!(
            get(addr, "/api/v1/status")
                .await
                .starts_with("HTTP/1.1 502")
        );
        let _ = tx.send(());
        assert!(server.await.is_ok_and(|r| r.is_ok()));
    }

    /// The gate over a real socket: it is in front of every route and of
    /// forwarding, and a refusal carries the `FerroScreen` body.
    #[tokio::test]
    async fn the_gate_is_in_front_of_everything() {
        let listener = bind("127.0.0.1:0".parse().unwrap_or_else(|e| panic!("{e}")))
            .await
            .unwrap_or_else(|e| panic!("{e}"));
        let addr = listener.local_addr().unwrap_or_else(|e| panic!("{e}"));
        let server = tokio::spawn(serve(
            listener,
            local(addr),
            dead_proxy(),
            std::future::pending(),
        ));
        let host = format!("Host: {addr}");
        let own = format!("{host}\r\nOrigin: http://{addr}\r\nSec-Fetch-Site: same-origin");
        let evil = format!("{host}\r\nOrigin: http://evil.example\r\nSec-Fetch-Site: cross-site");
        let nav = format!("{evil}\r\nSec-Fetch-Mode: navigate\r\nSec-Fetch-Dest: document");
        let (host, own, evil, nav) = (host.as_str(), own.as_str(), evil.as_str(), nav.as_str());
        #[rustfmt::skip]
        let cases = [
            ("GET /healthz", "Host: evil.example", "403 wrong_host"),
            ("GET /nope", "Host: localhost", "403 wrong_host"),
            ("GET /healthz", evil, "403 other_origin"),
            ("POST /api/v1/links/ysf", evil, "403 other_origin"),
            ("GET /healthz", nav, "200"),
            ("PUT /api/v1/config", nav, "403 other_origin"),
            ("PUT /api/v1/config", own, "403 not_on_a_screen"),
            ("POST /api/v1/links/ysf", own, "502 upstream_unreachable"),
            ("GET /api/v1/x/../config", host, "400 path_not_canonical"),
            ("PUT /api/v1//config", host, "400 path_not_canonical"),
            ("PUT /api/v1/%63onfig", host, "400 path_not_canonical"),
            ("GET /healthz/../healthz", host, "400 path_not_canonical"),
            ("PUT /api/v1/config", host, "403 not_on_a_screen"),
            ("PUT /API/v1/config/?x=1", host, "403 not_on_a_screen"),
            ("POST /api/v1/auth/login", host, "403 not_on_a_screen"),
            ("GET /healthz", host, "200"),
            ("GET /api/v1/auth/session", host, "502 upstream_unreachable"),
            ("POST /api/v1/links/ysf", host, "502 upstream_unreachable"),
            ("POST /api/v1/services/mmdvm-host/restart", host, "502 upstream_unreachable"),
        ];
        for (line, headers, want) in cases {
            let got = send(addr, line, headers).await;
            let (status, error) = want.split_once(' ').unwrap_or((want, "-"));
            let start = format!("HTTP/1.1 {status}");
            assert!(got.starts_with(&start), "{line}: {got}");
            let body = format!("{{\"source\":\"ferroscreen\",\"error\":\"{error}\",");
            assert_eq!(got.contains(&body), error != "-", "{line}: {got}");
        }
        server.abort();
    }

    #[tokio::test]
    async fn bind_refuses_non_loopback() {
        for a in ["0.0.0.0:0", "[::]:0"] {
            let e = bind(a.parse().unwrap_or_else(|e| panic!("{e}")))
                .await
                .err();
            assert_eq!(
                e.map(|e| e.kind()),
                Some(io::ErrorKind::PermissionDenied),
                "{a}"
            );
        }
    }

    /// A host with no backlight and an empty `PATH`.
    fn no_display() -> DisplayHost {
        DisplayHost {
            sysfs: "/nonexistent/backlight".into(),
            path_var: None,
        }
    }

    /// A fake backlight `bl` (max 255) and a config file naming `extra`.
    fn display_setup(extra: &str) -> (tempfile::TempDir, PathBuf, DisplayHost) {
        let d = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let dev = d.path().join("sys/bl");
        std::fs::create_dir_all(&dev).unwrap_or_else(|e| panic!("{e}"));
        for (f, v) in [
            ("max_brightness", "255"),
            ("brightness", "0"),
            ("bl_power", "0"),
        ] {
            std::fs::write(dev.join(f), v).unwrap_or_else(|e| panic!("{e}"));
        }
        let cfg = d.path().join("c.toml");
        let key = d.path().join("key");
        let body = format!(
            "upstream = \"http://a\"\nkey_file = \"{}\"\n{extra}",
            key.display()
        );
        std::fs::write(&cfg, body).unwrap_or_else(|e| panic!("{e}"));
        let host = DisplayHost {
            sysfs: d.path().join("sys"),
            path_var: None,
        };
        (d, cfg, host)
    }

    #[test]
    fn display_actions_reach_the_backlight() {
        let (d, cfg, host) = display_setup("");
        let (out, ok) = display_action(&cfg, &host, DisplayAction::Brightness(50));
        assert!(ok, "{out}");
        assert_eq!(out, "sysfs backlight bl (max 255): brightness 50%, on\n");
        let raw = std::fs::read_to_string(d.path().join("sys/bl/brightness"));
        assert_eq!(raw.ok().as_deref(), Some("64"));
        let (out, ok) = display_action(&cfg, &host, DisplayAction::Power(false));
        assert!(ok && out.ends_with("brightness 50%, off\n"), "{out}");
        let (out, ok) = check_config(&cfg, None, &host);
        assert!(
            ok && out.contains("display: sysfs backlight bl (max 255) ("),
            "{out}"
        );

        let (out, ok) = display_action(&cfg, &host, DisplayAction::Brightness(101));
        assert!(!ok && out.starts_with("error: sysfs backlight bl"), "{out}");
        let (out, ok) = display_action(&cfg, &no_display(), DisplayAction::Power(true));
        assert!(!ok && out == "error: no backlight and no wlopm\n", "{out}");
        let missing = d.path().join("missing.toml");
        let (out, ok) = display_action(&missing, &host, DisplayAction::Power(true));
        assert!(!ok && out.starts_with("error: cannot read"), "{out}");
    }

    #[test]
    fn a_missing_backlight_is_reported_not_fatal() {
        let (_d, cfg, host) = display_setup("backlight_device = \"gone\"\n");
        let (out, ok) = check_config(&cfg, None, &host);
        assert!(
            ok && out.contains("display: unavailable (backlight `gone`: "),
            "{out}"
        );
        let (out, ok) = display_action(&cfg, &host, DisplayAction::Power(true));
        assert!(!ok && out.starts_with("error: backlight `gone`: "), "{out}");
    }

    #[test]
    fn check_config_reports_without_the_key() {
        let d = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let cfg = d.path().join("c.toml");
        let key = d.path().join("key");
        let body = format!(
            "upstream = \"http://a\"\nkey_file = \"{}\"\n",
            key.display()
        );
        std::fs::write(&cfg, body).unwrap_or_else(|e| panic!("{e}"));
        let (out, ok) = check_config(&cfg, None, &no_display());
        assert!(
            ok && out.contains("key: file ") && out.contains("(missing)"),
            "{out}"
        );
        assert!(
            out.contains("screen_name: (not set)\ndisplay: none (no backlight and no wlopm)\n")
                && out.ends_with("ok\n"),
            "{out}"
        );
        std::fs::create_dir(&key).unwrap_or_else(|e| panic!("{e}"));
        let (out, ok) = check_config(&cfg, None, &no_display());
        assert!(!ok && out.contains("(unreadable: "), "{out}");
        std::fs::write(&cfg, "listen = \"0.0.0.0:1\"\n").unwrap_or_else(|e| panic!("{e}"));
        let (out, ok) = check_config(&cfg, None, &no_display());
        assert!(!ok && out.contains("error: line 1: refusing"), "{out}");
    }
}
