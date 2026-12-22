// SPDX-License-Identifier: GPL-3.0-or-later
//! Runs the built `ferroscreend` binary: command line, `--check-config`, the
//! daemon itself, and the rule that no output ever holds the key (FS-NFR-9).

use std::io::{BufRead, BufReader, Read, Write};
use std::net::TcpStream;
use std::os::unix::fs::PermissionsExt as _;
use std::path::Path;
use std::process::{Command, Output, Stdio};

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

#[test]
fn daemon_refuses_a_non_loopback_listen_address() {
    let (_d, cfg) = setup("listen = \"0.0.0.0:7391\"\n");
    let out = run(&["--config", &cfg]);
    assert_eq!(out.status.code(), Some(1));
    let stderr = text(&out.stderr);
    assert!(
        stderr.contains("ERROR") && stderr.contains("line 3: refusing `listen` = 0.0.0.0:7391"),
        "{stderr}"
    );
}

#[test]
fn daemon_serves_on_loopback_stops_on_sigterm_and_never_logs_the_key() {
    let (_d, cfg) = setup("listen = \"127.0.0.1:0\"\nscreen_name = \"Shack\"\n");
    let mut child = bin()
        .args(["--config", &cfg])
        .env("FERROSCREEN_LOG", "trace")
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap_or_else(|e| panic!("{e}"));
    let mut stderr = BufReader::new(child.stderr.take().unwrap_or_else(|| panic!("no stderr")));
    let mut log = String::new();
    let addr = loop {
        let mut line = String::new();
        let n = stderr.read_line(&mut line).unwrap_or(0);
        assert!(n > 0, "exited before listening: {log}");
        log.push_str(&line);
        if let Some(a) = line.trim_end().split("listening addr=").nth(1) {
            break a.to_owned();
        }
    };
    assert!(
        log.contains("key_source=\"file ") && log.contains("key=ok"),
        "{log}"
    );

    let mut s = TcpStream::connect(&addr).unwrap_or_else(|e| panic!("{e}"));
    let req = format!(
        "GET /healthz HTTP/1.1\r\nHost: {addr}\r\nAuthorization: Bearer {TEST_KEY}\r\nConnection: close\r\n\r\n"
    );
    s.write_all(req.as_bytes())
        .unwrap_or_else(|e| panic!("{e}"));
    let mut resp = String::new();
    s.read_to_string(&mut resp)
        .unwrap_or_else(|e| panic!("{e}"));
    assert!(resp.starts_with("HTTP/1.1 200"), "{resp}");

    let kill = Command::new("sh")
        .args(["-c", &format!("kill -TERM {}", child.id())])
        .status()
        .unwrap_or_else(|e| panic!("{e}"));
    assert!(kill.success());
    stderr
        .read_to_string(&mut log)
        .unwrap_or_else(|e| panic!("{e}"));
    let out = child.wait_with_output().unwrap_or_else(|e| panic!("{e}"));
    assert!(out.status.success(), "{}: {log}", out.status);
    assert!(log.contains("stopped"), "{log}");
    let all = format!("{log}{}", text(&out.stdout));
    assert!(
        !all.contains(TEST_KEY),
        "the key leaked into the output: {all}"
    );
    assert!(
        !all.contains("Authorization") && !all.contains("Bearer"),
        "{all}"
    );
}

#[test]
fn systemd_unit_restarts_and_is_sandboxed() {
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../session/systemd/ferroscreend.service");
    let unit = std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let lines: Vec<&str> = unit.lines().map(str::trim).collect();
    for want in [
        "Restart=always",
        "NoNewPrivileges=yes",
        "ProtectSystem=strict",
        "ReadWritePaths=/var/lib/ferroscreen -/sys/class/backlight",
    ] {
        assert!(
            lines.contains(&want),
            "{want} missing from {}",
            path.display()
        );
    }
    let rw: Vec<&&str> = lines
        .iter()
        .filter(|l| l.starts_with("ReadWritePaths="))
        .collect();
    assert_eq!(rw.len(), 1, "only one ReadWritePaths line: {rw:?}");
}
