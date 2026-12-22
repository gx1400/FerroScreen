// SPDX-License-Identifier: GPL-3.0-or-later
//! `ferroscreend`: the display daemon of the hotspot's local screen.
//!
//! Bootstrap stub (#6): it only prints its name and version. The real daemon
//! (hotspot API client, display output) comes with #9 and later issues.

use std::process::ExitCode;

/// The line printed for every invocation, e.g. `ferroscreend 0.1.0`.
fn version_line() -> String {
    format!("{} {}", env!("CARGO_PKG_NAME"), env!("CARGO_PKG_VERSION"))
}

fn main() -> ExitCode {
    // `--version`, `-V` and no arguments all print the version line; anything
    // else is an error until the real command line lands.
    let args: Vec<String> = std::env::args().skip(1).collect();
    match args.as_slice() {
        [] => {
            println!("{}", version_line());
            ExitCode::SUCCESS
        }
        [flag] if flag == "--version" || flag == "-V" => {
            println!("{}", version_line());
            ExitCode::SUCCESS
        }
        _ => {
            eprintln!("{}: usage: ferroscreend [--version]", version_line());
            ExitCode::from(2)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::version_line;

    #[test]
    fn version_line_names_the_binary_and_crate_version() {
        assert_eq!(
            version_line(),
            format!("ferroscreend {}", env!("CARGO_PKG_VERSION"))
        );
    }
}
