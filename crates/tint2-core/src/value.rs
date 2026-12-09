//! Config value helpers ported from tint2's `util/common.c`.

use std::ffi::{CStr, OsStr};
use std::sync::OnceLock;

/// Splits `s` on single ASCII spaces, keeping empty fields.
///
/// Mirrors `g_strsplit(s, " ", max)` as used by C `extract_values`: the final
/// token receives the unsplit remainder, an empty input yields no tokens, and
/// `max == 0` means unlimited (GLib treats `max_tokens <= 0` as unlimited).
pub fn extract_values(s: &str, max: usize) -> Vec<String> {
    if s.is_empty() {
        return Vec::new();
    }
    if max == 0 {
        return s.split(' ').map(str::to_owned).collect();
    }
    s.splitn(max, ' ').map(str::to_owned).collect()
}

/// `g_ascii_isspace`, used by GLib's `g_strstrip` (note: no vertical tab).
fn is_glib_space(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\n' | b'\x0c' | b'\r')
}

/// `isspace` in the C locale, used by `atoi` (vertical tab included).
fn is_c_space(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\n' | b'\x0b' | b'\x0c' | b'\r')
}

fn glib_strip(s: &str) -> &str {
    let bytes = s.as_bytes();
    let start = bytes
        .iter()
        .position(|&byte| !is_glib_space(byte))
        .unwrap_or(bytes.len());
    let end = bytes
        .iter()
        .rposition(|&byte| !is_glib_space(byte))
        .map_or(0, |index| index + 1);
    if start >= end { "" } else { &s[start..end] }
}

/// Splits a config line at the first `=` and strips both sides.
///
/// Lines whose first byte is `#` or `\n`, and lines without `=`, are skipped.
/// Empty keys and values are returned as empty strings.
pub fn parse_line(line: &str) -> Option<(String, String)> {
    let first = line.as_bytes().first().copied()?;
    if first == b'#' || first == b'\n' {
        return None;
    }

    let equals = line.find('=')?;
    let key = glib_strip(&line[..equals]);
    let value = &line[equals + 1..];
    let value = match value.find('\n') {
        Some(newline) => &value[..newline],
        None => value,
    };
    Some((key.to_owned(), glib_strip(value).to_owned()))
}

/// C `atoi` semantics for config values: optional whitespace and sign, then a
/// digits prefix.
///
/// Divergence: glibc parses through `long` and casts to `int`, wrapping on
/// overflow. This saturates at [`i32::MIN`]/[`i32::MAX`] so malformed config
/// values stay deterministic.
pub fn c_atoi(s: &str) -> i32 {
    let bytes = s.as_bytes();
    let mut index = 0;

    while index < bytes.len() && is_c_space(bytes[index]) {
        index += 1;
    }

    let mut negative = false;
    if index < bytes.len() && (bytes[index] == b'+' || bytes[index] == b'-') {
        negative = bytes[index] == b'-';
        index += 1;
    }

    let mut magnitude: i64 = 0;
    while index < bytes.len() && bytes[index].is_ascii_digit() {
        magnitude = magnitude
            .saturating_mul(10)
            .saturating_add(i64::from(bytes[index] - b'0'));
        index += 1;
    }

    let value = if negative { -magnitude } else { magnitude };
    value.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
}

/// `$HOME`, falling back to the passwd entry like `g_get_home_dir`.
fn home_dir() -> Option<String> {
    let env_home = std::env::var_os("HOME");
    home_dir_from(env_home.as_deref(), || passwd_home().map(str::to_owned))
}

/// Chooses the home directory from the environment or a lazy passwd lookup.
///
/// `passwd_home` is invoked only when `HOME` is unset or empty, so a normal
/// environment never touches the passwd database. Separated from [`home_dir`]
/// so this lazy fallback is testable without mutating process-wide environment
/// variables (which would race with other tests).
fn home_dir_from<F>(env_home: Option<&OsStr>, passwd_home: F) -> Option<String>
where
    F: FnOnce() -> Option<String>,
{
    if let Some(home) = env_home {
        let home = home.to_string_lossy();
        if !home.is_empty() {
            return Some(home.into_owned());
        }
    }
    passwd_home()
}

/// Cached home directory from the passwd database.
///
/// `home_dir()` consults this cache only when `HOME` is unset or empty; a
/// non-empty `HOME` bypasses the passwd lookup entirely. `getpwuid_r` is
/// reentrant, and the result is cached for the process lifetime like GLib's
/// `g_get_home_dir`.
static PASSWD_HOME: OnceLock<Option<String>> = OnceLock::new();

fn passwd_home() -> Option<&'static str> {
    PASSWD_HOME.get_or_init(lookup_passwd_home).as_deref()
}

fn lookup_passwd_home() -> Option<String> {
    // SAFETY: getuid has no preconditions.
    let uid = unsafe { libc::getuid() };
    let mut buffer_len = 1024usize;

    loop {
        let mut buffer = vec![0u8; buffer_len];
        let mut entry = std::mem::MaybeUninit::<libc::passwd>::uninit();
        let mut result = std::ptr::null_mut();

        // SAFETY: `entry` and `buffer` are valid for writes of their sizes.
        // On success `result` points at `entry`, and `pw_dir` points into
        // `buffer`; both are read before either local is dropped.
        let status = unsafe {
            libc::getpwuid_r(
                uid,
                entry.as_mut_ptr(),
                buffer.as_mut_ptr().cast(),
                buffer.len(),
                &mut result,
            )
        };

        if status == libc::ERANGE {
            buffer_len = buffer_len.checked_mul(2)?;
            if buffer_len > 1 << 20 {
                return None;
            }
            continue;
        }
        if status != 0 || result.is_null() {
            return None;
        }

        // SAFETY: getpwuid_r initialized `entry` on success.
        let entry = unsafe { entry.assume_init() };
        if entry.pw_dir.is_null() {
            return None;
        }
        // SAFETY: `pw_dir` is NUL-terminated and points into `buffer`, which is
        // still alive here.
        let home = unsafe { CStr::from_ptr(entry.pw_dir) }
            .to_string_lossy()
            .into_owned();

        return if home.is_empty() { None } else { Some(home) };
    }
}

/// Expands a leading `~` or `~/...` using the home directory.
pub fn expand_tilde(s: &str) -> String {
    let Some(home) = home_dir() else {
        return s.to_owned();
    };

    if s == "~" {
        home
    } else if let Some(rest) = s.strip_prefix("~/") {
        format!("{home}/{rest}")
    } else {
        s.to_owned()
    }
}

/// Replaces a leading home directory with `~`, the inverse of [`expand_tilde`].
pub fn contract_tilde(s: &str) -> String {
    let Some(home) = home_dir() else {
        return s.to_owned();
    };

    if s == home {
        return "~".to_owned();
    }

    let prefix = format!("{home}/");
    match s.strip_prefix(&prefix) {
        Some(rest) => format!("~/{rest}"),
        None => s.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn owned(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_owned()).collect()
    }

    #[test]
    fn extract_values_keeps_empty_fields() {
        assert_eq!(extract_values("a  b", 3), owned(&["a", "", "b"]));
        assert_eq!(extract_values("5 0 0 ", 3), owned(&["5", "0", "0 "]));
        assert_eq!(extract_values("5 0 0 ", 4), owned(&["5", "0", "0", ""]));
        assert_eq!(extract_values("   ", 3), owned(&["", "", " "]));
        assert_eq!(extract_values("one ", 3), owned(&["one", ""]));
        assert_eq!(extract_values("  lead", 3), owned(&["", "", "lead"]));
        assert_eq!(extract_values("x", 3), owned(&["x"]));
    }

    #[test]
    fn extract_values_matches_g_strsplit_limits() {
        // GLib returns an empty vector (not one empty string) for an empty input.
        assert!(extract_values("", 3).is_empty());
        assert_eq!(extract_values("a b c d", 0), owned(&["a", "b", "c", "d"]));
        assert_eq!(extract_values("a  b ", 0), owned(&["a", "", "b", ""]));
        assert!(extract_values("", 0).is_empty());
        assert_eq!(extract_values("a b", 1), owned(&["a b"]));
        assert_eq!(extract_values("a b c d", 3), owned(&["a", "b", "c d"]));
    }

    #[test]
    fn home_prefers_env_and_falls_back_to_passwd() {
        let env = OsStr::new("/home/env");
        assert_eq!(
            home_dir_from(Some(env), || Some("/home/passwd".to_owned())),
            Some("/home/env".to_owned())
        );
        assert_eq!(
            home_dir_from(Some(OsStr::new("")), || Some("/home/passwd".to_owned())),
            Some("/home/passwd".to_owned())
        );
        assert_eq!(
            home_dir_from(None, || Some("/home/passwd".to_owned())),
            Some("/home/passwd".to_owned())
        );
        assert_eq!(home_dir_from(None, || None), None);
        assert_eq!(home_dir_from(Some(OsStr::new("")), || None), None);
    }

    #[test]
    fn passwd_fallback_is_lazy() {
        use std::cell::Cell;

        let calls = Cell::new(0);
        let home = home_dir_from(Some(OsStr::new("/home/env")), || {
            calls.set(calls.get() + 1);
            Some("/home/passwd".to_owned())
        });
        assert_eq!(home.as_deref(), Some("/home/env"));
        assert_eq!(
            calls.get(),
            0,
            "non-empty HOME must bypass the passwd lookup"
        );

        for env_home in [None, Some(OsStr::new(""))] {
            let calls = Cell::new(0);
            let home = home_dir_from(env_home, || {
                calls.set(calls.get() + 1);
                Some("/home/passwd".to_owned())
            });
            assert_eq!(home.as_deref(), Some("/home/passwd"));
            assert_eq!(
                calls.get(),
                1,
                "unset or empty HOME must use the passwd fallback"
            );
        }
    }

    #[test]
    fn passwd_lookup_is_cached() {
        let first = passwd_home();
        let second = passwd_home();
        assert_eq!(first, second);
        if let (Some(first), Some(second)) = (first, second) {
            assert!(std::ptr::eq(first, second), "passwd lookup must be cached");
        }
    }

    #[test]
    fn parse_line_skips_comments_and_garbage() {
        assert_eq!(parse_line("#x=1"), None);
        assert_eq!(parse_line("#"), None);
        assert_eq!(parse_line("\nfoo=bar"), None);
        assert_eq!(parse_line(""), None);
        assert_eq!(parse_line("noequals"), None);
        assert_eq!(parse_line("   "), None);
    }

    #[test]
    fn parse_line_splits_and_strips_like_glib() {
        assert_eq!(
            parse_line("key=value"),
            Some(("key".to_owned(), "value".to_owned()))
        );
        assert_eq!(
            parse_line("  key  =  value  \n"),
            Some(("key".to_owned(), "value".to_owned()))
        );
        assert_eq!(
            parse_line("key=value\r\n"),
            Some(("key".to_owned(), "value".to_owned()))
        );
        assert_eq!(
            parse_line("=value"),
            Some((String::new(), "value".to_owned()))
        );
        assert_eq!(parse_line("key="), Some(("key".to_owned(), String::new())));
        assert_eq!(
            parse_line("a=b=c"),
            Some(("a".to_owned(), "b=c".to_owned()))
        );
        assert_eq!(
            parse_line("key=val # not comment"),
            Some(("key".to_owned(), "val # not comment".to_owned()))
        );
        assert_eq!(parse_line("a=b\nc"), Some(("a".to_owned(), "b".to_owned())));
        assert_eq!(
            parse_line("\tkey\t=\tvalue\t"),
            Some(("key".to_owned(), "value".to_owned()))
        );
        assert_eq!(
            parse_line("key=\u{c}value\u{c}"),
            Some(("key".to_owned(), "value".to_owned()))
        );
        // GLib's g_ascii_isspace does not include vertical tab.
        assert_eq!(
            parse_line("key=\u{b}value\u{b}"),
            Some(("key".to_owned(), "\u{b}value\u{b}".to_owned()))
        );
    }

    #[test]
    fn c_atoi_matches_c_prefix_parsing() {
        assert_eq!(c_atoi("5"), 5);
        assert_eq!(c_atoi("  -12abc"), -12);
        assert_eq!(c_atoi("+7"), 7);
        assert_eq!(c_atoi("-"), 0);
        assert_eq!(c_atoi("+"), 0);
        assert_eq!(c_atoi(""), 0);
        assert_eq!(c_atoi("abc"), 0);
        assert_eq!(c_atoi("0x10"), 0);
        assert_eq!(c_atoi("007"), 7);
        assert_eq!(c_atoi("\u{b}5"), 5);
        assert_eq!(c_atoi("  + 5"), 0);
        assert_eq!(c_atoi("12 34"), 12);
        assert_eq!(c_atoi("-0"), 0);
    }

    #[test]
    fn c_atoi_saturates_on_overflow() {
        assert_eq!(c_atoi("2147483647"), i32::MAX);
        assert_eq!(c_atoi("2147483648"), i32::MAX);
        assert_eq!(c_atoi("-2147483648"), i32::MIN);
        assert_eq!(c_atoi("-2147483649"), i32::MIN);
        assert_eq!(c_atoi("999999999999999999999"), i32::MAX);
        assert_eq!(c_atoi("-999999999999999999999"), i32::MIN);
    }

    #[test]
    fn expands_and_contracts_home() {
        let Some(home) = home_dir() else {
            return;
        };

        assert_eq!(expand_tilde("~"), home);
        assert_eq!(expand_tilde("~/a/b"), format!("{home}/a/b"));
        assert_eq!(expand_tilde("~x"), "~x");
        assert_eq!(expand_tilde("x/~/a"), "x/~/a");
        assert_eq!(expand_tilde("a~"), "a~");

        assert_eq!(contract_tilde(&home), "~");
        assert_eq!(contract_tilde(&format!("{home}/a/b")), "~/a/b");
        assert_eq!(contract_tilde("/tmp/x"), "/tmp/x");
        assert_eq!(contract_tilde(&format!("{home}x")), format!("{home}x"));
        assert_eq!(contract_tilde(&expand_tilde("~/proj")), "~/proj");
    }
}
