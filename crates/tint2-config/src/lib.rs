//! tint2 17.0.2 configuration model and exact defaults.
//!
//! This crate is pure data plus parsing and a deterministic debug writer: it
//! has no X11, cairo, pango or imlib dependency. [`parse_str`] and
//! [`parse_file`] fill the public fields of [`Config`] directly; callers then
//! call [`Config::finalize`]. The runtime converts raw panel tokens per monitor
//! with [`PanelConfig::resolve_size`]. [`write_config`] is a deterministic
//! debug serializer for tests and `--dump-config`.

pub mod defaults;
pub mod finalize;
pub mod loader;
pub mod model;
pub mod parse_report;
pub mod parser;
pub mod writer;

pub use defaults::{default_font_bold, default_font_minus_one_point};
pub use model::*;
pub use parse_report::{ConfigError, ParseReport};
pub use parser::{parse_file, parse_str};
pub use writer::write_config;
