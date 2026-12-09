//! Diagnostics collected while parsing a tint2 config file.
//!
//! C prints these messages to stderr and keeps going; the Rust parser records
//! them in file order so callers (and tests) can inspect them without
//! capturing stderr.

use std::fmt;
use std::path::PathBuf;

/// Non-fatal diagnostics from one parse run.
///
/// `warnings` keeps the exact C message text (without the trailing newline C
/// prints), in emission order: per-line warnings in file order, followed by
/// post-parse validation warnings such as the `panel_items` scan.
/// `unknown_keys` contains the keys from `invalid option` warnings, in file
/// order, so the key-completeness test can assert that every C key has an arm.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ParseReport {
    pub warnings: Vec<String>,
    pub unknown_keys: Vec<String>,
}

impl ParseReport {
    /// Records an unknown-key warning, mirroring C `add_entry`.
    pub(crate) fn invalid_option(&mut self, key: &str) {
        self.warnings.push(format!(
            "tint2: invalid option \"{key}\",\n  upgrade tint2 or correct your config file"
        ));
        self.unknown_keys.push(key.to_owned());
    }

    /// Records a free-form parser warning (C stderr message text).
    pub(crate) fn warn(&mut self, message: impl Into<String>) {
        self.warnings.push(message.into());
    }
}

/// Errors from reading and parsing a config file.
///
/// Parsing itself is infallible: malformed values produce warnings, never
/// errors. Only file access can fail.
#[derive(Debug)]
pub enum ConfigError {
    Io {
        path: PathBuf,
        source: std::io::Error,
    },
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ConfigError::Io { path, source } => {
                write!(f, "failed to read config file {}: {source}", path.display())
            }
        }
    }
}

impl std::error::Error for ConfigError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            ConfigError::Io { source, .. } => Some(source),
        }
    }
}
