//! Tooltip window geometry, text measurement and drawing, ported from
//! `tint2/src/tooltip/tooltip.c`.
//!
//! The pure parts ([`TooltipMetrics`], [`tooltip_position`], [`tooltip_clamp`],
//! [`tooltip_geometry`]) have no X11 dependency and are unit tested. The
//! [`TooltipWindow`] owns the override-redirect root child created by
//! `init_tooltip` and draws the C tooltip surface (transparent or opaque
//! background, border, plain text and an optional thumbnail).
//!
//! Declared divergence: C's `tooltip_adjust_geometry` computes its `min_x` and
//! `min_y` limits without the monitor origin, so on a monitor not starting at
//! `(0, 0)` a tooltip can still be clamped to the wrong screen edge. The Rust
//! port adds the monitor origin (see [`tooltip_clamp`]), which C documents as a
//! safe fix.

use std::rc::Rc;

use cairo::{Context, Format, ImageSurface};
use pango::{EllipsizeMode, Layout, WrapMode};
use tint2_config::{Background, Color};
use tint2_render::{FontSpec, IconImage};
use tint2_x11::{
    Monitor, PanelPlacement, PanelPosition, VisualInfo, X11, X11Error, cairo_surface_for_pixmap,
};
use x11rb::connection::Connection as _;
use x11rb::protocol::xproto::{
    AtomEnum, Colormap, ConnectionExt as _, CreateWindowAux, EventMask, Window, WindowClass,
};

use crate::layout::BorderWidths;

/// C `pango_layout_set_text(layout, "1234567890abcdef", -1)` sample used to
/// derive the text wrap limit.
const SAMPLE_TEXT: &str = "1234567890abcdef";

/// The maximum text width is this multiple of the sample width (C `r2.width *
/// 5`).
const SAMPLE_MULTIPLIER: i32 = 5;

/// The tooltip is initially created with C's `100x20` size.
const INITIAL_WIDTH: u16 = 100;
const INITIAL_HEIGHT: u16 = 20;

/// Name set on the override-redirect window so the Xephyr smoke test can find
/// it with `xdotool search --name`.
pub const WINDOW_NAME: &str = "tint2 tooltip";

/// Measured tooltip font and the configured paddings/borders.
///
/// C keeps the sample extents in `tooltip_update_geometry` and re-measures them
/// on every update; this struct captures the same values so the geometry math
/// is pure and testable.
#[derive(Clone, Debug)]
pub struct TooltipMetrics {
    pub font: FontSpec,
    /// Logical width of the `1234567890abcdef` sample at the tooltip font.
    pub sample_width: i32,
    /// Logical height of the `1234567890abcdef` sample at the tooltip font.
    pub sample_height: i32,
    pub scale: f64,
    pub padding_x: i32,
    pub padding_y: i32,
    /// Total left/right border width (`left_right_bg_border_width`).
    pub border_h: i32,
    /// Total top/bottom border width (`top_bottom_bg_border_width`).
    pub border_v: i32,
}

impl TooltipMetrics {
    /// Measures the sample text for `font`, C `tooltip_update_geometry`'s first
    /// layout.
    pub fn new(
        font: &FontSpec,
        scale: f64,
        padding_x: i32,
        padding_y: i32,
        border_h: i32,
        border_v: i32,
    ) -> Self {
        let (sample_width, sample_height) = measure_text(font, SAMPLE_TEXT, None, scale);
        Self {
            font: font.clone(),
            sample_width,
            sample_height,
            scale,
            padding_x,
            padding_y,
            border_h,
            border_v,
        }
    }

    /// Deterministic helper for the Task 23 geometry tests: scale 1, no
    /// paddings or borders, default font.
    pub fn test_with_sample_width(sample_width: i32, sample_height: i32) -> Self {
        Self {
            font: FontSpec::parse("sans 10"),
            sample_width,
            sample_height,
            scale: 1.0,
            padding_x: 0,
            padding_y: 0,
            border_h: 0,
            border_v: 0,
        }
    }

    /// C's wrap width: `min(sample_width * 5, monitor_width * 2 / 3)`, or the
    /// image-based width when a thumbnail is present.
    ///
    /// C replaces the text limit with `borders + 2*padding_x*scale + image
    /// width` when an image exists, even when that is narrower; the behavior is
    /// kept because it changes how the text wraps above the image.
    pub fn max_width(&self, monitor_width: i32, image_width: Option<i32>) -> i32 {
        // C only gives the image width priority when it is positive; a
        // degraded zero-width thumbnail must fall back to the text limit.
        if let Some(image_width) = image_width.filter(|width| *width > 0) {
            return self
                .border_h
                .saturating_add(scaled_padding_doubled(self.padding_x, self.scale))
                .saturating_add(image_width);
        }
        let sample_limit = self.sample_width.saturating_mul(SAMPLE_MULTIPLIER);
        let monitor_limit = monitor_width.max(0).saturating_mul(2) / 3;
        sample_limit.min(monitor_limit).max(0)
    }

    /// Measures `text` at `max_width` with `PANGO_WRAP_WORD`.
    pub fn text_size(&self, text: &str, max_width: i32) -> (i32, i32) {
        measure_text(&self.font, text, Some(max_width), self.scale)
    }

    /// Final tooltip size before screen clamping, C `tooltip_update_geometry`.
    ///
    /// The text width/height include `borders + 2 * padding * scale`; with an
    /// image the width becomes the image width and the height grows by
    /// `padding_y * scale + image_height` (C adds only one vertical padding).
    pub fn content_size(
        &self,
        text: &str,
        max_width: i32,
        image_size: Option<(i32, i32)>,
    ) -> (i32, i32) {
        let (text_width, text_height) = self.text_size(text, max_width);
        let mut width = self
            .border_h
            .saturating_add(scaled_padding_doubled(self.padding_x, self.scale))
            .saturating_add(text_width);
        let mut height = self
            .border_v
            .saturating_add(scaled_padding_doubled(self.padding_y, self.scale))
            .saturating_add(text_height);
        // C ignores a thumbnail whose width is not positive (the height alone
        // cannot make it drawable).
        if let Some((image_width, image_height)) = image_size
            && image_width > 0
        {
            width = self
                .border_h
                .saturating_add(scaled_padding_doubled(self.padding_x, self.scale))
                .saturating_add(image_width);
            height = height.saturating_add(
                scaled_padding(self.padding_y, self.scale).saturating_add(image_height),
            );
        }
        (width.max(0), height.max(0))
    }
}

/// C `g_tooltip.paddingx * panel->scale` truncated to `int` for sizing.
fn scaled_padding(padding: i32, scale: f64) -> i32 {
    truncate_scaled(f64::from(padding) * scale)
}

/// C `2 * g_tooltip.paddingx * panel->scale` truncated to `int`.
fn scaled_padding_doubled(padding: i32, scale: f64) -> i32 {
    truncate_scaled(2.0 * f64::from(padding) * scale)
}

/// C's double-to-int assignment truncates toward zero; guard non-finite and
/// out-of-range scales so a hostile config cannot panic.
fn truncate_scaled(value: f64) -> i32 {
    if !value.is_finite() {
        return 0;
    }
    value.clamp(f64::from(i32::MIN), f64::from(i32::MAX)) as i32
}

/// Measures `text` with Pango word wrapping at `scale` (C resolution
/// `96 * scale`).
///
/// A `None` width leaves Pango's layout unconstrained, matching the sample
/// measurement before `pango_layout_set_width`. The returned size is Pango's
/// logical pixel extent, exactly what C reads from `r2`.
fn measure_text(font: &FontSpec, text: &str, max_width: Option<i32>, scale: f64) -> (i32, i32) {
    let Ok(surface) = ImageSurface::create(Format::ARgb32, 1, 1) else {
        return (0, 0);
    };
    let Ok(cr) = Context::new(&surface) else {
        return (0, 0);
    };
    let context = pangocairo::functions::create_context(&cr);
    pangocairo::functions::context_set_resolution(&context, 96.0 * scale);
    let layout = Layout::new(&context);
    layout.set_font_description(Some(&font.description()));
    layout.set_text(text);
    layout.set_wrap(WrapMode::Word);
    if let Some(max_width) = max_width {
        layout.set_width(max_width.max(0).saturating_mul(pango::SCALE));
    }
    let (_ink, logical) = layout.pixel_extents();
    (logical.width(), logical.height())
}

/// Tooltip rectangle in root-window coordinates.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TooltipGeometry {
    pub x: i32,
    pub y: i32,
    pub width: i32,
    pub height: i32,
}

/// C `tooltip_update_geometry`'s fixed placement for one area.
///
/// `area_*` are panel-window coordinates. The trigger point is the area's
/// horizontal third (capped at 22 px) and its vertical center; horizontal
/// panels flip it above/below, vertical panels left/right. On the first show of
/// a vertical panel, C subtracts half the tooltip height to center it.
///
/// The returned coordinates are not screen-clamped; call [`tooltip_clamp`] with
/// the monitor rectangle next, like C's `tooltip_adjust_geometry`.
#[allow(clippy::too_many_arguments)]
pub fn tooltip_position(
    panel: &PanelPlacement,
    area_x: i32,
    area_y: i32,
    area_width: i32,
    area_height: i32,
    width: i32,
    height: i32,
    horizontal: bool,
    just_shown: bool,
) -> (i32, i32) {
    let mut x = panel
        .x
        .saturating_add(area_x)
        .saturating_add((area_width / 3).min(22));
    let mut y = panel
        .y
        .saturating_add(area_y)
        .saturating_add(area_height / 2);

    if horizontal && panel.position.contains(PanelPosition::BOTTOM) {
        y = panel.y.saturating_sub(height);
    } else if horizontal && panel.position.contains(PanelPosition::TOP) {
        y = panel.y.saturating_add(panel.height);
    } else if !horizontal && panel.position.contains(PanelPosition::LEFT) {
        x = panel.x.saturating_add(panel.width);
    } else if !horizontal {
        // C's final `else` covers RIGHT and any vertical panel without a
        // left flag.
        x = panel.x.saturating_sub(width);
    }

    if just_shown && !horizontal {
        y = y.saturating_sub(height / 2);
    }
    (x, y)
}

/// C `tooltip_adjust_geometry` with the monitor origin included in `min_x` and
/// `min_y`.
///
/// Returns `(x, y, width, height)` after clamping to the monitor. The order of
/// the checks and the width/height shrinks matches C: the position is clamped
/// first, then the size is capped.
pub fn tooltip_clamp(
    panel: &PanelPlacement,
    monitor: &Monitor,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
) -> (i32, i32, i32, i32) {
    let horizontal = panel.horizontal;
    let screen_right = monitor.x.saturating_add(monitor.width);
    let screen_bottom = monitor.y.saturating_add(monitor.height);
    if x.saturating_add(width) <= screen_right
        && y.saturating_add(height) <= screen_bottom
        && x >= monitor.x
        && y >= monitor.y
    {
        return (x, y, width, height);
    }

    let (min_x, min_y, max_width, max_height);
    if horizontal {
        min_x = monitor.x;
        max_width = monitor.width;
        max_height = monitor.height.saturating_sub(panel.height);
        if panel.position.contains(PanelPosition::BOTTOM) {
            min_y = monitor.y;
        } else {
            min_y = monitor.y.saturating_add(panel.height);
        }
    } else {
        max_width = monitor.width.saturating_sub(panel.width);
        min_y = monitor.y;
        max_height = monitor.height;
        if panel.position.contains(PanelPosition::LEFT) {
            min_x = monitor.x.saturating_add(panel.width);
        } else {
            min_x = monitor.x;
        }
    }

    let mut x = x;
    let mut y = y;
    let mut width = width;
    let mut height = height;
    if x.saturating_add(width) > screen_right {
        x = screen_right.saturating_sub(width);
    }
    if y.saturating_add(height) > screen_bottom {
        y = screen_bottom.saturating_sub(height);
    }
    if x < min_x {
        x = min_x;
    }
    if width > max_width {
        width = max_width;
    }
    if y < min_y {
        y = min_y;
    }
    if height > max_height {
        height = max_height;
    }
    (x, y, width, height)
}

/// Full C `tooltip_update` geometry: measure, place, center on first show of a
/// vertical panel and clamp to the monitor.
#[allow(clippy::too_many_arguments)]
pub fn tooltip_geometry(
    metrics: &TooltipMetrics,
    panel: &PanelPlacement,
    monitor: &Monitor,
    area_x: i32,
    area_y: i32,
    area_width: i32,
    area_height: i32,
    text: &str,
    image_size: Option<(i32, i32)>,
    just_shown: bool,
) -> TooltipGeometry {
    let max_width = metrics.max_width(monitor.width, image_size.map(|(width, _)| width));
    let (mut width, mut height) = metrics.content_size(text, max_width, image_size);
    let (x, y) = tooltip_position(
        panel,
        area_x,
        area_y,
        area_width,
        area_height,
        width,
        height,
        panel.horizontal,
        just_shown,
    );
    let (x, y, clamped_width, clamped_height) = tooltip_clamp(panel, monitor, x, y, width, height);
    width = clamped_width;
    height = clamped_height;
    TooltipGeometry {
        x,
        y,
        width,
        height,
    }
}

/// Everything the tooltip renderer needs from the configuration.
#[derive(Clone, Copy, Debug)]
pub struct TooltipStyle<'a> {
    pub font: &'a FontSpec,
    pub font_color: Color,
    pub background: &'a Background,
    pub padding_x: i32,
    pub padding_y: i32,
    pub scale: f64,
    /// C `server.real_transparency`: clear the ARGB surface instead of painting
    /// an opaque rectangle.
    pub real_transparency: bool,
}

impl TooltipStyle<'_> {
    /// Measured metrics for this style.
    pub fn metrics(&self) -> TooltipMetrics {
        let borders = BorderWidths::from_background(self.background);
        // A hostile `border_width` (2e9 is exercised by the tests) would
        // overflow `BorderWidths::left_right`/`top_bottom` in debug builds.
        TooltipMetrics::new(
            self.font,
            self.scale,
            self.padding_x,
            self.padding_y,
            borders.left.saturating_add(borders.right),
            borders.top.saturating_add(borders.bottom),
        )
    }
}

/// The override-redirect root child created by C `init_tooltip`.
pub struct TooltipWindow {
    pub window: Window,
    pub depth: u8,
    pub mapped: bool,
    pub geometry: TooltipGeometry,
}

impl TooltipWindow {
    /// Creates the tooltip window with the panel's visual, depth and colormap,
    /// C `init_tooltip`.
    ///
    /// The colormap belongs to the panel, so this window never frees it.
    pub fn create(
        x11: &Rc<X11>,
        depth: u8,
        visual: &VisualInfo,
        colormap: Colormap,
    ) -> Result<Self, X11Error> {
        let window = x11.conn.generate_id()?;
        let attributes = CreateWindowAux::new()
            .override_redirect(1)
            .event_mask(EventMask::STRUCTURE_NOTIFY)
            .colormap(colormap)
            .background_pixel(0)
            .border_pixel(0);
        x11.conn.create_window(
            depth,
            window,
            x11.root,
            0,
            0,
            INITIAL_WIDTH,
            INITIAL_HEIGHT,
            0,
            WindowClass::INPUT_OUTPUT,
            visual.id,
            &attributes,
        )?;
        // The name is only used by the Xephyr smoke test; C leaves the window
        // unnamed. Setting it cannot affect drawing or input.
        x11.conn.change_property(
            x11rb::protocol::xproto::PropMode::REPLACE,
            window,
            AtomEnum::WM_NAME,
            AtomEnum::STRING,
            8,
            WINDOW_NAME.len() as u32,
            WINDOW_NAME.as_bytes(),
        )?;
        Ok(Self {
            window,
            depth,
            mapped: false,
            geometry: TooltipGeometry {
                width: i32::from(INITIAL_WIDTH),
                height: i32::from(INITIAL_HEIGHT),
                ..TooltipGeometry::default()
            },
        })
    }

    /// Maps the window and marks it mapped.
    pub fn map(&mut self, x11: &X11) -> Result<(), X11Error> {
        x11.conn.map_window(self.window)?;
        self.mapped = true;
        Ok(())
    }

    /// Unmaps the window and marks it unmapped.
    pub fn unmap(&mut self, x11: &X11) -> Result<(), X11Error> {
        if self.mapped {
            x11.conn.unmap_window(self.window)?;
            self.mapped = false;
        }
        Ok(())
    }

    /// Destroys the window; idempotent.
    pub fn destroy(&mut self, x11: &X11) {
        if self.window != 0 {
            let _ = x11.conn.destroy_window(self.window);
            self.window = 0;
            self.mapped = false;
        }
    }

    /// Moves and resizes the window to `geometry`, C `XMoveResizeWindow`.
    ///
    /// Zero-sized geometry is ignored: a `ConfigureWindow` width or height of 0
    /// is a `BadValue` X error and would leave the old 100x20 window at (0, 0).
    pub fn move_resize(&mut self, x11: &X11, geometry: TooltipGeometry) -> Result<(), X11Error> {
        if geometry.width <= 0 || geometry.height <= 0 {
            return Ok(());
        }
        let width = geometry.width.min(i32::from(u16::MAX)) as u16;
        let height = geometry.height.min(i32::from(u16::MAX)) as u16;
        x11.conn.configure_window(
            self.window,
            &x11rb::protocol::xproto::ConfigureWindowAux::new()
                .x(geometry.x)
                .y(geometry.y)
                .width(u32::from(width))
                .height(u32::from(height)),
        )?;
        self.geometry = TooltipGeometry {
            x: geometry.x,
            y: geometry.y,
            width: i32::from(width),
            height: i32::from(height),
        };
        Ok(())
    }

    /// C `tooltip_update`: compute geometry, move/resize and render.
    ///
    /// `map_before_render` reproduces C's `XMapWindow` before the drawing
    /// block. Painting a never-mapped window is discarded by the server (the
    /// tooltip background clears it), so the initial show must map first.
    ///
    /// Returns `Ok(false)` when the measured tooltip has no drawable area
    /// (zero/negative width or height); the caller must hide the window instead
    /// of configuring it, because `ConfigureWindow` rejects 0.
    #[allow(clippy::too_many_arguments)]
    pub fn update(
        &mut self,
        x11: &Rc<X11>,
        style: &TooltipStyle<'_>,
        text: &str,
        image: Option<&IconImage>,
        metrics: &TooltipMetrics,
        panel: &PanelPlacement,
        monitor: &Monitor,
        area_x: i32,
        area_y: i32,
        area_width: i32,
        area_height: i32,
        just_shown: bool,
        map_before_render: bool,
    ) -> Result<bool, X11Error> {
        let geometry = tooltip_geometry(
            metrics,
            panel,
            monitor,
            area_x,
            area_y,
            area_width,
            area_height,
            text,
            image.map(|image| (image.width, image.height)),
            just_shown,
        );
        if geometry.width <= 0 || geometry.height <= 0 {
            return Ok(false);
        }
        self.move_resize(x11, geometry)?;
        if map_before_render {
            self.map(x11)?;
        }
        self.render(x11, style, text, image)?;
        Ok(true)
    }

    /// Draws the tooltip contents (C `tooltip_update`'s drawing half).
    pub fn render(
        &self,
        x11: &Rc<X11>,
        style: &TooltipStyle<'_>,
        text: &str,
        image: Option<&IconImage>,
    ) -> Result<(), X11Error> {
        let width = self.geometry.width.max(0);
        let height = self.geometry.height.max(0);
        if width == 0 || height == 0 {
            return Ok(());
        }
        let surface = cairo_surface_for_pixmap(
            x11,
            self.window,
            self.depth,
            width.min(i32::from(u16::MAX)) as u16,
            height.min(i32::from(u16::MAX)) as u16,
        )?;
        let cr = Context::new(&surface)?;
        // C's tooltip draws on a cairo-xlib surface; apply the same Xft-derived
        // text options as the panel.
        tint2_render::apply_global_font_options(&cr);
        draw_tooltip_surface(&cr, style, text, image, width, height);
        surface.flush();
        surface.status()?;
        drop(cr);
        drop(surface);
        x11.flush()?;
        Ok(())
    }
}

/// Paints the fill, border, text and optional image of one tooltip.
fn draw_tooltip_surface(
    cr: &Context,
    style: &TooltipStyle<'_>,
    text: &str,
    image: Option<&IconImage>,
    width: i32,
    height: i32,
) {
    let background = style.background;
    // C does not clamp `border_width`, but a hostile value (the tests use
    // 2e9) would make `width - 2*border` and `set_line_width` nonsensical.
    // A quarter of the smaller dimension keeps the stroke inside the window.
    let max_border = (width.min(height) / 4).max(0);
    let border_width = background.border_width.max(0).min(max_border);
    let radius = background.radius.max(0).min(width.min(height) / 2);
    let fill = background.fill;
    if style.real_transparency {
        tint2_render::clear_transparent(cr, width, height);
        tint2_render::draw_rect(
            cr,
            f64::from(border_width),
            f64::from(border_width),
            f64::from(width - 2 * border_width),
            f64::from(height - 2 * border_width),
            f64::from(radius) - f64::from(border_width) / 1.571,
        );
        cr.set_source_rgba(fill.rgb[0], fill.rgb[1], fill.rgb[2], fill.alpha);
    } else {
        cr.new_path();
        cr.rectangle(0.0, 0.0, f64::from(width), f64::from(height));
        cr.set_source_rgb(fill.rgb[0], fill.rgb[1], fill.rgb[2]);
    }
    let _ = cr.fill();

    // C strokes the full rectangle even when `border_sides` disables some
    // edges: tooltip.c uses `b.width` and `b.radius` directly.
    if border_width > 0 {
        cr.set_line_width(f64::from(border_width));
        if style.real_transparency {
            tint2_render::draw_rect(
                cr,
                f64::from(border_width) / 2.0,
                f64::from(border_width) / 2.0,
                f64::from(width - border_width),
                f64::from(height - border_width),
                f64::from(radius),
            );
        } else {
            cr.new_path();
            cr.rectangle(
                f64::from(border_width) / 2.0,
                f64::from(border_width) / 2.0,
                f64::from(width - border_width),
                f64::from(height - border_width),
            );
        }
        let border = background.border;
        cr.set_source_rgba(border.rgb[0], border.rgb[1], border.rgb[2], border.alpha);
        let _ = cr.stroke();
    }

    draw_tooltip_text(cr, style, text, width, height);

    if let Some(image) = image
        && image.width > 0
        && image.height > 0
    {
        let borders = BorderWidths::from_background(background);
        let x = f64::from(borders.left.min(max_border)) + f64::from(style.padding_x) * style.scale;
        let y = f64::from(height)
            - f64::from(borders.bottom.min(max_border))
            - f64::from(style.padding_y) * style.scale
            - f64::from(image.height);
        super::draw_icon_at(cr, image, x, y);
    }
}

/// C's plain (no markup) tooltip text: wrapped, ellipsized and drawn with the
/// unusual half-ink offset that centers it inside the padded box.
fn draw_tooltip_text(cr: &Context, style: &TooltipStyle<'_>, text: &str, width: i32, height: i32) {
    let context = pangocairo::functions::create_context(cr);
    pangocairo::functions::context_set_resolution(&context, 96.0 * style.scale);
    let layout = Layout::new(&context);
    layout.set_font_description(Some(&style.font.description()));
    layout.set_wrap(WrapMode::Word);
    layout.set_text(text);
    let (ink, _logical) = layout.pixel_extents();
    layout.set_width(width.max(0).saturating_mul(pango::SCALE));
    layout.set_height(height.max(0).saturating_mul(pango::SCALE));
    layout.set_ellipsize(EllipsizeMode::End);

    let borders = BorderWidths::from_background(style.background);
    let max_border = (width.min(height) / 4).max(0);
    let color = style.font_color;
    cr.set_source_rgba(color.rgb[0], color.rgb[1], color.rgb[2], color.alpha);
    cr.move_to(
        -f64::from(ink.x()) / 2.0
            + f64::from(borders.left.min(max_border))
            + f64::from(style.padding_x) * style.scale,
        -f64::from(ink.y()) / 2.0
            + 1.0
            + f64::from(borders.top.min(max_border))
            + f64::from(style.padding_y) * style.scale,
    );
    pangocairo::functions::show_layout(cr, &layout);
}
