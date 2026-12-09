//! Task thumbnails, ported from `tint2/src/util/window.c`
//! (`get_window_thumbnail`) and `taskbar/task.c` (`task_refresh_thumbnail`).
//!
//! The pure scaling/decoding helpers are unit tested; [`ThumbnailRuntime`]
//! owns the per-window cache, the 100 ms capture throttle, the active-task
//! delayed second capture and the once-per-second tooltip refresh. Captures
//! never use damage events: C refreshes on timers only, and so does this port.
//!
//! Declared divergences (also recorded in `docs/specs/divergences.md`):
//! - C's `smooth_thumbnail` 7-tap second pass is replaced by the plan's
//!   Triangle box filter ([`IconImage::scaled`]).
//! - letterbox margins are transparent instead of C's opaque black;
//! - a failed capture keeps the previous image, matching C
//!   `task_refresh_thumbnail`'s early return without destroying it;
//! - C refreshes active thumbnails every 10 s (`THUMB_MODE_ALL`); this port
//!   only performs the activation-triggered 500 ms recapture.
//!
//! Each returned image is cloned from the cache. Thumbnails are at most a few
//! hundred KiB, and cloning keeps the drawing path independent of the cache
//! borrow; this is intentional and not a per-frame cost.

use std::collections::HashMap;
use std::time::{Duration, Instant};

use tint2_config::Config;
use tint2_core::tint2_log;
use tint2_render::{IconImage, MAX_ICON_PIXELS, MAX_ICON_SIDE};
use tint2_x11::{X11, window_is_iconified};
use x11rb::connection::{Connection as _, RequestConnection as _};
use x11rb::protocol::shm::{self, ConnectionExt as _};
use x11rb::protocol::xproto::{ConnectionExt as _, ImageFormat, MapState, Visualtype, Window};

/// C `get_window_thumbnail_ximage` cap: `th > tw * 0.618`.
pub const MAX_ASPECT: f64 = 0.618;

/// C `task_refresh_thumbnail`: `now - thumbnail_last_update < 0.1`.
pub const CAPTURE_THROTTLE: Duration = Duration::from_millis(100);

/// C `THUMB_MODE_TOOLTIP_WINDOW` timer: 1000 ms.
pub const TOOLTIP_REFRESH: Duration = Duration::from_millis(1000);

/// C `THUMB_MODE_ACTIVE_WINDOW` timer: 500 ms, a second capture for windows
/// that redraw slowly after activation.
pub const ACTIVE_RECAPTURE: Duration = Duration::from_millis(500);

/// Minimum accepted `task_thumbnail_size` (C clamps with `MAX(8, ...)`).
pub const MIN_SIZE: i32 = 8;

/// Dedicated source-window budget. C only checks `bits_per_pixel`; a 16K-wide
/// window would otherwise allocate hundreds of MiB. `GetImage` is capped at
/// 64 million pixels (256 MiB for 32-bit pixels), far above an 8K monitor.
pub const MAX_SOURCE_SIDE: i32 = 16384;
pub const MAX_SOURCE_PIXELS: u64 = 64 * 1024 * 1024;

/// C `panel_config.g_task.thumbnail_width * panel->scale`, clamped to the
/// configured minimum before capture.
pub fn thumbnail_width(config: &Config, scale: f64) -> i32 {
    let width = f64::from(config.task.thumbnail_width) * scale;
    if !width.is_finite() {
        return MIN_SIZE;
    }
    (width as i32).max(MIN_SIZE)
}

/// Pixel geometry of one thumbnail, C `get_window_thumbnail_ximage`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ThumbnailLayout {
    /// Always `size` (the tooltip image width).
    pub width: i32,
    /// Capped height; never above `size * 0.618`.
    pub height: i32,
    /// Scaled source width before the horizontal letterbox.
    pub content_width: i32,
    /// Left padding of the scaled source inside the `width` box.
    pub offset_x: i32,
}

/// Computes C's thumbnail dimensions, or `None` when any dimension would be
/// zero (C rejects those captures).
pub fn thumbnail_layout(
    source_width: i32,
    source_height: i32,
    size: i32,
) -> Option<ThumbnailLayout> {
    if source_width <= 0 || source_height <= 0 || size < MIN_SIZE {
        return None;
    }
    let size_i64 = i64::from(size);
    let source_width_i64 = i64::from(source_width);
    let source_height_i64 = i64::from(source_height);
    let mut height = source_height_i64.checked_mul(size_i64)? / source_width_i64;
    let mut content_width = size_i64;
    let mut offset_x = 0;
    // C compares the integer height against the double cap; 300 * 0.618 is
    // 185.4 and a 225 px height is capped to 185.
    if height as f64 > size as f64 * MAX_ASPECT {
        height = (size as f64 * MAX_ASPECT) as i64;
        content_width = source_width_i64.checked_mul(height)? / source_height_i64;
        offset_x = (size_i64 - content_width) / 2;
    }
    if height <= 0 || content_width <= 0 {
        return None;
    }
    let height = i32::try_from(height).ok()?;
    let content_width = i32::try_from(content_width).ok()?;
    let offset_x = i32::try_from(offset_x).ok()?;
    if size > MAX_ICON_SIDE
        || height > MAX_ICON_SIDE
        || (u64::try_from(size).ok()? * u64::try_from(height).ok()?) > MAX_ICON_PIXELS
    {
        return None;
    }
    Some(ThumbnailLayout {
        width: size,
        height,
        content_width,
        offset_x,
    })
}

/// True when every pixel has zero RGB, C `cairo_surface_is_blank` (alpha is
/// ignored: C tests `pixels[i] & 0xffFFff`).
pub fn is_blank(image: &IconImage) -> bool {
    image
        .pixels
        .chunks_exact(4)
        .all(|pixel| pixel[0] == 0 && pixel[1] == 0 && pixel[2] == 0)
}

/// Scales `source` to a `size`-wide thumbnail, capping the height at
/// `size * 0.618` and letterboxing the scaled source horizontally.
///
/// Returns `None` for a blank source, a non-positive source or a size below
/// the configured minimum.
pub fn make_thumbnail(source: &IconImage, size: i32) -> Option<IconImage> {
    if source.width <= 0
        || source.height <= 0
        || source.pixels.len()
            != (source.width as usize)
                .checked_mul(source.height as usize)?
                .checked_mul(4)?
        || is_blank(source)
    {
        return None;
    }
    let layout = thumbnail_layout(source.width, source.height, size)?;
    let scaled = source.scaled(layout.content_width, layout.height);
    if scaled.width != layout.content_width || scaled.height != layout.height {
        return None;
    }
    let row_bytes = usize::try_from(layout.width).ok()?.checked_mul(4)?;
    let content_bytes = usize::try_from(layout.content_width).ok()?.checked_mul(4)?;
    let mut pixels = vec![0u8; row_bytes.checked_mul(usize::try_from(layout.height).ok()?)?];
    let offset = usize::try_from(layout.offset_x).ok()?.checked_mul(4)?;
    for row in 0..usize::try_from(layout.height).ok()? {
        let source_start = row.checked_mul(content_bytes)?;
        let target_start = row.checked_mul(row_bytes)?.checked_add(offset)?;
        let source_end = source_start.checked_add(content_bytes)?;
        let target_end = target_start.checked_add(content_bytes)?;
        if let (Some(source_row), Some(target_row)) = (
            scaled.pixels.get(source_start..source_end),
            pixels.get_mut(target_start..target_end),
        ) {
            target_row.copy_from_slice(source_row);
        }
    }
    let thumbnail = IconImage {
        width: layout.width,
        height: layout.height,
        pixels,
    };
    (!is_blank(&thumbnail)).then_some(thumbnail)
}

/// C thumbnail capture throttle: the first capture always runs, later ones
/// need at least 100 ms since the last attempt.
pub fn capture_allowed(last_attempt: Option<Instant>, now: Instant) -> bool {
    last_attempt.is_none_or(|last| now.saturating_duration_since(last) >= CAPTURE_THROTTLE)
}

/// One cache entry per task window.
#[derive(Clone, Debug, Default)]
struct Entry {
    image: Option<IconImage>,
    last_attempt: Option<Instant>,
}

/// Result of one [`ThumbnailRuntime::process_due`] pass.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct ThumbnailEvents {
    /// The mapped-tooltip one-second timer fired; the caller re-queries its
    /// provider so title changes are visible even when the image is unchanged.
    pub tooltip_tick: bool,
    /// Cached images whose pixels changed.
    pub changed: Vec<Window>,
}

/// Per-application thumbnail cache and timers.
///
/// The cache is keyed by `(window, requested size)`: the same task can be
/// rendered on panels with different scales, and each panel must get its own
/// rasterized width. There is no damage event subscription. `set_tooltip`
/// selects the window/size refreshed once per second while its tooltip is
/// mapped; active captures keep one deadline per window/size.
#[derive(Debug, Default)]
pub struct ThumbnailRuntime {
    entries: HashMap<(Window, i32), Entry>,
    tooltip: Option<(Window, i32)>,
    tooltip_due: Option<Instant>,
    active: HashMap<(Window, i32), Instant>,
}

impl ThumbnailRuntime {
    pub fn new() -> Self {
        Self::default()
    }

    /// Enables the once-per-second refresh while a task tooltip is mapped.
    pub fn set_tooltip(&mut self, window: Option<(Window, i32)>, now: Instant) {
        match window {
            Some(window) => {
                if self.tooltip != Some(window) {
                    self.tooltip = Some(window);
                    self.tooltip_due = Some(now + TOOLTIP_REFRESH);
                }
            }
            None => {
                self.tooltip = None;
                self.tooltip_due = None;
            }
        }
    }

    /// C `set_task_state(TASK_ACTIVE)` schedules a second capture 500 ms
    /// later. Every `(window, size)` keeps its own deadline, so two panels with
    /// different scales both get their second capture.
    pub fn schedule_active(&mut self, window: Window, size: i32, now: Instant) {
        // Do not postpone an already armed recapture: repeated taskbar content
        // updates must not starve the active window's second capture.
        self.active
            .entry((window, size))
            .or_insert(now + ACTIVE_RECAPTURE);
    }

    /// C `task_get_thumbnail`: return the cached image, capturing once when it
    /// is missing and the throttle allows it.
    pub fn get_or_capture(
        &mut self,
        x11: &X11,
        config: &Config,
        size: i32,
        window: Window,
        now: Instant,
    ) -> Option<IconImage> {
        if !config.task.thumbnail || size < MIN_SIZE {
            return None;
        }
        if let Some(image) = self
            .entries
            .get(&(window, size))
            .and_then(|entry| entry.image.clone())
        {
            return Some(image);
        }
        self.capture_entry(x11, window, size, now)
    }

    /// Captures immediately when the throttle allows it, replacing the cache.
    fn capture_entry(
        &mut self,
        x11: &X11,
        window: Window,
        size: i32,
        now: Instant,
    ) -> Option<IconImage> {
        let entry = self.entries.entry((window, size)).or_default();
        if !capture_allowed(entry.last_attempt, now) {
            return entry.image.clone();
        }
        entry.last_attempt = Some(now);
        let image = capture_window(x11, window, size);
        // C returns early when `get_window_thumbnail` fails and keeps the old
        // surface. Do the same so a transient iconify/unmap does not erase a
        // thumbnail that was already shown.
        if let Some(image) = &image {
            entry.image = Some(image.clone());
        }
        entry.image.clone()
    }

    /// Runs the tooltip 1 s and active 500 ms timers. Active deadlines are
    /// revalidated against `live_active` before firing, matching C's
    /// `current_state == TASK_ACTIVE` check inside the timer loop.
    pub fn process_due(
        &mut self,
        x11: &X11,
        now: Instant,
        live_active: &[Window],
    ) -> ThumbnailEvents {
        self.active
            .retain(|(window, _), _| live_active.contains(window));
        let mut events = ThumbnailEvents::default();
        if let Some(due) = self.tooltip_due
            && now >= due
            && let Some((window, size)) = self.tooltip
        {
            events.tooltip_tick = true;
            let before = self
                .entries
                .get(&(window, size))
                .and_then(|entry| entry.image.clone());
            let after = self.capture_entry(x11, window, size, now);
            if before != after && !events.changed.contains(&window) {
                events.changed.push(window);
            }
            self.tooltip_due = Some(now + TOOLTIP_REFRESH);
        }
        let due: Vec<(Window, i32)> = self
            .active
            .iter()
            .filter(|(_, due)| now >= **due)
            .map(|(key, _)| *key)
            .collect();
        for key in due {
            self.active.remove(&key);
            let before = self.entries.get(&key).and_then(|entry| entry.image.clone());
            let after = self.capture_entry(x11, key.0, key.1, now);
            if before != after && !events.changed.contains(&key.0) {
                events.changed.push(key.0);
            }
        }
        events
    }

    /// Milliseconds until the next thumbnail timer, or `u16::MAX` when idle.
    pub fn poll_timeout_ms(&self, now: Instant) -> u16 {
        std::iter::once(self.tooltip_due)
            .chain(self.active.values().copied().map(Some))
            .flatten()
            .map(|due| {
                let wait = due.saturating_duration_since(now);
                wait.as_millis().saturating_add(1).min(u128::from(u16::MAX)) as u16
            })
            .min()
            .unwrap_or(u16::MAX)
    }

    /// Drops caches and timers for windows that no longer have a task, and
    /// returns the removed window ids. C frees the thumbnail with the `Task`;
    /// without this, a recycled X window id could show a stale image.
    pub fn retain_windows(&mut self, windows: &[Window]) -> Vec<Window> {
        let mut removed: Vec<Window> = self
            .entries
            .keys()
            .map(|(window, _)| *window)
            .filter(|window| !windows.contains(window))
            .collect();
        removed.sort_unstable();
        removed.dedup();
        self.entries
            .retain(|(window, _), _| windows.contains(window));
        if let Some((tooltip, _)) = self.tooltip
            && !windows.contains(&tooltip)
        {
            self.tooltip = None;
            self.tooltip_due = None;
        }
        self.active
            .retain(|(window, _), _| windows.contains(window));
        removed
    }

    /// Armed active-capture keys, sorted. Diagnostics and tests only.
    pub fn active_schedule(&self) -> Vec<(Window, i32)> {
        let mut keys: Vec<(Window, i32)> = self.active.keys().copied().collect();
        keys.sort_unstable();
        keys
    }

    /// The cached image for `(window, size)`, diagnostics/tests only.
    pub fn cached(&self, window: Window, size: i32) -> Option<&IconImage> {
        self.entries.get(&(window, size))?.image.as_ref()
    }
}

/// Capture transport actually used for one thumbnail.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CapturePath {
    Plain,
    Shm,
}

/// True when `DEBUG_THUMBNAILS` is set. Read on demand: tests and a debugger
/// can toggle it without restarting, and there is no init-only state.
pub fn debug_thumbnails() -> bool {
    std::env::var_os("DEBUG_THUMBNAILS").is_some()
}

/// True when `TINT2_THUMBNAIL_SHM` requests the MIT-SHM path.
pub fn shm_requested() -> bool {
    std::env::var_os("TINT2_THUMBNAIL_SHM").is_some()
}

/// Captures one client window and returns its finished thumbnail plus the
/// transport used. The plain `GetImage` path is always available. When
/// `TINT2_THUMBNAIL_SHM` is set and the server has MIT-SHM 1.2, a shared
/// segment is tried first and the plain path is used as fallback.
///
/// The source budget is deliberately larger than the icon budget: 8K windows
/// are valid thumbnails, while a hostile 65535x65535 window is rejected before
/// `GetImage` allocates the reply.
pub fn capture_window_with_path(
    x11: &X11,
    window: Window,
    size: i32,
) -> Option<(IconImage, CapturePath)> {
    if size < MIN_SIZE {
        return None;
    }
    let attributes = x11.conn.get_window_attributes(window).ok()?.reply().ok()?;
    let geometry = x11.conn.get_geometry(window).ok()?.reply().ok()?;
    if attributes.map_state != MapState::VIEWABLE
        || geometry.width == 0
        || geometry.height == 0
        || window_is_iconified(x11, window)
    {
        if debug_thumbnails() {
            tint2_log!(
                "thumbnail skipped window=0x{window:x} map={:?} size={}x{}",
                attributes.map_state,
                geometry.width,
                geometry.height
            );
        }
        return None;
    }
    let width = u32::from(geometry.width);
    let height = u32::from(geometry.height);
    if width > MAX_SOURCE_SIDE as u32
        || height > MAX_SOURCE_SIDE as u32
        || u64::from(width) * u64::from(height) > MAX_SOURCE_PIXELS
    {
        if debug_thumbnails() {
            tint2_log!("thumbnail rejected oversized source window=0x{window:x} {width}x{height}");
        }
        return None;
    }
    let visual = visual_by_id(x11, attributes.visual);
    let depth = geometry.depth;
    let masks = visual
        .map(|visual| (visual.red_mask, visual.green_mask, visual.blue_mask))
        .unwrap_or((
            x11.default_visual.red_mask,
            x11.default_visual.green_mask,
            x11.default_visual.blue_mask,
        ));
    let alpha_mask = if depth == 32 {
        find_argb_mask(x11, attributes.visual)
    } else {
        0
    };
    let format = pixmap_format(x11, depth)?;
    let stride = scanline_bytes(width, format)?;

    let (data, path) = if shm_requested() {
        match capture_shm(x11, window, width, height, stride) {
            Some(data) => (data, CapturePath::Shm),
            None => (
                capture_plain(x11, window, width, height)?,
                CapturePath::Plain,
            ),
        }
    } else {
        (
            capture_plain(x11, window, width, height)?,
            CapturePath::Plain,
        )
    };
    if debug_thumbnails() {
        tint2_log!("thumbnail capture window=0x{window:x} source={width}x{height} path={path:?}");
    }
    let image = decode_image(
        &data,
        width,
        height,
        stride,
        format.bits_per_pixel,
        x11.conn.setup().image_byte_order,
        masks,
        alpha_mask,
    )?;
    let thumbnail = make_thumbnail(&image, size)?;
    Some((thumbnail, path))
}

/// [`capture_window_with_path`] without the transport detail.
pub fn capture_window(x11: &X11, window: Window, size: i32) -> Option<IconImage> {
    capture_window_with_path(x11, window, size).map(|(image, _)| image)
}

#[derive(Clone, Copy)]
struct PixmapFormat {
    bits_per_pixel: u8,
    scanline_pad: u8,
}

fn pixmap_format(x11: &X11, depth: u8) -> Option<PixmapFormat> {
    x11.conn
        .setup()
        .pixmap_formats
        .iter()
        .find(|format| format.depth == depth)
        .map(|format| PixmapFormat {
            bits_per_pixel: format.bits_per_pixel,
            scanline_pad: format.scanline_pad,
        })
}

fn scanline_bytes(width: u32, format: PixmapFormat) -> Option<usize> {
    let bits = u64::from(width).checked_mul(u64::from(format.bits_per_pixel))?;
    let pad = u64::from(format.scanline_pad.max(1));
    let padded = bits.checked_add(pad - 1)? / pad * pad;
    usize::try_from(padded / 8).ok()
}

fn visual_by_id(x11: &X11, visual_id: u32) -> Option<&Visualtype> {
    x11.conn.setup().roots.iter().find_map(|screen| {
        screen
            .allowed_depths
            .iter()
            .flat_map(|depth| depth.visuals.iter())
            .find(|visual| visual.visual_id == visual_id)
    })
}

/// The alpha mask of a 32-bit visual, when the visual type exposes one.
fn find_argb_mask(x11: &X11, visual_id: u32) -> u32 {
    visual_by_id(x11, visual_id)
        .map(|visual| visual.red_mask | visual.green_mask | visual.blue_mask)
        .map(|rgb| !rgb)
        .unwrap_or(0xff00_0000)
}

fn capture_plain(x11: &X11, window: Window, width: u32, height: u32) -> Option<Vec<u8>> {
    let image = x11
        .conn
        .get_image(
            ImageFormat::Z_PIXMAP,
            window,
            0,
            0,
            u16::try_from(width).ok()?,
            u16::try_from(height).ok()?,
            !0,
        )
        .ok()?
        .reply()
        .ok()?;
    Some(image.data)
}

fn capture_shm(
    x11: &X11,
    window: Window,
    width: u32,
    height: u32,
    stride: usize,
) -> Option<Vec<u8>> {
    x11.conn
        .extension_information(shm::X11_EXTENSION_NAME)
        .ok()??;
    let version = x11.conn.shm_query_version().ok()?.reply().ok()?;
    if version.major_version < 1 || (version.major_version == 1 && version.minor_version < 2) {
        return None;
    }
    let len = stride.checked_mul(usize::try_from(height).ok()?)?;
    let size = u32::try_from(len).ok()?;
    let seg = x11.conn.generate_id().ok()?;
    let reply = x11
        .conn
        .shm_create_segment(seg, size, false)
        .ok()?
        .reply()
        .ok()?;
    let fd = reply.shm_fd;
    // SAFETY: `shm_create_segment` returned a live file descriptor for exactly
    // `len` bytes; the mapping is read/write, shared and unmapped below.
    let addr = unsafe {
        libc::mmap(
            std::ptr::null_mut(),
            len,
            libc::PROT_READ | libc::PROT_WRITE,
            libc::MAP_SHARED,
            std::os::fd::AsRawFd::as_raw_fd(&fd),
            0,
        )
    };
    if addr == libc::MAP_FAILED {
        let _ = x11.conn.shm_detach(seg);
        return None;
    }
    let copied = (|| {
        x11.conn
            .shm_get_image(
                window,
                0,
                0,
                u16::try_from(width).ok()?,
                u16::try_from(height).ok()?,
                !0,
                u8::from(ImageFormat::Z_PIXMAP),
                seg,
                0,
            )
            .ok()?
            .reply()
            .ok()?;
        // SAFETY: `addr` maps `len` bytes from the shm segment after a successful
        // mmap, and the mapping outlives this slice copy.
        let slice = unsafe { std::slice::from_raw_parts(addr.cast::<u8>(), len) };
        Some(slice.to_vec())
    })();
    // SAFETY: `addr` is the base returned by mmap above with length `len` and
    // has not been unmapped or moved.
    unsafe {
        libc::munmap(addr, len);
    }
    let _ = x11.conn.shm_detach(seg);
    copied
}

fn channel(value: u32, mask: u32) -> u8 {
    if mask == 0 {
        return 0;
    }
    let shift = mask.trailing_zeros();
    let bits = mask.count_ones();
    let max = if bits >= 32 {
        u32::MAX
    } else {
        (1u32 << bits) - 1
    };
    let raw = (value & mask) >> shift;
    ((u64::from(raw) * 255) / u64::from(max)) as u8
}

#[allow(clippy::too_many_arguments)]
fn decode_image(
    data: &[u8],
    width: u32,
    height: u32,
    stride: usize,
    bits_per_pixel: u8,
    byte_order: x11rb::protocol::xproto::ImageOrder,
    masks: (u32, u32, u32),
    alpha_mask: u32,
) -> Option<IconImage> {
    if width == 0
        || height == 0
        || !(8..=32).contains(&bits_per_pixel)
        || stride.checked_mul(usize::try_from(height).ok()?)? > data.len()
    {
        return None;
    }
    let bytes_per_pixel = usize::from(bits_per_pixel).div_ceil(8);
    let little = byte_order == x11rb::protocol::xproto::ImageOrder::LSB_FIRST;
    let mut pixels = Vec::with_capacity(
        usize::try_from(width)
            .ok()?
            .checked_mul(usize::try_from(height).ok()?)?
            .checked_mul(4)?,
    );
    for row in 0..usize::try_from(height).ok()? {
        let start = row.checked_mul(stride)?;
        let row_data = data.get(start..start.checked_add(stride)?)?;
        for column in 0..usize::try_from(width).ok()? {
            let offset = column.checked_mul(bytes_per_pixel)?;
            let bytes = row_data.get(offset..offset.checked_add(bytes_per_pixel)?)?;
            let mut value = 0u32;
            if little {
                for (index, byte) in bytes.iter().enumerate() {
                    value |= u32::from(*byte) << (index * 8);
                }
            } else {
                for byte in bytes {
                    value = (value << 8) | u32::from(*byte);
                }
            }
            let alpha = if alpha_mask != 0 {
                channel(value, alpha_mask)
            } else {
                255
            };
            pixels.extend_from_slice(&[
                channel(value, masks.0),
                channel(value, masks.1),
                channel(value, masks.2),
                alpha,
            ]);
        }
    }
    let image = IconImage {
        width: i32::try_from(width).ok()?,
        height: i32::try_from(height).ok()?,
        pixels,
    };
    (!is_blank(&image)).then_some(image)
}
