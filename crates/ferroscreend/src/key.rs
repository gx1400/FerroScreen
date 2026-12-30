// SPDX-License-Identifier: GPL-3.0-or-later
//! The screen key: where it comes from, and a type that never prints it
//! (FS-NFR-9).
//!
//! The key comes from the systemd credential [`CREDENTIAL_NAME`] when the unit
//! passes one (`LoadCredential=`), otherwise from the config's `key_file`.
//! A missing key is normal before pairing (#24); the screen then only has the
//! anonymous view.
//!
//! [`store`] and [`remove`] are how pairing writes it (FS-SR-1), and
//! [`KeyCache`] is how the proxy reads it: again only when the file changed,
//! so a re-pair applies without a restart. Every copy of the value this
//! module makes is zeroized when dropped (FS-SR-2).

use std::fmt;
use std::fs::{File, Metadata, OpenOptions};
use std::io::{self, Read as _, Write as _};
use std::os::unix::fs::{MetadataExt as _, OpenOptionsExt as _, PermissionsExt as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use zeroize::Zeroizing;

/// The credential name the unit passes the key under.
pub const CREDENTIAL_NAME: &str = "screen-key";

/// The key value. `Debug` is redacted and there is no `Display`, so it can't
/// end up in a log line by accident. The memory is zeroized on drop.
#[derive(Clone, PartialEq, Eq)]
pub struct ScreenKey(Zeroizing<String>);

impl ScreenKey {
    /// Checks a key as pairing receives it or the file holds it: one line of
    /// printable ASCII, surrounding whitespace ignored. `Ok(None)` if empty.
    pub fn parse(raw: &str) -> Result<Option<Self>, String> {
        let key = raw.trim();
        if key.is_empty() {
            return Ok(None);
        }
        if !key.chars().all(|c| c.is_ascii_graphic()) {
            return Err("malformed: the key must be one line of printable ASCII".into());
        }
        Ok(Some(Self(Zeroizing::new(key.to_owned()))))
    }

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
        self.load_stamped().1
    }

    /// [`Self::load`], plus the version of the file it read; `None` when it
    /// couldn't be opened, which is never taken as unchanged.
    fn load_stamped(&self) -> (Option<Version>, Result<Option<ScreenKey>, String>) {
        // The io error never holds the file's content, only its kind.
        let unreadable = |e: io::Error| format!("unreadable: {}", e.kind());
        let file = match File::open(self.path()) {
            Ok(f) => f,
            Err(e) if e.kind() == io::ErrorKind::NotFound => {
                return (Some(Version::Absent), Ok(None));
            }
            Err(e) => return (None, Err(unreadable(e))),
        };
        let meta = match file.metadata() {
            Ok(m) => m,
            Err(e) => return (None, Err(unreadable(e))),
        };
        let stamp = Some(Version::of(&meta));
        if !meta.is_file() {
            return (stamp, Err("unreadable: not a regular file".into()));
        }
        let mode = meta.permissions().mode() & 0o7777;
        if matches!(self, Self::File(_)) && mode & 0o077 != 0 {
            return (
                stamp,
                Err(format!("insecure: mode {mode:04o}, must be 0600")),
            );
        }
        let mut raw = Zeroizing::new(String::new());
        if let Err(e) = (&file).read_to_string(&mut raw) {
            return (stamp, Err(unreadable(e)));
        }
        (stamp, ScreenKey::parse(&raw))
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

/// One version of a key file. [`store`] always renames a new file into
/// place, so a re-pair gives a new inode; an edit in place changes the size
/// or the times, and a `chmod` the mode and `ctime`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Version {
    Absent,
    Present {
        dev: u64,
        ino: u64,
        len: u64,
        mode: u32,
        mtime: (i64, i64),
        ctime: (i64, i64),
    },
}

impl Version {
    fn of(m: &Metadata) -> Self {
        Self::Present {
            dev: m.dev(),
            ino: m.ino(),
            len: m.len(),
            mode: m.mode(),
            mtime: (m.mtime(), m.mtime_nsec()),
            ctime: (m.ctime(), m.ctime_nsec()),
        }
    }

    /// The file's version now, as [`KeySource::load_stamped`] reports it.
    fn now(path: &Path) -> Option<Self> {
        match std::fs::metadata(path) {
            Ok(m) => Some(Self::of(&m)),
            Err(e) if e.kind() == io::ErrorKind::NotFound => Some(Self::Absent),
            Err(_) => None,
        }
    }
}

/// What [`KeyCache::current`] answers.
pub type Loaded = Result<Option<Arc<ScreenKey>>, String>;

/// The key as the proxy uses it: read once, then again whenever the file
/// changes (FS-SR-1). One `stat` per call; the value is held only here.
#[derive(Debug)]
pub struct KeyCache {
    source: KeySource,
    last: Mutex<Option<(Version, Loaded)>>,
}

impl KeyCache {
    #[must_use]
    pub fn new(source: KeySource) -> Self {
        Self {
            source,
            last: Mutex::new(None),
        }
    }

    #[must_use]
    pub fn source(&self) -> &KeySource {
        &self.source
    }

    /// The key now. Blocking: call it off the async threads.
    pub fn current(&self) -> Loaded {
        let now = Version::now(self.source.path());
        let mut last = self.last.lock().unwrap_or_else(PoisonError::into_inner);
        if let (Some(now), Some((seen, loaded))) = (now, last.as_ref())
            && now == *seen
        {
            return loaded.clone();
        }
        let (stamp, loaded) = self.source.load_stamped();
        let loaded = loaded.map(|k| k.map(Arc::new));
        // An unopened file is read again on the next call.
        *last = stamp.map(|s| (s, loaded.clone()));
        loaded
    }
}

/// Tells temp files apart when one process stores twice at once.
static STORES: AtomicU64 = AtomicU64::new(0);

/// Fails unless `path`'s directory is a directory only its owner can enter
/// (FS-SR-1): anyone else could read the key or swap the file.
fn private_dir(path: &Path) -> Result<&Path, String> {
    let dir = path.parent().filter(|d| !d.as_os_str().is_empty());
    let dir = dir.ok_or("unusable: the key file needs an absolute path")?;
    let meta = std::fs::metadata(dir).map_err(|e| format!("unusable directory: {}", e.kind()))?;
    let mode = meta.permissions().mode() & 0o7777;
    if !meta.is_dir() {
        return Err("unusable directory: not a directory".into());
    }
    if mode & 0o077 != 0 {
        return Err(format!("insecure: directory mode {mode:04o}, must be 0700"));
    }
    Ok(dir)
}

/// Writes `key` to `path` atomically (FS-SR-1): a temp file in the same
/// directory, created 0600 (never wider and narrowed after), written,
/// fsynced, renamed over `path`, then the directory fsynced. A reader sees
/// the old key or the new one, never part of one. The error names the step,
/// never the value.
pub fn store(path: &Path, key: &ScreenKey) -> Result<(), String> {
    let dir = private_dir(path)?;
    let name = path.file_name().map(|n| n.to_string_lossy().into_owned());
    let name = name.unwrap_or_default();
    let n = STORES.fetch_add(1, Ordering::Relaxed);
    let tmp = dir.join(format!(".{name}.{}.{n}.tmp", std::process::id()));
    let failed = |step: &str, e: &io::Error| format!("{step} failed: {}", e.kind());
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&tmp)
        .map_err(|e| failed("create", &e))?;
    let written = file
        .write_all(key.expose().as_bytes())
        .and_then(|()| file.write_all(b"\n"))
        .map_err(|e| failed("write", &e))
        .and_then(|()| file.sync_all().map_err(|e| failed("fsync", &e)))
        .and_then(|()| std::fs::rename(&tmp, path).map_err(|e| failed("rename", &e)));
    drop(file);
    if written.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    written?;
    sync_dir(dir)
}

/// Deletes the key file, for a key that is revoked or belongs to another
/// upstream (FS-SR-3, 5). No file is not an error.
pub fn remove(path: &Path) -> Result<(), String> {
    let dir = private_dir(path)?;
    match std::fs::remove_file(path) {
        Ok(()) => sync_dir(dir),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(format!("remove failed: {}", e.kind())),
    }
}

/// Makes a rename or delete in `dir` survive a power cut.
fn sync_dir(dir: &Path) -> Result<(), String> {
    File::open(dir)
        .and_then(|d| d.sync_all())
        .map_err(|e| format!("directory fsync failed: {}", e.kind()))
}

#[cfg(test)]
mod tests {
    use super::*;

    const TEST_KEY: &str = "fsk_test_0123456789abcdef";

    /// A private directory, as the installer makes `/var/lib/ferroscreen`
    /// (a temp dir follows the umask).
    fn dir() -> tempfile::TempDir {
        let d = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
        std::fs::set_permissions(d.path(), std::fs::Permissions::from_mode(0o700))
            .unwrap_or_else(|e| panic!("{e}"));
        d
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
        let k = ScreenKey::parse(TEST_KEY).ok().flatten();
        let k = k.unwrap_or_else(|| panic!("no key"));
        let shown = format!("{k:?} {:?}", Some(&k));
        assert!(!shown.contains(TEST_KEY), "{shown}");
        assert!(shown.contains("<redacted>"));
    }

    fn key(s: &str) -> ScreenKey {
        ScreenKey::parse(s)
            .ok()
            .flatten()
            .unwrap_or_else(|| panic!("not a key: {s:?}"))
    }

    fn mode_of(path: &Path) -> u32 {
        let meta = std::fs::metadata(path).unwrap_or_else(|e| panic!("{e}"));
        meta.permissions().mode() & 0o7777
    }

    fn names(dir: &Path) -> Vec<String> {
        let entries = std::fs::read_dir(dir).unwrap_or_else(|e| panic!("{e}"));
        let mut names: Vec<String> = entries
            .map(|e| e.map(|e| e.file_name().to_string_lossy().into_owned()))
            .collect::<Result<_, _>>()
            .unwrap_or_else(|e| panic!("{e}"));
        names.sort();
        names
    }

    #[test]
    fn parse_takes_one_line_of_printable_ascii() {
        assert_eq!(ScreenKey::parse(" \n"), Ok(None));
        assert_eq!(key(&format!("  {TEST_KEY}\n")).expose(), TEST_KEY);
        for bad in ["two words", "tab\there", "caf\u{e9}"] {
            assert!(ScreenKey::parse(bad).is_err_and(|m| m.starts_with("malformed")));
        }
    }

    #[test]
    fn store_writes_0600_and_replaces_the_file_atomically() {
        let d = dir();
        let path = d.path().join("key");
        assert_eq!(store(&path, &key(TEST_KEY)), Ok(()));
        assert_eq!(mode_of(&path), 0o600);
        let body = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(body, format!("{TEST_KEY}\n"));
        let first = std::fs::metadata(&path).map(|m| m.ino()).ok();

        // A re-pair: a new file renamed over the old one, never an edit.
        assert_eq!(store(&path, &key("fsk_second")), Ok(()));
        let second = std::fs::metadata(&path).map(|m| m.ino()).ok();
        assert_ne!(first, second);
        let src = KeySource::File(path.clone());
        assert_eq!(
            src.load().ok().flatten().map(|k| k.expose().to_owned()),
            Some("fsk_second".into())
        );
        assert_eq!(names(d.path()), ["key"], "no temp file is left");
    }

    #[test]
    fn store_and_remove_refuse_a_directory_others_can_enter() {
        let d = dir();
        let path = d.path().join("key");
        for (mode, shown) in [(0o755, "0755"), (0o710, "0710"), (0o701, "0701")] {
            std::fs::set_permissions(d.path(), std::fs::Permissions::from_mode(mode))
                .unwrap_or_else(|e| panic!("{e}"));
            let want = format!("insecure: directory mode {shown}, must be 0700");
            assert_eq!(store(&path, &key(TEST_KEY)), Err(want.clone()));
            assert_eq!(remove(&path), Err(want));
            assert!(names(d.path()).is_empty(), "nothing was written");
        }
        let gone = d.path().join("gone/key");
        assert!(store(&gone, &key(TEST_KEY)).is_err_and(|m| m.starts_with("unusable directory")));
        let not_dir = d.path().join("plain");
        std::fs::set_permissions(d.path(), std::fs::Permissions::from_mode(0o700))
            .unwrap_or_else(|e| panic!("{e}"));
        write_key(&not_dir, "x");
        let inside = not_dir.join("key");
        assert!(store(&inside, &key(TEST_KEY)).is_err_and(|m| m.starts_with("unusable directory")));
        assert!(store(Path::new("key"), &key(TEST_KEY)).is_err_and(|m| m.contains("absolute")));
    }

    #[test]
    fn a_failed_store_leaves_no_temp_file_and_no_value_in_the_error() {
        // The rename fails: the target is a directory with something in it.
        let d = dir();
        let path = d.path().join("key");
        std::fs::create_dir(&path).unwrap_or_else(|e| panic!("{e}"));
        std::fs::write(path.join("x"), "").unwrap_or_else(|e| panic!("{e}"));
        let err = store(&path, &key(TEST_KEY)).err().unwrap_or_default();
        assert!(err.starts_with("rename failed: "), "{err}");
        assert!(!err.contains(TEST_KEY));
        assert_eq!(names(d.path()), ["key"]);
    }

    #[test]
    fn remove_deletes_the_key_and_a_missing_one_is_fine() {
        let d = dir();
        let path = d.path().join("key");
        assert_eq!(remove(&path), Ok(()));
        assert_eq!(store(&path, &key(TEST_KEY)), Ok(()));
        assert_eq!(remove(&path), Ok(()));
        assert!(!path.exists());
        std::fs::create_dir(&path).unwrap_or_else(|e| panic!("{e}"));
        assert!(remove(&path).is_err_and(|m| m.starts_with("remove failed")));
    }

    #[test]
    fn the_cache_reads_again_only_when_the_file_changes() {
        let d = dir();
        let path = d.path().join("key");
        let cache = KeyCache::new(KeySource::File(path.clone()));
        assert_eq!(cache.source(), &KeySource::File(path.clone()));
        assert_eq!(cache.current(), Ok(None));

        // Paired: read once, then the same value until the file changes.
        assert_eq!(store(&path, &key(TEST_KEY)), Ok(()));
        let one = cache
            .current()
            .ok()
            .flatten()
            .unwrap_or_else(|| panic!("no key"));
        let again = cache
            .current()
            .ok()
            .flatten()
            .unwrap_or_else(|| panic!("no key"));
        assert_eq!(one.expose(), TEST_KEY);
        assert!(Arc::ptr_eq(&one, &again), "not read again");

        // Re-paired: the new key, with no restart.
        assert_eq!(store(&path, &key("fsk_repaired")), Ok(()));
        let now = cache
            .current()
            .ok()
            .flatten()
            .map(|k| k.expose().to_owned());
        assert_eq!(now, Some("fsk_repaired".into()));

        // Opened up to others: refused at once, and usable again after.
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o644))
            .unwrap_or_else(|e| panic!("{e}"));
        let refused = cache.current().err().unwrap_or_default();
        assert_eq!(refused, "insecure: mode 0644, must be 0600");
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))
            .unwrap_or_else(|e| panic!("{e}"));
        assert!(cache.current().is_ok_and(|k| k.is_some()));

        // Unpaired again.
        assert_eq!(remove(&path), Ok(()));
        assert_eq!(cache.current(), Ok(None));
    }

    #[test]
    fn the_cache_tries_again_after_a_file_it_could_not_open() {
        // Below a plain file, the open fails with ENOTDIR (not NotFound), so
        // nothing is kept, and the error comes back each time.
        let d = dir();
        let plain = d.path().join("plain");
        write_key(&plain, TEST_KEY);
        let cache = KeyCache::new(KeySource::File(plain.join("key")));
        for _ in 0..2 {
            assert!(cache.current().is_err_and(|m| m.starts_with("unreadable")));
        }
    }
}
