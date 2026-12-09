//! `tint2_app::runtime::execp_parse` contract, ported from C
//! `src/execplugin/execplugin.c` output handling.

use std::time::{Duration, Instant};

use tint2_app::runtime::execp_parse::{
    ContinuousParser, MAX_TOOLTIP_LEN, cap_tooltip, parse_continuous, parse_final, timing_tooltip,
    tooltip_from_stderr,
};

#[test]
fn non_continuous_without_icon_is_all_text_with_one_trailing_newline_removed() {
    let out = parse_final(b"hello\nworld\n", false);
    assert_eq!(out.text, "hello\nworld");
    assert_eq!(out.icon_path, None);
}

#[test]
fn non_continuous_with_icon_uses_first_line() {
    let out = parse_final(b"/tmp/i.png\nline1\nline2\n", true);
    assert_eq!(out.icon_path.as_deref(), Some("/tmp/i.png"));
    assert_eq!(out.text, "line1\nline2");
    let out = parse_final(b"/tmp/i.png", true);
    assert_eq!(out.icon_path.as_deref(), Some("/tmp/i.png"));
    assert_eq!(out.text, "");
}

#[test]
fn continuous_waits_for_n_newlines_and_consumes_them() {
    let mut p = ContinuousParser::new(2, false);
    assert!(p.push(b"a\n").is_none());
    let out = p.push(b"b\nc\n").unwrap();
    assert_eq!(out.text, "a\nb");
    assert_eq!(p.pending(), b"c\n");
    let out = p.push(b"d\n").unwrap();
    assert_eq!(out.text, "c\nd");
}

#[test]
fn final_removes_exactly_one_trailing_newline() {
    assert_eq!(parse_final(b"a\n\n\n", false).text, "a\n\n");
    assert_eq!(parse_final(b"a", false).text, "a");
    assert_eq!(parse_final(b"", false).text, "");
    assert_eq!(parse_final(b"\n", false).text, "");
    assert_eq!(parse_final(b"a\r\n", false).text, "a\r");
}

#[test]
fn final_with_icon_handles_empty_output_and_keeps_carriage_returns() {
    let out = parse_final(b"", true);
    assert_eq!(out.icon_path.as_deref(), Some(""));
    assert_eq!(out.text, "");

    // C does not strip `\r` from the icon line.
    let out = parse_final(b"/tmp/i.png\r\ntext\n", true);
    assert_eq!(out.icon_path.as_deref(), Some("/tmp/i.png\r"));
    assert_eq!(out.text, "text");
}

#[test]
fn parse_continuous_reports_consumed_prefix() {
    let (out, consumed) = parse_continuous(b"a\nb\nc\n", 2, false).unwrap();
    assert_eq!(out.text, "a\nb");
    assert_eq!(consumed, 4);
    assert!(parse_continuous(b"a\n", 2, false).is_none());
}

#[test]
fn continuous_one_and_two_lines_and_icon_first_line() {
    let mut p = ContinuousParser::new(1, false);
    assert_eq!(p.push(b"a\n").unwrap().text, "a");
    assert_eq!(p.push(b"b\nb2\n").unwrap().text, "b");
    assert_eq!(p.pending(), b"b2\n");

    // With an icon line the first line is always consumed as the path.
    let mut p = ContinuousParser::new(2, true);
    let out = p.push(b"icon\nvalue\n").unwrap();
    assert_eq!(out.icon_path.as_deref(), Some("icon"));
    assert_eq!(out.text, "value");
    assert_eq!(p.pending(), b"");

    // n = 1 with an icon leaves no text for that update (C behavior).
    let mut p = ContinuousParser::new(1, true);
    let out = p.push(b"icon\n").unwrap();
    assert_eq!(out.icon_path.as_deref(), Some("icon"));
    assert_eq!(out.text, "");
}

#[test]
fn continuous_partial_utf8_does_not_panic() {
    let mut p = ContinuousParser::new(1, false);
    assert!(p.push(&[b'a', 0xf0, 0x9f]).is_none());
    let out = p.push(&[0x98, 0x80, b'\n']).unwrap();
    assert_eq!(out.text, "a\u{1f600}");

    let out = p.push(b"\xff\xfe\n").unwrap();
    assert!(out.text.contains('\u{fffd}'));
}

#[test]
fn continuous_zero_only_parses_at_eof() {
    let mut p = ContinuousParser::new(0, false);
    assert!(p.push(b"a\nb\n").is_none());
    let out = p.finish().unwrap();
    assert_eq!(out.text, "a\nb");

    let mut p = ContinuousParser::new(2, false);
    assert!(p.push(b"a\n").is_none());
    assert!(p.finish().is_none());
}

#[test]
fn bulk_parser_returns_last_group_and_keeps_partial_tail() {
    let mut p = ContinuousParser::new(1, false);
    let out = p.push_bulk(b"first\nsecond\npart").unwrap();
    assert_eq!(out.text, "second");
    assert_eq!(p.pending(), b"part");

    let out = p.push_bulk(b"ial\n").unwrap();
    assert_eq!(out.text, "partial");
    assert_eq!(p.pending(), b"");
}

#[test]
fn bulk_parser_uses_the_last_group_icon() {
    let mut p = ContinuousParser::new(2, true);
    let out = p.push_bulk(b"icon1\ntext1\nicon2\ntext2\n").unwrap();
    assert_eq!(out.icon_path.as_deref(), Some("icon2"));
    assert_eq!(out.text, "text2");
    assert_eq!(p.pending(), b"");
}

#[test]
fn bulk_parser_zero_and_partial_utf8_match_push() {
    let mut p = ContinuousParser::new(0, false);
    assert!(p.push_bulk(b"a\nb\n").is_none());
    assert_eq!(p.finish().unwrap().text, "a\nb");

    let mut p = ContinuousParser::new(1, false);
    assert!(p.push_bulk(&[b'a', 0xf0, 0x9f]).is_none());
    let out = p.push_bulk(&[0x98, 0x80, b'\n']).unwrap();
    assert_eq!(out.text, "a\u{1f600}");
}

#[test]
fn bulk_parser_handles_100k_lines_quickly() {
    let mut data = Vec::new();
    for line in 0..100_000 {
        data.extend_from_slice(line.to_string().as_bytes());
        data.push(b'\n');
    }
    let mut p = ContinuousParser::new(1, false);
    let started = Instant::now();
    let out = p.push_bulk(&data).expect("100k complete lines");
    let elapsed = started.elapsed();
    assert_eq!(out.text, "99999");
    assert!(p.pending().is_empty());
    eprintln!("bulk parser 100k lines: {elapsed:?}");
    assert!(
        elapsed < Duration::from_secs(1),
        "bulk drain took {elapsed:?}"
    );
}

#[test]
fn stderr_tooltip_resets_at_last_clear_screen_and_right_trims() {
    assert_eq!(tooltip_from_stderr(b"first\n"), "first");
    assert_eq!(tooltip_from_stderr(b"old\x1b[2Jnew  \n"), "new");
    assert_eq!(tooltip_from_stderr(b"a\x1b[2Jb\x1b[2Jc \n"), "c");
    assert_eq!(tooltip_from_stderr(b" \n  "), "");
    assert_eq!(tooltip_from_stderr(b""), "");
}

#[test]
fn stderr_tooltip_caps_at_max_tooltip_len() {
    assert_eq!(MAX_TOOLTIP_LEN, 4096);
    let raw = vec![b'x'; MAX_TOOLTIP_LEN + 100];
    assert_eq!(tooltip_from_stderr(&raw).len(), MAX_TOOLTIP_LEN);
}

#[test]
fn stderr_tooltip_bounds_huge_input_before_lossy_conversion() {
    let raw = vec![b'x'; 1_000_000];
    assert_eq!(tooltip_from_stderr(&raw).len(), MAX_TOOLTIP_LEN);
}

#[test]
fn tooltip_cap_respects_utf8_boundaries() {
    let mut text = "a".repeat(MAX_TOOLTIP_LEN - 1);
    text.push('é'); // 4095 + 2 bytes, straddles the cap
    let capped = cap_tooltip(&text);
    assert_eq!(capped.len(), MAX_TOOLTIP_LEN - 1);
    assert!(capped.is_char_boundary(capped.len()));

    let from_stderr = tooltip_from_stderr(text.as_bytes());
    assert_eq!(from_stderr, capped);
    assert!(from_stderr.len() <= MAX_TOOLTIP_LEN);
}

#[test]
fn stderr_tooltip_trims_only_spaces_and_newlines() {
    assert_eq!(tooltip_from_stderr(b"a\t \n"), "a\t");
    assert_eq!(tooltip_from_stderr(b"a\r \n"), "a\r");
}

#[test]
fn stopped_timing_text_matches_c_wording() {
    let base = Instant::now();
    let now = base + Duration::from_secs(100);
    let last = base + Duration::from_secs(35); // 65 seconds ago
    let duration = Duration::from_secs(2);

    assert_eq!(
        timing_tooltip(now, Some(last), duration, 90, false, None),
        "Last update finished 1:5s ago (took 2s). Next update starting in 25s."
    );
    assert_eq!(
        timing_tooltip(now, Some(last), duration, 0, false, None),
        "Last update finished 1:5s ago (took 2s)."
    );
    assert_eq!(
        timing_tooltip(now, None, Duration::ZERO, 30, false, None),
        "Never updated. No update scheduled."
    );
}

#[test]
fn running_timing_text_matches_c_wording() {
    let base = Instant::now();
    let now = base + Duration::from_secs(100);
    let last = base + Duration::from_secs(40); // 60 seconds ago
    let started = base + Duration::from_secs(90); // 10 seconds ago

    assert_eq!(
        timing_tooltip(now, Some(last), Duration::ZERO, 30, true, Some(started)),
        "Last update finished 1:0s ago. Update in progress (started 10s ago)."
    );
    assert_eq!(
        timing_tooltip(now, None, Duration::ZERO, 30, true, Some(started)),
        "First update in progress (started 10s seconds ago)."
    );
}

#[test]
fn timing_text_formats_hours_like_c() {
    let base = Instant::now();
    let now = base + Duration::from_secs(4000);
    let last = base + Duration::from_secs(335); // 3665 seconds ago
    assert_eq!(
        timing_tooltip(now, Some(last), Duration::ZERO, 0, false, None),
        "Last update finished 1:1:5s ago (took 0s)."
    );
}
