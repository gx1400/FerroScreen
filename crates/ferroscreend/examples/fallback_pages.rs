// SPDX-License-Identifier: GPL-3.0-or-later
//! Writes the fallback page (#12) for every class and theme, as the helper
//! renders it, plus the pseudo-locale and RTL variants, for
//! `scripts/fallback-screenshots.mjs` and its axe run. Fixed facts, so the
//! screenshots don't change from run to run.
//!
//! `cargo run --example fallback_pages -- <out dir>`

use std::net::IpAddr;
use std::path::PathBuf;

use ferroscreend::fallback::{Class, Locale, Page, Theme};

/// 2026-12-25 12:03 and 13:41 UTC: the screenshots pin the clock to 14:07.
const CONTACT: u128 = 1_798_200_180_000;
const FAILING: u128 = 1_798_206_060_000;

fn page(class: Class, theme: Theme, synced: bool) -> Page {
    let code = match class {
        Class::Network => "connect: no route",
        Class::Refused => "connect: refused",
        Class::Timeout => "connect: timed out",
        Class::Dns => "dns: name not found",
        Class::Tls => "tls: certificate not accepted",
        Class::Wrong => "http: not an answer FerroScreen can use",
    };
    let ip = |s: &str| s.parse::<IpAddr>().unwrap_or_else(|e| panic!("{e}"));
    Page {
        class,
        code,
        upstream: "http://ferrospot.local".into(),
        screen_name: "Shack screen".into(),
        addresses: vec![ip("192.168.1.42"), ip("fd00::42")],
        synced,
        last_contact: Some(CONTACT),
        failing_since: Some(FAILING),
        tries: 7,
        version: env!("CARGO_PKG_VERSION"),
        theme,
    }
}

/// Every message's text 30 % longer, with accents, ICU syntax kept: text
/// sits at brace depth 0, and at depth 2 inside a plural's forms.
fn pseudo(strings: &str) -> String {
    let table: serde_json::Map<String, serde_json::Value> =
        serde_json::from_str(strings).unwrap_or_else(|e| panic!("{e}"));
    let mut out = serde_json::Map::new();
    for (key, value) in table {
        let Some(text) = value.as_str().filter(|_| !key.starts_with('@')) else {
            out.insert(key, value);
            continue;
        };
        let mut depth = 0;
        let mut long = String::from("[");
        for c in text.chars() {
            depth += i32::from(c == '{') - i32::from(c == '}');
            let plain = depth == 0 || (depth == 2 && c != '{');
            long.push(match c {
                'a' if plain => 'á',
                'e' if plain => 'é',
                'o' if plain => 'ö',
                'u' if plain => 'ü',
                'i' if plain => 'ï',
                c => c,
            });
        }
        let pad = text.chars().count() * 3 / 10;
        long.push(' ');
        long.push_str(&"~".repeat(pad));
        long.push(']');
        out.insert(key, long.into());
    }
    serde_json::Value::Object(out).to_string()
}

fn main() {
    let dir = PathBuf::from(std::env::args().nth(1).unwrap_or_else(|| "pages".into()));
    std::fs::create_dir_all(&dir).unwrap_or_else(|e| panic!("{e}"));
    let write = |name: &str, html: String| {
        std::fs::write(dir.join(format!("{name}.html")), html).unwrap_or_else(|e| panic!("{e}"));
    };
    for class in Class::ALL {
        for (theme, name) in [
            (Theme::Dark, "dark"),
            (Theme::Light, "light"),
            (Theme::Night, "night"),
        ] {
            let html = page(class, theme, true).render(&Locale::EN);
            write(&format!("unreachable-{}-{name}", class.key()), html);
        }
    }
    let unsynced = page(Class::Network, Theme::Night, false).render(&Locale::EN);
    write("unreachable-network-night-unsynced", unsynced);
    let long = pseudo(Locale::EN.strings);
    let refused = page(Class::Refused, Theme::Dark, true);
    let locale = |lang, dir| Locale {
        lang,
        dir,
        strings: &long,
    };
    write(
        "unreachable-refused-dark-pseudo",
        refused.render(&locale("en-XA", "ltr")),
    );
    write(
        "unreachable-refused-dark-rtl",
        refused.render(&locale("ar-XB", "rtl")),
    );
    // The page's real headers, CSP included, for the screenshots to send.
    let response = ferroscreend::fallback::response(axum::http::StatusCode::BAD_GATEWAY, "");
    let headers: serde_json::Map<_, _> = response
        .headers()
        .iter()
        .map(|(k, v)| (k.to_string(), v.to_str().unwrap_or_default().into()))
        .collect();
    let headers = serde_json::Value::Object(headers).to_string();
    std::fs::write(dir.join("headers.json"), headers).unwrap_or_else(|e| panic!("{e}"));
}
