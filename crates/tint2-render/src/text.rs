//! Text measurement, drawing and text-area sizing ported from tint2
//! `util/common.c` and `util/area.c`.
//!
//! Metrics are computed on a reusable 1x1 cairo image surface and a Pango
//! context created from it; the C code uses an X pixmap, but Pango metrics
//! depend on the font map and DPI, not on the surface size. No X11 type is
//! referenced here.
//!
//! Drawing is **area-local**: [`draw_text_area`] uses coordinates `0..width` /
//! `0..height` and never adds [`AreaGeom::x`]/[`AreaGeom::y`]. C draws each
//! area into an area-sized pixmap and copies it into the panel; callers that
//! draw directly on a panel-sized surface must translate the cairo context to
//! the area origin first. The function clips to the area rectangle and cannot
//! paint outside it.

use cairo::{Context, Format, ImageSurface, Operator};
use pango::{Alignment, AttrType, EllipsizeMode, Layout, WrapMode};
use tint2_config::Color;
use tint2_core::tint2_log;

use crate::background::AreaGeom;
use crate::font::FontSpec;

/// Panel orientation, C `panel_horizontal`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Orientation {
    /// `panel_horizontal = 1`: text is laid out along x.
    Horizontal,
    /// `panel_horizontal = 0`: text is laid out along y.
    Vertical,
}

/// A width/height pair in pixels.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TextSize {
    pub width: i32,
    pub height: i32,
}

/// Text-area insets in pixels.
///
/// `border_h` is the total horizontal border inset (C
/// `left_right_border_width`) and `border_v` the total vertical one (C
/// `top_bottom_border_width`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TextInsets {
    pub padding_xlr: i32,
    pub padding_y: i32,
    pub border_h: i32,
    pub border_v: i32,
}

/// Measured extents of the two optional text lines, C
/// `area_compute_text_geometry`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TextGeometry {
    pub line1_width: i32,
    pub line1_height: i32,
    pub line2_width: i32,
    pub line2_height: i32,
}

/// Result of [`resize_text_area`], C `resize_text_area` outputs.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct TextAreaResize {
    /// C's return value: the desired size differed from the current size,
    /// even when the horizontal 6 px shrink hysteresis suppressed the resize.
    pub changed: bool,
    /// Width after the resize (the old width when hysteresis kept it).
    pub width: i32,
    /// Height after the resize.
    pub height: i32,
    /// Recomputed line-1 vertical offset, or `None` when C would not touch
    /// the caller's position (`changed == false`). `None` means keep the
    /// previous position.
    pub line1_posy: Option<i32>,
    /// Recomputed line-2 vertical offset, or `None` when `changed == false`
    /// or no line 2 was supplied (C only assigns `*line2_posy` when the
    /// `line2` pointer is non-NULL). `None` means keep the previous position.
    pub line2_posy: Option<i32>,
}

/// Reusable Pango context for measuring text.
///
/// The context keeps the cairo font map of a 1x1 ARGB32 image surface alive;
/// the surface and cairo context are retained only for that association.
/// Resolution is set per measurement (`96 * scale`, like C), so one value can
/// serve every panel scale.
pub struct TextMetrics {
    // Drop order matters: the Pango context references the cairo font map, so
    // it is declared before the cairo context and surface.
    pango_context: pango::Context,
    _cr: Context,
    _surface: ImageSurface,
}

impl Default for TextMetrics {
    fn default() -> Self {
        Self::new()
    }
}

impl TextMetrics {
    /// Creates the reusable surface/context pair. A 1x1 image surface cannot
    /// fail, so this does not return a `Result`.
    pub fn new() -> Self {
        let surface = ImageSurface::create(Format::ARgb32, 1, 1)
            .expect("1x1 ARGB32 image surface for text metrics");
        let cr = Context::new(&surface).expect("cairo context for text metrics");
        let pango_context = pangocairo::functions::create_context(&cr);
        TextMetrics {
            pango_context,
            _cr: cr,
            _surface: surface,
        }
    }

    /// Measures `text` like C `get_text_size` followed by `get_text_size2`.
    ///
    /// `avail_w`/`avail_h` are clamped to 0. The layout wraps at
    /// [`WrapMode::WordChar`], is centered and is not ellipsized. The returned
    /// size is Pango's logical pixel extent.
    pub fn measure(
        &self,
        font: &FontSpec,
        text: &str,
        avail_w: i32,
        avail_h: i32,
        markup: bool,
        scale: f64,
    ) -> (i32, i32) {
        self.measure_with(
            font,
            text,
            avail_w,
            avail_h,
            markup,
            scale,
            EllipsizeMode::None,
            Alignment::Center,
        )
    }

    /// Logical line height of an empty layout, matching C `get_text_size` on
    /// an empty string.
    ///
    /// [`Self::measure`] deliberately returns `(0, 0)` for empty lines because
    /// the text-area callers guard them with `line[0]`; execp's vertical
    /// geometry still needs the font line height to match C's desired size.
    pub fn measure_empty_height(&self, font: &FontSpec, scale: f64) -> i32 {
        self.layout_size(
            font,
            "",
            0,
            0,
            false,
            scale,
            EllipsizeMode::None,
            Alignment::Center,
        )
        .1
        .max(0)
    }

    /// C `draw_task`'s layout size: one layout with the explicit pixel width,
    /// height, word-char wrap, end ellipsis and center/left alignment.
    ///
    /// Unlike [`Self::measure`] this performs a single
    /// `pango_layout_get_pixel_size` pass, exactly like `draw_task`; the
    /// `get_text_size2` retry loop is not involved.
    pub fn task_text_size(
        &self,
        font: &FontSpec,
        text: &str,
        width: i32,
        height: i32,
        center: bool,
        scale: f64,
    ) -> (i32, i32) {
        if text.is_empty() {
            return (0, 0);
        }
        pangocairo::functions::context_set_resolution(&self.pango_context, 96.0 * scale);
        let layout = task_text_layout(&self.pango_context, font, text, width, height, center);
        let (_ink, logical) = layout.pixel_extents();
        (logical.width(), logical.height())
    }

    /// Like [`Self::measure`] but with [`EllipsizeMode::End`], used by the
    /// taskbar/task buttons.
    pub fn measure_ellipsized(
        &self,
        font: &FontSpec,
        text: &str,
        avail_w: i32,
        avail_h: i32,
        markup: bool,
        scale: f64,
    ) -> (i32, i32) {
        self.measure_with(
            font,
            text,
            avail_w,
            avail_h,
            markup,
            scale,
            EllipsizeMode::End,
            Alignment::Center,
        )
    }

    /// Exactly [`Self::measure`]`.0`, kept for the Task 13 API name.
    ///
    /// There is no independent height search: the same `get_text_size2` loop
    /// runs with `avail_w`/`avail_h`, so the height participates exactly as in
    /// C. When `avail_w` is narrower than the text, the result is the width of
    /// the wrapped layout; callers wanting a single line pass a width wide
    /// enough for it. Height-constrained test cases exercise the wrapping path
    /// rather than a constant.
    pub fn text_width_for_height(
        &self,
        font: &FontSpec,
        text: &str,
        avail_w: i32,
        avail_h: i32,
        markup: bool,
        scale: f64,
    ) -> i32 {
        self.measure(font, text, avail_w, avail_h, markup, scale).0
    }

    /// C `get_text_size`: configure one layout and return its logical pixel
    /// extent.
    #[allow(clippy::too_many_arguments)]
    fn layout_size(
        &self,
        font: &FontSpec,
        text: &str,
        avail_w: i32,
        avail_h: i32,
        markup: bool,
        scale: f64,
        ellipsize: EllipsizeMode,
        alignment: Alignment,
    ) -> (i32, i32) {
        pangocairo::functions::context_set_resolution(&self.pango_context, 96.0 * scale);
        let (layout, _markup_ok) = configure_layout(
            &self.pango_context,
            avail_w,
            avail_h,
            WrapMode::WordChar,
            ellipsize,
            alignment,
            font,
            text,
            markup,
            false,
        );
        let (_ink, logical) = layout.pixel_extents();
        (logical.width(), logical.height())
    }

    /// Port of C `get_text_size2`: measure, then re-measure with the computed
    /// size while the actual height overflows, incrementing the width by 1
    /// until it fits or reaches the available width.
    ///
    /// The warning text matches C. The loop is bounded by the available width
    /// (width can only grow until it reaches `avail_w`) and by
    /// `MAX_ITERATIONS` as a guard against degenerate font metrics.
    #[allow(clippy::too_many_arguments)]
    fn measure_with(
        &self,
        font: &FontSpec,
        text: &str,
        avail_w: i32,
        avail_h: i32,
        markup: bool,
        scale: f64,
        ellipsize: EllipsizeMode,
        alignment: Alignment,
    ) -> (i32, i32) {
        // C callers guard empty lines with `line[0]`; returning (0, 0) keeps
        // that behavior instead of Pango's empty-layout line height.
        if text.is_empty() {
            return (0, 0);
        }
        let avail_w = avail_w.max(0);
        let avail_h = avail_h.max(0);
        let (mut width, mut height) = self.layout_size(
            font, text, avail_w, avail_h, markup, scale, ellipsize, alignment,
        );
        let mut actual_width = width;
        let mut actual_height = height;
        let mut overflow = false;

        let passes = avail_w
            .saturating_sub(width)
            .saturating_add(1)
            .min(MAX_ITERATIONS);
        for _ in 0..passes {
            let (next_width, next_height) = self.layout_size(
                font, text, width, height, markup, scale, ellipsize, alignment,
            );
            actual_width = next_width;
            actual_height = next_height;
            if next_height <= height {
                break;
            }
            if width >= avail_w {
                break;
            }
            overflow = true;
            tint2_log!(
                "text overflows, recomputing: available {avail_w}x{avail_h}, \
                 computed {width}x{height}, actual {actual_width}x{actual_height}: {text}"
            );
            width += 1;
        }
        if overflow {
            height = actual_height;
            tint2_log!(
                "text final size computed as: available {avail_w}x{avail_h}, \
                 computed {width}x{height}, actual {actual_width}x{actual_height}: {text}"
            );
        }
        (width, height)
    }
}

/// Defensive cap for the C `get_text_size2` width-increment loop.
const MAX_ITERATIONS: i32 = 10_000;

/// Configures one layout exactly the same way for measurement and drawing.
///
/// `width`/`height` are in pixels and clamped to 0 before conversion to
/// `PANGO_SCALE`. The layout always wraps with the given [`WrapMode`]. For
/// markup text, the second return value reports whether the markup parsed;
/// `strip_markup_colors` removes color attributes (used for the shadow layout).
/// Plain text always reports `true`.
#[allow(clippy::too_many_arguments)]
fn configure_layout(
    context: &pango::Context,
    width: i32,
    height: i32,
    wrap: WrapMode,
    ellipsize: EllipsizeMode,
    alignment: Alignment,
    font: &FontSpec,
    text: &str,
    markup: bool,
    strip_markup_colors: bool,
) -> (Layout, bool) {
    let layout = Layout::new(context);
    layout.set_width(width.max(0).saturating_mul(pango::SCALE));
    layout.set_height(height.max(0).saturating_mul(pango::SCALE));
    layout.set_wrap(wrap);
    layout.set_ellipsize(ellipsize);
    layout.set_alignment(alignment);
    layout.set_font_description(Some(&font.description()));
    let markup_ok = if markup {
        apply_markup(&layout, text, strip_markup_colors)
    } else {
        layout.set_text(text);
        true
    };
    (layout, markup_ok)
}

/// Parses Pango markup and installs the text and attributes on `layout`, like
/// C `layout_set_markup_strip_colors`.
///
/// With `strip_colors`, foreground/background/underline/strikethrough color
/// and alpha attributes are removed so the caller-supplied color wins.
/// Invalid markup falls back to the literal string and returns `false`; the
/// drawing path drops the shadow layout like C `execplugin.c` does.
fn apply_markup(layout: &Layout, markup: &str, strip_colors: bool) -> bool {
    match pango::parse_markup(markup, '\0') {
        Ok((attributes, text, _accel_char)) => {
            layout.set_text(&text);
            let attributes = if strip_colors {
                attributes.filter(|attribute| !is_color_attribute(attribute))
            } else {
                Some(attributes)
            };
            layout.set_attributes(attributes.as_ref());
            true
        }
        Err(_) => {
            layout.set_text(markup);
            false
        }
    }
}

/// C `is_color_attribute`: the attribute types
/// `layout_set_markup_strip_colors` removes.
fn is_color_attribute(attribute: &pango::Attribute) -> bool {
    matches!(
        attribute.type_(),
        AttrType::Foreground
            | AttrType::Background
            | AttrType::UnderlineColor
            | AttrType::StrikethroughColor
            | AttrType::ForegroundAlpha
            | AttrType::BackgroundAlpha
    )
}

/// C `area_compute_inner_size`: the text layout size inside an area.
///
/// `padding_xlr` is applied to both horizontal edges, `padding_y` to both
/// vertical edges, `border_h` is the total left/right border width and
/// `border_v` the total top/bottom width. All arithmetic saturates so extreme
/// configuration values cannot overflow; the result may be negative/zero and
/// the drawing path clamps it to 0.
pub fn compute_inner_size(
    area: &AreaGeom,
    padding_xlr: i32,
    padding_y: i32,
    border_h: i32,
    border_v: i32,
) -> TextSize {
    TextSize {
        width: area
            .width
            .saturating_sub(padding_xlr.saturating_mul(2))
            .saturating_sub(border_h),
        height: area
            .height
            .saturating_sub(padding_y.saturating_mul(2))
            .saturating_sub(border_v),
    }
}

/// Builds C `draw_task`'s Pango layout.
///
/// The layout width/height are explicit pixel values (converted with
/// `PANGO_SCALE`), the wrap mode is word-char, the ellipsis is at the end and
/// alignment is center when `center` is set, left otherwise. `TINT2_PANGO_SLACK`
/// is 0 in tint2 17.0.2, so the caller passes the raw text width.
pub fn task_text_layout(
    context: &pango::Context,
    font: &FontSpec,
    text: &str,
    width: i32,
    height: i32,
    center: bool,
) -> Layout {
    let layout = Layout::new(context);
    layout.set_font_description(Some(&font.description()));
    layout.set_text(text);
    layout.set_width(width.saturating_mul(pango::SCALE));
    layout.set_height(height.saturating_mul(pango::SCALE));
    layout.set_wrap(WrapMode::WordChar);
    layout.set_ellipsize(EllipsizeMode::End);
    layout.set_alignment(if center {
        Alignment::Center
    } else {
        Alignment::Left
    });
    layout
}

/// Draws one prepared Pango layout at area-local `(x, y)`.
///
/// Plain text draws the same layout as a black shadow first when requested,
/// matching C `draw_text`/`draw_shadow`. The caller has already translated to
/// the area origin and clipped; the current path is discarded and the caller's
/// source/operator are restored on return.
pub fn draw_layout(cr: &Context, layout: &Layout, x: i32, y: i32, color: Color, shadow: bool) {
    let _ = cr.save();
    cr.set_operator(Operator::Over);
    cr.new_path();
    let draw_x = f64::from(x);
    let draw_y = f64::from(y);
    if shadow {
        draw_shadow(cr, draw_x, draw_y, layout);
    }
    let (red, green, blue, alpha) = color.to_cairo();
    cr.set_source_rgba(red, green, blue, alpha);
    pangocairo::functions::update_layout(cr, layout);
    cr.move_to(draw_x, draw_y);
    pangocairo::functions::show_layout(cr, layout);
    cr.new_path();
    let _ = cr.restore();
}

/// Draws one or two lines of text inside `area`, porting C `draw_text_area`
/// (`util/area.c`) plus `draw_text`/`draw_shadow` (`util/common.c`).
///
/// **Area-local coordinates.** All positions are relative to the area origin
/// (`0..width`, `0..height`); [`AreaGeom::x`]/[`AreaGeom::y`] are ignored.
/// C draws each area into an area-sized pixmap and copies it into the panel;
/// callers drawing directly on a panel-sized surface must translate the cairo
/// context to the area origin first, like [`crate::draw_background`]. Text is
/// drawn at `((area.width - inner_w) / 2, posy)`; `posy1`/`posy2` come from
/// [`resize_text_area`]. Empty lines are skipped like C's `line[0]` checks.
///
/// Inner size comes from [`compute_inner_size`]:
/// `area.width - 2 * padding_xlr - border_h` by
/// `area.height - 2 * padding_y - border_v`, with saturating arithmetic and
/// negative sizes clamped to 0 for layout/clip purposes.
///
/// **Cairo state.** The function runs inside `save`/`restore`, forces
/// [`Operator::Over`], discards the caller's current path with `new_path`, and
/// clips to the area rectangle (`0, 0, max(width, 0), max(height, 0)`), so
/// glyphs and shadows cannot bleed outside the area. On return the caller's
/// operator, source, line width and clip are restored; the caller's path is
/// **not** restored (cairo does not save paths) and is left empty.
///
/// **Markup/shadow.** With `markup`, the main layout keeps its colors, like C
/// `execplugin.c:544-563`. When `shadow` is also requested, a second layout
/// with the same geometry is built and its color attributes are stripped (C
/// `layout_set_markup_strip_colors`), so the shadow has no colored glyphs. The
/// main layout is drawn untouched and its markup colors override `color` where
/// present. Without markup the main layout is reused for the shadow, like C
/// `draw_text_area`. If the markup is invalid, the main text falls back to the
/// literal string and the shadow is skipped, matching C dropping its shadow
/// layout. The shadow itself is stamped at the 7x7 offsets -3..=3 with a black
/// source whose alpha falls off as `1 - sqrt((i^2 + j^2) / 9)`.
#[allow(clippy::too_many_arguments)]
pub fn draw_text_area(
    cr: &Context,
    area: &AreaGeom,
    line1: Option<(&str, &FontSpec)>,
    line2: Option<(&str, &FontSpec)>,
    color: Color,
    padding_xlr: i32,
    padding_y: i32,
    border_h: i32,
    border_v: i32,
    posy1: i32,
    posy2: i32,
    align_center: bool,
    shadow: bool,
    scale: f64,
    markup: bool,
) {
    let inner = compute_inner_size(area, padding_xlr, padding_y, border_h, border_v);
    let inner_w = inner.width;
    let inner_h = inner.height;
    let alignment = if align_center {
        Alignment::Center
    } else {
        Alignment::Left
    };

    let _ = cr.save();
    cr.set_operator(Operator::Over);
    cr.new_path();
    cr.rectangle(
        0.0,
        0.0,
        f64::from(area.width.max(0)),
        f64::from(area.height.max(0)),
    );
    cr.clip();

    if area.width > 0 && area.height > 0 {
        let context = pangocairo::functions::create_context(cr);
        pangocairo::functions::context_set_resolution(&context, 96.0 * scale);

        let draw_line = |text: &str, font: &FontSpec, posy: i32| {
            let (main_layout, markup_ok) = configure_layout(
                &context,
                inner_w,
                inner_h,
                WrapMode::WordChar,
                EllipsizeMode::None,
                alignment,
                font,
                text,
                markup,
                false,
            );
            // C execplugin.c:544-563 keeps colors in the main layout and strips
            // only a separate shadow layout; a parse error drops the shadow.
            let shadow_layout = if shadow && markup && markup_ok {
                Some(
                    configure_layout(
                        &context,
                        inner_w,
                        inner_h,
                        WrapMode::WordChar,
                        EllipsizeMode::None,
                        alignment,
                        font,
                        text,
                        true,
                        true,
                    )
                    .0,
                )
            } else {
                None
            };

            let x = f64::from(area.width.saturating_sub(inner_w) / 2);
            let y = f64::from(posy);
            if shadow {
                if markup {
                    if let Some(layout) = &shadow_layout {
                        draw_shadow(cr, x, y, layout);
                    }
                } else {
                    // Plain text reuses the main layout, like C draw_text_area.
                    draw_shadow(cr, x, y, &main_layout);
                }
            }

            let (red, green, blue, alpha) = color.to_cairo();
            cr.set_source_rgba(red, green, blue, alpha);
            pangocairo::functions::update_layout(cr, &main_layout);
            cr.move_to(x, y);
            pangocairo::functions::show_layout(cr, &main_layout);
        };

        if let Some((text, font)) = line1
            && !text.is_empty()
        {
            draw_line(text, font, posy1);
        }
        if let Some((text, font)) = line2
            && !text.is_empty()
        {
            draw_line(text, font, posy2);
        }
    }

    // Cairo does not save paths across restore; discard whatever drawing left
    // so callers never see stale path data from this function either.
    cr.new_path();
    let _ = cr.restore();
}

/// Draws one line at an explicit area-local position, mirroring C
/// `draw_button`/`draw_text` from `button.c` and `util/common.c`.
///
/// Unlike [`draw_text_area`], this sets only the layout width (C never sets a
/// height for button text) and does not translate or clip; the caller has
/// already translated to the area origin and clipped. `width` is the measured
/// text width C stores in `ButtonFrontend::textw`; C adds
/// `TINT2_PANGO_SLACK` (0) before converting to Pango units. `shadow` stamps
/// the same layout behind the colored glyphs with `draw_shadow`.
///
/// The context's current path is discarded; operator, source and line width
/// are restored on return.
#[allow(clippy::too_many_arguments)]
pub fn draw_text_line(
    cr: &Context,
    text: &str,
    font: &FontSpec,
    x: i32,
    y: i32,
    width: i32,
    color: Color,
    align_center: bool,
    shadow: bool,
    scale: f64,
) {
    if text.is_empty() {
        return;
    }
    let _ = cr.save();
    cr.set_operator(Operator::Over);
    cr.new_path();

    let context = pangocairo::functions::create_context(cr);
    pangocairo::functions::context_set_resolution(&context, 96.0 * scale);
    let layout = Layout::new(&context);
    layout.set_width(width.max(0).saturating_mul(pango::SCALE));
    layout.set_wrap(WrapMode::WordChar);
    layout.set_ellipsize(EllipsizeMode::None);
    layout.set_alignment(if align_center {
        Alignment::Center
    } else {
        Alignment::Left
    });
    layout.set_font_description(Some(&font.description()));
    layout.set_text(text);
    pangocairo::functions::update_layout(cr, &layout);

    let draw_x = f64::from(x);
    let draw_y = f64::from(y);
    if shadow {
        draw_shadow(cr, draw_x, draw_y, &layout);
    }
    let (red, green, blue, alpha) = color.to_cairo();
    cr.set_source_rgba(red, green, blue, alpha);
    cr.move_to(draw_x, draw_y);
    pangocairo::functions::show_layout(cr, &layout);

    cr.new_path();
    let _ = cr.restore();
}

/// Draws one line at an explicit area-local position and layout size, porting
/// C `execplugin.c::create_execp_text_layout` plus `util/common.c::draw_text`.
///
/// Unlike [`draw_text_line`], the layout height is set (C `texth`) and markup
/// can be enabled. With both `markup` and `shadow`, a second layout with the
/// color attributes stripped is stamped behind the main one; invalid markup
/// falls back to the literal string and drops the shadow, like C. With
/// `shadow` and plain text, the main layout is stamped behind itself, matching
/// [`draw_text_area`]; executor callers additionally gate this to markup
/// because C `draw_execp` never shadows plain execp text. The caller has
/// already translated to the area origin and clipped.
#[allow(clippy::too_many_arguments)]
pub fn draw_text_at(
    cr: &Context,
    text: &str,
    font: &FontSpec,
    x: i32,
    y: i32,
    width: i32,
    height: i32,
    color: Color,
    align_center: bool,
    shadow: bool,
    scale: f64,
    markup: bool,
) {
    if text.is_empty() {
        return;
    }
    let _ = cr.save();
    cr.set_operator(Operator::Over);
    cr.new_path();

    let context = pangocairo::functions::create_context(cr);
    pangocairo::functions::context_set_resolution(&context, 96.0 * scale);
    let alignment = if align_center {
        Alignment::Center
    } else {
        Alignment::Left
    };
    let (layout, markup_ok) = configure_layout(
        &context,
        width,
        height,
        WrapMode::WordChar,
        EllipsizeMode::None,
        alignment,
        font,
        text,
        markup,
        false,
    );
    let shadow_layout = if shadow && markup && markup_ok {
        Some(
            configure_layout(
                &context,
                width,
                height,
                WrapMode::WordChar,
                EllipsizeMode::None,
                alignment,
                font,
                text,
                true,
                true,
            )
            .0,
        )
    } else {
        None
    };

    let draw_x = f64::from(x);
    let draw_y = f64::from(y);
    if shadow {
        if markup {
            if let Some(layout) = &shadow_layout {
                draw_shadow(cr, draw_x, draw_y, layout);
            }
        } else {
            draw_shadow(cr, draw_x, draw_y, &layout);
        }
    }

    let (red, green, blue, alpha) = color.to_cairo();
    cr.set_source_rgba(red, green, blue, alpha);
    pangocairo::functions::update_layout(cr, &layout);
    cr.move_to(draw_x, draw_y);
    pangocairo::functions::show_layout(cr, &layout);

    cr.new_path();
    let _ = cr.restore();
}

/// C `draw_shadow`: stamps `layout` at every offset in the 7x7 square around
/// `(x, y)` with a black source and the C radial alpha falloff.
fn draw_shadow(cr: &Context, x: f64, y: f64, layout: &Layout) {
    const SHADOW_SIZE: i32 = 3;
    const SHADOW_EDGE_ALPHA: f64 = 0.0;
    let radius_squared = f64::from(SHADOW_SIZE * SHADOW_SIZE);
    for i in -SHADOW_SIZE..=SHADOW_SIZE {
        for j in -SHADOW_SIZE..=SHADOW_SIZE {
            let distance_squared = f64::from(i * i + j * j);
            let alpha =
                1.0 - (1.0 - SHADOW_EDGE_ALPHA) * (distance_squared / radius_squared).sqrt();
            cr.set_source_rgba(0.0, 0.0, 0.0, alpha);
            pangocairo::functions::update_layout(cr, layout);
            cr.move_to(x + f64::from(i), y + f64::from(j));
            pangocairo::functions::show_layout(cr, layout);
        }
    }
}

/// C `area_compute_available_size`: the space text may occupy before the
/// area is resized.
///
/// Horizontal panels are limited by the panel width and the area's inner
/// height; vertical panels by the area's inner width and the panel height.
///
/// C oddity kept for parity (`util/area.c:907`): the horizontal height
/// subtracts the total **left/right** border width (`insets.border_h`), not the
/// top/bottom width. The vertical width uses the same left/right total.
///
/// Arithmetic saturates, so extreme padding/border values cannot overflow.
pub fn compute_available_size(
    orientation: Orientation,
    area: &AreaGeom,
    panel: TextSize,
    insets: TextInsets,
) -> TextSize {
    match orientation {
        Orientation::Horizontal => TextSize {
            width: panel.width,
            height: area
                .height
                .saturating_sub(insets.padding_y.saturating_mul(2))
                .saturating_sub(insets.border_h),
        },
        Orientation::Vertical => TextSize {
            width: area
                .width
                .saturating_sub(insets.padding_xlr.saturating_mul(2))
                .saturating_sub(insets.border_h),
            height: panel.height,
        },
    }
}

/// C `area_compute_text_geometry`: measures each non-empty line with wrap
/// `WordChar`, no ellipsis, center alignment and no markup.
///
/// Missing or empty lines contribute `(0, 0)`.
pub fn compute_text_geometry(
    metrics: &TextMetrics,
    line1: Option<(&str, &FontSpec)>,
    line2: Option<(&str, &FontSpec)>,
    available: TextSize,
    scale: f64,
) -> TextGeometry {
    let (line1_width, line1_height) = measure_line(metrics, line1, available, scale);
    let (line2_width, line2_height) = measure_line(metrics, line2, available, scale);
    TextGeometry {
        line1_width,
        line1_height,
        line2_width,
        line2_height,
    }
}

/// Measures one optional, possibly empty line for
/// [`compute_text_geometry`].
fn measure_line(
    metrics: &TextMetrics,
    line: Option<(&str, &FontSpec)>,
    available: TextSize,
    scale: f64,
) -> (i32, i32) {
    match line {
        Some((text, font)) if !text.is_empty() => {
            metrics.measure(font, text, available.width, available.height, false, scale)
        }
        _ => (0, 0),
    }
}

/// C `text_area_compute_desired_size`: horizontal panels want the widest line
/// plus horizontal padding/border; vertical panels want both line heights plus
/// vertical padding/border. Arithmetic saturates at the `i32` bounds.
pub fn compute_desired_size(
    orientation: Orientation,
    geometry: &TextGeometry,
    insets: TextInsets,
) -> i32 {
    match orientation {
        Orientation::Horizontal => geometry
            .line1_width
            .max(geometry.line2_width)
            .saturating_add(insets.padding_xlr.saturating_mul(2))
            .saturating_add(insets.border_h),
        Orientation::Vertical => geometry
            .line1_height
            .saturating_add(geometry.line2_height)
            .saturating_add(insets.padding_y.saturating_mul(2))
            .saturating_add(insets.border_v),
    }
}

/// C `resize_text_area`: computes the desired size, applies it with the C
/// horizontal shrink hysteresis, and returns the new size plus line offsets.
///
/// On horizontal panels a shrink is ignored when the difference is smaller
/// than 6 px, limiting resizes; grows and vertical resizes always apply. As in
/// C, `changed` is true whenever the desired size differs from the current
/// size, even if the hysteresis kept the old width. Line positions are
/// recomputed exactly in that case (C assigns them inside the
/// `new_size != current` branch), so a hysteresis-suppressed shrink reports
/// `changed = true`, the old width, and fresh positions. When the desired size
/// equals the current size, `changed` is false and both position fields are
/// `None`: the caller keeps its previous positions. Position arithmetic
/// saturates, so extreme area/inset values cannot overflow. A single line is
/// centered, and two lines are centered as a pair with line 2 directly below
/// line 1.
#[allow(clippy::too_many_arguments)]
pub fn resize_text_area(
    metrics: &TextMetrics,
    orientation: Orientation,
    area: &AreaGeom,
    panel: TextSize,
    insets: TextInsets,
    line1: Option<(&str, &FontSpec)>,
    line2: Option<(&str, &FontSpec)>,
    scale: f64,
) -> TextAreaResize {
    let available = compute_available_size(orientation, area, panel, insets);
    let geometry = compute_text_geometry(metrics, line1, line2, available, scale);
    let desired = compute_desired_size(orientation, &geometry, insets);

    let mut width = area.width;
    let mut height = area.height;
    let mut changed = false;
    match orientation {
        Orientation::Horizontal => {
            if desired != width {
                if !(desired < width && width.saturating_sub(desired) < 6) {
                    width = desired;
                }
                changed = true;
            }
        }
        Orientation::Vertical => {
            if desired != height {
                height = desired;
                changed = true;
            }
        }
    }

    let mut line1_posy = None;
    let mut line2_posy = None;
    if changed {
        let line1_offset = height.saturating_sub(geometry.line1_height) / 2;
        if line2.is_some() {
            let line1_centered = line1_offset.saturating_sub(geometry.line2_height / 2);
            line1_posy = Some(line1_centered);
            line2_posy = Some(line1_centered.saturating_add(geometry.line1_height));
        } else {
            line1_posy = Some(line1_offset);
        }
    }

    TextAreaResize {
        changed,
        width,
        height,
        line1_posy,
        line2_posy,
    }
}
