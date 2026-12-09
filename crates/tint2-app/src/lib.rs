//! Library half of the `tint2` binary.
//!
//! The modules live here so integration tests can use the same clock and
//! runtime helpers the binary runs; `main.rs` only parses the CLI and calls
//! [`app::run`].

pub mod actions;
pub mod app;
pub mod args;
pub mod assets;
pub mod children;
pub mod debug_dump;
pub mod desktop;
pub mod event;
pub mod exec;
pub mod runtime;
pub mod selftest;
pub mod signals;
pub mod snapshot;
pub mod task_model;
pub mod timefmt;
