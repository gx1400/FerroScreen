// SPDX-License-Identifier: GPL-3.0-or-later
//! `ferroscreen.toml`: loading and validation (#9).
//!
//! Every value is checked here, not trusted: the listen address must be
//! loopback (FS-NFR-16), and the file must never hold the screen key itself
//! (that only comes from `key_file` or a systemd credential).

use std::fmt;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};

use serde::Deserialize;
use toml::Spanned;

/// Where the config lives unless `--config` says otherwise.
pub const DEFAULT_PATH: &str = "/etc/ferroscreen/ferroscreen.toml";
/// The proxy origin the kiosk browser opens. Host actions (#36, #37) will get
/// a separate, helper-owned origin; this one only ever serves the proxy.
pub const DEFAULT_LISTEN: &str = "127.0.0.1:7391";
/// Where pairing (#24) stores the screen key.
pub const DEFAULT_KEY_FILE: &str = "/var/lib/ferroscreen/key";
const MAX_SCREEN_NAME: usize = 64;

/// A validated configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    /// `FerroSpot` or hub base URL, `http` or `https`, without a trailing `/`.
    pub upstream: String,
    /// Always a loopback address.
    pub listen: SocketAddr,
    pub screen_name: Option<String>,
    /// Absolute path of the screen key file.
    pub key_file: PathBuf,
}

/// One problem in the config file, with its line where known.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigError {
    pub line: Option<usize>,
    pub message: String,
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.line {
            Some(n) => write!(f, "line {n}: {}", self.message),
            None => f.write_str(&self.message),
        }
    }
}

impl ConfigError {
    fn at(src: &str, offset: Option<usize>, message: impl Into<String>) -> Self {
        Self {
            line: offset.map(|o| line_of(src, o)),
            message: message.into(),
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Raw {
    upstream: Option<Spanned<String>>,
    listen: Option<Spanned<String>>,
    screen_name: Option<Spanned<String>>,
    key_file: Option<Spanned<String>>,
}

/// Reads and validates the config file at `path`.
pub fn load(path: &Path) -> Result<Config, Vec<ConfigError>> {
    let src = std::fs::read_to_string(path).map_err(|e| {
        vec![ConfigError {
            line: None,
            message: format!("cannot read {}: {e}", path.display()),
        }]
    })?;
    parse(&src)
}

/// Parses and validates config text, collecting every problem found.
pub fn parse(src: &str) -> Result<Config, Vec<ConfigError>> {
    let table: toml::Table = toml::from_str(src).map_err(|e| vec![toml_error(src, &e)])?;
    let mut errors = Vec::new();
    find_secrets(src, &table, "", &mut errors);
    if !errors.is_empty() {
        return Err(errors);
    }
    let raw: Raw = toml::from_str(src).map_err(|e| vec![toml_error(src, &e)])?;

    let upstream = match raw.upstream {
        None => {
            errors.push(ConfigError::at(src, None, "`upstream` is required"));
            None
        }
        Some(v) => check(src, &v, &mut errors, validate_upstream),
    };
    let listen = match raw.listen {
        None => DEFAULT_LISTEN.parse().ok(),
        Some(v) => check(src, &v, &mut errors, validate_listen),
    };
    let screen_name = raw
        .screen_name
        .and_then(|v| check(src, &v, &mut errors, validate_screen_name));
    let key_file = match raw.key_file {
        None => Some(PathBuf::from(DEFAULT_KEY_FILE)),
        Some(v) => check(src, &v, &mut errors, validate_key_file),
    };

    match (upstream, listen, key_file) {
        (Some(upstream), Some(listen), Some(key_file)) if errors.is_empty() => Ok(Config {
            upstream,
            listen,
            screen_name,
            key_file,
        }),
        _ => Err(errors),
    }
}

fn check<T>(
    src: &str,
    value: &Spanned<String>,
    errors: &mut Vec<ConfigError>,
    validate: fn(&str) -> Result<T, String>,
) -> Option<T> {
    validate(value.get_ref())
        .map_err(|msg| errors.push(ConfigError::at(src, Some(value.span().start), msg)))
        .ok()
}

fn toml_error(src: &str, e: &toml::de::Error) -> ConfigError {
    ConfigError::at(src, e.span().map(|s| s.start), e.message().trim())
}

fn line_of(src: &str, offset: usize) -> usize {
    src.as_bytes()
        .iter()
        .take(offset)
        .filter(|&&b| b == b'\n')
        .count()
        + 1
}

/// Names that look like a secret value. The key must never sit in this file.
fn is_secret_name(name: &str) -> bool {
    let n = name.to_ascii_lowercase();
    n == "key"
        || n.ends_with("_key")
        || n.ends_with("apikey")
        || ["token", "secret", "password"]
            .iter()
            .any(|w| n.contains(w))
}

fn find_secrets(src: &str, table: &toml::Table, prefix: &str, errors: &mut Vec<ConfigError>) {
    for (name, value) in table {
        let full = format!("{prefix}{name}");
        if is_secret_name(name) {
            let line = line_of_key(src, name);
            let msg = format!(
                "`{full}` looks like a secret: the screen key never goes in the config file; \
                 put it in `key_file` or a systemd credential"
            );
            errors.push(ConfigError { line, message: msg });
        } else if let toml::Value::Table(inner) = value {
            find_secrets(src, inner, &format!("{full}."), errors);
        }
    }
}

/// The first line that assigns `name` (bare or quoted).
fn line_of_key(src: &str, name: &str) -> Option<usize> {
    src.lines()
        .position(|l| {
            let l = l.trim_start();
            [name.to_owned(), format!("\"{name}\""), format!("'{name}'")]
                .iter()
                .any(|k| {
                    l.strip_prefix(k.as_str())
                        .is_some_and(|r| r.trim_start().starts_with('='))
                })
        })
        .map(|i| i + 1)
}

fn validate_upstream(s: &str) -> Result<String, String> {
    let rest = s
        .strip_prefix("http://")
        .or_else(|| s.strip_prefix("https://"))
        .ok_or_else(|| format!("`upstream` must start with http:// or https://, got {s:?}"))?;
    if s.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("`upstream` must not contain spaces or control characters".into());
    }
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.contains('@') {
        return Err(
            "`upstream` must not carry a user or password; the key comes from `key_file`".into(),
        );
    }
    if authority.is_empty() || authority.starts_with(':') {
        return Err("`upstream` has no host".into());
    }
    if rest.contains(['?', '#']) {
        return Err("`upstream` must not have a query or fragment".into());
    }
    Ok(s.trim_end_matches('/').to_owned())
}

fn validate_listen(s: &str) -> Result<SocketAddr, String> {
    let addr: SocketAddr = s
        .parse()
        .map_err(|_| format!("`listen` must be an IP address and port, got {s:?}"))?;
    if !addr.ip().is_loopback() {
        return Err(format!(
            "refusing `listen` = {addr}: ferroscreend only listens on loopback (FS-NFR-16)"
        ));
    }
    Ok(addr)
}

fn validate_screen_name(s: &str) -> Result<String, String> {
    let n = s.trim();
    if n.is_empty() || n.chars().count() > MAX_SCREEN_NAME || n.chars().any(char::is_control) {
        return Err(format!(
            "`screen_name` must be 1 to {MAX_SCREEN_NAME} printable characters"
        ));
    }
    Ok(n.to_owned())
}

fn validate_key_file(s: &str) -> Result<PathBuf, String> {
    let p = PathBuf::from(s);
    if !p.is_absolute() {
        return Err(format!("`key_file` must be an absolute path, got {s:?}"));
    }
    Ok(p)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn errs(src: &str) -> Vec<String> {
        match parse(src) {
            Ok(c) => panic!("expected errors, got {c:?}"),
            Err(e) => e.iter().map(ToString::to_string).collect(),
        }
    }

    #[test]
    fn minimal_config_takes_the_defaults() {
        let c =
            parse("upstream = \"http://127.0.0.1:8080/\"\n").unwrap_or_else(|e| panic!("{e:?}"));
        assert_eq!(c.upstream, "http://127.0.0.1:8080");
        assert_eq!(c.listen.to_string(), DEFAULT_LISTEN);
        assert_eq!(c.key_file, PathBuf::from(DEFAULT_KEY_FILE));
        assert_eq!(c.screen_name, None);
    }

    #[test]
    fn full_config_parses() {
        let src = "upstream = \"https://hub.example:8443/spot\"\nlisten = \"[::1]:9000\"\n\
                   screen_name = \" Shack \"\nkey_file = \"/run/fs/key\"\n";
        let c = parse(src).unwrap_or_else(|e| panic!("{e:?}"));
        assert_eq!(c.upstream, "https://hub.example:8443/spot");
        assert_eq!(c.listen.to_string(), "[::1]:9000");
        assert_eq!(c.screen_name.as_deref(), Some("Shack"));
        assert_eq!(c.key_file, PathBuf::from("/run/fs/key"));
    }

    #[test]
    fn non_loopback_listen_is_refused_with_its_line() {
        for addr in [
            "0.0.0.0:7391",
            "192.168.1.5:7391",
            "[::]:7391",
            "[::ffff:127.0.0.1]:1",
        ] {
            let e = errs(&format!("upstream = \"http://a\"\n\nlisten = \"{addr}\"\n"));
            assert_eq!(e.len(), 1, "{addr}: {e:?}");
            assert!(
                e[0].starts_with("line 3: refusing `listen`"),
                "{addr}: {e:?}"
            );
        }
        let e = errs("upstream = \"http://a\"\nlisten = \"localhost:7391\"\n");
        assert!(e[0].contains("IP address and port"), "{e:?}");
    }

    #[test]
    fn unknown_keys_and_syntax_errors_name_the_line() {
        let e = errs("upstream = \"http://a\"\ndisplay_rotate = 90\n");
        assert!(
            e[0].starts_with("line 2:") && e[0].contains("display_rotate"),
            "{e:?}"
        );
        let e = errs("upstream = \"http://a\"\nlisten = \n");
        assert!(e[0].starts_with("line 2:"), "{e:?}");
        let e = errs("upstream = 7\n");
        assert!(e[0].starts_with("line 1:"), "{e:?}");
    }

    #[test]
    fn a_literal_key_is_refused_wherever_it_sits() {
        let src = "upstream = \"http://a\"\nkey = \"abc\"\n[later]\n  'api_token' = \"x\"\n";
        let e = errs(src);
        assert_eq!(e.len(), 2, "{e:?}");
        assert!(
            e.iter()
                .any(|m| m.starts_with("line 2: `key` looks like a secret")),
            "{e:?}"
        );
        assert!(
            e.iter().any(|m| m.starts_with("line 4: `later.api_token`")),
            "{e:?}"
        );
        for name in ["screen_key", "apikey", "PASSWORD", "client_secret"] {
            assert!(is_secret_name(name), "{name}");
        }
        for name in ["key_file", "upstream", "keyboard"] {
            assert!(!is_secret_name(name), "{name}");
        }
    }

    #[test]
    fn bad_values_are_all_reported() {
        let src = "upstream = \"ftp://a\"\nlisten = \"0.0.0.0:1\"\nscreen_name = \"\"\nkey_file = \"key\"\n";
        let e = errs(src);
        assert_eq!(e.len(), 4, "{e:?}");
        for (i, m) in e.iter().enumerate() {
            assert!(m.starts_with(&format!("line {}:", i + 1)), "{e:?}");
        }
        assert_eq!(
            errs("listen = \"127.0.0.1:1\"\n"),
            ["`upstream` is required"]
        );
    }

    #[test]
    fn upstream_rules() {
        assert!(
            validate_upstream("https://u:p@hub").is_err_and(|m| m.contains("user or password"))
        );
        assert!(validate_upstream("http://").is_err_and(|m| m.contains("no host")));
        assert!(validate_upstream("http://:80").is_err_and(|m| m.contains("no host")));
        assert!(validate_upstream("http://a/?x=1").is_err_and(|m| m.contains("query")));
        assert!(validate_upstream("http://a b").is_err_and(|m| m.contains("spaces")));
        assert_eq!(validate_upstream("http://a/b/"), Ok("http://a/b".into()));
    }

    #[test]
    fn load_reads_the_file_or_says_why_not() {
        let dir = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        let path = dir.path().join("ferroscreen.toml");
        let e = load(&path).err().unwrap_or_default();
        assert!(e[0].message.starts_with("cannot read"), "{e:?}");
        std::fs::write(&path, "upstream = \"http://a\"\n").unwrap_or_else(|e| panic!("{e}"));
        assert!(load(&path).is_ok());
    }
}
