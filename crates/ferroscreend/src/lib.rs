// SPDX-License-Identifier: GPL-3.0-or-later
//! `ferroscreend`: the loopback helper between the screen's kiosk browser and
//! `FerroSpot` (#9). This part loads the config, finds the screen key and
//! reports both with `--check-config`; the listener follows in part 3 of #9,
//! the proxy itself with #10.

pub mod config;
pub mod key;

use std::fmt::Write as _;
use std::path::Path;

use crate::key::KeySource;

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

#[cfg(test)]
mod tests {
    use super::*;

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
