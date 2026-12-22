// SPDX-License-Identifier: GPL-3.0-or-later
//! `ferroscreend` command line: run the daemon, or check the config.

use std::path::{Path, PathBuf};
use std::process::ExitCode;

use ferroscreend::config;

const USAGE: &str = "usage: ferroscreend [--config <path>] [--check-config] | --version";

/// The line printed by `--version`, e.g. `ferroscreend 0.1.0`.
fn version_line() -> String {
    format!("{} {}", env!("CARGO_PKG_NAME"), env!("CARGO_PKG_VERSION"))
}

#[derive(Debug, PartialEq, Eq)]
enum Command {
    Help,
    Version,
    Check(PathBuf),
    Run(PathBuf),
}

fn parse_args(args: &[String]) -> Result<Command, String> {
    let mut path = PathBuf::from(config::DEFAULT_PATH);
    let mut check = false;
    let mut it = args.iter();
    while let Some(a) = it.next() {
        match a.as_str() {
            "--help" | "-h" => return Ok(Command::Help),
            "--version" | "-V" if args.len() == 1 => return Ok(Command::Version),
            "--check-config" => check = true,
            "--config" => path = it.next().ok_or("--config needs a path")?.into(),
            other => return Err(format!("unknown argument {other:?}")),
        }
    }
    Ok(if check {
        Command::Check(path)
    } else {
        Command::Run(path)
    })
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
        Ok(Command::Check(path)) => {
            let (report, ok) = ferroscreend::check_config(&path, credentials.as_deref());
            print!("{report}");
            if ok {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            }
        }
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
        .and_then(|rt| rt.block_on(ferroscreend::run(config, credentials)));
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
}
