// SPDX-License-Identifier: GPL-3.0-or-later
//! The screen key: where it comes from, and a type that never prints it
//! (FS-NFR-9).
//!
//! The key comes from the systemd credential [`CREDENTIAL_NAME`] when the unit
//! passes one (`LoadCredential=`), otherwise from the config's `key_file`.
//! A missing key is normal before pairing (#24); the screen then only has the
//! anonymous view.

use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

/// The credential name the unit passes the key under.
pub const CREDENTIAL_NAME: &str = "screen-key";

/// The key value. `Debug` is redacted and there is no `Display`, so it can't
/// end up in a log line by accident.
#[derive(Clone, PartialEq, Eq)]
pub struct ScreenKey(String);

impl ScreenKey {
    /// The raw value, for the `Authorization` header only (#10).
    #[must_use]
    pub fn expose(&self) -> &str {
        &self.0
    }
}

impl fmt::Debug for ScreenKey {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("ScreenKey(<redacted>)")
    }
}

/// Where the key is read from.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum KeySource {
    Credential(PathBuf),
    File(PathBuf),
}

impl KeySource {
    /// Picks the systemd credential if `credentials_dir` (the unit's
    /// `$CREDENTIALS_DIRECTORY`) holds one, else `key_file`.
    #[must_use]
    pub fn select(key_file: &Path, credentials_dir: Option<&Path>) -> Self {
        match credentials_dir.map(|d| d.join(CREDENTIAL_NAME)) {
            Some(p) if p.exists() => Self::Credential(p),
            _ => Self::File(key_file.to_path_buf()),
        }
    }

    fn path(&self) -> &Path {
        match self {
            Self::Credential(p) | Self::File(p) => p,
        }
    }

    /// Reads the key. `Ok(None)` means there is none yet (not paired).
    pub fn load(&self) -> Result<Option<ScreenKey>, String> {
        let raw = match std::fs::read_to_string(self.path()) {
            Ok(s) => s,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            // The io error never holds the file's content, only its kind.
            Err(e) => return Err(format!("unreadable: {}", e.kind())),
        };
        let key = raw.trim();
        if key.is_empty() {
            return Ok(None);
        }
        if !key.chars().all(|c| c.is_ascii_graphic()) {
            return Err("malformed: the key must be one line of printable ASCII".into());
        }
        Ok(Some(ScreenKey(key.to_owned())))
    }

    /// The `--check-config` / log summary: source and state, never the value.
    pub fn describe(&self) -> (String, Result<&'static str, String>) {
        let what = match self {
            Self::Credential(_) => format!("systemd credential {CREDENTIAL_NAME}"),
            Self::File(p) => format!("file {}", p.display()),
        };
        let state = self
            .load()
            .map(|k| if k.is_some() { "ok" } else { "missing" });
        (what, state)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEST_KEY: &str = "fsk_test_0123456789abcdef";

    fn dir() -> tempfile::TempDir {
        tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"))
    }

    #[test]
    fn the_credential_wins_over_the_key_file() {
        let d = dir();
        let file = d.path().join("key");
        assert_eq!(
            KeySource::select(&file, None),
            KeySource::File(file.clone())
        );
        assert_eq!(
            KeySource::select(&file, Some(d.path())),
            KeySource::File(file.clone())
        );
        let cred = d.path().join(CREDENTIAL_NAME);
        std::fs::write(&cred, TEST_KEY).unwrap_or_else(|e| panic!("{e}"));
        let src = KeySource::select(&file, Some(d.path()));
        assert_eq!(src, KeySource::Credential(cred));
        assert_eq!(
            src.describe(),
            ("systemd credential screen-key".into(), Ok("ok"))
        );
    }

    #[test]
    fn load_states() {
        let d = dir();
        let src = KeySource::File(d.path().join("key"));
        assert_eq!(src.load(), Ok(None));
        std::fs::write(d.path().join("key"), "\n").unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(src.describe().1, Ok("missing"));
        std::fs::write(d.path().join("key"), format!("{TEST_KEY}\n"))
            .unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(
            src.load().ok().flatten().as_ref().map(ScreenKey::expose),
            Some(TEST_KEY)
        );
        std::fs::write(d.path().join("key"), "two words").unwrap_or_else(|e| panic!("{e}"));
        assert!(src.load().is_err_and(|m| m.starts_with("malformed")));
        let as_dir = KeySource::File(d.path().to_path_buf());
        assert!(
            as_dir
                .describe()
                .1
                .is_err_and(|m| m.starts_with("unreadable"))
        );
    }

    #[test]
    fn debug_never_shows_the_value() {
        let k = ScreenKey(TEST_KEY.into());
        let shown = format!("{k:?} {:?}", Some(&k));
        assert!(!shown.contains(TEST_KEY), "{shown}");
        assert!(shown.contains("<redacted>"));
    }
}
