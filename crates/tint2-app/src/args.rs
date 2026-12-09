//! Command-line parsing, ported from C `src/init.c::handle_cli_arguments`.

use std::fmt;

/// Version reported by `--version`, matching the frozen C tint2 baseline.
pub const TINT2_VERSION: &str = "17.0.2";

pub const USAGE: &str = "\
Usage: tint2 [OPTION...]

Options:
  -c path_to_config_file   Loads the configuration file from a
                           custom location.
  -v, --version            Prints version information and exits.
  -h, --help               Display this help and exits.

For more information, run `man tint2` or visit
<https://github.com/pladombrowski/tint2-rs>.
";

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct Args {
    pub config_path: Option<String>,
    pub snapshot_path: Option<String>,
    pub battery_sys_prefix: Option<String>,
    pub mode: Mode,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Run,
    Test {
        verbose: bool,
    },
    DumpImageData {
        file: String,
        name: String,
    },
    /// Hidden one-shot acceptance dumps. They are additions, not replacements:
    /// a normal run never sees them.
    Dump(DumpKind),
}

/// Which hidden debug dump was requested.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DumpKind {
    /// Canonical `key = value` config on stdout (the Task 10 writer).
    Config,
    /// C `area_dump_geometry` tree on stderr.
    Geometry,
    /// Tab-separated task list from the EWMH task model.
    Tasks,
    /// Tooltip text and computed window geometry for every provider.
    Tooltip,
    /// Monitor list with x/y/w/h/dpi/primary/names.
    Monitors,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ParseOutcome {
    Run(Args),
    Help,
    Version,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseError {
    message: String,
}

impl ParseError {
    fn new(message: impl Into<String>) -> Self {
        Self {
            message: message.into(),
        }
    }
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.message)
    }
}

impl std::error::Error for ParseError {}

/// The exact line printed by `--version`.
pub fn version_line() -> String {
    format!(
        "tint2 version {TINT2_VERSION} (tint2-rs {})",
        env!("CARGO_PKG_VERSION")
    )
}

/// Parses arguments without the program name.
///
/// `--help`/`--version` return immediately when reached, like C's `exit(0)`
/// calls; errors from earlier arguments still take precedence.
pub fn parse<I, S>(args: I) -> Result<ParseOutcome, ParseError>
where
    I: IntoIterator<Item = S>,
    S: Into<String>,
{
    let args: Vec<String> = args.into_iter().map(Into::into).collect();
    let mut parsed = Args::default();
    let mut i = 0;

    while i < args.len() {
        let arg = &args[i];
        match arg.as_str() {
            "-h" | "--help" => return Ok(ParseOutcome::Help),
            "-v" | "--version" => return Ok(ParseOutcome::Version),
            "--test" => parsed.mode = Mode::Test { verbose: false },
            "--test-verbose" => parsed.mode = Mode::Test { verbose: true },
            "--dump-config" => parsed.mode = Mode::Dump(DumpKind::Config),
            "--dump-geometry" => parsed.mode = Mode::Dump(DumpKind::Geometry),
            "--dump-tasks" => parsed.mode = Mode::Dump(DumpKind::Tasks),
            "--dump-tooltip" => parsed.mode = Mode::Dump(DumpKind::Tooltip),
            "--dump-monitors" => parsed.mode = Mode::Dump(DumpKind::Monitors),
            "--dump-image-data" => {
                let file = args.get(i + 1).ok_or_else(|| {
                    ParseError::new("--dump-image-data requires two arguments: FILE NAME")
                })?;
                let name = args.get(i + 2).ok_or_else(|| {
                    ParseError::new("--dump-image-data requires two arguments: FILE NAME")
                })?;
                parsed.mode = Mode::DumpImageData {
                    file: file.clone(),
                    name: name.clone(),
                };
                i += 2;
            }
            "-c" | "-s" | "--battery-sys-prefix" => {
                let value = args.get(i + 1).ok_or_else(|| {
                    ParseError::new(format!("option '{arg}' requires an argument"))
                })?;
                match arg.as_str() {
                    "-c" => parsed.config_path = Some(value.clone()),
                    "-s" => parsed.snapshot_path = Some(value.clone()),
                    _ => parsed.battery_sys_prefix = Some(value.clone()),
                }
                i += 1;
            }
            _ if !is_option(arg) => {
                if i + 1 != args.len() {
                    return Err(ParseError::new(format!("unexpected argument '{arg}'")));
                }
                parsed.config_path = Some(arg.clone());
            }
            _ => return Err(ParseError::new(format!("unknown option '{arg}'"))),
        }
        i += 1;
    }

    Ok(ParseOutcome::Run(parsed))
}

fn is_option(arg: &str) -> bool {
    arg.len() > 1 && arg.starts_with('-')
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(args: &[&str]) -> Args {
        match parse(args.iter().copied()).unwrap() {
            ParseOutcome::Run(args) => args,
            other => panic!("expected Run, got {other:?}"),
        }
    }

    #[test]
    fn no_arguments_runs_with_defaults() {
        assert_eq!(run(&[]), Args::default());
    }

    #[test]
    fn help_is_reported_and_stops_parsing() {
        assert_eq!(parse(["-h"]).unwrap(), ParseOutcome::Help);
        assert_eq!(parse(["--help"]).unwrap(), ParseOutcome::Help);
        assert_eq!(
            parse(["-c", "cfg", "--help", "--bogus"]).unwrap(),
            ParseOutcome::Help
        );
        assert!(parse(["--bogus", "--help"]).is_err());
    }

    #[test]
    fn version_is_reported_and_stops_parsing() {
        assert_eq!(parse(["-v"]).unwrap(), ParseOutcome::Version);
        assert_eq!(parse(["--version"]).unwrap(), ParseOutcome::Version);
        assert_eq!(
            parse(["--version", "unexpected"]).unwrap(),
            ParseOutcome::Version
        );
    }

    #[test]
    fn config_and_snapshot_flags_consume_the_next_argument() {
        let args = run(&["-c", "/tmp/tint2rc", "-s", "/tmp/shot.png"]);
        assert_eq!(args.config_path.as_deref(), Some("/tmp/tint2rc"));
        assert_eq!(args.snapshot_path.as_deref(), Some("/tmp/shot.png"));
        assert_eq!(args.mode, Mode::Run);
    }

    #[test]
    fn battery_prefix_consumes_the_next_argument() {
        let args = run(&["--battery-sys-prefix", "/sys/class/power_supply"]);
        assert_eq!(
            args.battery_sys_prefix.as_deref(),
            Some("/sys/class/power_supply")
        );
    }

    #[test]
    fn value_flags_require_a_value() {
        for flag in ["-c", "-s", "--battery-sys-prefix"] {
            assert!(parse([flag]).is_err(), "{flag} without value must fail");
        }
    }

    #[test]
    fn last_positional_argument_is_the_config_path() {
        assert_eq!(
            run(&["/home/user/tint2rc"]).config_path.as_deref(),
            Some("/home/user/tint2rc")
        );
        assert_eq!(
            run(&["-c", "first", "last"]).config_path.as_deref(),
            Some("last")
        );
    }

    #[test]
    fn positional_argument_before_the_end_is_an_error() {
        assert!(parse(["cfg", "extra"]).is_err());
        assert!(parse(["cfg", "-c", "other"]).is_err());
    }

    #[test]
    fn unknown_options_are_errors() {
        assert!(parse(["--bogus"]).is_err());
        assert!(parse(["-x"]).is_err());
        assert!(parse(["-x", "cfg"]).is_err());
    }

    #[test]
    fn test_modes_are_parsed() {
        assert_eq!(run(&["--test"]).mode, Mode::Test { verbose: false });
        assert_eq!(run(&["--test-verbose"]).mode, Mode::Test { verbose: true });
    }

    #[test]
    fn hidden_dump_flags_are_parsed() {
        for (flag, kind) in [
            ("--dump-config", DumpKind::Config),
            ("--dump-geometry", DumpKind::Geometry),
            ("--dump-tasks", DumpKind::Tasks),
            ("--dump-tooltip", DumpKind::Tooltip),
            ("--dump-monitors", DumpKind::Monitors),
        ] {
            assert_eq!(run(&[flag]).mode, Mode::Dump(kind), "{flag}");
        }
        assert_eq!(
            run(&["--dump-geometry", "-c", "cfg"]),
            Args {
                config_path: Some("cfg".into()),
                snapshot_path: None,
                battery_sys_prefix: None,
                mode: Mode::Dump(DumpKind::Geometry),
            }
        );
    }

    #[test]
    fn dump_image_data_consumes_two_arguments() {
        assert_eq!(
            run(&["--dump-image-data", "out.bin", "image-name"]).mode,
            Mode::DumpImageData {
                file: "out.bin".into(),
                name: "image-name".into(),
            }
        );
        assert!(parse(["--dump-image-data"]).is_err());
        assert!(parse(["--dump-image-data", "out.bin"]).is_err());
    }
}
