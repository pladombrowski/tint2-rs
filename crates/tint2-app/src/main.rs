//! The `tint2` binary: command-line entry point.

use std::process::ExitCode;

use tint2_app::app;
use tint2_app::args::{self, Mode, ParseOutcome};
use tint2_app::debug_dump;
use tint2_app::selftest;
use tint2_core::tint2_log;

fn main() -> ExitCode {
    tint2_core::log::init_from_env();

    let outcome = match args::parse(std::env::args().skip(1)) {
        Ok(outcome) => outcome,
        Err(error) => {
            eprintln!("tint2: {error}");
            eprint!("{}", args::USAGE);
            return ExitCode::FAILURE;
        }
    };

    match outcome {
        ParseOutcome::Help => {
            print!("{}", args::USAGE);
            ExitCode::SUCCESS
        }
        ParseOutcome::Version => {
            println!("{}", args::version_line());
            ExitCode::SUCCESS
        }
        ParseOutcome::Run(parsed) => run(parsed),
    }
}

fn run(parsed: args::Args) -> ExitCode {
    match parsed.mode {
        // `--test` always exits 0, even when a check fails: the C contract
        // reserves the exit status for CLI misuse, not test results.
        Mode::Test { verbose } => {
            selftest::run(verbose);
            ExitCode::SUCCESS
        }
        Mode::DumpImageData { file, name } => match debug_dump::dump_image_data(&file, &name) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                tint2_log!("{error}");
                ExitCode::FAILURE
            }
        },
        Mode::Dump(kind) => match debug_dump::run(&parsed, kind) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                tint2_log!("{error}");
                ExitCode::FAILURE
            }
        },
        Mode::Run => match app::run(&parsed) {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                tint2_log!("{error}");
                ExitCode::FAILURE
            }
        },
    }
}
