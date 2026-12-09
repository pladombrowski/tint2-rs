//! Locale-aware wall-clock formatting, ported from the C clock helpers in
//! `tint2/src/clock/clock.c`.
//!
//! User-visible dates are formatted by libc `strftime` so month/day names
//! follow the process locale, unlike `chrono`. The timezone override mutates
//! the process-global `$TZ`, so every call serializes on a module mutex:
//! concurrent callers can never observe another caller's temporary timezone.

use std::ffi::{CString, OsString};
use std::sync::{Mutex, Once};

/// Serializes every `$TZ` save/set/restore sequence, including concurrent
/// callers, not only the panel's single event-loop thread.
static TZ_LOCK: Mutex<()> = Mutex::new(());

/// C `buf_time`/`buf_date` capacity.
pub const TIME_BUFFER_BYTES: usize = 256;

/// C `buf_tooltip` capacity.
pub const TOOLTIP_BUFFER_BYTES: usize = 512;

// The libc crate exposes `tzset` only on Windows; glibc and musl both export
// the POSIX symbol, so declare it directly.
unsafe extern "C" {
    fn tzset();
}

/// Applies C `init.c`'s locale setup. Safe to call more than once.
///
/// C `main` calls `setlocale(LC_ALL, "")` and then
/// `setlocale(LC_NUMERIC, "POSIX")`; the numeric locale stays POSIX so config
/// floats and cairo keep using `.` as the decimal separator.
pub fn init_locale() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        // SAFETY: `setlocale` touches process-global state. This is the one
        // documented startup call; both strings are valid NUL-terminated C
        // strings and the return value may be null when the environment names
        // an unavailable locale, which C also ignores.
        unsafe {
            libc::setlocale(libc::LC_ALL, c"".as_ptr());
            libc::setlocale(libc::LC_NUMERIC, c"POSIX".as_ptr());
        }
    });
}

/// Formats `epoch` with a C `strftime` format, optionally in `timezone`.
///
/// Mirrors C `clock_gettime_for_tz` + `update_clock_text`: when `timezone` is
/// present, `$TZ` is saved, replaced, `tzset()` is called, and the previous
/// value is restored by an internal RAII guard even if formatting returns
/// early or panics. Invalid zones therefore fall back to libc's "UTC with no
/// DST" behavior instead of failing.
///
/// Returns an empty string when the local-time conversion fails, the format
/// contains a NUL byte, or `strftime` produces nothing (including an empty
/// format). The output buffer is 256 bytes, like C's `buf_time`/`buf_date`;
/// use [`format_time_tooltip`] for C's 512-byte tooltip buffer.
pub fn format_time(epoch: i64, format: &str, timezone: Option<&str>) -> String {
    format_time_with_capacity(epoch, format, timezone, TIME_BUFFER_BYTES)
}

/// [`format_time`] sized for C's 512-byte `buf_tooltip`.
pub fn format_time_tooltip(epoch: i64, format: &str, timezone: Option<&str>) -> String {
    format_time_with_capacity(epoch, format, timezone, TOOLTIP_BUFFER_BYTES)
}

/// [`format_time`] with an explicit `strftime` buffer capacity.
///
/// `strftime` returns 0 when the formatted result does not fit, so callers
/// choose the same 256/512 capacities as the C buffers. A zero capacity is
/// treated as one byte.
pub fn format_time_with_capacity(
    epoch: i64,
    format: &str,
    timezone: Option<&str>,
    capacity: usize,
) -> String {
    let Ok(format) = CString::new(format) else {
        return String::new();
    };
    // The mutex guard is declared before the timezone guard, so the timezone
    // is restored (Drop) before the lock is released.
    let _lock = TZ_LOCK
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    let _timezone = TzRestore::apply(timezone);

    localtime(epoch).map_or_else(String::new, |tm| {
        let mut buffer = vec![0u8; capacity.max(1)];
        // SAFETY: the buffer and format are valid for the duration of the
        // call; `tm` points at the stack-local result of `localtime_r`.
        let written = unsafe {
            libc::strftime(
                buffer.as_mut_ptr().cast(),
                buffer.len(),
                format.as_ptr(),
                &tm,
            )
        };
        if written == 0 {
            String::new()
        } else {
            String::from_utf8_lossy(&buffer[..written]).into_owned()
        }
    })
}

/// Restores `$TZ` when dropped, including on early returns.
///
/// Held only while [`TZ_LOCK`] is locked, so the shared environment is safe.
struct TzRestore {
    /// `None` means no override was applied. `Some(saved)` stores whether the
    /// variable existed before the override.
    saved: Option<Option<OsString>>,
}

impl TzRestore {
    fn apply(timezone: Option<&str>) -> Self {
        let Some(timezone) = timezone else {
            return Self { saved: None };
        };
        // A NUL byte cannot be represented in the environment; skip the
        // override rather than panicking.
        if timezone.as_bytes().contains(&0) {
            return Self { saved: None };
        }
        let saved = std::env::var_os("TZ");
        // SAFETY: the environment is process-global; `TZ_LOCK` serializes all
        // callers for the whole duration of this guard.
        unsafe {
            std::env::set_var("TZ", timezone);
            tzset();
        }
        Self { saved: Some(saved) }
    }
}

impl Drop for TzRestore {
    fn drop(&mut self) {
        let Some(saved) = self.saved.take() else {
            return;
        };
        // SAFETY: the caller still holds `TZ_LOCK`; this guard is dropped
        // before that mutex guard.
        unsafe {
            match saved {
                Some(value) => std::env::set_var("TZ", value),
                None => std::env::remove_var("TZ"),
            }
            tzset();
        }
    }
}

/// Renders the broken-down time of `epoch` in the current `$TZ`.
fn localtime(epoch: i64) -> Option<libc::tm> {
    let time: libc::time_t = epoch as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    // SAFETY: `localtime_r` writes into the valid stack `tm`.
    let result = unsafe { libc::localtime_r(&time, &mut tm) };
    (!result.is_null()).then_some(tm)
}

/// Milliseconds until the next whole second, ported from C
/// `ms_until_second_change`.
///
/// `usec` is `gettimeofday().tv_usec` in `0..=999_999`; the result is always
/// `1..=1000` because the C formula rounds up:
/// `((1_000_000 - usec) + 999) / 1000`.
pub fn ms_until_next_second(usec: i32) -> i32 {
    let micros = (1_000_000i64 - i64::from(usec) + 999) / 1000;
    micros.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
}

/// Current wall-clock time as `(seconds, microseconds)` since the epoch.
pub fn now_epoch() -> (i64, i32) {
    let mut time = libc::timeval {
        tv_sec: 0,
        tv_usec: 0,
    };
    // SAFETY: `gettimeofday` fills the valid stack struct; the timezone
    // pointer is allowed to be null.
    unsafe { libc::gettimeofday(&mut time, std::ptr::null_mut()) };
    // `time_t` is `i64` on every tint2 target; the explicit return type keeps
    // the public API independent of libc's alias.
    (time.tv_sec, time.tv_usec as i32)
}
