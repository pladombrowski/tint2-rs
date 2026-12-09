//! Execp stdout/stderr parsing, ported from C
//! `src/execplugin/execplugin.c::read_execp`, `rstrip`, `time_to_string` and
//! `execp_get_tooltip`.
//!
//! C works on NUL-terminated byte buffers; the Rust entry points take byte
//! slices so a partial read cannot panic on a split UTF-8 sequence. Results
//! are converted with `from_utf8_lossy`, matching C's use of the bytes as-is
//! for text and paths.

use std::time::{Duration, Instant};

/// C `MAX_TOOLTIP_LEN`: tooltip text is capped at this many bytes.
pub const MAX_TOOLTIP_LEN: usize = 4096;

/// The clear-screen sequence used by execp scripts to reset the tooltip.
pub const CLEAR_SCREEN: &[u8] = b"\x1b[2J";

/// Caps `text` at [`MAX_TOOLTIP_LEN`] bytes on a UTF-8 character boundary.
///
/// C truncates bytes; a Rust `String` cannot be split inside a codepoint, so
/// the cap backs up to the previous boundary.
pub fn cap_tooltip(text: &str) -> String {
    if text.len() <= MAX_TOOLTIP_LEN {
        return text.to_owned();
    }
    let mut end = MAX_TOOLTIP_LEN;
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    text[..end].to_owned()
}

/// One trailing `\n`, if present, without copying (C's post-`strdup` edit).
fn strip_one_trailing_newline(bytes: &[u8]) -> &[u8] {
    if bytes.last() == Some(&b'\n') {
        &bytes[..bytes.len() - 1]
    } else {
        bytes
    }
}

/// Parsed stdout: display text plus the optional icon path (C `icon_path`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ExecpOutput {
    pub text: String,
    pub icon_path: Option<String>,
}

/// Bytes up to the first NUL, mirroring C's `strdup`/`strlen` view of a
/// buffer.
fn c_bytes(bytes: &[u8]) -> &[u8] {
    match bytes.iter().position(|&byte| byte == 0) {
        Some(end) => &bytes[..end],
        None => bytes,
    }
}

fn lossy(bytes: &[u8]) -> String {
    String::from_utf8_lossy(bytes).into_owned()
}

/// C `read_execp` non-continuous branch.
///
/// Without an icon the whole output is text with exactly one trailing `\n`
/// removed. With an icon the first line is the path and the remainder is the
/// text; no newline means the whole output is the path and the text is empty.
pub fn parse_final(stdout: &[u8], has_icon: bool) -> ExecpOutput {
    let stdout = c_bytes(stdout);
    if has_icon {
        if let Some(end) = stdout.iter().position(|&byte| byte == b'\n') {
            let icon_path = lossy(&stdout[..end]);
            let text = strip_one_trailing_newline(&stdout[end + 1..]);
            ExecpOutput {
                text: lossy(text),
                icon_path: Some(icon_path),
            }
        } else {
            ExecpOutput {
                text: String::new(),
                icon_path: Some(lossy(stdout)),
            }
        }
    } else {
        let text = strip_one_trailing_newline(stdout);
        ExecpOutput {
            text: lossy(text),
            icon_path: None,
        }
    }
}

/// C `read_execp` continuous branch over one buffer.
///
/// Returns the parsed output and the number of bytes consumed through the
/// `n`-th newline, or `None` while fewer than `n` complete lines exist.
/// `n == 0` never produces an update (the C continuous branch is disabled).
pub fn parse_continuous(stdout: &[u8], n: usize, has_icon: bool) -> Option<(ExecpOutput, usize)> {
    if n == 0 {
        return None;
    }
    let stdout = c_bytes(stdout);
    let mut newlines = stdout
        .iter()
        .enumerate()
        .filter_map(|(index, &byte)| (byte == b'\n').then_some(index));
    let end = newlines.nth(n - 1)?;
    let consumed = end + 1;

    let output = if has_icon {
        // C truncates the buffer at the n-th newline first, then looks for the
        // first newline: if it is the n-th one there is no text.
        let first = stdout[..end].iter().position(|&byte| byte == b'\n');
        let (icon, text) = match first {
            Some(first) => (
                &stdout[..first],
                strip_one_trailing_newline(&stdout[first + 1..end]),
            ),
            None => (&stdout[..end], &[][..]),
        };
        ExecpOutput {
            text: lossy(text),
            icon_path: Some(lossy(icon)),
        }
    } else {
        // C removes one trailing newline after truncating at the n-th one;
        // this matters for blank lines such as "a\n\n".
        ExecpOutput {
            text: lossy(strip_one_trailing_newline(&stdout[..end])),
            icon_path: None,
        }
    };
    Some((output, consumed))
}

/// Incremental C `buf_stdout` replacement for `execp_continuous > 0`.
///
/// The parser owns the incomplete tail. Every complete `n`-line group is
/// returned once and consumed through its final newline. With `n == 0` pushes
/// never update and [`ContinuousParser::finish`] behaves like [`parse_final`].
#[derive(Debug)]
pub struct ContinuousParser {
    n: usize,
    has_icon: bool,
    pending: Vec<u8>,
}

fn newline_count(bytes: &[u8]) -> usize {
    bytes.iter().filter(|&&byte| byte == b'\n').count()
}

impl ContinuousParser {
    pub fn new(n: usize, has_icon: bool) -> Self {
        Self {
            n,
            has_icon,
            pending: Vec::new(),
        }
    }

    /// Bytes retained after the last consumed newline.
    pub fn pending(&self) -> &[u8] {
        &self.pending
    }

    /// Appends `bytes` and returns the **next** displayable group.
    ///
    /// This drains one group per call, which is O(pending) per call. Runtime
    /// code must use [`ContinuousParser::push_bulk`]; `push` is intended for
    /// tests and callers that deliberately consume groups one at a time.
    pub fn push(&mut self, bytes: &[u8]) -> Option<ExecpOutput> {
        self.pending.extend_from_slice(bytes);
        let data = c_bytes(&self.pending);
        let (output, consumed) = parse_continuous(data, self.n, self.has_icon)?;
        self.pending.drain(..consumed);
        Some(output)
    }

    /// Appends `bytes` once and drains every complete group in one pass,
    /// returning only the final displayable group.
    ///
    /// The runtime displays the last group's text/icon, so returning earlier
    /// groups is wasted work. This makes a 100k-line burst O(bytes) instead of
    /// O(lines * bytes). The incomplete tail is retained for the next call.
    pub fn push_bulk(&mut self, bytes: &[u8]) -> Option<ExecpOutput> {
        self.pending.extend_from_slice(bytes);
        self.drain_complete()
    }

    /// Drains the last complete group from the already-buffered bytes.
    ///
    /// Returns `None` when fewer than `n` newlines are buffered or when
    /// continuous mode is disabled (`n == 0`, finalized only by
    /// [`ContinuousParser::finish`]).
    pub fn drain_complete(&mut self) -> Option<ExecpOutput> {
        if self.n == 0 {
            return None;
        }
        let data = c_bytes(&self.pending);
        let total = newline_count(data);
        if total < self.n {
            return None;
        }
        // The tail contains `total % n` newlines after the last complete
        // group. Walk backwards only far enough to find that group's start and
        // end: a full `newline_count` pass is enough to know the boundary.
        let tail = total % self.n;
        let mut seen = 0;
        let mut end = None;
        let mut start = 0;
        for (index, &byte) in data.iter().enumerate().rev() {
            if byte != b'\n' {
                continue;
            }
            if seen == tail {
                end = Some(index);
            }
            if seen == tail + self.n {
                start = index + 1;
                break;
            }
            seen += 1;
        }
        let end = end?;
        let (output, _) = parse_continuous(&data[start..=end], self.n, self.has_icon)?;
        self.pending.drain(..=end);
        Some(output)
    }

    /// EOF handling. Only the non-continuous equivalence (`n == 0`) produces
    /// an update, matching C: partial continuous lines are never flushed.
    pub fn finish(&mut self) -> Option<ExecpOutput> {
        if self.n != 0 {
            return None;
        }
        let output = parse_final(&self.pending, self.has_icon);
        self.pending.clear();
        Some(output)
    }
}

/// Builds the stderr tooltip exactly like C `read_execp`:
///
/// * keep only what follows the **last** `ESC[2J`;
/// * drop trailing spaces and newlines (C `rstrip` trims only `' '` and
///   `'\n'`, not tabs or carriage returns);
/// * cap at [`MAX_TOOLTIP_LEN`] bytes.
///
/// An empty result means C's `tooltip` stayed unset; the caller then falls
/// back to the timing text.
pub fn tooltip_from_stderr(stderr: &[u8]) -> String {
    let stderr = c_bytes(stderr);
    let start = stderr
        .windows(CLEAR_SCREEN.len())
        .rposition(|window| window == CLEAR_SCREEN)
        .map_or(0, |index| index + CLEAR_SCREEN.len());
    let mut text = &stderr[start..];
    while text.last() == Some(&b' ') || text.last() == Some(&b'\n') {
        text = &text[..text.len() - 1];
    }
    // Bound the lossy conversion before allocating: a UTF-8 character
    // straddling the cap can extend at most 3 bytes past MAX_TOOLTIP_LEN.
    let text = &text[..text.len().min(MAX_TOOLTIP_LEN + 3)];
    cap_tooltip(&lossy(text))
}

/// C `time_to_string`: `45s`, `1:5s`, `1:1:5s` (no zero padding).
fn format_seconds(seconds: i64) -> String {
    if seconds < 60 {
        format!("{seconds}s")
    } else if seconds < 60 * 60 {
        format!("{}:{}s", seconds / 60, seconds % 60)
    } else {
        format!(
            "{}:{}:{}s",
            seconds / (60 * 60),
            (seconds % (60 * 60)) / 60,
            seconds % 60
        )
    }
}

/// C `execp_get_tooltip` timing fallback, with the exact C wording.
///
/// `last_update` is the finish time, `last_duration` the last run duration,
/// `running` whether a refresh child is active, and `started` when it began.
/// `interval` is in seconds; zero means the executor runs once.
#[allow(clippy::too_many_arguments)]
pub fn timing_tooltip(
    now: Instant,
    last_update: Option<Instant>,
    last_duration: Duration,
    interval: i32,
    running: bool,
    started: Option<Instant>,
) -> String {
    let age = |instant: Instant| now.saturating_duration_since(instant).as_secs() as i64;
    if !running {
        if let Some(last_update) = last_update {
            let finished = age(last_update);
            let took = last_duration.as_secs();
            if interval > 0 {
                let remaining = i64::from(interval) - finished;
                format!(
                    "Last update finished {} ago (took {}). Next update starting in {}.",
                    format_seconds(finished),
                    format_seconds(took as i64),
                    format_seconds(remaining)
                )
            } else {
                format!(
                    "Last update finished {} ago (took {}).",
                    format_seconds(finished),
                    format_seconds(took as i64)
                )
            }
        } else {
            "Never updated. No update scheduled.".to_owned()
        }
    } else {
        let started = started.map_or(0, age);
        if let Some(last_update) = last_update {
            format!(
                "Last update finished {} ago. Update in progress (started {} ago).",
                format_seconds(age(last_update)),
                format_seconds(started)
            )
        } else {
            // C prints `started %s seconds ago` where %s already ends in "s".
            format!(
                "First update in progress (started {} seconds ago).",
                format_seconds(started)
            )
        }
    }
}
