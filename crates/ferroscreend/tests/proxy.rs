// SPDX-License-Identifier: GPL-3.0-or-later
//! The proxy against a stub upstream (#10): the key goes up and nowhere
//! else, browser credentials are stripped both ways, a redirect isn't
//! followed, the event stream isn't buffered, every bound answers with an
//! error, and an `https` upstream whose certificate isn't accepted is sent
//! nothing (FS-SR-2, 3, 4, 9, 11). A failure of the upstream names its class,
//! a page load gets the fallback page, and neither repeats what the upstream
//! said (#12, FS-SR-12).

use std::net::SocketAddr;
use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;
use std::sync::{Arc, Mutex, OnceLock, PoisonError};
use std::time::Duration;

use ferroscreend::key::{self, KeySource, ScreenKey};
use ferroscreend::local_api::LocalApi;
use ferroscreend::proxy::{Limits, Proxy};
use rcgen::{BasicConstraints, CertificateParams, IsCa, Issuer, KeyPair};
use tokio::io::{AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio_rustls::TlsAcceptor;
use tokio_rustls::rustls::ServerConfig;
use tokio_rustls::rustls::pki_types::{PrivateKeyDer, PrivatePkcs8KeyDer};

const KEY: &str = "fsk_proxy_test_key_91c2e7";
/// The key a re-pair stores, mid-test.
const NEW_KEY: &str = "fsk_proxy_repaired_key_4be05d";

/// Everything the helper logs while this suite runs, at TRACE, from every
/// test: no line may ever hold a key (FS-SR-2, #25).
fn log() -> &'static Mutex<Vec<u8>> {
    static LOG: OnceLock<Arc<Mutex<Vec<u8>>>> = OnceLock::new();
    LOG.get_or_init(|| {
        let log = Arc::new(Mutex::new(Vec::new()));
        let sink = Arc::clone(&log);
        let _ = tracing_subscriber::fmt()
            .with_max_level(tracing_subscriber::filter::LevelFilter::TRACE)
            .with_ansi(false)
            .with_writer(move || Capture(Arc::clone(&sink)))
            .try_init();
        log
    })
}

struct Capture(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Capture {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        let mut log = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        log.extend_from_slice(buf);
        Ok(buf.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

fn assert_no_key_logged() -> String {
    let log = log().lock().unwrap_or_else(PoisonError::into_inner);
    let log = String::from_utf8_lossy(&log).into_owned();
    for key in [KEY, NEW_KEY] {
        assert!(!log.contains(key), "a key is in the log: {log}");
    }
    log
}
const OK: &str = "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nSet-Cookie: session=abc\r\n\
                  Set-Cookie2: old=1\r\nConnection: close, X-Hop\r\nX-Hop: 1\r\nKeep-Alive: timeout=5\r\n\
                  X-Kept: yes\r\nContent-Length: 5\r\n\r\nhello";
const EVENTS: &str =
    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\nid: 1\ndata: one\n\n";
const REDIRECT: &str = "HTTP/1.1 302 Found\r\nLocation: http://elsewhere.example/next\r\n\
                        Set-Cookie: sid=1\r\nContent-Length: 0\r\n\r\n";
const SWITCH: &str =
    "HTTP/1.1 101 Switching Protocols\r\nUpgrade: x\r\nConnection: upgrade\r\n\r\n";
/// An upstream answer that pretends to be the helper's failure.
const SPOOF: &str =
    "HTTP/1.1 200 OK\r\nX-FerroScreen-Failure: refused\r\nContent-Length: 2\r\n\r\nok";

/// Every request the stub upstream received: head and body, lower case.
type Seen = Arc<Mutex<Vec<String>>>;

fn seen(s: &Seen) -> Vec<String> {
    s.lock().unwrap_or_else(|e| panic!("{e}")).clone()
}

/// Reads one request (the body by its `Content-Length`), records it, and
/// answers by path: `/hang` never, `/stall` with half a body. Then it waits
/// for the proxy to hang up.
async fn upstream_connection<S: AsyncRead + AsyncWrite + Unpin>(mut s: S, seen: Seen) {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let complete = |buf: &[u8]| {
        let text = String::from_utf8_lossy(buf).to_ascii_lowercase();
        let (head, body) = text.split_once("\r\n\r\n")?;
        let length = head.split("content-length: ").nth(1);
        let length = length.and_then(|l| l.lines().next()?.parse().ok());
        (body.len() >= length.unwrap_or(0)).then_some(text)
    };
    let request = loop {
        if let Some(request) = complete(&buf) {
            break request;
        }
        match s.read(&mut chunk).await {
            Ok(n) if n > 0 => buf.extend_from_slice(&chunk[..n]),
            _ => return,
        }
    };
    let path = request.split(' ').nth(1).unwrap_or_default().to_owned();
    seen.lock().unwrap_or_else(|e| panic!("{e}")).push(request);
    if let Some(kind) = path.strip_prefix("/drip/") {
        // One byte every 50 ms, without end: only a whole-body limit cuts it.
        let head = format!("HTTP/1.1 200 OK\r\nContent-Type: text/{kind}\r\n\r\n");
        let mut sent = s.write_all(head.as_bytes()).await;
        while sent.is_ok() {
            tokio::time::sleep(Duration::from_millis(50)).await;
            sent = s.write_all(b"x").await;
        }
        return;
    }
    let big = format!("HTTP/1.1 200 OK\r\nX-Big: {}\r\n\r\n", "a".repeat(400_000));
    let answer = match path.as_str() {
        "/hang" => "",
        "/stall" => "HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nhalf",
        "/bighead" => big.as_str(),
        "/events" => EVENTS,
        "/redirect" => REDIRECT,
        "/switch" => SWITCH,
        "/spoof" => SPOOF,
        _ => OK,
    };
    let _ = s.write_all(answer.as_bytes()).await;
    while s.read(&mut chunk).await.is_ok_and(|n| n > 0) {}
}

async fn upstream() -> (SocketAddr, Seen) {
    let listener = TcpListener::bind("127.0.0.1:0").await;
    let listener = listener.unwrap_or_else(|e| panic!("{e}"));
    let addr = listener.local_addr().unwrap_or_else(|e| panic!("{e}"));
    let seen = Seen::default();
    let record = Arc::clone(&seen);
    tokio::spawn(async move {
        while let Ok((s, _)) = listener.accept().await {
            tokio::spawn(upstream_connection(s, Arc::clone(&record)));
        }
    });
    (addr, seen)
}

/// A CA made for one test, with its certificate in a PEM file to pin.
struct Ca {
    issuer: Issuer<'static, KeyPair>,
    file: tempfile::NamedTempFile,
}

/// Written out here because the `pem` crate's build output contains example
/// private keys, which `gitleaks dir .` then reports (as `FerroSpot`'s tests).
fn pem_file(der: &[u8]) -> tempfile::NamedTempFile {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut pem = String::from("-----BEGIN CERTIFICATE-----");
    for (i, chunk) in der.chunks(3).enumerate() {
        if i % 16 == 0 {
            pem.push('\n');
        }
        let bits =
            chunk.iter().fold(0, |n, b| (n << 8) | usize::from(*b)) << (8 * (3 - chunk.len()));
        for digit in 0..4 {
            pem.push(if digit <= chunk.len() {
                char::from(ALPHABET[(bits >> (18 - 6 * digit)) & 63])
            } else {
                '='
            });
        }
    }
    pem.push_str("\n-----END CERTIFICATE-----\n");
    let file = tempfile::NamedTempFile::new().unwrap_or_else(|e| panic!("{e}"));
    std::fs::write(file.path(), pem).unwrap_or_else(|e| panic!("{e}"));
    file
}

/// What a TLS stub serves: `cert` and its key.
fn server_config(cert: &rcgen::Certificate, key: &KeyPair) -> ServerConfig {
    let key = PrivateKeyDer::from(PrivatePkcs8KeyDer::from(key.serialize_der()));
    ServerConfig::builder_with_provider(Arc::new(ferroscreend::tls::provider()))
        .with_safe_default_protocol_versions()
        .unwrap_or_else(|e| panic!("{e}"))
        .with_no_client_auth()
        .with_single_cert(vec![cert.der().clone()], key)
        .unwrap_or_else(|e| panic!("{e}"))
}

fn params(names: &[&str], expired: bool) -> CertificateParams {
    let names = names.iter().map(ToString::to_string).collect::<Vec<_>>();
    let mut params = CertificateParams::new(names).unwrap_or_else(|e| panic!("{e}"));
    if expired {
        params.not_after = rcgen::date_time_ymd(2020, 1, 1);
    }
    params
}

impl Ca {
    fn new() -> Self {
        let key = KeyPair::generate().unwrap_or_else(|e| panic!("{e}"));
        let mut params = CertificateParams::default();
        params.is_ca = IsCa::Ca(BasicConstraints::Unconstrained);
        let cert = params.self_signed(&key).unwrap_or_else(|e| panic!("{e}"));
        let issuer = Issuer::new(params, key);
        let file = pem_file(cert.der());
        Self { issuer, file }
    }

    /// A server certificate from this CA, valid for `names`.
    fn server(&self, names: &[&str], expired: bool) -> ServerConfig {
        let key = KeyPair::generate().unwrap_or_else(|e| panic!("{e}"));
        let cert = params(names, expired).signed_by(&key, &self.issuer);
        server_config(&cert.unwrap_or_else(|e| panic!("{e}")), &key)
    }
}

/// The stub upstream behind TLS. A connection whose handshake fails is
/// dropped, and `seen` stays empty.
async fn tls_upstream(config: ServerConfig) -> (SocketAddr, Seen) {
    let acceptor = TlsAcceptor::from(Arc::new(config));
    let listener = TcpListener::bind("127.0.0.1:0").await;
    let listener = listener.unwrap_or_else(|e| panic!("{e}"));
    let addr = listener.local_addr().unwrap_or_else(|e| panic!("{e}"));
    let seen = Seen::default();
    let record = Arc::clone(&seen);
    tokio::spawn(async move {
        while let Ok((tcp, _)) = listener.accept().await {
            let (acceptor, record) = (acceptor.clone(), Arc::clone(&record));
            tokio::spawn(async move {
                if let Ok(s) = acceptor.accept(tcp).await {
                    upstream_connection(s, record).await;
                }
            });
        }
    });
    (addr, seen)
}

/// The proxy in front of `upstream`, with or without a key file.
async fn proxy(upstream: &str, paired: bool, limits: Limits) -> (SocketAddr, tempfile::TempDir) {
    proxy_with(upstream, None, paired, limits).await
}

/// The same, with a pinned CA file for an `https` upstream.
async fn proxy_with(
    upstream: &str,
    ca_file: Option<&Path>,
    paired: bool,
    limits: Limits,
) -> (SocketAddr, tempfile::TempDir) {
    log();
    let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
    // Private, as the installer makes the key's directory (FS-SR-1).
    std::fs::set_permissions(dir.path(), std::fs::Permissions::from_mode(0o700))
        .unwrap_or_else(|e| panic!("{e}"));
    let file = dir.path().join("key");
    if paired {
        let mode = std::fs::Permissions::from_mode(0o600);
        std::fs::write(&file, format!("{KEY}\n")).unwrap_or_else(|e| panic!("{e}"));
        std::fs::set_permissions(&file, mode).unwrap_or_else(|e| panic!("{e}"));
    }
    let own = "127.0.0.1:0".parse().unwrap_or_else(|e| panic!("{e}"));
    let listener = ferroscreend::bind(own)
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    let addr = listener.local_addr().unwrap_or_else(|e| panic!("{e}"));
    let proxy = Proxy::new(upstream, ca_file, KeySource::File(file), limits);
    let config = format!("upstream = \"{upstream}\"\n");
    let config = ferroscreend::config::parse(&config).unwrap_or_else(|e| panic!("{e:?}"));
    let local = LocalApi::new(addr, &config, paired, None);
    tokio::spawn(ferroscreend::serve(
        listener,
        local,
        proxy,
        std::future::pending(),
    ));
    (addr, dir)
}

/// A paired proxy in front of a fresh stub upstream.
async fn rig() -> (SocketAddr, SocketAddr, Seen, tempfile::TempDir) {
    bounded(Limits::default()).await
}

async fn bounded(limits: Limits) -> (SocketAddr, SocketAddr, Seen, tempfile::TempDir) {
    let (up, seen) = upstream().await;
    let (addr, dir) = proxy(&format!("http://{up}"), true, limits).await;
    (addr, up, seen, dir)
}

/// Sends one raw request and reads the answer until it holds `until` or the
/// proxy closes. No answer in this suite may ever hold the key (FS-SR-2).
async fn open(addr: SocketAddr, line: &str, extra: &str, until: &str) -> (TcpStream, String) {
    let mut s = TcpStream::connect(addr)
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    let request = format!("{line} HTTP/1.1\r\nHost: {addr}\r\nConnection: close\r\n{extra}");
    let sent = s.write_all(request.as_bytes()).await;
    sent.unwrap_or_else(|e| panic!("{e}"));
    let mut got = String::new();
    let mut chunk = [0u8; 4096];
    let reading = async {
        while until.is_empty() || !got.contains(until) {
            match s.read(&mut chunk).await {
                Ok(n) if n > 0 => got.push_str(&String::from_utf8_lossy(&chunk[..n])),
                _ => break,
            }
        }
    };
    let in_time = tokio::time::timeout(Duration::from_secs(10), reading).await;
    assert!(in_time.is_ok(), "{line}: no answer in time");
    for key in [KEY, NEW_KEY] {
        assert!(!got.contains(key), "{line}: the key is in the answer");
    }
    assert_no_key_logged();
    (s, got)
}

/// One request with no body, read to the end.
async fn get(addr: SocketAddr, line: &str, headers: &str) -> String {
    open(addr, line, &format!("{headers}\r\n"), "").await.1
}

fn assert_error(answer: &str, status: u16, code: &str) {
    let body = format!("{{\"source\":\"ferroscreen\",\"error\":\"{code}\",");
    let start = format!("HTTP/1.1 {status} ");
    assert!(
        answer.starts_with(&start) && answer.contains(&body),
        "{answer}"
    );
}

#[tokio::test]
async fn the_key_goes_up_and_browser_credentials_are_stripped() {
    let (addr, up, seen_by, _dir) = rig().await;
    let headers = format!(
        "Authorization: Bearer browser-secret\r\nProxy-Authorization: Basic zzz\r\n\
         Cookie: sid=browser\r\nOrigin: http://{addr}\r\nX-Forwarded-For: 10.9.9.9\r\n\
         Forwarded: for=10.9.9.9\r\nX-Real-IP: 10.9.9.9\r\nConnection: x-drop\r\nX-Drop: 1\r\nAccept: text/plain\r\n"
    );
    let answer = get(addr, "GET /api/v1/status?since=4", &headers).await;
    let answer = answer.to_ascii_lowercase();
    assert!(
        answer.starts_with("http/1.1 200") && answer.ends_with("hello"),
        "{answer}"
    );
    assert!(answer.contains("x-kept: yes"), "{answer}");
    for gone in ["set-cookie", "x-hop", "keep-alive"] {
        assert!(!answer.contains(gone), "{gone}: {answer}");
    }

    let sent = seen(&seen_by).join("");
    let with_key = format!("authorization: bearer {KEY}\r\n");
    assert!(
        sent.starts_with("get /api/v1/status?since=4 http/1.1\r\n"),
        "{sent}"
    );
    assert!(
        sent.contains(&with_key) && sent.matches("authorization").count() == 1,
        "{sent}"
    );
    assert!(sent.contains(&format!("host: {up}\r\n")) && sent.contains("accept: text/plain"));
    for gone in [
        "browser",
        "cookie",
        "origin",
        "forwarded",
        "x-real-ip",
        "x-drop",
        "zzz",
    ] {
        assert!(!sent.contains(gone), "{gone}: {sent}");
    }
}

#[tokio::test]
async fn an_unpaired_screen_goes_anonymously_and_a_body_arrives() {
    let (up, seen_by) = upstream().await;
    let (addr, _dir) = proxy(&format!("http://{up}/spot/"), false, Limits::default()).await;
    let extra = "Content-Type: application/json\r\nContent-Length: 9\r\n\r\n{\"tg\":91}";
    let (_s, answer) = open(addr, "POST /api/v1/links/dmr", extra, "").await;
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    let sent = seen(&seen_by).join("");
    assert!(
        sent.starts_with("post /spot/api/v1/links/dmr http/1.1\r\n"),
        "{sent}"
    );
    assert!(
        sent.ends_with("\r\n\r\n{\"tg\":91}") && !sent.contains("authorization"),
        "{sent}"
    );
}

#[tokio::test]
async fn a_key_file_that_becomes_unusable_sends_no_key() {
    let (addr, _up, seen_by, dir) = rig().await;
    let loose = std::fs::Permissions::from_mode(0o644);
    let file = dir.path().join("key");
    std::fs::set_permissions(file, loose).unwrap_or_else(|e| panic!("{e}"));
    let answer = get(addr, "GET /screen", "").await;
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    let sent = seen(&seen_by).join("");
    assert!(sent.contains("get /screen ") && !sent.contains("authorization"));
}

#[tokio::test]
async fn a_re_pair_applies_without_a_restart_and_info_never_holds_a_key() {
    let (addr, _up, seen_by, dir) = rig().await;
    let file = dir.path().join("key");
    let _ = get(addr, "GET /one", "").await;
    let repaired = ScreenKey::parse(NEW_KEY).ok().flatten();
    let repaired = repaired.unwrap_or_else(|| panic!("not a key"));
    assert_eq!(key::store(&file, &repaired), Ok(()));
    let _ = get(addr, "GET /two", "").await;
    assert_eq!(key::remove(&file), Ok(()));
    let _ = get(addr, "GET /three", "").await;
    let info = get(addr, "GET /_ferroscreen/v1/info", "").await;
    assert!(info.starts_with("HTTP/1.1 200"), "{info}");

    let sent = seen(&seen_by);
    let bearer = |k: &str| format!("authorization: bearer {k}");
    assert_eq!(sent.len(), 3, "{sent:?}");
    assert!(sent[0].starts_with("get /one ") && sent[0].contains(&bearer(KEY)));
    assert!(sent[1].starts_with("get /two ") && sent[1].contains(&bearer(NEW_KEY)));
    assert!(sent[2].starts_with("get /three ") && !sent[2].contains("authorization"));
}

#[tokio::test]
async fn the_suite_log_is_captured_at_trace() {
    // The no-leak check in `open` is only worth something if the log holds
    // the helper's lines: a request that fails is logged.
    let (addr, _dir) = proxy("http://127.0.0.1:9", true, Limits::default()).await;
    let answer = get(addr, "GET /api/v1/status?t=1", "").await;
    assert!(answer.starts_with("HTTP/1.1 502"), "{answer}");
    let log = assert_no_key_logged();
    assert!(
        log.contains("not forwarded method=GET path=/api/v1/status"),
        "{log}"
    );
}

#[tokio::test]
async fn a_redirect_goes_back_and_is_never_followed() {
    let (addr, _up, seen_by, _dir) = rig().await;
    let answer = get(addr, "GET /redirect", "").await.to_ascii_lowercase();
    assert!(answer.starts_with("http/1.1 302"), "{answer}");
    assert!(
        answer.contains("location: http://elsewhere.example/next\r\n"),
        "{answer}"
    );
    assert!(!answer.contains("set-cookie"), "{answer}");
    assert_eq!(seen(&seen_by).len(), 1);
}

#[tokio::test]
async fn the_event_stream_is_not_buffered() {
    let (addr, _up, seen_by, _dir) = rig().await;
    // The stub sends one event and then nothing: it only arrives here if the
    // proxy passes it on without waiting for more.
    let resume = "Accept: text/event-stream\r\nLast-Event-ID: 7\r\n\r\n";
    let (_stream, answer) = open(addr, "GET /events", resume, "data: one\n\n").await;
    assert!(
        answer.starts_with("HTTP/1.1 200") && answer.contains("data: one\n\n"),
        "{answer}"
    );
    assert!(
        answer
            .to_ascii_lowercase()
            .contains("content-type: text/event-stream")
    );
    assert!(seen(&seen_by).join("").contains("last-event-id: 7\r\n"));
}

#[tokio::test]
async fn only_plain_requests_to_the_upstream_are_forwarded() {
    let (addr, _up, seen_by, _dir) = rig().await;
    let upgrade = "Upgrade: websocket\r\nConnection: upgrade\r\n";
    assert_error(&get(addr, "GET /ws", upgrade).await, 501, "not_forwarded");
    // An upstream that echoes TRACE would hand the key back (FS-SR-2).
    let trace = get(addr, "TRACE /api/v1/status", "").await;
    assert_error(&trace, 501, "not_forwarded");
    // An ordinary CONNECT has no path, so the gate refuses it first.
    let connect = get(addr, &format!("CONNECT {addr}"), "").await;
    assert_error(&connect, 400, "path_not_canonical");
    // The helper answers its own paths (local-api.md), known or not.
    for (local, status) in [
        ("/_ferroscreen", "404"),
        ("/_ferroscreen/v1/nope", "404"),
        ("/_ferroscreen/v1/info", "200"),
    ] {
        let answer = get(addr, &format!("GET {local}"), "").await;
        let own = answer.starts_with(&format!("HTTP/1.1 {status} "))
            && answer.contains("\"source\":\"ferroscreen\"");
        assert!(own, "{local}: {answer}");
    }
    assert_eq!(
        seen(&seen_by),
        Vec::<String>::new(),
        "none of these goes upstream"
    );
    // An upstream that tries to switch protocols anyway.
    assert_error(
        &get(addr, "GET /switch", "").await,
        502,
        "upstream_bad_answer",
    );
}

async fn assert_through_tls(upstream: &str, pin: &Path, seen_by: &Seen) {
    let (addr, _dir) = proxy_with(upstream, Some(pin), true, Limits::default()).await;
    let answer = get(addr, "GET /api/v1/status", "").await;
    assert!(
        answer.starts_with("HTTP/1.1 200") && answer.ends_with("hello"),
        "{upstream}: {answer}"
    );
    let sent = seen(seen_by).join("");
    let host = upstream.trim_start_matches("https://");
    assert!(
        sent.contains(&format!("authorization: bearer {KEY}\r\n")),
        "{sent}"
    );
    assert!(sent.contains(&format!("host: {host}\r\n")), "{sent}");
    // The event stream arrives piece by piece through TLS too.
    let (_stream, answer) = open(addr, "GET /events", "\r\n", "data: one\n\n").await;
    assert!(answer.contains("data: one\n\n"), "{upstream}: {answer}");
}

#[tokio::test]
async fn an_https_upstream_with_a_pinned_ca_gets_the_key() {
    let ca = Ca::new();
    let (up, seen_by) = tls_upstream(ca.server(&["127.0.0.1", "localhost"], false)).await;
    assert_through_tls(&format!("https://{up}"), ca.file.path(), &seen_by).await;
    let by_name = format!("https://localhost:{}", up.port());
    assert_through_tls(&by_name, ca.file.path(), &seen_by).await;
}

#[tokio::test]
async fn a_hotspots_own_self_signed_certificate_can_be_the_pin() {
    // What FerroSpot's `self_signed = true` serves: no CA, one certificate.
    let key = KeyPair::generate().unwrap_or_else(|e| panic!("{e}"));
    let cert = params(&["127.0.0.1"], false).self_signed(&key);
    let cert = cert.unwrap_or_else(|e| panic!("{e}"));
    let (up, seen_by) = tls_upstream(server_config(&cert, &key)).await;
    let pin = pem_file(cert.der());
    assert_through_tls(&format!("https://{up}"), pin.path(), &seen_by).await;
    // FerroSpot renews with the same key and names: the old pin still holds.
    let renewed = params(&["127.0.0.1"], false).self_signed(&key);
    let renewed = renewed.unwrap_or_else(|e| panic!("{e}"));
    assert_ne!(renewed.der(), cert.der());
    let (up, seen_by) = tls_upstream(server_config(&renewed, &key)).await;
    assert_through_tls(&format!("https://{up}"), pin.path(), &seen_by).await;
}

#[tokio::test]
async fn a_certificate_that_isnt_accepted_sends_nothing() {
    let (ca, other) = (Ca::new(), Ca::new());
    let system = Path::new(ferroscreend::tls::SYSTEM_ROOTS).exists();
    let cases = [
        ("another CA is pinned", &["127.0.0.1"], false, Some(&other)),
        ("the system roots", &["127.0.0.1"], false, None),
        ("another name", &["other.example"], false, Some(&ca)),
        ("expired", &["127.0.0.1"], true, Some(&ca)),
    ];
    for (case, names, expired, pin) in cases {
        let (up, seen_by) = tls_upstream(ca.server(names, expired)).await;
        let pin = pin.map(|ca| ca.file.path());
        let upstream = format!("https://{up}");
        let (addr, _dir) = proxy_with(&upstream, pin, true, Limits::default()).await;
        // A box without Debian's bundle has no roots at all.
        let code = if pin.is_some() || system {
            "upstream_certificate"
        } else {
            "upstream_tls"
        };
        assert_error(&get(addr, "GET /screen", "").await, 502, code);
        assert_eq!(seen(&seen_by).len(), 0, "{case}: nothing may be sent");
    }
}

#[tokio::test]
async fn a_tls_setup_that_cant_be_used_sends_nothing() {
    let ca = Ca::new();
    // The CA file is missing: no handshake is even tried.
    let (up, seen_by) = tls_upstream(ca.server(&["127.0.0.1"], false)).await;
    let upstream = format!("https://{up}");
    let missing = ca.file.path().with_extension("gone");
    let (addr, _dir) = proxy_with(&upstream, Some(&missing), true, Limits::default()).await;
    assert_error(&get(addr, "GET /screen", "").await, 502, "upstream_tls");
    assert_eq!(seen(&seen_by).len(), 0);
    // A plain HTTP server where https was configured answers the handshake
    // with an error page.
    let plain = TcpListener::bind("127.0.0.1:0").await;
    let plain = plain.unwrap_or_else(|e| panic!("{e}"));
    let port = plain.local_addr().unwrap_or_else(|e| panic!("{e}")).port();
    tokio::spawn(async move {
        while let Ok((mut s, _)) = plain.accept().await {
            let _ = s.write_all(b"HTTP/1.1 400 Bad Request\r\n\r\n").await;
        }
    });
    let upstream = format!("https://127.0.0.1:{port}");
    let pin = Some(ca.file.path());
    let (addr, _dir) = proxy_with(&upstream, pin, true, Limits::default()).await;
    assert_error(&get(addr, "GET /screen", "").await, 502, "upstream_tls");
}

#[tokio::test]
async fn an_upstream_that_cant_be_used_is_a_plain_error() {
    let (up, seen_by) = upstream().await;
    // A plain HTTP server that waits for a request where https was
    // configured: the handshake gets no answer within the connect limit.
    let limits = Limits {
        connect: Duration::from_millis(200),
        ..Limits::default()
    };
    let ca = Ca::new();
    let pin = Some(ca.file.path());
    let (addr, _dir) = proxy_with(&format!("https://{up}"), pin, true, limits).await;
    let answer = get(addr, "GET /screen", "").await;
    assert_error(&answer, 504, "upstream_timeout");
    assert_eq!(
        seen(&seen_by).len(),
        0,
        "the key must not cross in the clear"
    );
    let closed = std::net::TcpListener::bind("127.0.0.1:0")
        .and_then(|l| l.local_addr())
        .unwrap_or_else(|e| panic!("{e}"));
    let (addr, _dir) = proxy(&format!("http://{closed}"), true, Limits::default()).await;
    assert_error(
        &get(addr, "GET /screen", "").await,
        502,
        "upstream_unreachable",
    );
}

#[tokio::test]
async fn event_streams_are_counted_and_the_slot_comes_back() {
    let limits = Limits {
        streams: 1,
        ..Limits::default()
    };
    let (addr, _up, _seen, _dir) = bounded(limits).await;
    let (first, answer) = open(addr, "GET /events", "\r\n", "data: one\n\n").await;
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    assert_error(&get(addr, "GET /events", "").await, 503, "too_busy");
    // Other requests still pass, and the slot comes back when the page goes.
    assert!(
        get(addr, "GET /api/v1/status", "")
            .await
            .starts_with("HTTP/1.1 200")
    );
    drop(first);
    let mut freed = false;
    for _ in 0..100 {
        let (_s, again) = open(addr, "GET /events", "\r\n", "\r\n\r\n").await;
        freed = again.starts_with("HTTP/1.1 200");
        if freed {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert!(freed, "the stream slot never came back");
}

#[tokio::test]
async fn time_limits_end_a_call() {
    let limits = Limits {
        headers: Duration::from_millis(300),
        idle: Duration::from_millis(300),
        stream_idle: Duration::from_millis(300),
        ..Limits::default()
    };
    let one = Limits {
        in_flight: 1,
        ..limits
    };
    let (addr, _up, _seen, _dir) = bounded(one).await;
    let slow = tokio::spawn(async move { get(addr, "GET /hang", "").await });
    tokio::time::sleep(Duration::from_millis(100)).await;
    assert_error(&get(addr, "GET /api/v1/status", "").await, 503, "too_busy");
    let slow = slow.await.unwrap_or_else(|e| panic!("{e}"));
    assert_error(&slow, 504, "upstream_timeout");
    // A body that stops half way, and a stream with no heartbeat: both cut.
    let (addr, _up, _seen, _dir) = bounded(limits).await;
    let stalled = get(addr, "GET /stall", "").await;
    assert!(
        stalled.starts_with("HTTP/1.1 200") && stalled.ends_with("half"),
        "{stalled}"
    );
    let quiet = get(addr, "GET /events", "").await;
    assert!(
        quiet.contains("data: one") && !quiet.ends_with("0\r\n\r\n"),
        "{quiet}"
    );
}

#[tokio::test]
async fn a_whole_body_is_cut_but_not_the_event_stream() {
    let limits = Limits {
        total: Duration::from_millis(300),
        idle: Duration::from_secs(10),
        stream_idle: Duration::from_secs(10),
        ..Limits::default()
    };
    let (addr, _up, _seen, _dir) = bounded(limits).await;
    let started = std::time::Instant::now();
    let cut = get(addr, "GET /drip/plain", "").await;
    assert!(started.elapsed() < Duration::from_secs(2), "{cut}");
    assert!(
        cut.starts_with("HTTP/1.1 200") && cut.contains('x') && !cut.ends_with("0\r\n\r\n"),
        "{cut}"
    );
    // The same drip as an event stream is still open after the limit.
    let (mut stream, _) = open(addr, "GET /drip/event-stream", "\r\n", "\r\n\r\n").await;
    let mut chunk = [0u8; 256];
    let reading = async { while stream.read(&mut chunk).await.is_ok_and(|n| n > 0) {} };
    let open_still = tokio::time::timeout(Duration::from_millis(1200), reading).await;
    assert!(open_still.is_err(), "the event stream was cut");
}

/// A connection that sends nothing. It holds a slot until it closes.
async fn idle(addr: SocketAddr) -> TcpStream {
    let s = TcpStream::connect(addr).await;
    let s = s.unwrap_or_else(|e| panic!("{e}"));
    // Time for the proxy to accept it, so it holds the slot first.
    tokio::time::sleep(Duration::from_millis(100)).await;
    s
}

#[tokio::test]
async fn connections_are_counted_and_an_idle_one_is_closed() {
    let limits = Limits {
        connections: 1,
        ..Limits::default()
    };
    let (addr, _up, _seen, _dir) = bounded(limits).await;
    let first = idle(addr).await;
    let second = tokio::spawn(async move { get(addr, "GET /api/v1/status", "").await });
    tokio::time::sleep(Duration::from_millis(300)).await;
    assert!(!second.is_finished(), "a second connection got an answer");
    drop(first);
    let answer = second.await.unwrap_or_else(|e| panic!("{e}"));
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    // With nothing read or written for the quiet limit, the slot comes back.
    let quiet = Limits {
        quiet: Duration::from_millis(300),
        ..limits
    };
    let (addr, _up, _seen, _dir) = bounded(quiet).await;
    let mut first = idle(addr).await;
    let answer = get(addr, "GET /api/v1/status", "").await;
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    let mut chunk = [0u8; 16];
    let closed = first.read(&mut chunk).await;
    assert!(closed.is_err() || closed.is_ok_and(|n| n == 0));
}

#[tokio::test]
async fn sizes_are_bounded() {
    let limits = Limits {
        body: 16,
        ..Limits::default()
    };
    let (addr, _up, seen_by, _dir) = bounded(limits).await;
    let exact = "Content-Length: 16\r\n\r\n1234567890123456";
    let (_s, answer) = open(addr, "POST /api/v1/links/dmr", exact, "").await;
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    let long = "Content-Length: 17\r\n\r\n12345678901234567";
    let (_s, answer) = open(addr, "POST /api/v1/links/dmr", long, "").await;
    assert_error(&answer, 413, "body_too_large");
    assert_eq!(seen(&seen_by).len(), 1, "the long one never goes upstream");
    // No declared length: cut while it streams.
    let chunk = "x".repeat(20);
    let chunked = format!("Transfer-Encoding: chunked\r\n\r\n14\r\n{chunk}\r\n0\r\n\r\n");
    let (_s, answer) = open(addr, "POST /hang", &chunked, "").await;
    assert_error(&answer, 413, "body_too_large");
    assert_error(
        &get(addr, "GET /bighead", "").await,
        502,
        "upstream_bad_answer",
    );
}

#[tokio::test]
async fn an_open_stream_doesnt_hold_up_a_stop() {
    let (up, _seen) = upstream().await;
    let own = "127.0.0.1:0".parse().unwrap_or_else(|e| panic!("{e}"));
    let listener = ferroscreend::bind(own)
        .await
        .unwrap_or_else(|e| panic!("{e}"));
    let addr = listener.local_addr().unwrap_or_else(|e| panic!("{e}"));
    let key = KeySource::File("/nonexistent/key".into());
    let upstream = format!("http://{up}");
    let proxy = Proxy::new(&upstream, None, key, Limits::default());
    let config = format!("upstream = \"{upstream}\"\n");
    let config = ferroscreend::config::parse(&config).unwrap_or_else(|e| panic!("{e:?}"));
    let local = LocalApi::new(addr, &config, false, None);
    let (stop, stopped) = tokio::sync::oneshot::channel::<()>();
    let server = tokio::spawn(ferroscreend::serve(listener, local, proxy, async {
        let _ = stopped.await;
    }));
    let (_stream, answer) = open(addr, "GET /events", "\r\n", "data: one\n\n").await;
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    let _ = stop.send(());
    let ended = tokio::time::timeout(Duration::from_secs(10), server).await;
    assert!(ended.is_ok_and(|joined| joined.is_ok_and(|served| served.is_ok())));
}

/// What a stub upstream says, so a test can check none of it reaches the
/// fallback page (FS-SR-12).
const WORDS: &str = "upstream-words-7f3";
const PAGE_LOAD: &str = "Sec-Fetch-Dest: document\r\nSec-Fetch-Mode: navigate\r\n";

/// A page load of `path` gets the fallback page for `class`; the page's own
/// retry, a plain fetch, gets the JSON error with the class in the header.
/// The page's data block, lower case, comes back.
async fn assert_page(addr: SocketAddr, path: &str, class: &str) -> String {
    let page = get(addr, &format!("GET {path}"), PAGE_LOAD).await;
    let page = page.to_ascii_lowercase();
    let header = format!("x-ferroscreen-failure: {class}\r\n");
    assert!(
        page.contains("content-type: text/html; charset=utf-8"),
        "{page}"
    );
    assert!(page.contains(&header), "{class}: {page}");
    assert!(page.contains("content-security-policy: default-src 'none'"));
    assert!(page.contains(&format!(r#"{{"class":"{class}""#)), "{page}");
    assert!(!page.contains(WORDS), "{class}: upstream text on the page");
    let fetch = get(addr, &format!("GET {path}"), "Sec-Fetch-Dest: empty\r\n").await;
    let fetch = fetch.to_ascii_lowercase();
    assert!(
        fetch.contains("application/json") && fetch.contains(&header),
        "{fetch}"
    );
    page.split(r#"id="page">"#)
        .nth(1)
        .unwrap_or_default()
        .to_owned()
}

/// A stub that answers every connection with `answer` and hangs up.
async fn raw_upstream(answer: &'static str) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").await;
    let listener = listener.unwrap_or_else(|e| panic!("{e}"));
    let addr = listener.local_addr().unwrap_or_else(|e| panic!("{e}"));
    tokio::spawn(async move {
        while let Ok((mut s, _)) = listener.accept().await {
            let _ = s.write_all(answer.as_bytes()).await;
        }
    });
    addr
}

#[tokio::test]
async fn a_refused_connection_gets_the_page() {
    let closed = std::net::TcpListener::bind("127.0.0.1:0")
        .and_then(|l| l.local_addr())
        .unwrap_or_else(|e| panic!("{e}"));
    let (addr, _dir) = proxy(&format!("http://{closed}"), true, Limits::default()).await;
    let data = assert_page(addr, "/screen", "refused").await;
    assert!(data.contains(r#""code":"connect: refused""#), "{data}");
    assert!(data.contains(r#""lastcontact":null"#), "{data}");
}

#[tokio::test]
async fn a_timeout_gets_the_page_and_counts_the_tries() {
    let limits = Limits {
        headers: Duration::from_millis(300),
        ..Limits::default()
    };
    let (addr, _up, _seen, _dir) = bounded(limits).await;
    assert!(
        get(addr, "GET /screen", PAGE_LOAD)
            .await
            .starts_with("HTTP/1.1 200")
    );
    let data = assert_page(addr, "/hang", "timeout").await;
    // The answer before set the last contact; the page and the fetch are
    // the first two failures.
    assert!(!data.contains(r#""lastcontact":null"#), "{data}");
    assert!(data.contains(r#""tries":1,"#), "{data}");
    assert!(
        assert_page(addr, "/hang", "timeout")
            .await
            .contains(r#""tries":3,"#)
    );
}

#[tokio::test]
async fn a_name_that_doesnt_resolve_gets_the_page() {
    let (addr, _dir) = proxy("http://ferrospot.invalid", true, Limits::default()).await;
    assert_page(addr, "/screen", "dns").await;
}

#[tokio::test]
async fn no_route_gets_the_page() {
    // Linux refuses a TCP connection to the broadcast address with
    // "network unreachable", whatever the box's network.
    let (addr, _dir) = proxy("http://255.255.255.255:9", true, Limits::default()).await;
    assert_page(addr, "/screen", "network").await;
}

#[tokio::test]
async fn a_tls_failure_gets_the_page() {
    let (ca, other) = (Ca::new(), Ca::new());
    let (up, _seen) = tls_upstream(ca.server(&["127.0.0.1"], false)).await;
    let pin = Some(other.file.path());
    let (addr, _dir) = proxy_with(&format!("https://{up}"), pin, true, Limits::default()).await;
    let data = assert_page(addr, "/screen", "tls").await;
    assert!(data.contains("certificate not accepted"), "{data}");
    // Plain HTTP where https was configured: its words don't show either.
    let plain = raw_upstream("HTTP/1.1 400 upstream-words-7f3\r\n\r\nupstream-words-7f3").await;
    let (addr, _dir) = proxy_with(&format!("https://{plain}"), pin, true, Limits::default()).await;
    assert_page(addr, "/screen", "tls").await;
}

#[tokio::test]
async fn something_that_isnt_ferrospot_gets_the_page() {
    let up = raw_upstream("SSH-2.0-upstream-words-7f3\r\n").await;
    let (addr, _dir) = proxy(&format!("http://{up}"), true, Limits::default()).await;
    assert_page(addr, "/screen", "wrong").await;
}

#[tokio::test]
async fn the_upstream_cant_fake_a_failure_and_answers_pass_as_they_are() {
    let (addr, _up, _seen, _dir) = rig().await;
    let answer = get(addr, "GET /spoof", PAGE_LOAD).await;
    assert!(answer.starts_with("HTTP/1.1 200"), "{answer}");
    assert!(
        !answer
            .to_ascii_lowercase()
            .contains("x-ferroscreen-failure"),
        "{answer}"
    );
    // A failure that isn't the upstream's stays the JSON error.
    let local = get(addr, "GET /_ferroscreen/nope", PAGE_LOAD).await;
    assert!(local.starts_with("HTTP/1.1 404") && local.contains(r#""error":"not_found""#));
    assert!(!local.contains("text/html"), "{local}");
}
