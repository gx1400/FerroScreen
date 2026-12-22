// SPDX-License-Identifier: GPL-3.0-or-later
//! Runs the built `ferroscreend` binary and checks its command line.

use std::process::{Command, Output};

fn run(args: &[&str]) -> Output {
    match Command::new(env!("CARGO_BIN_EXE_ferroscreend"))
        .args(args)
        .output()
    {
        Ok(out) => out,
        Err(e) => panic!("could not start ferroscreend: {e}"),
    }
}

#[test]
fn version_flag_prints_name_and_version() {
    let want = format!("ferroscreend {}\n", env!("CARGO_PKG_VERSION"));
    for flag in ["--version", "-V"] {
        let out = run(&[flag]);
        assert!(out.status.success(), "{flag} exited with {}", out.status);
        assert_eq!(String::from_utf8_lossy(&out.stdout), want, "{flag}");
    }
}

#[test]
fn no_arguments_prints_the_version_line() {
    let out = run(&[]);
    assert!(out.status.success(), "exited with {}", out.status);
    assert_eq!(
        String::from_utf8_lossy(&out.stdout),
        format!("ferroscreend {}\n", env!("CARGO_PKG_VERSION"))
    );
}

#[test]
fn unknown_argument_is_a_usage_error() {
    let out = run(&["--bogus"]);
    assert_eq!(out.status.code(), Some(2));
    assert_eq!(String::from_utf8_lossy(&out.stdout), "");
    assert!(String::from_utf8_lossy(&out.stderr).contains("usage: ferroscreend"));
}
