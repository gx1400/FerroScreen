// SPDX-License-Identifier: GPL-3.0-or-later
//! Screen brightness and power (#18, FS-FR-9, FS-FR-19).
//!
//! A panel with a sysfs backlight (`/sys/class/backlight/*`: the Touch
//! Displays, most DSI panels) gets brightness and on/off through it; the
//! udev rule in `udev/` gives the `video` group write access (FS-NFR-6).
//! Without one (HDMI), on/off will go through wlr output power management
//! with `wlopm` (part B of #18), and brightness is unsupported. The calls
//! block: async callers (#11, #19) run them on a blocking thread.

use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

/// Where the kernel lists backlight devices.
pub const SYSFS_BACKLIGHT: &str = "/sys/class/backlight";
/// `bl_power` values: `FB_BLANK_UNBLANK` and `FB_BLANK_POWERDOWN`.
const BL_ON: u32 = 0;
const BL_OFF: u32 = 4;

/// What a backend can do.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Capabilities {
    pub brightness: bool,
    pub power: bool,
}

/// One screen's brightness (0–100) and power.
pub trait Screen: Send + Sync + fmt::Debug {
    /// The backend and device, e.g. `sysfs backlight 10-0045`.
    fn describe(&self) -> String;
    fn capabilities(&self) -> Capabilities;
    /// Brightness 0–100; `Unsupported` without a backlight.
    fn brightness(&self) -> io::Result<u8>;
    /// Sets brightness 0–100; more than 100 is `InvalidInput`.
    fn set_brightness(&self, percent: u8) -> io::Result<()>;
    fn is_on(&self) -> io::Result<bool>;
    fn set_on(&self, on: bool) -> io::Result<()>;
}

fn unsupported() -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        "no backlight: brightness is unsupported",
    )
}

fn check_percent(percent: u8) -> io::Result<u64> {
    if percent > 100 {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "brightness must be 0 to 100",
        ));
    }
    Ok(u64::from(percent))
}

/// Maps 0–100 onto `0..=max` on a square curve, rounded up, so 1 % is the
/// panel's lowest lit step and the low end has more steps than a straight
/// line would give it.
#[must_use]
pub fn to_raw(percent: u8, max: u32) -> u32 {
    let p = u64::from(percent.min(100));
    let raw = (u64::from(max) * p * p).div_ceil(10_000);
    u32::try_from(raw).unwrap_or(max)
}

/// The largest percent whose raw value doesn't pass `raw`, so the panel's
/// maximum reads as 100 %.
#[must_use]
pub fn to_percent(raw: u32, max: u32) -> u8 {
    (0..=100)
        .rev()
        .find(|&p| to_raw(p, max) <= raw)
        .unwrap_or(0)
}

fn read_u32(path: &Path) -> io::Result<u32> {
    let text = std::fs::read_to_string(path)?;
    text.trim().parse().map_err(|_| {
        let msg = format!("{} doesn't hold a number", path.display());
        io::Error::new(io::ErrorKind::InvalidData, msg)
    })
}

/// A device under `/sys/class/backlight`.
#[derive(Debug)]
pub struct SysfsBacklight {
    dir: PathBuf,
    name: String,
    max: u32,
    /// The last percent set and the raw value it wrote, so reading back
    /// gives the same percent even where several map to one raw step.
    last: Mutex<Option<(u8, u32)>>,
}

impl SysfsBacklight {
    pub fn open(root: &Path, name: &str) -> io::Result<Self> {
        let dir = root.join(name);
        let max = read_u32(&dir.join("max_brightness"))
            .map_err(|e| io::Error::new(e.kind(), format!("backlight `{name}`: {e}")))?;
        if max == 0 {
            let msg = format!("backlight `{name}` has max_brightness 0");
            return Err(io::Error::new(io::ErrorKind::InvalidData, msg));
        }
        Ok(Self {
            dir,
            name: name.to_owned(),
            max,
            last: Mutex::new(None),
        })
    }

    /// The preferred device under `root`, if any: `firmware`, then
    /// `platform`, then `raw` (the kernel's advice in
    /// `Documentation/ABI/stable/sysfs-class-backlight`), then by name.
    pub fn discover(root: &Path) -> io::Result<Option<Self>> {
        let entries = match std::fs::read_dir(root) {
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(None),
            r => r?,
        };
        let mut found = Vec::new();
        for entry in entries {
            let entry = entry?;
            let Some(name) = entry.file_name().to_str().map(str::to_owned) else {
                continue;
            };
            let kind = std::fs::read_to_string(entry.path().join("type")).unwrap_or_default();
            let rank = ["firmware", "platform", "raw"]
                .iter()
                .position(|t| *t == kind.trim())
                .unwrap_or(3);
            found.push((rank, name));
        }
        found.sort();
        found
            .first()
            .map(|(_, name)| Self::open(root, name))
            .transpose()
    }

    #[must_use]
    pub fn max(&self) -> u32 {
        self.max
    }

    fn last(&self) -> std::sync::MutexGuard<'_, Option<(u8, u32)>> {
        self.last.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn read(&self, file: &str) -> io::Result<u32> {
        read_u32(&self.dir.join(file)).map_err(|e| file_error(&self.name, file, &e))
    }

    fn write(&self, file: &str, value: u32) -> io::Result<()> {
        std::fs::write(self.dir.join(file), value.to_string())
            .map_err(|e| file_error(&self.name, file, &e))
    }
}

/// Names the device and file, as `open` does; a refused write says what
/// usually grants it (FS-NFR-6).
fn file_error(name: &str, file: &str, e: &io::Error) -> io::Error {
    let hint = if e.kind() == io::ErrorKind::PermissionDenied {
        " (is the udev rule installed and is the user in `video`?)"
    } else {
        ""
    };
    io::Error::new(e.kind(), format!("backlight `{name}` {file}: {e}{hint}"))
}

impl Screen for SysfsBacklight {
    fn describe(&self) -> String {
        format!("sysfs backlight {} (max {})", self.name, self.max)
    }

    fn capabilities(&self) -> Capabilities {
        Capabilities {
            brightness: true,
            power: true,
        }
    }

    fn brightness(&self) -> io::Result<u8> {
        let raw = self.read("brightness")?;
        Ok(match *self.last() {
            Some((p, r)) if r == raw => p,
            _ => to_percent(raw, self.max),
        })
    }

    fn set_brightness(&self, percent: u8) -> io::Result<()> {
        check_percent(percent)?;
        let raw = to_raw(percent, self.max);
        self.write("brightness", raw)?;
        *self.last() = Some((percent, raw));
        Ok(())
    }

    fn is_on(&self) -> io::Result<bool> {
        Ok(self.read("bl_power")? == BL_ON)
    }

    fn set_on(&self, on: bool) -> io::Result<()> {
        self.write("bl_power", if on { BL_ON } else { BL_OFF })
    }
}

/// An in-memory screen for tests (#11, #19).
#[derive(Debug)]
pub struct MockScreen {
    caps: Capabilities,
    /// Brightness and power.
    state: Mutex<(u8, bool)>,
}

impl MockScreen {
    /// A mock that is on at 100 %, with or without a backlight.
    #[must_use]
    pub fn new(backlight: bool) -> Self {
        Self {
            caps: Capabilities {
                brightness: backlight,
                power: true,
            },
            state: Mutex::new((100, true)),
        }
    }

    fn state(&self) -> std::sync::MutexGuard<'_, (u8, bool)> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }
}

impl Screen for MockScreen {
    fn describe(&self) -> String {
        "mock".into()
    }

    fn capabilities(&self) -> Capabilities {
        self.caps
    }

    fn brightness(&self) -> io::Result<u8> {
        if !self.caps.brightness {
            return Err(unsupported());
        }
        Ok(self.state().0)
    }

    fn set_brightness(&self, percent: u8) -> io::Result<()> {
        if !self.caps.brightness {
            return Err(unsupported());
        }
        check_percent(percent)?;
        self.state().0 = percent;
        Ok(())
    }

    fn is_on(&self) -> io::Result<bool> {
        Ok(self.state().1)
    }

    fn set_on(&self, on: bool) -> io::Result<()> {
        self.state().1 = on;
        Ok(())
    }
}

/// Picks the backend: the named backlight, else the preferred one found
/// under `sysfs`, else none. Part B of #18 adds `wlopm` as the fallback.
pub fn select(backlight_device: Option<&str>, sysfs: &Path) -> io::Result<Option<Box<dyn Screen>>> {
    if let Some(name) = backlight_device {
        return Ok(Some(Box::new(SysfsBacklight::open(sysfs, name)?)));
    }
    Ok(SysfsBacklight::discover(sysfs)?.map(|b| Box::new(b) as Box<dyn Screen>))
}

/// The screen's state for `--check-config` and logs, e.g.
/// `brightness 40%, on`. A value that can't be read says why.
#[must_use]
pub fn state(screen: &dyn Screen) -> String {
    let power = match screen.is_on() {
        Ok(true) => "on".to_owned(),
        Ok(false) => "off".to_owned(),
        Err(e) => format!("power unknown: {e}"),
    };
    if !screen.capabilities().brightness {
        return power;
    }
    match screen.brightness() {
        Ok(p) => format!("brightness {p}%, {power}"),
        Err(e) => format!("brightness unknown: {e}, {power}"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ok<T, E: fmt::Display>(r: Result<T, E>) -> T {
        r.unwrap_or_else(|e| panic!("{e}"))
    }

    /// A fake `/sys/class/backlight` with one device per `(name, type, max)`.
    fn fake_sysfs(devices: &[(&str, &str, &str)]) -> tempfile::TempDir {
        let d = ok(tempfile::tempdir());
        for (name, kind, max) in devices {
            let dev = d.path().join(name);
            ok(std::fs::create_dir(&dev));
            for (f, v) in [("type", *kind), ("max_brightness", *max)] {
                ok(std::fs::write(dev.join(f), format!("{v}\n")));
            }
            ok(std::fs::write(dev.join("brightness"), "0\n"));
            ok(std::fs::write(dev.join("bl_power"), "0\n"));
        }
        d
    }

    fn read(d: &tempfile::TempDir, file: &str) -> String {
        ok(std::fs::read_to_string(d.path().join(file)))
    }

    #[test]
    fn the_curve_keeps_the_low_end_usable_and_reads_back() {
        assert_eq!(
            [0, 1, 10, 50, 100].map(|p| to_raw(p, 255)),
            [0, 1, 3, 64, 255]
        );
        assert_eq!(to_raw(200, 31), 31);
        assert_eq!(to_raw(100, u32::MAX), u32::MAX);
        for max in [1, 7, 31, 255, 4095, 96_000] {
            for p in 0..=100 {
                let raw = to_raw(p, max);
                assert!(raw <= max && (p == 0 || raw >= 1), "{max} {p}");
                assert_eq!(to_raw(to_percent(raw, max), max), raw, "{max} {p}");
            }
            assert_eq!(to_percent(max + 1, max), 100);
        }
    }

    #[test]
    fn sysfs_sets_and_reads_brightness_and_power() {
        let d = fake_sysfs(&[("10-0045", "raw", "31")]);
        let b = ok(SysfsBacklight::open(d.path(), "10-0045"));
        assert_eq!(b.describe(), "sysfs backlight 10-0045 (max 31)");
        assert_eq!(b.max(), 31);
        assert!(b.capabilities().brightness && b.capabilities().power);
        // 2 % and 3 % both land on raw step 1: the set value reads back.
        ok(b.set_brightness(3));
        assert_eq!(read(&d, "10-0045/brightness"), "1");
        assert_eq!(ok(b.brightness()), 3);
        ok(std::fs::write(d.path().join("10-0045/brightness"), "31\n"));
        assert_eq!(ok(b.brightness()), 100);
        assert_eq!(
            b.set_brightness(101).map_err(|e| e.kind()),
            Err(io::ErrorKind::InvalidInput)
        );
        ok(b.set_on(false));
        assert_eq!(read(&d, "10-0045/bl_power"), "4");
        assert!(!ok(b.is_on()));
        assert_eq!(state(&b), "brightness 100%, off");
        ok(b.set_on(true));
        assert!(ok(b.is_on()));
    }

    #[test]
    fn sysfs_refuses_a_broken_device() {
        let d = fake_sysfs(&[("zero", "raw", "0"), ("junk", "raw", "lots")]);
        for name in ["zero", "junk", "absent"] {
            let e = SysfsBacklight::open(d.path(), name).err();
            assert!(
                e.is_some_and(|e| e.to_string().contains(&format!("`{name}`"))),
                "{name}"
            );
        }
        let d = fake_sysfs(&[("a", "raw", "9")]);
        let b = ok(SysfsBacklight::open(d.path(), "a"));
        ok(std::fs::remove_file(d.path().join("a/brightness")));
        assert!(
            state(&b).starts_with("brightness unknown: "),
            "{}",
            state(&b)
        );
    }

    #[test]
    fn a_refused_write_names_the_file_and_keeps_the_last_value() {
        // A directory in place of each file refuses the write even for
        // root, which ignores mode bits (CI may run as root).
        let d = fake_sysfs(&[("10-0045", "raw", "31")]);
        let b = ok(SysfsBacklight::open(d.path(), "10-0045"));
        for file in ["brightness", "bl_power"] {
            let path = d.path().join("10-0045").join(file);
            ok(std::fs::remove_file(&path));
            ok(std::fs::create_dir(&path));
        }
        let e = b.set_brightness(2).err().map(|e| e.to_string());
        assert!(
            e.as_deref()
                .is_some_and(|e| e.starts_with("backlight `10-0045` brightness: ")),
            "{e:?}"
        );
        let e = b.set_on(false).err().map(|e| e.to_string());
        assert!(
            e.as_deref()
                .is_some_and(|e| e.starts_with("backlight `10-0045` bl_power: ")),
            "{e:?}"
        );
        // Raw 1 is 17 % on this curve; a cache updated by the refused 2 %
        // write would read it back as 2.
        let path = d.path().join("10-0045/brightness");
        ok(std::fs::remove_dir(&path));
        ok(std::fs::write(&path, "1\n"));
        assert_eq!(ok(b.brightness()), 17);
    }

    #[test]
    fn a_permission_error_points_at_the_udev_rule() {
        let denied = io::Error::from(io::ErrorKind::PermissionDenied);
        let e = file_error("10-0045", "brightness", &denied);
        assert_eq!(e.kind(), io::ErrorKind::PermissionDenied);
        let text = e.to_string();
        assert!(
            text.starts_with("backlight `10-0045` brightness: "),
            "{text}"
        );
        assert!(text.ends_with("udev rule installed and is the user in `video`?)"));
        let other = file_error("a", "bl_power", &io::Error::from(io::ErrorKind::NotFound));
        assert!(!other.to_string().contains("udev"), "{other}");
    }

    #[test]
    fn discovery_prefers_firmware_then_platform_then_raw() {
        let d = fake_sysfs(&[
            ("a_raw", "raw", "9"),
            ("b_platform", "platform", "9"),
            ("c_odd", "odd", "9"),
        ]);
        let found = ok(SysfsBacklight::discover(d.path()));
        assert!(found.is_some_and(|b| b.name == "b_platform"));
        let d = fake_sysfs(&[("z", "raw", "9"), ("acpi", "firmware", "9")]);
        assert!(ok(SysfsBacklight::discover(d.path())).is_some_and(|b| b.name == "acpi"));
        let empty = fake_sysfs(&[]);
        assert!(ok(SysfsBacklight::discover(empty.path())).is_none());
        let missing = empty.path().join("nope");
        assert!(ok(SysfsBacklight::discover(&missing)).is_none());
    }

    #[test]
    fn mock_follows_its_capabilities() {
        let m = MockScreen::new(true);
        assert_eq!(m.describe(), "mock");
        ok(m.set_brightness(40));
        ok(m.set_on(false));
        assert_eq!(state(&m), "brightness 40%, off");
        assert!(m.set_brightness(101).is_err());
        let dpms = MockScreen::new(false);
        assert!(!dpms.capabilities().brightness);
        assert!(dpms.brightness().is_err() && dpms.set_brightness(1).is_err());
        assert_eq!(state(&dpms), "on");
    }

    #[test]
    fn select_takes_the_named_backlight_then_the_preferred_one() {
        let sysfs = fake_sysfs(&[("a", "raw", "9"), ("b", "raw", "9")]);
        let pick = |dev| ok(select(dev, sysfs.path())).map(|s| s.describe());
        assert_eq!(
            pick(Some("b")).as_deref(),
            Some("sysfs backlight b (max 9)")
        );
        assert_eq!(pick(None).as_deref(), Some("sysfs backlight a (max 9)"));
        assert!(select(Some("x"), sysfs.path()).is_err());
        assert!(ok(select(None, fake_sysfs(&[]).path())).is_none());
    }
}
