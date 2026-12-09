//! Locale-correct time formatting for the panel clock.
//!
//! The implementation lives in [`tint2_core::timefmt`] because `tint2-ui`
//! formats clock text and cannot depend on this crate (the dependency would be
//! circular). This module is the public `tint2_app::timefmt` API used by the
//! integration tests and the binary.

pub use tint2_core::timefmt::{
    TIME_BUFFER_BYTES, TOOLTIP_BUFFER_BYTES, format_time, format_time_tooltip,
    format_time_with_capacity, init_locale, ms_until_next_second, now_epoch,
};
