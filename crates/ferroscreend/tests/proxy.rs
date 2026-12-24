// SPDX-License-Identifier: GPL-3.0-or-later
//! The proxy against a stub upstream (#10): the key goes up and nowhere
//! else, browser credentials are stripped both ways, a redirect isn't
//! followed and the event stream isn't buffered (FS-SR-2, 3, 9).

use std::net::SocketAddr;
use std::os::unix::fs::PermissionsExt as _;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ferroscreend::key::KeySource;
use ferroscreend::local_api::LocalApi;
use ferroscreend::proxy::Proxy;
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};

const KEY: &str = "fsk_proxy_test_key_91c2e7";
const OK: &str = "HTTP/1.1 200 OK\r\nContent-Type: text/plain\r\nSet-Cookie: session=abc\r\n\
                  Set-Cookie2: old=1\r\nConnection: close, X-Hop\r\nX-Hop: 1\r\nKeep-Alive: timeout=5\r\n\
                  X-Kept: yes\r\nContent-Length: 5\r\n\r\nhello";
const EVENTS: &str =
    "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\n\r\nid: 1\ndata: one\n\n";
const REDIRECT: &str = "HTTP/1.1 302 Found\r\nLocation: http://elsewhere.example/next\r\n\
                        Set-Cookie: sid=1\r\nContent-Length: 0\r\n\r\n";
const SWITCH: &str =
    "HTTP/1.1 101 Switching Protocols\r\nUpgrade: x\r\nConnection: upgrade\r\n\r\n";

/// Every request the stub upstream received: head and body, lower case.
type Seen = Arc<Mutex<Vec<String>>>;

fn seen(s: &Seen) -> Vec<String> {
    s.lock().unwrap_or_else(|e| panic!("{e}")).clone()
}

/// Reads one request (the body by its `Content-Length`), records it, and
/// answers by path. Then it waits for the proxy to hang up.
async fn upstream_connection(mut s: TcpStream, seen: Seen) {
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
    let answer = match path.as_str() {
        "/events" => EVENTS,
        "/redirect" => REDIRECT,
        "/switch" => SWITCH,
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

/// The proxy in front of `upstream`, with or without a key file.
async fn proxy(upstream: &str, paired: bool) -> (SocketAddr, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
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
    let proxy = Proxy::new(upstream, KeySource::File(file));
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
    let (up, seen) = upstream().await;
    let (addr, dir) = proxy(&format!("http://{up}"), true).await;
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
    assert!(!got.contains(KEY), "{line}: the key is in the answer");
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
    let (addr, _dir) = proxy(&format!("http://{up}/spot/"), false).await;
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

#[tokio::test]
async fn an_upstream_that_cant_be_used_is_a_plain_error() {
    let (up, seen_by) = upstream().await;
    let (addr, _dir) = proxy(&format!("https://{up}"), true).await;
    assert_error(&get(addr, "GET /screen", "").await, 502, "upstream_https");
    assert_eq!(
        seen(&seen_by).len(),
        0,
        "the key must not cross in the clear"
    );
    let closed = std::net::TcpListener::bind("127.0.0.1:0")
        .and_then(|l| l.local_addr())
        .unwrap_or_else(|e| panic!("{e}"));
    let (addr, _dir) = proxy(&format!("http://{closed}"), true).await;
    assert_error(
        &get(addr, "GET /screen", "").await,
        502,
        "upstream_unreachable",
    );
}
