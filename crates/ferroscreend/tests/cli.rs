// SPDX-License-Identifier: GPL-3.0-or-later
//! Runs the built `ferroscreend` binary: command line, `--check-config`, and
//! the rule that no output ever holds the key (FS-NFR-9).

use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;
use std::process::{Command, Output};

const TEST_KEY: &str = "fsk_cli_test_key_5d1c9a7e0b3f";

fn bin() -> Command {
    let mut c = Command::new(env!("CARGO_BIN_EXE_ferroscreend"));
    c.env_remove("CREDENTIALS_DIRECTORY")
        .env_remove("FERROSCREEN_LOG");
    c
}

fn run(args: &[&str]) -> Output {
    bin()
        .args(args)
        .output()
        .unwrap_or_else(|e| panic!("could not start ferroscreend: {e}"))
}

fn text(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

fn chmod(path: &Path, mode: u32) {
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode))
        .unwrap_or_else(|e| panic!("{e}"));
}

/// Neither stdout nor stderr holds the test key.
fn assert_no_key(out: &Output) {
    let all = format!("{}{}", text(&out.stdout), text(&out.stderr));
    assert!(!all.contains(TEST_KEY), "{all}");
}

/// A config dir with the test key (mode 0600) in `key_file`; `extra` is
/// appended.
fn setup(extra: &str) -> (tempfile::TempDir, String) {
    let d = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
    let key = d.path().join("key");
    std::fs::write(&key, format!("{TEST_KEY}\n")).unwrap_or_else(|e| panic!("{e}"));
    chmod(&key, 0o600);
    let cfg = d.path().join("ferroscreen.toml");
    let body = format!(
        "upstream = \"http://127.0.0.1:8080\"\nkey_file = \"{}\"\n{extra}",
        key.display()
    );
    std::fs::write(&cfg, body).unwrap_or_else(|e| panic!("{e}"));
    let cfg = cfg.display().to_string();
    (d, cfg)
}

#[test]
fn version_flag_prints_name_and_version() {
    let want = format!("ferroscreend {}\n", env!("CARGO_PKG_VERSION"));
    for flag in ["--version", "-V"] {
        let out = run(&[flag]);
        assert!(out.status.success(), "{flag} exited with {}", out.status);
        assert_eq!(text(&out.stdout), want, "{flag}");
    }
}

#[test]
fn unknown_argument_is_a_usage_error() {
    let out = run(&["--bogus"]);
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(text(&out.stdout), "");
    assert!(text(&out.stderr).contains("usage: ferroscreend"));
}

#[test]
fn check_config_names_the_source_but_never_the_key() {
    let (_d, cfg) = setup("screen_name = \"Shack\"\n");
    let out = run(&["--config", &cfg, "--check-config"]);
    let stdout = text(&out.stdout);
    assert!(out.status.success(), "{stdout}");
    for line in [
        "upstream: http://127.0.0.1:8080\n",
        "listen: 127.0.0.1:7391\n",
        "screen_name: Shack\n",
    ] {
        assert!(stdout.contains(line), "{line:?} in {stdout}");
    }
    assert!(stdout.contains("/key (ok)\nok\n"), "{stdout}");
    assert!(!stdout.contains(TEST_KEY) && !text(&out.stderr).contains(TEST_KEY));

    // A systemd credential takes over from key_file.
    let creds = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
    std::fs::write(creds.path().join("screen-key"), TEST_KEY).unwrap_or_else(|e| panic!("{e}"));
    let out = bin()
        .args(["--check-config", "--config", &cfg])
        .env("CREDENTIALS_DIRECTORY", creds.path())
        .output()
        .unwrap_or_else(|e| panic!("{e}"));
    assert!(text(&out.stdout).contains("key: systemd credential screen-key (ok)\n"));
    assert_no_key(&out);
}

#[test]
fn help_prints_the_usage() {
    for flag in ["--help", "-h"] {
        let out = run(&[flag]);
        assert!(out.status.success(), "{flag} exited with {}", out.status);
        assert!(
            text(&out.stdout).starts_with("usage: ferroscreend"),
            "{flag}"
        );
    }
}

#[test]
fn a_key_pasted_into_key_file_is_not_echoed() {
    let d = tempfile::tempdir().unwrap_or_else(|e| panic!("{e}"));
    let cfg = d.path().join("ferroscreen.toml");
    let body = format!("upstream = \"http://127.0.0.1:8080\"\nkey_file = \"{TEST_KEY}\"\n");
    std::fs::write(&cfg, body).unwrap_or_else(|e| panic!("{e}"));
    let out = run(&["--check-config", "--config", &cfg.display().to_string()]);
    assert_eq!(out.status.code(), Some(1));
    assert!(text(&out.stdout).contains("error: line 2: `key_file`"));
    assert_no_key(&out);
}

#[test]
fn a_key_file_readable_by_others_is_an_error() {
    let (d, cfg) = setup("");
    let key = d.path().join("key");
    for (mode, shown) in [(0o644, "0644"), (0o666, "0666")] {
        chmod(&key, mode);
        let out = run(&["--check-config", "--config", &cfg]);
        assert_eq!(out.status.code(), Some(1), "{shown}");
        let want = format!("/key (insecure: mode {shown}, must be 0600)\n");
        assert!(text(&out.stdout).contains(&want), "{}", text(&out.stdout));
        assert_no_key(&out);
    }
    chmod(&key, 0o600);
    assert!(run(&["--check-config", "--config", &cfg]).status.success());
}

#[test]
fn an_empty_or_relative_credentials_dir_is_ignored() {
    // A `screen-key` in the working directory is not a systemd credential.
    let (d, cfg) = setup("");
    std::fs::write(d.path().join("screen-key"), "fsk_planted").unwrap_or_else(|e| panic!("{e}"));
    for creds in ["", "."] {
        let out = bin()
            .args(["--check-config", "--config", &cfg])
            .current_dir(d.path())
            .env("CREDENTIALS_DIRECTORY", creds)
            .output()
            .unwrap_or_else(|e| panic!("{e}"));
        let stdout = text(&out.stdout);
        assert!(out.status.success(), "{creds:?}: {stdout}");
        assert!(
            stdout.contains("key: file /") && stdout.contains("/key (ok)\n"),
            "{stdout}"
        );
    }
}

#[test]
fn check_config_fails_on_errors() {
    let (_d, cfg) = setup("listen = \"0.0.0.0:7391\"\nkey = \"pasted\"\n");
    let out = run(&["--check-config", "--config", &cfg]);
    assert_eq!(out.status.code(), Some(1));
    assert!(
        text(&out.stdout).contains("error: line 4: `key` looks like a secret"),
        "{}",
        text(&out.stdout)
    );
    let all = format!("{}{}", text(&out.stdout), text(&out.stderr));
    assert!(!all.contains("pasted"), "{all}");
    let out = run(&[
        "--check-config",
        "--config",
        "/nonexistent/ferroscreen.toml",
    ]);
    assert_eq!(out.status.code(), Some(1));
    assert!(text(&out.stdout).contains("error: cannot read /nonexistent/ferroscreen.toml"));
}
