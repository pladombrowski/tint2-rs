//! Task thumbnails: pure scaling/letterboxing plus X11-gated capture tests.
//!
//! The X11 tests need the Xephyr lab (`TINT2_TEST_DISPLAY=:99`) and never touch
//! display `:0`. Run with:
//! `TINT2_TEST_DISPLAY=:99 cargo test -p tint2-app --test thumbnail`

use std::io::BufRead;
use std::process::{Child, Command, Stdio};
use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use tint2_app::runtime::thumbnail::{
    ACTIVE_RECAPTURE, CAPTURE_THROTTLE, CapturePath, MAX_SOURCE_PIXELS, ThumbnailRuntime,
    capture_allowed, capture_window, capture_window_with_path, is_blank, make_thumbnail,
    thumbnail_layout,
};
use tint2_config::{Config, parse_str};
use tint2_render::IconImage;
use tint2_x11::{X11, is_live_display};
use x11rb::connection::Connection as _;
use x11rb::protocol::xproto::{AtomEnum, ConnectionExt as _, CreateGCAux, Rectangle};

static TEST_LOCK: Mutex<()> = Mutex::new(());

// The dedicated source budget must stay above the icon budget.
const _: () = assert!(MAX_SOURCE_PIXELS > 16 * 1024 * 1024);

fn test_lock() -> Option<MutexGuard<'static, ()>> {
    let display = std::env::var("TINT2_TEST_DISPLAY")
        .ok()
        .or_else(|| std::env::var("DISPLAY").ok())?;
    if display.is_empty() || is_live_display(&display) {
        eprintln!("skipping thumbnail test: refusing display {display:?}");
        return None;
    }
    Some(TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner))
}

fn spawn_client(display: &str, title: &str) -> (FixtureGuard, u32) {
    assert!(!is_live_display(display), "refusing live display {display}");
    let child = Command::new(env!("CARGO_BIN_EXE_xclient"))
        .args(["--title", title, "--geometry", "120x80+10+10"])
        .env("DISPLAY", display)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("start xclient fixture");
    let mut guard = FixtureGuard(Some(child));
    let stdout = guard
        .0
        .as_mut()
        .and_then(|child| child.stdout.take())
        .expect("xclient stdout");
    let mut line = String::new();
    std::io::BufReader::new(stdout)
        .read_line(&mut line)
        .expect("read xclient window id");
    let window: u32 = line.trim().parse().expect("window id");
    (guard, window)
}

fn connect() -> Option<X11> {
    let display = std::env::var("TINT2_TEST_DISPLAY")
        .ok()
        .or_else(|| std::env::var("DISPLAY").ok())?;
    if display.is_empty() || is_live_display(&display) {
        return None;
    }
    let explicit = std::env::var_os("TINT2_TEST_DISPLAY").is_some();
    match X11::connect_to_display(&display) {
        Ok(x11) => Some(x11),
        Err(error) if explicit => panic!("TINT2_TEST_DISPLAY={display} failed: {error}"),
        Err(error) => {
            eprintln!("skipping thumbnail X11 test on {display}: {error}");
            None
        }
    }
}

/// Deterministic opaque gradient used by the scaling tests (the plan's
/// `IconImage::test_gradient`).
fn test_gradient(width: i32, height: i32) -> IconImage {
    let mut pixels = Vec::with_capacity((width * height * 4) as usize);
    for y in 0..height {
        for x in 0..width {
            pixels.push((x * 255 / width.max(1)) as u8);
            pixels.push((y * 255 / height.max(1)) as u8);
            pixels.push(128);
            pixels.push(255);
        }
    }
    IconImage {
        width,
        height,
        pixels,
    }
}

#[test]
fn thumbnail_scales_to_width_and_caps_height_at_0618() {
    let source = test_gradient(800, 600);
    let thumbnail = make_thumbnail(&source, 300).expect("800x600 thumbnail");
    assert_eq!(thumbnail.width, 300);
    // 300 * 600 / 800 = 225, but C caps it at 300 * 0.618 = 185.4 -> 185.
    // The plan text's "300x225" example is arithmetically inconsistent with
    // its own 0.618 cap; C parity wins here.
    assert_eq!(thumbnail.height, 185);
    let layout = thumbnail_layout(800, 600, 300).expect("layout");
    assert_eq!(layout.content_width, 246);
    assert_eq!(layout.offset_x, 27);

    let source = test_gradient(200, 800);
    let thumbnail = make_thumbnail(&source, 300).expect("200x800 thumbnail");
    assert_eq!(thumbnail.width, 300);
    assert!((thumbnail.height as f64) <= 300.0 * 0.618 + 1.0);
    let layout = thumbnail_layout(200, 800, 300).expect("portrait layout");
    assert!(layout.content_width < layout.width);
    assert!(layout.offset_x > 0);
    // Horizontal letterboxing: the margins are transparent, the centered
    // content is not.
    assert_eq!(&thumbnail.pixels[..4], &[0, 0, 0, 0]);
    let center = (thumbnail.height as usize / 2) * thumbnail.width as usize
        + (layout.offset_x + layout.content_width / 2) as usize;
    assert_ne!(&thumbnail.pixels[center * 4..center * 4 + 3], &[0, 0, 0]);
}

#[test]
fn blank_thumbnail_is_discarded() {
    let blank = IconImage {
        width: 40,
        height: 30,
        pixels: vec![0; 40 * 30 * 4],
    };
    assert!(is_blank(&blank));
    assert!(make_thumbnail(&blank, 100).is_none());

    let opaque_black = IconImage {
        width: 40,
        height: 30,
        pixels: [0, 0, 0, 255].repeat(40 * 30),
    };
    assert!(make_thumbnail(&opaque_black, 100).is_none());
}

#[test]
fn thumbnail_size_is_clamped_to_at_least_eight() {
    assert!(thumbnail_layout(100, 100, 7).is_none());
    assert!(thumbnail_layout(100, 100, 8).is_some());
    let source = test_gradient(100, 100);
    assert!(make_thumbnail(&source, 7).is_none());

    let mut config = Config::default_tint2();
    parse_str(&mut config, "task_thumbnail_size = 2\n").expect("parse");
    assert_eq!(config.task.thumbnail_width, 8);

    let mut config = Config::default_tint2();
    config.finalize(1280, 800);
    assert_eq!(config.task.thumbnail_width, 210);
}

#[test]
fn thumbnail_capture_is_throttled_to_one_hundred_milliseconds() {
    let now = Instant::now();
    assert!(capture_allowed(None, now));
    assert!(!capture_allowed(Some(now), now));
    assert!(!capture_allowed(
        Some(now),
        now + CAPTURE_THROTTLE - Duration::from_millis(1)
    ));
    assert!(capture_allowed(Some(now), now + CAPTURE_THROTTLE));
}

#[test]
fn active_task_schedules_a_second_delayed_capture() {
    let Some(_guard) = test_lock() else {
        return;
    };
    let Some(x11) = connect() else {
        return;
    };
    let now = Instant::now();
    let mut thumbnails = ThumbnailRuntime::new();
    thumbnails.schedule_active(0x7fff_0000, 100, now);
    let timeout = thumbnails.poll_timeout_ms(now);
    assert!(
        (500..=ACTIVE_RECAPTURE.as_millis() as u16 + 1).contains(&timeout),
        "active capture timeout was {timeout}"
    );
    let _ = thumbnails.process_due(
        &x11,
        now + ACTIVE_RECAPTURE + Duration::from_millis(1),
        &[0x7fff_0000],
    );
    assert_eq!(thumbnails.poll_timeout_ms(now), u16::MAX);
}

#[test]
fn mapped_tooltip_schedules_a_one_second_refresh() {
    let now = Instant::now();
    let mut thumbnails = ThumbnailRuntime::new();
    thumbnails.set_tooltip(None, now);
    assert_eq!(thumbnails.poll_timeout_ms(now), u16::MAX);
    thumbnails.set_tooltip(Some((0x1234, 210)), now);
    assert!(
        (1000..=1001).contains(&thumbnails.poll_timeout_ms(now)),
        "tooltip refresh must be scheduled one second out"
    );
    thumbnails.set_tooltip(None, now);
    assert_eq!(thumbnails.poll_timeout_ms(now), u16::MAX);
}

#[test]
fn active_second_capture_refreshes_a_changed_window() {
    let Some(_guard) = test_lock() else {
        return;
    };
    let Some(x11) = connect() else {
        return;
    };
    let display = std::env::var("TINT2_TEST_DISPLAY")
        .ok()
        .or_else(|| std::env::var("DISPLAY").ok())
        .expect("display");
    let (_child, window) = spawn_client(&display, "thumbnail-active");
    wait_viewable(&x11, window);
    let mut config = Config::default_tint2();
    config.task.thumbnail = true;
    let now = Instant::now();
    let mut thumbnails = ThumbnailRuntime::new();
    let before = thumbnails
        .get_or_capture(&x11, &config, 100, window, now)
        .expect("first thumbnail");
    // A second eager getter call must use the cache, not capture again.
    assert_eq!(
        thumbnails.get_or_capture(&x11, &config, 100, window, now),
        Some(before.clone())
    );

    let gc = x11.conn.generate_id().expect("gc id");
    x11.conn
        .create_gc(gc, window, &CreateGCAux::new().foreground(0x00ff_00ff))
        .expect("create gc");
    x11.conn
        .poly_fill_rectangle(
            window,
            gc,
            &[Rectangle {
                x: 0,
                y: 0,
                width: 120,
                height: 80,
            }],
        )
        .expect("fill window");
    x11.conn.free_gc(gc).expect("free gc");
    x11.sync().expect("sync");
    assert_eq!(
        thumbnails.get_or_capture(&x11, &config, 100, window, now),
        Some(before.clone()),
        "the cached image survives until the refresh timer"
    );

    thumbnails.schedule_active(window, 100, now);
    let events = thumbnails.process_due(
        &x11,
        now + ACTIVE_RECAPTURE + Duration::from_millis(1),
        &[window],
    );
    assert_eq!(
        events.changed,
        vec![window],
        "the active timer replaces the cache"
    );
    let after = thumbnails.cached(window, 100).expect("refreshed thumbnail");
    assert_ne!(after, &before, "the second capture must see the new pixels");
}

#[test]
fn cache_and_active_timers_are_per_size() {
    let Some(_guard) = test_lock() else {
        return;
    };
    let Some(x11) = connect() else {
        return;
    };
    let display = std::env::var("TINT2_TEST_DISPLAY")
        .ok()
        .or_else(|| std::env::var("DISPLAY").ok())
        .expect("display");
    let (_child, window) = spawn_client(&display, "thumbnail-sizes");
    wait_viewable(&x11, window);
    let mut config = Config::default_tint2();
    config.task.thumbnail = true;
    let now = Instant::now();
    let mut thumbnails = ThumbnailRuntime::new();
    let small = thumbnails
        .get_or_capture(&x11, &config, 100, window, now)
        .expect("100 px thumbnail");
    let large = thumbnails
        .get_or_capture(&x11, &config, 200, window, now)
        .expect("200 px thumbnail");
    assert_eq!(small.width, 100);
    assert_eq!(large.width, 200);
    assert_eq!(thumbnails.cached(window, 100), Some(&small));
    assert_eq!(thumbnails.cached(window, 200), Some(&large));

    thumbnails.schedule_active(window, 100, now);
    thumbnails.schedule_active(window, 200, now);
    // Repeated scheduling (e.g. content changes) must not postpone the timer.
    thumbnails.schedule_active(window, 100, now + Duration::from_millis(300));
    assert!((500..=501).contains(&thumbnails.poll_timeout_ms(now)));
    let _ = thumbnails.process_due(
        &x11,
        now + ACTIVE_RECAPTURE + Duration::from_millis(1),
        &[window],
    );
    assert_eq!(
        thumbnails.poll_timeout_ms(now),
        u16::MAX,
        "both per-size active timers must be consumed"
    );
}

#[test]
fn active_capture_is_cancelled_when_the_task_is_deactivated() {
    let Some(_guard) = test_lock() else {
        return;
    };
    let Some(x11) = connect() else {
        return;
    };
    let display = std::env::var("TINT2_TEST_DISPLAY")
        .ok()
        .or_else(|| std::env::var("DISPLAY").ok())
        .expect("display");
    let (_child, window) = spawn_client(&display, "thumbnail-inactive");
    wait_viewable(&x11, window);
    let mut config = Config::default_tint2();
    config.task.thumbnail = true;
    let now = Instant::now();
    let mut thumbnails = ThumbnailRuntime::new();
    let before = thumbnails
        .get_or_capture(&x11, &config, 100, window, now)
        .expect("thumbnail");
    thumbnails.schedule_active(window, 100, now);
    let events =
        thumbnails.process_due(&x11, now + ACTIVE_RECAPTURE + Duration::from_millis(1), &[]);
    assert!(events.changed.is_empty());
    assert!(
        thumbnails.active_schedule().is_empty(),
        "a deactivated task must not keep its recapture armed"
    );
    assert_eq!(thumbnails.cached(window, 100), Some(&before));
}

#[test]
fn forced_shm_capture_matches_the_plain_path() {
    let Some(_guard) = test_lock() else {
        return;
    };
    let Some(x11) = connect() else {
        return;
    };
    let display = std::env::var("TINT2_TEST_DISPLAY")
        .ok()
        .or_else(|| std::env::var("DISPLAY").ok())
        .expect("display");
    let (_child, window) = spawn_client(&display, "thumbnail-shm");
    wait_viewable(&x11, window);
    // SAFETY: tests in this binary serialize on TEST_LOCK; no other thread
    // reads these environment variables concurrently.
    unsafe { std::env::remove_var("TINT2_THUMBNAIL_SHM") };
    let plain = capture_window_with_path(&x11, window, 120).expect("plain capture");
    // SAFETY: see above.
    unsafe { std::env::set_var("TINT2_THUMBNAIL_SHM", "1") };
    let shm = capture_window_with_path(&x11, window, 120).expect("shm capture");
    // SAFETY: see above.
    unsafe { std::env::remove_var("TINT2_THUMBNAIL_SHM") };
    assert_eq!(
        plain.0, shm.0,
        "both transports must decode identical pixels"
    );
    if plain.1 != CapturePath::Shm {
        assert_eq!(shm.1, CapturePath::Shm, "forced SHM path was not used");
    }
}

#[test]
fn failed_capture_keeps_the_previous_image() {
    let Some(_guard) = test_lock() else {
        return;
    };
    let Some(x11) = connect() else {
        return;
    };
    let display = std::env::var("TINT2_TEST_DISPLAY")
        .ok()
        .or_else(|| std::env::var("DISPLAY").ok())
        .expect("display");
    let (_child, window) = spawn_client(&display, "thumbnail-retain");
    wait_viewable(&x11, window);
    let mut config = Config::default_tint2();
    config.task.thumbnail = true;
    let now = Instant::now();
    let mut thumbnails = ThumbnailRuntime::new();
    let before = thumbnails
        .get_or_capture(&x11, &config, 100, window, now)
        .expect("initial thumbnail");
    x11.set_property_u32(
        window,
        x11.atoms.net_wm_state,
        AtomEnum::ATOM.into(),
        &[x11.atoms.net_wm_state_hidden],
    )
    .expect("set HIDDEN");
    x11.sync().expect("sync");
    thumbnails.schedule_active(window, 100, now);
    let events = thumbnails.process_due(
        &x11,
        now + ACTIVE_RECAPTURE + Duration::from_millis(1),
        &[window],
    );
    assert!(events.changed.is_empty());
    assert_eq!(
        thumbnails.cached(window, 100),
        Some(&before),
        "C keeps the last surface when a capture fails"
    );
    x11.delete_property(window, x11.atoms.net_wm_state)
        .expect("clear HIDDEN");
}

#[test]
fn missing_capture_is_retried_with_a_live_window() {
    let Some(_guard) = test_lock() else {
        return;
    };
    let Some(x11) = connect() else {
        return;
    };
    let display = std::env::var("TINT2_TEST_DISPLAY")
        .ok()
        .or_else(|| std::env::var("DISPLAY").ok())
        .expect("display");
    let (_child, window) = spawn_client(&display, "thumbnail-retry");
    wait_viewable(&x11, window);
    x11.set_property_u32(
        window,
        x11.atoms.net_wm_state,
        AtomEnum::ATOM.into(),
        &[x11.atoms.net_wm_state_hidden],
    )
    .expect("set HIDDEN");
    x11.sync().expect("sync");
    let mut config = Config::default_tint2();
    config.task.thumbnail = true;
    let now = Instant::now();
    let mut thumbnails = ThumbnailRuntime::new();
    assert!(
        thumbnails
            .get_or_capture(&x11, &config, 100, window, now)
            .is_none()
    );
    x11.delete_property(window, x11.atoms.net_wm_state)
        .expect("clear HIDDEN");
    x11.sync().expect("sync");
    assert_eq!(
        thumbnails.get_or_capture(&x11, &config, 100, window, now),
        None,
        "the 100 ms throttle still applies"
    );
    assert!(
        thumbnails
            .get_or_capture(&x11, &config, 100, window, now + Duration::from_millis(301))
            .is_some(),
        "a later retry captures the now-viewable window"
    );
}

#[test]
fn retain_windows_reports_and_drops_removed_tasks() {
    let Some(_guard) = test_lock() else {
        return;
    };
    let Some(x11) = connect() else {
        return;
    };
    let display = std::env::var("TINT2_TEST_DISPLAY")
        .ok()
        .or_else(|| std::env::var("DISPLAY").ok())
        .expect("display");
    let (_child, window) = spawn_client(&display, "thumbnail-remove");
    wait_viewable(&x11, window);
    let mut config = Config::default_tint2();
    config.task.thumbnail = true;
    let mut thumbnails = ThumbnailRuntime::new();
    assert!(
        thumbnails
            .get_or_capture(&x11, &config, 100, window, Instant::now())
            .is_some()
    );
    assert_eq!(thumbnails.retain_windows(&[]), vec![window]);
    assert!(thumbnails.cached(window, 100).is_none());
    assert!(thumbnails.retain_windows(&[]).is_empty());
}

#[test]
fn iconified_and_unmapped_windows_have_no_thumbnail() {
    let Some(_guard) = test_lock() else {
        return;
    };
    let Some(x11) = connect() else {
        return;
    };
    let display = std::env::var("TINT2_TEST_DISPLAY")
        .ok()
        .or_else(|| std::env::var("DISPLAY").ok())
        .expect("display");
    assert!(
        !is_live_display(&display),
        "refusing live display {display}"
    );
    let child = Command::new(env!("CARGO_BIN_EXE_xclient"))
        .args(["--title", "thumbnail-fixture", "--geometry", "120x80+10+10"])
        .env("DISPLAY", &display)
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .expect("start xclient fixture");
    let mut child = FixtureGuard(Some(child));
    let stdout = child
        .0
        .as_mut()
        .and_then(|child| child.stdout.take())
        .expect("xclient stdout");
    let mut line = String::new();
    std::io::BufReader::new(stdout)
        .read_line(&mut line)
        .expect("read xclient window id");
    let window: u32 = line.trim().parse().expect("window id");
    wait_viewable(&x11, window);
    assert!(
        capture_window(&x11, window, 100).is_some(),
        "a viewable, non-iconified window must have a thumbnail"
    );

    x11.set_property_u32(
        window,
        x11.atoms.net_wm_state,
        AtomEnum::ATOM.into(),
        &[x11.atoms.net_wm_state_hidden],
    )
    .expect("set HIDDEN");
    x11.sync().expect("sync");
    assert!(
        capture_window(&x11, window, 100).is_none(),
        "iconified windows must have no thumbnail"
    );

    x11.delete_property(window, x11.atoms.net_wm_state)
        .expect("clear HIDDEN");
    x11.conn
        .unmap_window(window)
        .expect("unmap")
        .check()
        .expect("unmap check");
    x11.sync().expect("sync");
    assert!(
        capture_window(&x11, window, 100).is_none(),
        "unmapped windows must have no thumbnail"
    );
}

struct FixtureGuard(Option<Child>);

impl Drop for FixtureGuard {
    fn drop(&mut self) {
        if let Some(child) = self.0.as_mut() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }
}

fn wait_viewable(x11: &X11, window: u32) {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        let attributes = x11
            .conn
            .get_window_attributes(window)
            .expect("attributes request")
            .reply()
            .expect("attributes reply");
        if attributes.map_state == x11rb::protocol::xproto::MapState::VIEWABLE {
            return;
        }
        assert!(Instant::now() < deadline, "window never became viewable");
        std::thread::sleep(Duration::from_millis(20));
    }
}
