// SPDX-License-Identifier: GPL-3.0-or-later
//! The screen key: where it comes from, and a type that never prints it
//! (FS-NFR-9).
//!
//! The key comes from the systemd credential [`CREDENTIAL_NAME`] when the unit
//! passes one (`LoadCredential=`), otherwise from the config's `key_file`.
//! A missing key is normal before pairing (#24); the screen then only has the
//! anonymous view.

use std::fmt;
use std::fs::File;
use std::io::{self, Read as _};
use std::os::unix::fs::PermissionsExt as _;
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
    /// An empty or relative directory counts as unset (systemd always passes
    /// an absolute one); one that can't be searched is picked, so `load`
    /// reports it instead of quietly falling back to `key_file`.
    #[must_use]
    pub fn select(key_file: &Path, credentials_dir: Option<&Path>) -> Self {
        let cred = credentials_dir
            .filter(|d| d.is_absolute())
            .map(|d| d.join(CREDENTIAL_NAME));
        match cred {
            Some(p) if p.try_exists().unwrap_or(true) => Self::Credential(p),
            _ => Self::File(key_file.to_path_buf()),
        }
    }

    fn path(&self) -> &Path {
        match self {
            Self::Credential(p) | Self::File(p) => p,
        }
    }

    /// Reads the key. `Ok(None)` means there is none yet (not paired).
    /// Opened once and checked through that handle: a regular file and, for
    /// `key_file`, mode 0600 or tighter (FS-NFR-10). systemd writes the
    /// credential read-only for the service, so it skips the mode check.
    pub fn load(&self) -> Result<Option<ScreenKey>, String> {
        // The io error never holds the file's content, only its kind.
        let unreadable = |e: io::Error| format!("unreadable: {}", e.kind());
        let file = match File::open(self.path()) {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            Err(e) => return Err(unreadable(e)),
        };
        let meta = file.metadata().map_err(unreadable)?;
        if !meta.is_file() {
            return Err("unreadable: not a regular file".into());
        }
        let mode = meta.permissions().mode() & 0o7777;
        if matches!(self, Self::File(_)) && mode & 0o077 != 0 {
            return Err(format!("insecure: mode {mode:04o}, must be 0600"));
        }
        let mut raw = String::new();
        (&file).read_to_string(&mut raw).map_err(unreadable)?;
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

    /// Writes `body` to `path` with the given mode. The old file goes first,
    /// since a 0400 one can't be rewritten by a non-root user (CI).
    fn write_mode(path: &Path, body: &str, mode: u32) {
        let _ = std::fs::remove_file(path);
        std::fs::write(path, body).unwrap_or_else(|e| panic!("{e}"));
        std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
            .unwrap_or_else(|e| panic!("{e}"));
    }

    /// Writes a key file the way pairing will: mode 0600.
    fn write_key(path: &Path, body: &str) {
        write_mode(path, body, 0o600);
    }

    #[test]
    fn a_relative_or_empty_credentials_dir_counts_as_unset() {
        // A `screen-key` found relative to the working directory must never
        // become the key: `rel` reaches a real one through `../..`.
        let d = dir();
        write_key(&d.path().join(CREDENTIAL_NAME), TEST_KEY);
        let cwd = std::env::current_dir().unwrap_or_else(|e| panic!("{e}"));
        let up = "../".repeat(cwd.components().count() - 1);
        let rel = Path::new(&up).join(d.path().strip_prefix("/").unwrap_or(d.path()));
        assert!(rel.join(CREDENTIAL_NAME).exists() && rel.is_relative());
        let file = d.path().join("key");
        for c in [Path::new(""), Path::new("."), &rel] {
            let src = KeySource::select(&file, Some(c));
            assert_eq!(src, KeySource::File(file.clone()), "{c:?}");
        }
    }

    #[test]
    fn key_file_must_be_mode_0600() {
        let d = dir();
        let path = d.path().join("key");
        let src = KeySource::File(path.clone());
        write_mode(&path, TEST_KEY, 0o600);
        assert_eq!(src.describe().1, Ok("ok"));
        write_mode(&path, TEST_KEY, 0o400);
        assert_eq!(src.describe().1, Ok("ok"));
        for (mode, shown) in [(0o644, "0644"), (0o660, "0660"), (0o666, "0666")] {
            write_mode(&path, TEST_KEY, mode);
            let err = src.load().err().unwrap_or_default();
            assert_eq!(err, format!("insecure: mode {shown}, must be 0600"));
            assert!(!err.contains(TEST_KEY));
        }
        // A systemd credential isn't held to the mode.
        let cred = KeySource::Credential(path);
        assert_eq!(cred.describe().1, Ok("ok"));
    }

    #[test]
    fn only_regular_files_are_read() {
        let zero = KeySource::File(PathBuf::from("/dev/zero"));
        assert_eq!(zero.load(), Err("unreadable: not a regular file".into()));
    }

    #[test]
    fn an_unsearchable_credentials_dir_is_not_skipped() {
        // A file where the directory should be fails the lookup (ENOTDIR),
        // which `exists()` would have read as "no credential".
        let d = dir();
        let not_dir = d.path().join("not-a-dir");
        write_key(&not_dir, TEST_KEY);
        let src = KeySource::select(&d.path().join("key"), Some(&not_dir));
        assert_eq!(src, KeySource::Credential(not_dir.join(CREDENTIAL_NAME)));
        assert!(src.load().is_err_and(|m| m.starts_with("unreadable")));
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
        let key = d.path().join("key");
        write_key(&key, "\n");
        assert_eq!(src.describe().1, Ok("missing"));
        write_key(&key, &format!("{TEST_KEY}\n"));
        assert_eq!(
            src.load().ok().flatten().as_ref().map(ScreenKey::expose),
            Some(TEST_KEY)
        );
        write_key(&key, "two words");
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
