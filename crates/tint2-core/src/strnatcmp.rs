//! Natural-order string comparison ported from tint2's `util/strnatcmp.c`.
//!
//! The original C implementation is by Martin Pool and distributed under the
//! zlib license. This is an altered Rust port of that algorithm.

use std::cmp::Ordering;

fn byte_at(s: &[u8], index: usize) -> u8 {
    s.get(index).copied().unwrap_or(0)
}

fn is_digit(byte: u8) -> bool {
    byte.is_ascii_digit()
}

/// C locale `isspace`, including vertical tab.
fn is_space(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\n' | b'\x0b' | b'\x0c' | b'\r')
}

/// Compares two right-aligned digit runs: the longest run wins, otherwise the
/// first differing digit decides.
fn compare_right(a: &[u8], a_start: usize, b: &[u8], b_start: usize) -> i32 {
    let mut ai = a_start;
    let mut bi = b_start;
    let mut bias = 0;

    loop {
        let ca = byte_at(a, ai);
        let cb = byte_at(b, bi);

        if !is_digit(ca) && !is_digit(cb) {
            return bias;
        } else if !is_digit(ca) {
            return -1;
        } else if !is_digit(cb) {
            return 1;
        } else if ca < cb {
            if bias == 0 {
                bias = -1;
            }
        } else if ca > cb && bias == 0 {
            bias = 1;
        }

        ai += 1;
        bi += 1;
    }
}

/// Compares two left-aligned (zero-prefixed) digit runs.
fn compare_left(a: &[u8], a_start: usize, b: &[u8], b_start: usize) -> i32 {
    let mut ai = a_start;
    let mut bi = b_start;

    loop {
        let ca = byte_at(a, ai);
        let cb = byte_at(b, bi);

        if !is_digit(ca) && !is_digit(cb) {
            return 0;
        } else if !is_digit(ca) {
            return -1;
        } else if !is_digit(cb) {
            return 1;
        } else if ca < cb {
            return -1;
        } else if ca > cb {
            return 1;
        }

        ai += 1;
        bi += 1;
    }
}

fn strnatcmp0(a: &[u8], b: &[u8], ignore_case: bool) -> i32 {
    let mut ai = 0;
    let mut bi = 0;

    loop {
        let mut ca = byte_at(a, ai);
        let mut cb = byte_at(b, bi);

        while is_space(ca) {
            ai += 1;
            ca = byte_at(a, ai);
        }
        while is_space(cb) {
            bi += 1;
            cb = byte_at(b, bi);
        }

        if is_digit(ca) && is_digit(cb) {
            let fractional = ca == b'0' || cb == b'0';
            let result = if fractional {
                compare_left(a, ai, b, bi)
            } else {
                compare_right(a, ai, b, bi)
            };
            if result != 0 {
                return result;
            }
        }

        if ca == 0 && cb == 0 {
            return 0;
        }

        if ignore_case {
            ca = ca.to_ascii_uppercase();
            cb = cb.to_ascii_uppercase();
        }

        // C's `char` is signed on x86_64, so bytes >= 0x80 sort below ASCII.
        match (ca as i8).cmp(&(cb as i8)) {
            Ordering::Less => return -1,
            Ordering::Greater => return 1,
            Ordering::Equal => {}
        }

        ai += 1;
        bi += 1;
    }
}

/// Natural-order comparison (case-sensitive), as C `strnatcmp`.
pub fn strnatcmp(a: &str, b: &str) -> Ordering {
    strnatcmp0(a.as_bytes(), b.as_bytes(), false).cmp(&0)
}

/// Natural-order comparison ignoring ASCII case, as C `strnatcasecmp`.
pub fn strnatcasecmp(a: &str, b: &str) -> Ordering {
    strnatcmp0(a.as_bytes(), b.as_bytes(), true).cmp(&0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cmp::Ordering::{Equal, Greater, Less};

    #[test]
    fn orders_numbers_naturally() {
        assert_eq!(strnatcmp("file2", "file10"), Less);
        assert_eq!(strnatcmp("file10", "file2"), Greater);
        assert_eq!(strnatcmp("file2", "file10").reverse(), Greater);
    }

    #[test]
    fn case_sensitive_and_insensitive_variants() {
        assert_eq!(strnatcmp("File", "file"), Less);
        assert_eq!(strnatcasecmp("File", "file"), Equal);
        assert_eq!(strnatcasecmp("ABC", "abc"), Equal);
        assert_eq!(strnatcasecmp("File2", "file10"), Less);
        assert_eq!(strnatcasecmp("file10", "File2"), Greater);
    }

    #[test]
    fn leading_zeroes_use_left_aligned_compare() {
        assert_eq!(strnatcmp("file01", "file1"), Less);
        assert_eq!(strnatcmp("file001", "file1"), Less);
        assert_eq!(strnatcmp("file01", "file02"), Less);
        assert_eq!(strnatcmp("01", "1"), Less);
        assert_eq!(strnatcmp("item9", "item09"), Greater);
        assert_eq!(strnatcmp("01", "01"), Equal);
    }

    #[test]
    fn plain_strings_and_empties() {
        assert_eq!(strnatcmp("abc", "abd"), Less);
        assert_eq!(strnatcmp("abc", "abc"), Equal);
        assert_eq!(strnatcmp("b", "a"), Greater);
        assert_eq!(strnatcmp("", ""), Equal);
        assert_eq!(strnatcmp("", "a"), Less);
        assert_eq!(strnatcmp("a", ""), Greater);
        assert_eq!(strnatcasecmp("", ""), Equal);
    }

    #[test]
    fn skips_leading_spaces_and_handles_suffixes() {
        assert_eq!(strnatcmp(" a", "a"), Equal);
        assert_eq!(strnatcmp("a 1", "a1"), Equal);
        assert_eq!(strnatcmp("a1", "a1b"), Less);
        assert_eq!(strnatcmp("a01", "a2"), Less);
        assert_eq!(strnatcmp("item1a", "item1b"), Less);
    }

    #[test]
    fn high_bytes_compare_as_signed_chars() {
        // C compares `char` values, which are signed on x86_64, so UTF-8
        // continuation/lead bytes sort below ASCII.
        assert_eq!(strnatcmp("über", "zebra"), Less);
        assert_eq!(strnatcmp("café", "cafe"), Less);
        assert_eq!(strnatcmp("Z", "é"), Greater);
        assert_eq!(strnatcasecmp("über", "zebra"), Less);
        assert_eq!(strnatcasecmp("Z", "é"), Greater);
    }
}
