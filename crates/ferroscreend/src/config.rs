// SPDX-License-Identifier: GPL-3.0-or-later
//! `ferroscreen.toml`: loading and validation (#9).
//!
//! Every value is checked here, not trusted: the listen address must be
//! loopback (FS-NFR-16), and the file must never hold the screen key itself
//! (that only comes from `key_file` or a systemd credential). Error messages
//! never repeat a value from the file, since a misplaced key or password would
//! then reach `--check-config` output and the journal (FS-NFR-9).

use std::fmt;
use std::net::{Ipv6Addr, SocketAddr};
use std::path::{Path, PathBuf};

use toml::de::{DeTable, DeValue};

/// Where the config lives unless `--config` says otherwise.
pub const DEFAULT_PATH: &str = "/etc/ferroscreen/ferroscreen.toml";
/// The proxy origin the kiosk browser opens. Host actions (#36, #37) will get
/// a separate, helper-owned origin; this one only ever serves the proxy.
pub const DEFAULT_LISTEN: &str = "127.0.0.1:7391";
/// Where pairing (#24) stores the screen key.
pub const DEFAULT_KEY_FILE: &str = "/var/lib/ferroscreen/key";
const MAX_SCREEN_NAME: usize = 64;
const MAX_DEVICE_NAME: usize = 64;
const KNOWN_KEYS: [&str; 7] = [
    "upstream",
    "upstream_ca_file",
    "listen",
    "screen_name",
    "key_file",
    "backlight_device",
    "output",
];

/// A validated configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    /// `FerroSpot` or hub base URL, `http` or `https`, without a trailing `/`.
    pub upstream: String,
    /// Absolute path of a PEM file: the only CA certificates an `https`
    /// upstream is checked against. The system roots when unset.
    pub upstream_ca_file: Option<PathBuf>,
    /// Always a loopback address.
    pub listen: SocketAddr,
    pub screen_name: Option<String>,
    /// Absolute path of the screen key file.
    pub key_file: PathBuf,
    /// A device under `/sys/class/backlight`, for boxes with more than one.
    pub backlight_device: Option<String>,
    /// The output `wlopm` blanks where there's no backlight; all when unset.
    pub output: Option<String>,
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

/// A known key as found in the file: its string value (`None` when it has
/// another type, already reported) and where the value starts.
type Found<'a> = (Option<&'a str>, usize);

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

/// Parses and validates config text. A syntax error stops the parse; after
/// that, every unknown key, secret-looking key and bad value is reported, in
/// line order.
pub fn parse(src: &str) -> Result<Config, Vec<ConfigError>> {
    let doc = DeTable::parse(src).map_err(|e| vec![toml_error(src, &e)])?;
    let mut errors = Vec::new();
    let mut found: Vec<(&str, Found<'_>)> = Vec::new();
    for (key, value) in doc.get_ref() {
        let name: &str = key.get_ref();
        let at = value.span().start;
        if KNOWN_KEYS.contains(&name) {
            let s = value.get_ref().as_str();
            if s.is_none() {
                errors.push(ConfigError::at(
                    src,
                    Some(at),
                    format!("`{name}` must be a string"),
                ));
            }
            found.push((name, (s, at)));
        } else {
            refuse_unknown(src, name, key.span().start, value.get_ref(), &mut errors);
        }
    }
    let get = |n: &str| found.iter().find(|f| f.0 == n).map(|f| f.1);

    let upstream = match get("upstream") {
        None => {
            errors.push(ConfigError::at(src, None, "`upstream` is required"));
            None
        }
        Some(v) => check(src, v, &mut errors, validate_upstream),
    };
    let upstream_ca_file = get("upstream_ca_file").and_then(|v| {
        let file = check(src, v, &mut errors, validate_ca_file);
        // A pin that does nothing would look like protection.
        if upstream
            .as_ref()
            .is_some_and(|u| !u.starts_with("https://"))
        {
            let msg = "`upstream_ca_file` needs an https `upstream`";
            errors.push(ConfigError::at(src, Some(v.1), msg));
        }
        file
    });
    let listen = match get("listen") {
        None => DEFAULT_LISTEN.parse().ok(),
        Some(v) => check(src, v, &mut errors, validate_listen),
    };
    let screen_name =
        get("screen_name").and_then(|v| check(src, v, &mut errors, validate_screen_name));
    let key_file = match get("key_file") {
        None => Some(PathBuf::from(DEFAULT_KEY_FILE)),
        Some(v) => check(src, v, &mut errors, validate_key_file),
    };

    let backlight_device =
        get("backlight_device").and_then(|v| check(src, v, &mut errors, validate_backlight));
    let output = get("output").and_then(|v| check(src, v, &mut errors, validate_output));

    match (upstream, listen, key_file) {
        (Some(upstream), Some(listen), Some(key_file)) if errors.is_empty() => Ok(Config {
            upstream,
            upstream_ca_file,
            listen,
            screen_name,
            key_file,
            backlight_device,
            output,
        }),
        _ => {
            errors.sort_by_key(|e| e.line);
            Err(errors)
        }
    }
}

fn check<T>(
    src: &str,
    (value, at): Found<'_>,
    errors: &mut Vec<ConfigError>,
    validate: fn(&str) -> Result<T, String>,
) -> Option<T> {
    validate(value?)
        .map_err(|msg| errors.push(ConfigError::at(src, Some(at), msg)))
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

/// Reports the secret-looking keys at or under an unknown top-level key, or,
/// when there are none, the unknown key itself.
fn refuse_unknown(
    src: &str,
    name: &str,
    at: usize,
    value: &DeValue<'_>,
    errors: &mut Vec<ConfigError>,
) {
    let before = errors.len();
    find_secrets(src, name, name, at, value, errors);
    if errors.len() == before {
        errors.push(ConfigError::at(
            src,
            Some(at),
            format!("unknown key `{name}`"),
        ));
    }
}

fn find_secrets(
    src: &str,
    path: &str,
    name: &str,
    at: usize,
    value: &DeValue<'_>,
    errors: &mut Vec<ConfigError>,
) {
    if is_secret_name(name) {
        let msg = format!(
            "`{path}` looks like a secret: the screen key never goes in the config file; \
             put it in `key_file` or a systemd credential"
        );
        errors.push(ConfigError::at(src, Some(at), msg));
        return;
    }
    match value {
        DeValue::Table(table) => {
            for (key, inner) in table {
                let n: &str = key.get_ref();
                let p = format!("{path}.{n}");
                find_secrets(src, &p, n, key.span().start, inner.get_ref(), errors);
            }
        }
        DeValue::Array(items) => {
            for item in items {
                find_secrets(src, path, name, at, item.get_ref(), errors);
            }
        }
        _ => {}
    }
}

fn validate_upstream(s: &str) -> Result<String, String> {
    if s.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("`upstream` must not contain spaces or control characters".into());
    }
    // The user/password check runs first, so a password in a URL with a
    // wrong or missing scheme gets the message that names the real problem.
    let rest = s.split_once("://").map_or(s, |(_, r)| r);
    let authority = rest.split(['/', '?', '#']).next().unwrap_or_default();
    if authority.contains('@') {
        return Err(
            "`upstream` must not carry a user or password; the key comes from `key_file`".into(),
        );
    }
    let rest = s
        .strip_prefix("http://")
        .or_else(|| s.strip_prefix("https://"))
        .ok_or("`upstream` must start with http:// or https://")?;
    check_authority(authority)?;
    if rest.contains(['?', '#']) {
        return Err("`upstream` must not have a query or fragment".into());
    }
    Ok(s.trim_end_matches('/').to_owned())
}

/// `host[:port]`: the host is `[IPv6]` or ASCII letters, digits, `-` and `.`;
/// the port is 1 to 65535.
fn check_authority(authority: &str) -> Result<(), String> {
    let port = if let Some(v6) = authority.strip_prefix('[') {
        let (addr, after) = v6
            .split_once(']')
            .ok_or("`upstream` has an unclosed `[` in its host")?;
        if addr.parse::<Ipv6Addr>().is_err() {
            return Err("`upstream` has a bad IPv6 address in `[...]`".into());
        }
        match after {
            "" => None,
            _ => Some(
                after
                    .strip_prefix(':')
                    .ok_or("`upstream` has text after `]`")?,
            ),
        }
    } else {
        let (host, port) = authority
            .split_once(':')
            .map_or((authority, None), |(h, p)| (h, Some(p)));
        if host.is_empty() {
            return Err("`upstream` has no host".into());
        }
        if !host
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.')
        {
            return Err("`upstream` host may only hold letters, digits, `-` and `.`".into());
        }
        port
    };
    if let Some(p) = port
        && !p.parse::<u16>().is_ok_and(|n| n != 0)
    {
        return Err("`upstream` port must be a number from 1 to 65535".into());
    }
    Ok(())
}

fn validate_listen(s: &str) -> Result<SocketAddr, String> {
    let addr: SocketAddr = s
        .parse()
        .map_err(|_| "`listen` must be an IP address and port".to_owned())?;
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

/// A plain device or output name: it becomes a path part under
/// `/sys/class/backlight` or an argument to `wlopm`, so no `/`, no leading
/// `.` (no `..`) and no leading `-` (not an option).
fn is_device_name(s: &str) -> bool {
    (1..=MAX_DEVICE_NAME).contains(&s.len())
        && !s.starts_with(['.', '-'])
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_.:".contains(c))
}

fn validate_backlight(s: &str) -> Result<String, String> {
    if !is_device_name(s) {
        return Err(format!(
            "`backlight_device` must be a name under /sys/class/backlight: 1 to {MAX_DEVICE_NAME} \
             letters, digits, `-`, `_`, `.` or `:`"
        ));
    }
    Ok(s.to_owned())
}

fn validate_output(s: &str) -> Result<String, String> {
    if s != "*" && !is_device_name(s) {
        return Err(format!(
            "`output` must be `*` or an output name such as HDMI-A-1: 1 to {MAX_DEVICE_NAME} \
             letters, digits, `-`, `_`, `.` or `:`"
        ));
    }
    Ok(s.to_owned())
}

fn validate_ca_file(s: &str) -> Result<PathBuf, String> {
    let p = PathBuf::from(s);
    if !p.is_absolute() {
        return Err("`upstream_ca_file` must be an absolute path".into());
    }
    Ok(p)
}

fn validate_key_file(s: &str) -> Result<PathBuf, String> {
    let p = PathBuf::from(s);
    if !p.is_absolute() {
        return Err("`key_file` must be an absolute path".into());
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
        let c = parse("upstream = \"http://a\"\nlisten = \"127.0.0.1:0\"\n");
        assert!(c.is_ok_and(|c| c.listen.port() == 0));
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
    fn unknown_keys_bad_types_and_syntax_errors_name_the_line() {
        let e = errs("upstream = \"http://a\"\ndisplay_rotate = 90\n");
        assert_eq!(e, ["line 2: unknown key `display_rotate`"]);
        let e = errs("upstream = \"http://a\"\nlisten = \n");
        assert!(e[0].starts_with("line 2:"), "{e:?}");
        assert_eq!(
            errs("upstream = 7\n"),
            ["line 1: `upstream` must be a string"]
        );
        let e = errs("upstream = \"http://a\"\nkey_file = 12345678\n");
        assert_eq!(e, ["line 2: `key_file` must be a string"]);
    }

    #[test]
    fn a_literal_key_is_refused_wherever_it_sits() {
        let src = "upstream = \"http://a\"\nkey = \"abc\"\n[later]\n  'api_token' = \"x\"\n";
        let e = errs(src);
        assert_eq!(e.len(), 2, "{e:?}");
        assert!(
            e[0].starts_with("line 2: `key` looks like a secret"),
            "{e:?}"
        );
        assert!(e[1].starts_with("line 4: `later.api_token`"), "{e:?}");
        for name in ["screen_key", "apikey", "PASSWORD", "client_secret"] {
            assert!(is_secret_name(name), "{name}");
        }
        for name in ["key_file", "upstream", "keyboard"] {
            assert!(!is_secret_name(name), "{name}");
        }
    }

    #[test]
    fn secret_keys_get_their_own_line_at_any_depth() {
        let lines = |src: &str| -> Vec<String> {
            errs(src)
                .iter()
                .filter(|m| m.contains("looks like a secret"))
                .map(|m| m.split(':').next().unwrap_or_default().to_owned())
                .collect()
        };
        let up = "upstream = \"http://a\"\n";
        assert_eq!(
            lines(&format!("{up}[a]\ntoken = \"x\"\n[b]\ntoken = \"y\"\n")),
            ["line 3", "line 5"]
        );
        let src = format!("{up}screen_name = \"\"\"\nkey = 1\n\"\"\"\nkey = \"abc\"\n");
        assert_eq!(lines(&src), ["line 5"]);
        assert_eq!(lines(&format!("{up}\na.token = \"x\"\n")), ["line 3"]);
        assert_eq!(lines(&format!("{up}a = {{ token = \"x\" }}\n")), ["line 2"]);
        assert_eq!(
            lines(&format!("{up}[[a]]\nb = 1\n[[a]]\ntoken = \"x\"\n")),
            ["line 5"]
        );
    }

    #[test]
    fn every_error_in_the_file_is_reported() {
        let src = "upstream = \"http://a\"\nlisten = \"0.0.0.0:1\"\nbogus = 1\nbogus2 = 2\n";
        let e = errs(src);
        assert_eq!(e.len(), 3, "{e:?}");
        assert!(e[0].starts_with("line 2: refusing `listen`"), "{e:?}");
        assert_eq!(
            e[1..],
            [
                "line 3: unknown key `bogus`",
                "line 4: unknown key `bogus2`"
            ]
        );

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
    fn errors_never_repeat_a_value() {
        for (src, secret) in [
            (
                "upstream = \"http://a\"\nkey_file = \"fsk_test_key_123\"\n",
                "fsk_test_key_123",
            ),
            ("upstream = \"user:hunter2pw@host\"\n", "hunter2pw"),
            ("upstream = \"ftp://user:hunter2pw@host\"\n", "hunter2pw"),
            (
                "upstream = \"http://a\"\nlisten = \"hunter2pw\"\n",
                "hunter2pw",
            ),
        ] {
            let e = errs(src);
            assert!(e.iter().all(|m| !m.contains(secret)), "{e:?}");
        }
        assert!(errs("upstream = \"user:hunter2pw@host\"\n")[0].contains("user or password"));
    }

    #[test]
    fn upstream_rules() {
        for (bad, why) in [
            ("https://u:***@hub", "user or password"),
            ("http://", "no host"),
            ("http://:80", "no host"),
            ("http://a/?x=1", "query"),
            ("http://a b", "spaces"),
            ("hub.example", "http:// or https://"),
            ("http://a:notaport", "port"),
            ("http://a:99999", "port"),
            ("http://a:0", "port"),
            ("http://a:", "port"),
            ("http://a:80:90", "port"),
            ("http://[::1", "unclosed"),
            ("http://[::1]x", "after `]`"),
            ("http://[zz]:80", "IPv6"),
            ("http://%00", "letters, digits"),
        ] {
            assert!(
                validate_upstream(bad).is_err_and(|m| m.contains(why)),
                "{bad}: {:?}",
                validate_upstream(bad)
            );
        }
        for (good, out) in [
            ("http://a/b/", "http://a/b"),
            ("http://[::1]:8080", "http://[::1]:8080"),
            ("http://[::1]", "http://[::1]"),
            (
                "https://hub.example:8443/spot",
                "https://hub.example:8443/spot",
            ),
        ] {
            assert_eq!(validate_upstream(good), Ok(out.into()));
        }
    }

    #[test]
    fn a_pinned_ca_is_an_absolute_path_for_an_https_upstream() {
        let c = parse("upstream = \"https://a\"\nupstream_ca_file = \"/etc/ferroscreen/ca.pem\"\n");
        let c = c.unwrap_or_else(|e| panic!("{e:?}"));
        let pinned = PathBuf::from("/etc/ferroscreen/ca.pem");
        assert_eq!(c.upstream_ca_file, Some(pinned));
        let c = parse("upstream = \"https://a\"\n").unwrap_or_else(|e| panic!("{e:?}"));
        assert_eq!(c.upstream_ca_file, None);
        assert_eq!(
            errs("upstream = \"https://a\"\nupstream_ca_file = \"ca.pem\"\n"),
            ["line 2: `upstream_ca_file` must be an absolute path"]
        );
        assert_eq!(
            errs("upstream = \"http://a\"\nupstream_ca_file = \"/ca.pem\"\n"),
            ["line 2: `upstream_ca_file` needs an https `upstream`"]
        );
        assert!(!is_secret_name("upstream_ca_file"));
    }

    #[test]
    fn display_names_are_plain_names() {
        let up = "upstream = \"http://a\"\n";
        let c = parse(&format!(
            "{up}backlight_device = \"10-0045\"\noutput = \"HDMI-A-1\"\n"
        ));
        let c = c.unwrap_or_else(|e| panic!("{e:?}"));
        assert_eq!(c.backlight_device.as_deref(), Some("10-0045"));
        assert_eq!(c.output.as_deref(), Some("HDMI-A-1"));
        let c = parse(&format!("{up}output = \"*\"\n")).unwrap_or_else(|e| panic!("{e:?}"));
        assert_eq!((c.backlight_device, c.output.as_deref()), (None, Some("*")));
        let long = "a".repeat(65);
        for bad in ["..", "../x", "a/b", "-x", "", "a b", "é", long.as_str()] {
            let e = errs(&format!(
                "{up}backlight_device = \"{bad}\"\noutput = \"{bad}\"\n"
            ));
            assert_eq!(e.len(), 2, "{bad}: {e:?}");
            assert!(
                e[0].starts_with("line 2: `backlight_device` must be"),
                "{e:?}"
            );
            assert!(e[1].starts_with("line 3: `output` must be"), "{e:?}");
        }
        assert_eq!(errs(&format!("{up}backlight_device = \"*\"\n")).len(), 1);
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
