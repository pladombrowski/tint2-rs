//! Clock measurement, text update and drawing, ported from
//! `tint2/src/clock/clock.c` and the `util/area.c` text-area helpers.
//!
//! The widget owns the formatted line strings, fonts and line offsets C keeps
//! in file-scope globals and `Clock`. Measurement and drawing are unchanged
//! Task 13 helpers, so the C quirks (available height subtracts the
//! left/right border width; 6 px horizontal shrink hysteresis) are preserved.

use cairo::Context;
use tint2_config::{Background, ClockConfig, default_font_bold, default_font_minus_one_point};
use tint2_core::timefmt::{format_time, format_time_tooltip};
use tint2_render::{
    AreaGeom, FontSpec, Orientation, TextAreaResize, TextGeometry, TextInsets, TextMetrics,
    TextSize, compute_available_size, compute_desired_size, compute_text_geometry, draw_text_area,
    resize_text_area,
};

use crate::area::{Area, AreaId, AreaTree, SizeMode};
use crate::layout::{BorderWidths, LayoutCtx, ResizeOutcome};

/// One panel's clock state, mirroring C `Clock` plus the configured strings.
///
/// `area_id` is the area this widget draws; C appends the same `C` area again
/// when `panel_items` repeats `C`, so the id is stable per panel. Fonts are
/// already materialized from `time1_font`/`time2_font`, with C's defaults
/// (line 1 bold, line 2 one point smaller) applied when finalize left them
/// unset.
#[derive(Clone, Debug)]
pub struct ClockWidget {
    pub area_id: AreaId,
    pub font1: FontSpec,
    pub font2: FontSpec,
    pub color: tint2_config::Color,
    pub time1_posy: i32,
    pub time2_posy: i32,
    pub buf_time: String,
    pub buf_date: String,
    pub tooltip_text: String,
    /// `time1_format`; its presence is what makes the clock visible.
    pub time1_format: String,
    pub time1_timezone: Option<String>,
    pub time2_format: Option<String>,
    pub time2_timezone: Option<String>,
    pub tooltip_format: Option<String>,
    pub tooltip_timezone: Option<String>,
    pub padding_xlr: i32,
    pub padding_y: i32,
    pub border_h: i32,
    pub border_v: i32,
}

impl ClockWidget {
    /// Builds the widget from the finalized clock config.
    ///
    /// `backgrounds` supplies the border widths of `clock_background_id`. An
    /// out-of-range id falls back to background 0, matching C; zero borders
    /// are used only when the background list itself is empty.
    pub fn new(cfg: &ClockConfig, backgrounds: &[Background], area_id: AreaId) -> Self {
        let default1 = default_font_bold();
        let default2 = default_font_minus_one_point();
        let font1 = FontSpec::parse(cfg.time1_font.as_deref().unwrap_or(&default1));
        let font2 = FontSpec::parse(cfg.time2_font.as_deref().unwrap_or(&default2));
        let borders = backgrounds
            .get(cfg.background)
            // C falls back to background 0 when the configured id is out of
            // range, so an invalid id still inherits bg0's borders.
            .or_else(|| backgrounds.first())
            .map(BorderWidths::from_background)
            .unwrap_or_default();
        Self {
            area_id,
            font1,
            font2,
            color: cfg.font_color,
            time1_posy: 0,
            time2_posy: 0,
            buf_time: String::new(),
            buf_date: String::new(),
            tooltip_text: String::new(),
            time1_format: cfg.time1_format.clone().unwrap_or_default(),
            time1_timezone: cfg.time1_timezone.clone(),
            time2_format: cfg.time2_format.clone(),
            time2_timezone: cfg.time2_timezone.clone(),
            tooltip_format: cfg.tooltip_format.clone(),
            tooltip_timezone: cfg.tooltip_timezone.clone(),
            padding_xlr: cfg.padding_xlr,
            padding_y: cfg.padding_y,
            border_h: borders.left_right(),
            border_v: borders.top_bottom(),
        }
    }

    /// True when `time1_format` is configured, C `init_clock_panel`'s
    /// visibility condition.
    pub fn is_visible(&self) -> bool {
        !self.time1_format.is_empty()
    }

    /// Formats line 1, optional line 2 and the tooltip for `epoch`.
    ///
    /// Returns true only when line 1 or line 2 changed; C `update_clocks`
    /// compares just `buf_time`/`buf_date` and only then marks the area
    /// `resize_needed` and redraws. The tooltip is refreshed here for Task 23
    /// but does not dirty the panel: C formats it on hover.
    pub fn update(&mut self, epoch: i64) -> bool {
        let mut changed = false;

        let line1 = format_time(epoch, &self.time1_format, self.time1_timezone.as_deref());
        changed |= line1 != self.buf_time;
        self.buf_time = line1;

        if let Some(format) = self.time2_format.as_deref() {
            let line2 = format_time(epoch, format, self.time2_timezone.as_deref());
            changed |= line2 != self.buf_date;
            self.buf_date = line2;
        } else if !self.buf_date.is_empty() {
            self.buf_date.clear();
            changed = true;
        }

        // Tooltip-only changes must not affect layout or redraw scheduling.
        if let Some(format) = self.tooltip_format.as_deref() {
            self.tooltip_text =
                format_time_tooltip(epoch, format, self.tooltip_timezone.as_deref());
        }

        changed
    }

    /// Whether `time2_format` is configured; this is C's `line2 != NULL` test,
    /// not "the formatted date is non-empty".
    pub fn has_line2(&self) -> bool {
        self.time2_format.is_some()
    }

    /// Formatted line 1 (the time string).
    pub fn line1(&self) -> &str {
        &self.buf_time
    }

    /// Formatted line 2 (the date string), empty when `time2_format` is unset.
    pub fn line2(&self) -> &str {
        &self.buf_date
    }

    fn insets(&self) -> TextInsets {
        TextInsets {
            padding_xlr: self.padding_xlr,
            padding_y: self.padding_y,
            border_h: self.border_h,
            border_v: self.border_v,
        }
    }

    fn lines(&self) -> (TextLine<'_>, TextLine<'_>) {
        let line1 = Some((self.buf_time.as_str(), &self.font1));
        let line2 = self
            .time2_format
            .as_ref()
            .map(|_| (self.buf_date.as_str(), &self.font2));
        (line1, line2)
    }
}

fn orientation(horizontal: bool) -> Orientation {
    if horizontal {
        Orientation::Horizontal
    } else {
        Orientation::Vertical
    }
}

/// One optional `(text, font)` line passed to the text-area helpers.
type TextLine<'a> = Option<(&'a str, &'a FontSpec)>;

impl ClockWidget {
    /// C `clock_compute_desired_size`: the panel main-axis size the clock asks
    /// for, measured against the current panel and clock geometry.
    pub fn desired_size(
        &self,
        horizontal: bool,
        area: AreaGeom,
        panel: TextSize,
        metrics: &TextMetrics,
        scale: f64,
    ) -> i32 {
        let orientation = orientation(horizontal);
        let insets = self.insets();
        let available = compute_available_size(orientation, &area, panel, insets);
        let (line1, line2) = self.lines();
        let geometry = compute_text_geometry(metrics, line1, line2, available, scale);
        compute_desired_size(orientation, &geometry, insets)
    }

    /// C `resize_clock` / `resize_text_area`: resizes the main axis, applies
    /// the 6 px horizontal shrink hysteresis and returns the line offsets C
    /// stores in `time1_posy`/`time2_posy`.
    pub fn resize(
        &self,
        horizontal: bool,
        area: &mut AreaGeom,
        panel: TextSize,
        metrics: &TextMetrics,
        scale: f64,
    ) -> TextAreaResize {
        let (line1, line2) = self.lines();
        let result = resize_text_area(
            metrics,
            orientation(horizontal),
            area,
            panel,
            self.insets(),
            line1,
            line2,
            scale,
        );
        area.width = result.width;
        area.height = result.height;
        result
    }

    /// Recomputes the stored line offsets from the final area height.
    ///
    /// Uses [`resize_text_area`] first (so a changed desired size recomputes
    /// positions exactly like C) and falls back to the same formula when that
    /// helper reports no change and therefore returns `None`: the layout pass
    /// already applied the resized main-axis size, so the offsets must still be
    /// initialized before the first draw.
    pub fn update_positions(
        &mut self,
        horizontal: bool,
        area: AreaGeom,
        panel: TextSize,
        metrics: &TextMetrics,
        scale: f64,
    ) {
        let (line1, line2) = self.lines();
        let result = resize_text_area(
            metrics,
            orientation(horizontal),
            &area,
            panel,
            self.insets(),
            line1,
            line2,
            scale,
        );
        if let Some(line1_posy) = result.line1_posy {
            self.time1_posy = line1_posy;
            if let Some(line2_posy) = result.line2_posy {
                self.time2_posy = line2_posy;
            }
            return;
        }

        let insets = self.insets();
        let available = compute_available_size(orientation(horizontal), &area, panel, insets);
        let geometry = compute_text_geometry(metrics, line1, line2, available, scale);
        self.apply_default_positions(&geometry, area.height);
    }

    fn apply_default_positions(&mut self, geometry: &TextGeometry, height: i32) {
        let mut line1_posy = (height - geometry.line1_height) / 2;
        if self.has_line2() {
            line1_posy -= geometry.line2_height / 2;
            self.time2_posy = line1_posy + geometry.line1_height;
        }
        self.time1_posy = line1_posy;
    }

    /// C `draw_clock`: centered single-color text at the stored offsets.
    ///
    /// Coordinates are area-local; the panel renderer has already translated
    /// the cairo context to the clock area origin.
    pub fn draw(&self, cr: &Context, area: &Area, font_shadow: bool, scale: f64) {
        let geometry = AreaGeom::new(0, 0, area.width, area.height);
        let (line1, line2) = self.lines();
        draw_text_area(
            cr,
            &geometry,
            line1,
            line2,
            self.color,
            self.padding_xlr,
            self.padding_y,
            self.border_h,
            self.border_v,
            self.time1_posy,
            self.time2_posy,
            true,
            font_shadow,
            scale,
            false,
        );
    }
}

/// C `clock_compute_desired_size` for the layout dispatcher.
pub(crate) fn desired_size(tree: &AreaTree, id: AreaId, ctx: &LayoutCtx<'_>) -> i32 {
    let area = &tree[id];
    let (Some(widgets), Some(clock)) = (ctx.widgets, ctx.clock) else {
        return area.desired;
    };
    if clock.area_id != id {
        return area.desired;
    }
    clock.desired_size(
        ctx.horizontal,
        AreaGeom::new(area.x, area.y, area.width, area.height),
        TextSize {
            width: widgets.panel_width,
            height: widgets.panel_height,
        },
        widgets.metrics,
        widgets.scale,
    )
}

/// C `resize_clock` for the layout dispatcher.
pub(crate) fn resize(tree: &mut AreaTree, id: AreaId, ctx: &LayoutCtx<'_>) -> ResizeOutcome {
    if tree[id].size_mode != SizeMode::Fixed {
        return ResizeOutcome::Unchanged;
    }
    let (Some(widgets), Some(clock)) = (ctx.widgets, ctx.clock) else {
        return crate::widget::resize_to_desired(tree, id, ctx);
    };
    if clock.area_id != id {
        return crate::widget::resize_to_desired(tree, id, ctx);
    }

    let area = &tree[id];
    let mut geometry = AreaGeom::new(area.x, area.y, area.width, area.height);
    clock.resize(
        ctx.horizontal,
        &mut geometry,
        TextSize {
            width: widgets.panel_width,
            height: widgets.panel_height,
        },
        widgets.metrics,
        widgets.scale,
    );

    let area = &mut tree[id];
    let changed = area.width != geometry.width || area.height != geometry.height;
    area.width = geometry.width;
    area.height = geometry.height;
    if changed {
        ResizeOutcome::Changed
    } else {
        ResizeOutcome::Unchanged
    }
}
