// SPDX-License-Identifier: GPL-3.0-or-later
//! The helper's own "Can't reach the hotspot" page (#12, FS-FR-24): what a
//! page load gets when the upstream can't answer it.
//!
//! - One embedded HTML file with its style and script inline, so nothing
//!   comes from the network (FS-NFR-11). The CSP allows exactly those two,
//!   by hash, and `connect-src 'self'` for the retry.
//! - The page shows fixed text from the string table and values the helper
//!   holds itself: the configured address, its own addresses, times. They
//!   travel in a JSON block that the script reads and sets as text, never as
//!   markup. Nothing from the upstream's answer is in it (FS-SR-12).
//! - The script retries by loading the same path again through the proxy,
//!   and opens it once [`FAILURE_HEADER`] is missing from the answer.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::sync::LazyLock;
use std::time::{SystemTime, UNIX_EPOCH};

use axum::http::{HeaderMap, HeaderValue, Method, StatusCode, header};
use axum::response::{IntoResponse, Response};
use serde::Serialize;

use crate::local_api::LocalApi;

const PAGE: &str = include_str!("fallback/page.html");

/// Set on every failure that has a class, with the class key. Removed from
/// the upstream's answers, so only the helper sets it.
pub const FAILURE_HEADER: &str = "x-ferroscreen-failure";

/// systemd-timesyncd's mark that the clock has been synchronised.
const SYNCED: &str = "/run/systemd/timesync/synchronized";

/// Why the upstream couldn't be used, as the page tells it (UI criteria
/// line 9). Each has its own reason and next step in the string table.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Class {
    /// The screen has no network: no route, or no address of its own.
    Network,
    /// The connection was refused.
    Refused,
    /// No answer in time.
    Timeout,
    /// The upstream's name didn't resolve.
    Dns,
    /// The TLS handshake failed, the certificate included.
    Tls,
    /// Something answered, but not with HTTP the helper can use.
    Wrong,
}

impl Class {
    pub const ALL: [Self; 6] = [
        Self::Network,
        Self::Refused,
        Self::Timeout,
        Self::Dns,
        Self::Tls,
        Self::Wrong,
    ];

    #[must_use]
    pub fn key(self) -> &'static str {
        match self {
            Self::Network => "network",
            Self::Refused => "refused",
            Self::Timeout => "timeout",
            Self::Dns => "dns",
            Self::Tls => "tls",
            Self::Wrong => "wrong",
        }
    }
}

/// What the helper knows about the upstream across requests.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub struct Health {
    pub last_contact: Option<SystemTime>,
    pub failing_since: Option<SystemTime>,
    pub tries: u32,
}

impl Health {
    /// The upstream answered a request.
    pub fn answered(&mut self) {
        *self = Self {
            last_contact: Some(SystemTime::now()),
            ..Self::default()
        };
    }

    /// A request failed for a reason the page has a class for.
    pub fn failed(&mut self) {
        self.failing_since.get_or_insert_with(SystemTime::now);
        self.tries = self.tries.saturating_add(1);
    }
}

/// `data-theme` on the page (UI criteria line 2).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Theme {
    Dark,
    Light,
    Night,
}

/// The string table and what `<html>` says about its language.
#[derive(Debug, Clone, Copy)]
pub struct Locale<'a> {
    pub lang: &'a str,
    pub dir: &'a str,
    /// The table: `key` to an ICU message, `@key` to its description.
    pub strings: &'a str,
}

impl Locale<'static> {
    pub const EN: Self = Self {
        lang: "en",
        dir: "ltr",
        strings: include_str!("fallback/strings.en.json"),
    };
}

/// Everything on the page that isn't fixed text. Times are milliseconds
/// since the epoch; the script formats them in the page's locale.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct Page {
    pub class: Class,
    pub code: &'static str,
    pub upstream: String,
    pub screen_name: String,
    pub addresses: Vec<IpAddr>,
    /// Without a synchronised clock no time is shown (UI criteria line 15).
    pub synced: bool,
    pub last_contact: Option<u128>,
    pub failing_since: Option<u128>,
    pub tries: u32,
    pub version: &'static str,
    #[serde(skip)]
    pub theme: Theme,
}

impl Serialize for Class {
    fn serialize<S: serde::Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        s.serialize_str(self.key())
    }
}

fn millis(t: Option<SystemTime>) -> Option<u128> {
    t?.duration_since(UNIX_EPOCH).ok().map(|d| d.as_millis())
}

impl Page {
    /// The page for `class`, from what the helper holds right now.
    #[must_use]
    pub fn new(
        class: Class,
        code: &'static str,
        upstream: &str,
        health: Health,
        local: &LocalApi,
    ) -> Self {
        let hostname = std::fs::read_to_string("/proc/sys/kernel/hostname");
        let screen_name = match local.screen_name() {
            Some(name) => name.to_owned(),
            None => hostname.unwrap_or_default().trim().to_owned(),
        };
        Self {
            class,
            code,
            upstream: upstream.to_owned(),
            screen_name,
            addresses: addresses(),
            synced: std::path::Path::new(SYNCED).exists(),
            last_contact: millis(health.last_contact),
            failing_since: millis(health.failing_since),
            tries: health.tries,
            version: env!("CARGO_PKG_VERSION"),
            // Light only once the helper knows FerroSpot's theme (#11).
            theme: if local.night_active() {
                Theme::Night
            } else {
                Theme::Dark
            },
        }
    }

    /// The whole page. Both JSON blocks are escaped so that nothing in them
    /// can end the `<script>` element they sit in.
    #[must_use]
    pub fn render(&self, locale: &Locale<'_>) -> String {
        let theme = match self.theme {
            Theme::Dark => "dark",
            Theme::Light => "light",
            Theme::Night => "night",
        };
        let data = serde_json::to_string(self).unwrap_or_else(|_| "{}".into());
        PAGE.replace("{{lang}}", locale.lang)
            .replace("{{dir}}", locale.dir)
            .replace("{{theme}}", theme)
            .replace("{{strings}}", &script_safe(locale.strings))
            .replace("{{page}}", &script_safe(&data))
    }
}

/// In JSON, `<` and `>` only appear inside strings, where `\u` escapes mean
/// the same.
fn script_safe(json: &str) -> String {
    json.replace('<', "\\u003c").replace('>', "\\u003e")
}

/// A top-level page load: the only request that gets the page instead of
/// the JSON error. Chromium sends `Sec-Fetch-Dest` on every request, and a
/// script can't set it.
#[must_use]
pub fn is_page_load(method: &Method, headers: &HeaderMap) -> bool {
    let get = method == Method::GET || method == Method::HEAD;
    get && headers
        .get("sec-fetch-dest")
        .is_some_and(|v| v == "document")
}

/// The page with its headers.
#[must_use]
pub fn response(status: StatusCode, page: &str) -> Response {
    let csp = HeaderValue::from_str(&CSP).unwrap_or(HeaderValue::from_static("default-src 'none'"));
    let headers = [
        (
            header::CONTENT_TYPE,
            HeaderValue::from_static("text/html; charset=utf-8"),
        ),
        (header::CACHE_CONTROL, HeaderValue::from_static("no-store")),
        (header::CONTENT_SECURITY_POLICY, csp),
        (
            header::X_CONTENT_TYPE_OPTIONS,
            HeaderValue::from_static("nosniff"),
        ),
        (
            header::REFERRER_POLICY,
            HeaderValue::from_static("no-referrer"),
        ),
    ];
    (status, headers, page.to_owned()).into_response()
}

/// The page's inline `<style>` and `<script>` are fixed, so their hashes are
/// too.
static CSP: LazyLock<String> = LazyLock::new(|| {
    format!(
        "default-src 'none'; style-src '{}'; script-src '{}'; connect-src 'self'; \
         base-uri 'none'; form-action 'none'; frame-ancestors 'none'",
        hash(inline(PAGE, "<style>", "</style>")),
        hash(inline(PAGE, "<script>", "</script>")),
    )
});

fn inline<'a>(page: &'a str, open: &str, close: &str) -> &'a str {
    let start = page.find(open).map_or(0, |i| i + open.len());
    let end = page[start..].find(close).map_or(start, |i| start + i);
    &page[start..end]
}

fn hash(text: &str) -> String {
    let digest = ring::digest::digest(&ring::digest::SHA256, text.as_bytes());
    format!("sha256-{}", base64(digest.as_ref()))
}

fn base64(bytes: &[u8]) -> String {
    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    let mut out = String::new();
    for chunk in bytes.chunks(3) {
        let bits = chunk.iter().fold(0u32, |n, b| (n << 8) | u32::from(*b));
        let bits = bits << (8 * (3 - chunk.len()));
        for digit in 0..4 {
            out.push(if digit <= chunk.len() {
                char::from(ALPHABET[(bits >> (18 - 6 * digit)) as usize & 63])
            } else {
                '='
            });
        }
    }
    out
}

/// The screen's own addresses, IPv4 first, without loopback and link-local
/// ones. Read from procfs: the standard library can't list interfaces.
#[must_use]
pub fn addresses() -> Vec<IpAddr> {
    let read = |path| std::fs::read_to_string(path).unwrap_or_default();
    let mut all = local_v4(&read("/proc/net/fib_trie"));
    all.extend(global_v6(&read("/proc/net/if_inet6")));
    all
}

/// The `/32 host LOCAL` entries of the kernel's routing trie: the addresses
/// on the box's own interfaces.
fn local_v4(trie: &str) -> Vec<IpAddr> {
    let mut found = Vec::new();
    let mut last: Option<Ipv4Addr> = None;
    for line in trie.lines() {
        let line = line.trim_start_matches([' ', '|', '+', '-']);
        if let Ok(ip) = line.trim().parse::<Ipv4Addr>() {
            last = Some(ip);
        } else if line.contains("/32 host LOCAL")
            && let Some(ip) = last.filter(|ip| !ip.is_loopback() && !ip.is_link_local())
            && !found.contains(&IpAddr::V4(ip))
        {
            found.push(IpAddr::V4(ip));
        }
    }
    found
}

/// Global IPv6 addresses: 32 hex digits, then the index, prefix, scope.
fn global_v6(table: &str) -> Vec<IpAddr> {
    let mut found = Vec::new();
    for line in table.lines() {
        let mut fields = line.split_whitespace();
        let hex = fields.next().unwrap_or_default();
        let scope = fields.nth(2);
        let Ok(bits) = u128::from_str_radix(hex, 16) else {
            continue;
        };
        let ip = Ipv6Addr::from(bits);
        if hex.len() == 32 && scope == Some("00") && !ip.is_loopback() {
            found.push(IpAddr::V6(ip));
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    fn page() -> Page {
        Page {
            class: Class::Refused,
            code: "connect: refused",
            upstream: "http://spot.local</script><b>".into(),
            screen_name: "Shack </script>".into(),
            addresses: vec![IpAddr::V4(Ipv4Addr::new(10, 0, 0, 5))],
            synced: true,
            last_contact: Some(1),
            failing_since: None,
            tries: 2,
            version: "0.1.0",
            theme: Theme::Night,
        }
    }

    #[test]
    fn values_cant_leave_their_script_block() {
        let html = page().render(&Locale::EN);
        assert_eq!(html.matches("</script>").count(), 3, "{html}");
        assert!(html.contains(r#""upstream":"http://spot.local\u003c/script\u003e\u003cb\u003e""#));
        assert!(html.contains(r#"data-theme="night""#) && html.contains(r#"lang="en" dir="ltr""#));
        assert!(html.contains(r#""class":"refused","code":"connect: refused""#));
        assert!(!html.contains("{{"), "a placeholder is left");
    }

    #[test]
    fn the_csp_holds_the_hashes_of_the_inline_style_and_script() {
        // From the page as rendered, so a placeholder that ever lands inside
        // the style or script (and changes its hash) fails here.
        let html = page().render(&Locale::EN);
        let script = inline(&html, "<script>", "</script>");
        let style = inline(&html, "<style>", "</style>");
        assert!(script.contains("use strict"), "the page's own script");
        assert!(style.contains(":root"), "the page's own style");
        assert!(
            CSP.contains(&format!("script-src '{}'", hash(script))),
            "{}",
            *CSP
        );
        assert!(
            CSP.contains(&format!("style-src '{}'", hash(style))),
            "{}",
            *CSP
        );
        assert!(!CSP.contains("unsafe"));
        assert_eq!(base64(b"ab"), "YWI=");
        assert_eq!(base64(b"abcd"), "YWJjZA==");
    }

    #[test]
    fn health_counts_failures_until_an_answer() {
        let mut h = Health::default();
        h.failed();
        let since = h.failing_since;
        h.failed();
        assert_eq!((h.tries, h.failing_since, h.last_contact), (2, since, None));
        h.answered();
        assert_eq!((h.tries, h.failing_since), (0, None));
        assert!(h.last_contact.is_some());
    }

    #[test]
    fn only_a_document_load_gets_the_page() {
        let mut headers = HeaderMap::new();
        assert!(!is_page_load(&Method::GET, &headers));
        headers.insert("sec-fetch-dest", HeaderValue::from_static("document"));
        assert!(is_page_load(&Method::GET, &headers));
        assert!(!is_page_load(&Method::POST, &headers));
        headers.insert("sec-fetch-dest", HeaderValue::from_static("empty"));
        assert!(!is_page_load(&Method::GET, &headers));
    }

    #[test]
    fn the_screens_addresses_are_read_from_procfs() {
        let trie = "Main:\n  +-- 0.0.0.0/0 3 0 5\n     |-- 0.0.0.0\n        /0 universe UNICAST\n\
                    Local:\n     |-- 10.0.0.5\n        /32 host LOCAL\n     |-- 127.0.0.1\n\
                    \x20       /32 host LOCAL\n     |-- 10.0.0.255\n        /32 link BROADCAST\n\
                    \x20    |-- 10.0.0.5\n        /32 host LOCAL\n     |-- 169.254.7.9\n\
                    \x20       /32 host LOCAL\n";
        assert_eq!(local_v4(trie), [IpAddr::V4(Ipv4Addr::new(10, 0, 0, 5))]);
        let v6 = "00000000000000000000000000000001 01 80 10 80 lo\n\
                  fe800000000000000000000000000001 02 40 20 80 eth0\n\
                  20010db8000000000000000000000002 02 40 00 00 eth0\nbad line\n";
        let want: IpAddr = "2001:db8::2".parse().unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(global_v6(v6), [want]);
        // Whatever the box: never a loopback or IPv4 link-local address.
        let v4_link_local = |ip: &IpAddr| matches!(ip, IpAddr::V4(v4) if v4.is_link_local());
        assert!(
            addresses()
                .iter()
                .all(|ip| !ip.is_loopback() && !v4_link_local(ip))
        );
    }

    #[test]
    fn every_class_has_its_own_key() {
        let keys = Class::ALL.map(Class::key);
        assert_eq!(
            keys,
            ["network", "refused", "timeout", "dns", "tls", "wrong"]
        );
    }
}
