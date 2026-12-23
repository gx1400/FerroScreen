// SPDX-License-Identifier: GPL-3.0-or-later
//! `ferroscreend`: the loopback helper between the screen's kiosk browser and
//! `FerroSpot` (#9). This part loads the config, binds the loopback listener and
//! logs; the proxy itself comes with #10.

pub mod config;
pub mod display;
pub mod gate;
pub mod key;

use std::fmt::Write as _;
use std::future::Future;
use std::io;
use std::net::SocketAddr;
use std::path::Path;

use axum::Router;
use axum::routing::get;
use tokio::net::TcpListener;

use crate::config::Config;
use crate::key::KeySource;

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
pub fn check_config(path: &Path, credentials_dir: Option<&Path>) -> (String, bool) {
    let mut out = format!("config: {}\n", path.display());
    let config = match config::load(path) {
        Ok(c) => c,
        Err(errors) => {
            for e in errors {
                let _ = writeln!(out, "error: {e}");
            }
            return (out, false);
        }
    };
    let (source, state) = KeySource::select(&config.key_file, credentials_dir).describe();
    let _ = writeln!(out, "upstream: {}", config.upstream);
    let _ = writeln!(out, "listen: {}", config.listen);
    let name = config.screen_name.as_deref().unwrap_or("(not set)");
    let _ = writeln!(out, "screen_name: {name}");
    let ok = state.is_ok();
    let state = state.map_or_else(|e| e, str::to_owned);
    let _ = writeln!(out, "key: {source} ({state})");
    out.push_str(if ok {
        "ok\n"
    } else {
        "error: the key can't be used\n"
    });
    (out, ok)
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
/// 10). `own` is the listener's bound address. Only a health check so far:
/// what passes the gate gets `404` until the forwarding part of #10.
pub fn router(own: SocketAddr) -> Router {
    Router::new()
        .route("/healthz", get(|| async { "ok\n" }))
        .layer(axum::middleware::from_fn_with_state(own, gate::layer))
}

/// Serves until `shutdown` resolves.
pub async fn serve(
    listener: TcpListener,
    shutdown: impl Future<Output = ()> + Send + 'static,
) -> io::Result<()> {
    // The gate needs the peer address, so the service is made per connection.
    let app = router(listener.local_addr()?).into_make_service_with_connect_info::<SocketAddr>();
    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown)
        .await
}

/// Runs the daemon with a validated config until SIGTERM or SIGINT.
pub async fn run(config: Config, credentials_dir: Option<&Path>) -> io::Result<()> {
    let (source, state) = KeySource::select(&config.key_file, credentials_dir).describe();
    let state = state.map_or_else(|e| e, str::to_owned);
    let msg = format!(
        "config loaded upstream={} key_source=\"{source}\" key={state}",
        config.upstream
    );
    tracing::info!("{msg}");
    let listener = bind(config.listen).await?;
    let msg = format!("listening addr={}", listener.local_addr()?);
    tracing::info!("{msg}");
    serve(listener, shutdown_signal()).await?;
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

    #[tokio::test]
    async fn serves_healthz_and_nothing_else() {
        let listener = bind("127.0.0.1:0".parse().unwrap_or_else(|e| panic!("{e}")))
            .await
            .unwrap_or_else(|e| panic!("{e}"));
        let addr = listener.local_addr().unwrap_or_else(|e| panic!("{e}"));
        let (tx, rx) = tokio::sync::oneshot::channel::<()>();
        let server = tokio::spawn(serve(listener, async {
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
                .starts_with("HTTP/1.1 404")
        );
        let _ = tx.send(());
        assert!(server.await.is_ok_and(|r| r.is_ok()));
    }

    /// The gate over a real socket: it is in front of every route and the
    /// `404`, and a refusal carries the `FerroScreen` body.
    #[tokio::test]
    async fn the_gate_is_in_front_of_everything() {
        let listener = bind("127.0.0.1:0".parse().unwrap_or_else(|e| panic!("{e}")))
            .await
            .unwrap_or_else(|e| panic!("{e}"));
        let addr = listener.local_addr().unwrap_or_else(|e| panic!("{e}"));
        let server = tokio::spawn(serve(listener, std::future::pending()));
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
            ("POST /api/v1/links/ysf", own, "404"),
            ("GET /api/v1/x/../config", host, "400 path_not_canonical"),
            ("PUT /api/v1//config", host, "400 path_not_canonical"),
            ("PUT /api/v1/%63onfig", host, "400 path_not_canonical"),
            ("GET /healthz/../healthz", host, "400 path_not_canonical"),
            ("PUT /api/v1/config", host, "403 not_on_a_screen"),
            ("PUT /API/v1/config/?x=1", host, "403 not_on_a_screen"),
            ("POST /api/v1/auth/login", host, "403 not_on_a_screen"),
            ("GET /healthz", host, "200"),
            ("GET /api/v1/auth/session", host, "404"),
            ("POST /api/v1/links/ysf", host, "404"),
            ("POST /api/v1/services/mmdvm-host/restart", host, "404"),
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
        let (out, ok) = check_config(&cfg, None);
        assert!(
            ok && out.contains("key: file ") && out.contains("(missing)"),
            "{out}"
        );
        assert!(
            out.contains("screen_name: (not set)\n") && out.ends_with("ok\n"),
            "{out}"
        );
        std::fs::create_dir(&key).unwrap_or_else(|e| panic!("{e}"));
        let (out, ok) = check_config(&cfg, None);
        assert!(!ok && out.contains("(unreadable: "), "{out}");
        std::fs::write(&cfg, "listen = \"0.0.0.0:1\"\n").unwrap_or_else(|e| panic!("{e}"));
        let (out, ok) = check_config(&cfg, None);
        assert!(!ok && out.contains("error: line 1: refusing"), "{out}");
    }
}
