//! `tint2_app::timefmt` contract: locale strftime formatting, timezone
//! save/restore and the C next-second delay formula.

use std::sync::{Mutex, MutexGuard, PoisonError};

use tint2_app::timefmt::{
    format_time, format_time_tooltip, init_locale, ms_until_next_second, now_epoch,
};

/// The timezone override mutates process-global `$TZ`; serialize every test in
/// this binary so the restore assertions cannot race.
static TEST_LOCK: Mutex<()> = Mutex::new(());

fn test_lock() -> MutexGuard<'static, ()> {
    TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner)
}

#[test]
fn formats_epoch_in_utc() {
    let _guard = test_lock();
    init_locale();
    assert_eq!(format_time(0, "%H:%M", Some("UTC")), "00:00");
    assert_eq!(format_time(0, "%Y-%m-%d", Some("UTC")), "1970-01-01");
}

#[test]
fn override_differs_from_ambient_timezone() {
    let _guard = test_lock();
    let original = std::env::var_os("TZ");
    // SAFETY: `TEST_LOCK` serializes this test against the other timefmt
    // tests; no other thread in this binary touches `$TZ` directly.
    unsafe { std::env::set_var("TZ", "UTC") };

    // POSIX `UTC+3` is UTC-3: epoch 0 is 21:00 local, not 00:00.
    assert_eq!(format_time(0, "%H:%M", Some("UTC+3")), "21:00");
    // No override must use the ambient UTC zone, proving the field is
    // actually applied and restored rather than ignored.
    assert_eq!(format_time(0, "%H", None), "00");
    assert_eq!(format_time(0, "%H", Some("UTC")), "00");

    // SAFETY: same lock as above.
    unsafe {
        match original {
            Some(value) => std::env::set_var("TZ", value),
            None => std::env::remove_var("TZ"),
        }
    }
}

#[test]
fn next_second_delay_is_positive_and_bounded() {
    for usec in [0, 1, 999, 500_000, 999_999] {
        let ms = ms_until_next_second(usec);
        assert!((1..=1000).contains(&ms), "usec={usec} ms={ms}");
    }
}

#[test]
fn next_second_delay_matches_c_formula() {
    assert_eq!(ms_until_next_second(0), 1000);
    assert_eq!(ms_until_next_second(1), 1000);
    assert_eq!(ms_until_next_second(999), 1000);
    assert_eq!(ms_until_next_second(500_000), 500);
    assert_eq!(ms_until_next_second(999_999), 1);
}

#[test]
fn timezone_override_restores_the_environment() {
    let _guard = test_lock();
    let original = std::env::var_os("TZ");
    // SAFETY: `TEST_LOCK` serializes this test against the other timefmt
    // tests; no other thread in this test binary touches `$TZ` directly.
    unsafe { std::env::set_var("TZ", "Test/Original") };

    let formatted = format_time(0, "%H:%M", Some("UTC"));
    assert_eq!(formatted, "00:00");
    assert_eq!(
        std::env::var_os("TZ").as_deref(),
        Some("Test/Original".as_ref())
    );

    // A call without a timezone must leave the configured value alone too.
    let formatted = format_time(0, "%H", None);
    assert_eq!(formatted, "00");
    assert_eq!(
        std::env::var_os("TZ").as_deref(),
        Some("Test/Original".as_ref())
    );

    // SAFETY: same lock as above.
    unsafe {
        match original {
            Some(value) => std::env::set_var("TZ", value),
            None => std::env::remove_var("TZ"),
        }
    }
}

#[test]
fn invalid_timezone_falls_back_like_c() {
    let _guard = test_lock();
    let formatted = format_time(0, "%Y-%m-%d %H:%M", Some("Not/AReal_Zone"));
    // glibc treats an unknown TZ as UTC without DST, so the exact value is
    // stable; another libc may produce local time. Only require no panic and
    // a plausible formatted string.
    assert!(!formatted.is_empty(), "got {formatted}");
    assert!(formatted.contains(' '), "got {formatted}");
}

#[test]
fn empty_format_and_embedded_nul_return_empty() {
    let _guard = test_lock();
    assert_eq!(format_time(0, "", Some("UTC")), "");
    assert_eq!(format_time(0, "%H\0:%M", Some("UTC")), "");
}

#[test]
fn empty_timezone_string_means_utc() {
    let _guard = test_lock();
    assert_eq!(format_time(0, "%H", Some("")), "00");
}

#[test]
fn negative_epoch_formats_previous_day() {
    let _guard = test_lock();
    assert_eq!(
        format_time(-1, "%Y-%m-%d %H:%M:%S", Some("UTC")),
        "1969-12-31 23:59:59"
    );
}

#[test]
fn oversized_output_returns_empty_per_buffer_size() {
    let _guard = test_lock();
    // 100 * "%Y" expands to 400 bytes: too large for the 256-byte line
    // buffer, but it fits in the 512-byte tooltip buffer.
    let format = "%Y".repeat(100);
    assert_eq!(format_time(0, &format, Some("UTC")), "");
    let tooltip = format_time_tooltip(0, &format, Some("UTC"));
    assert_eq!(tooltip.len(), 400);
    assert!(tooltip.starts_with("1970"));
}

#[test]
fn timezone_restored_when_formatting_returns_empty() {
    let _guard = test_lock();
    let original = std::env::var_os("TZ");
    // SAFETY: `TEST_LOCK` serializes this test; no thread here mutates `$TZ`.
    unsafe { std::env::set_var("TZ", "Test/Original") };

    assert_eq!(format_time(0, "", Some("UTC+3")), "");
    assert_eq!(
        std::env::var_os("TZ").as_deref(),
        Some("Test/Original".as_ref())
    );

    // SAFETY: same lock as above.
    unsafe {
        match original {
            Some(value) => std::env::set_var("TZ", value),
            None => std::env::remove_var("TZ"),
        }
    }
}

#[test]
fn concurrent_formats_serialize_timezone_changes() {
    let _guard = test_lock();
    let original = std::env::var_os("TZ");
    // SAFETY: `TEST_LOCK` serializes this test; the worker threads only
    // acquire the formatter's internal timezone mutex.
    unsafe { std::env::set_var("TZ", "UTC") };
    let cases = [
        (0i64, "UTC", "00"),
        (0, "UTC+3", "21"),
        (0, "UTC+5", "19"),
        (3600, "UTC", "01"),
        (3600, "UTC+3", "22"),
        (86_400, "UTC", "00"),
    ];
    std::thread::scope(|scope| {
        for (epoch, zone, expected) in cases {
            scope.spawn(move || {
                for _ in 0..50 {
                    assert_eq!(format_time(epoch, "%H", Some(zone)), expected);
                }
            });
        }
    });
    // Every thread restored the saved value before releasing the mutex.
    assert_eq!(format_time(0, "%H", None), "00");

    // SAFETY: same lock as above.
    unsafe {
        match original {
            Some(value) => std::env::set_var("TZ", value),
            None => std::env::remove_var("TZ"),
        }
    }
}

#[test]
fn now_epoch_is_plausible() {
    let (seconds, micros) = now_epoch();
    assert!(seconds > 1_600_000_000, "got {seconds}");
    assert!((0..1_000_000).contains(&micros), "got {micros}");
}

#[test]
fn init_locale_is_idempotent() {
    let _guard = test_lock();
    init_locale();
    init_locale();
    assert_eq!(format_time(0, "%Y", Some("UTC")), "1970");
}
