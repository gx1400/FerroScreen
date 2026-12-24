// SPDX-License-Identifier: GPL-3.0-or-later
//! `ferroscreend` command line: run the daemon, or check the config.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use ferroscreend::{DisplayAction, DisplayHost, config};

const USAGE: &str = "usage: ferroscreend [--config <path>] \
                     [--check-config | --brightness <0-100> | --screen <on|off>] | --version";

/// The line printed by `--version`, e.g. `ferroscreend 0.1.0`.
fn version_line() -> String {
    format!("{} {}", env!("CARGO_PKG_NAME"), env!("CARGO_PKG_VERSION"))
}

#[derive(Debug, PartialEq, Eq)]
enum Command {
    Help,
    Version,
    Check(PathBuf),
    Display(PathBuf, DisplayAction),
    Run(PathBuf),
}

/// What to do besides running: `--check-config` or one display change.
#[derive(Debug, PartialEq, Eq)]
enum Mode {
    Check,
    Display(DisplayAction),
}

fn parse_display(flag: &str, value: Option<&String>) -> Result<Mode, String> {
    let v = value.map(String::as_str);
    let action = match (flag, v) {
        ("--screen", Some("on")) => DisplayAction::Power(true),
        ("--screen", Some("off")) => DisplayAction::Power(false),
        ("--screen", _) => return Err("--screen needs on or off".into()),
        _ => DisplayAction::Brightness(
            v.and_then(|s| s.parse().ok())
                .filter(|p| *p <= 100)
                .ok_or("--brightness needs a number from 0 to 100")?,
        ),
    };
    Ok(Mode::Display(action))
}

fn parse_args(args: &[String]) -> Result<Command, String> {
    let mut path = PathBuf::from(config::DEFAULT_PATH);
    let mut mode = None;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        let next = match a.as_str() {
            "--help" | "-h" => return Ok(Command::Help),
            "--version" | "-V" if args.len() == 1 => return Ok(Command::Version),
            "--check-config" => Mode::Check,
            flag @ ("--brightness" | "--screen") => parse_display(flag, it.next())?,
            "--config" => {
                path = it.next().ok_or("--config needs a path")?.into();
                continue;
            }
            other => return Err(format!("unknown argument {other:?}")),
        };
        if mode.replace(next).is_some() {
            return Err("only one of --check-config, --brightness and --screen".into());
        }
    }
    Ok(match mode {
        None => Command::Run(path),
        Some(Mode::Check) => Command::Check(path),
        Some(Mode::Display(action)) => Command::Display(path, action),
    })
}

fn report((text, ok): (String, bool)) -> ExitCode {
    print!("{text}");
    if ok {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let credentials = std::env::var_os("CREDENTIALS_DIRECTORY").map(PathBuf::from);
    match parse_args(&args) {
        Ok(Command::Help) => {
            println!("{USAGE}");
            ExitCode::SUCCESS
        }
        Ok(Command::Version) => {
            println!("{}", version_line());
            ExitCode::SUCCESS
        }
        Ok(Command::Check(path)) => report(ferroscreend::check_config(
            &path,
            credentials.as_deref(),
            &DisplayHost::system(),
        )),
        Ok(Command::Display(path, action)) => report(ferroscreend::display_action(
            &path,
            &DisplayHost::system(),
            action,
        )),
        Ok(Command::Run(path)) => run(&path, credentials.as_deref()),
        Err(e) => {
            eprintln!("ferroscreend: {e}\n{USAGE}");
            ExitCode::from(2)
        }
    }
}

fn run(path: &Path, credentials: Option<&Path>) -> ExitCode {
    ferroscreend::init_logging();
    let config = match config::load(path) {
        Ok(c) => c,
        Err(errors) => {
            for e in errors {
                let msg = format!("config error in {}: {e}", path.display());
                tracing::error!("{msg}");
            }
            return ExitCode::FAILURE;
        }
    };
    let result = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .and_then(|rt| {
            rt.block_on(ferroscreend::run(
                config,
                credentials,
                &DisplayHost::system(),
            ))
        });
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            let msg = format!("stopped on error: {e}");
            tracing::error!("{msg}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn args(a: &[&str]) -> Vec<String> {
        a.iter().map(ToString::to_string).collect()
    }

    #[test]
    fn version_line_names_the_binary_and_crate_version() {
        assert_eq!(
            version_line(),
            format!("ferroscreend {}", env!("CARGO_PKG_VERSION"))
        );
    }

    #[test]
    fn arguments() {
        let default = PathBuf::from(config::DEFAULT_PATH);
        assert_eq!(parse_args(&[]), Ok(Command::Run(default.clone())));
        assert_eq!(parse_args(&args(&["-V"])), Ok(Command::Version));
        assert_eq!(
            parse_args(&args(&["--check-config", "-h"])),
            Ok(Command::Help)
        );
        assert_eq!(
            parse_args(&args(&["--check-config"])),
            Ok(Command::Check(default))
        );
        assert_eq!(
            parse_args(&args(&["--config", "/x.toml", "--check-config"])),
            Ok(Command::Check("/x.toml".into()))
        );
        assert!(parse_args(&args(&["--config"])).is_err());
        assert!(parse_args(&args(&["--check-config", "--version"])).is_err());
    }

    #[test]
    fn display_arguments() {
        let p = || PathBuf::from("/x.toml");
        let cmd = |a: &[&str]| parse_args(&args(a));
        assert_eq!(
            cmd(&["--brightness", "0", "--config", "/x.toml"]),
            Ok(Command::Display(p(), DisplayAction::Brightness(0)))
        );
        assert_eq!(
            cmd(&["--config", "/x.toml", "--screen", "off"]),
            Ok(Command::Display(p(), DisplayAction::Power(false)))
        );
        assert_eq!(
            cmd(&["--screen", "on"]),
            Ok(Command::Display(
                config::DEFAULT_PATH.into(),
                DisplayAction::Power(true)
            ))
        );
        for bad in [
            &["--brightness", "101"][..],
            &["--brightness", "-1"],
            &["--brightness"],
            &["--screen", "dim"],
            &["--screen"],
            &["--screen", "on", "--check-config"],
            &["--brightness", "5", "--brightness", "6"],
        ] {
            assert!(cmd(bad).is_err(), "{bad:?}");
        }
    }
}
