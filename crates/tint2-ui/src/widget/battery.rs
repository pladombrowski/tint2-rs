//! Battery widget measurement, line offsets and drawing, ported from
//! `tint2/src/battery/battery.c` and the `util/area.c` text-area helpers.
//!
//! The app runtime owns sysfs state, formatting and the blink machine; this
//! per-panel widget only stores the formatted lines, fonts, color and the
//! computed line positions. Measurement and drawing reuse the Task 13 helpers,
//! so the C quirks (available height subtracts the left/right border width;
//! 6 px horizontal shrink hysteresis) are preserved.

use cairo::Context;
use tint2_config::{Background, BatteryConfig, Color, default_font_minus_one_point};
use tint2_render::{
    AreaGeom, FontSpec, Orientation, TextAreaResize, TextGeometry, TextInsets, TextMetrics,
    TextSize, compute_available_size, compute_desired_size, compute_text_geometry, draw_text_area,
    resize_text_area,
};

use crate::area::{Area, AreaId, AreaTree, SizeMode};
use crate::layout::{BorderWidths, LayoutCtx, ResizeOutcome};

/// Display state copied from the app battery runtime for one panel.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BatteryView {
    /// Formatted `bat1_format` line.
    pub line1: String,
    /// Formatted `bat2_format` line; ignored when the config has no line 2.
    pub line2: String,
    /// C `battery_os_tooltip` text (empty when `battery_tooltip = 0`).
    pub tooltip: String,
    /// C `battery_found && percentage < battery_hide`.
    pub visible: bool,
    /// C `battery_warn && battery_warn_red`.
    pub warn_red: bool,
}

/// One panel's battery state, mirroring C `Battery` plus the configured
/// strings.
#[derive(Clone, Debug)]
pub struct BatteryWidget {
    pub area_id: AreaId,
    pub font1: FontSpec,
    pub font2: FontSpec,
    pub color: Color,
    pub bat1_posy: i32,
    pub bat2_posy: i32,
    pub buf_bat_line1: String,
    pub buf_bat_line2: String,
    pub tooltip_text: String,
    /// `bat2_format`; its presence is C's `line2 != NULL` test.
    pub line2_format: Option<String>,
    /// Red warning overlay for the current blink tick.
    pub warn_red: bool,
    pub padding_xlr: i32,
    pub padding_y: i32,
    pub border_h: i32,
    pub border_v: i32,
}

impl BatteryWidget {
    /// Builds the widget from the finalized battery config.
    ///
    /// `backgrounds` supplies the border widths of `battery_background_id`; an
    /// out-of-range id falls back to background 0, matching C.
    pub fn new(config: &BatteryConfig, backgrounds: &[Background], area_id: AreaId) -> Self {
        let default_font = default_font_minus_one_point();
        let font1 = FontSpec::parse(config.bat1_font.as_deref().unwrap_or(&default_font));
        let font2 = FontSpec::parse(config.bat2_font.as_deref().unwrap_or(&default_font));
        let borders = backgrounds
            .get(config.background)
            .or_else(|| backgrounds.first())
            .map(BorderWidths::from_background)
            .unwrap_or_default();
        Self {
            area_id,
            font1,
            font2,
            color: config.font_color,
            bat1_posy: 0,
            bat2_posy: 0,
            buf_bat_line1: String::new(),
            buf_bat_line2: String::new(),
            tooltip_text: String::new(),
            line2_format: config.bat2_format.clone(),
            warn_red: false,
            padding_xlr: config.padding_xlr,
            padding_y: config.padding_y,
            border_h: borders.left_right(),
            border_v: borders.top_bottom(),
        }
    }

    /// Whether `bat2_format` is configured. This is C's `line2 != NULL` test,
    /// not "the formatted line is non-empty".
    pub fn has_line2(&self) -> bool {
        self.line2_format.is_some()
    }

    /// Copies a runtime snapshot. Returns true when a drawn line changed and
    /// the area must be measured again; tooltip and warning changes never
    /// affect layout.
    pub fn apply(&mut self, view: &BatteryView) -> bool {
        let mut text_changed = false;
        if self.buf_bat_line1 != view.line1 {
            self.buf_bat_line1.clone_from(&view.line1);
            text_changed = true;
        }
        if self.has_line2() {
            if self.buf_bat_line2 != view.line2 {
                self.buf_bat_line2.clone_from(&view.line2);
                text_changed = true;
            }
        } else if !self.buf_bat_line2.is_empty() {
            self.buf_bat_line2.clear();
            text_changed = true;
        }
        self.tooltip_text.clone_from(&view.tooltip);
        self.warn_red = view.warn_red;
        text_changed
    }

    /// Formatted line 1.
    pub fn line1(&self) -> &str {
        &self.buf_bat_line1
    }

    /// Formatted line 2, empty when `bat2_format` is unset.
    pub fn line2(&self) -> &str {
        &self.buf_bat_line2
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
        let line1 = Some((self.buf_bat_line1.as_str(), &self.font1));
        let line2 = self
            .has_line2()
            .then_some((self.buf_bat_line2.as_str(), &self.font2));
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

impl BatteryWidget {
    /// C `battery_compute_desired_size` for the layout dispatcher.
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

    /// C `resize_battery` / `resize_text_area`.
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

    /// Recomputes the line offsets from the final area height, like
    /// [`crate::widget::ClockWidget::update_positions`].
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
            self.bat1_posy = line1_posy;
            if let Some(line2_posy) = result.line2_posy {
                self.bat2_posy = line2_posy;
            }
            return;
        }

        let available =
            compute_available_size(orientation(horizontal), &area, panel, self.insets());
        let geometry = compute_text_geometry(metrics, line1, line2, available, scale);
        self.apply_default_positions(&geometry, area.height);
    }

    fn apply_default_positions(&mut self, geometry: &TextGeometry, height: i32) {
        let mut line1_posy = (height - geometry.line1_height) / 2;
        if self.has_line2() {
            line1_posy -= geometry.line2_height / 2;
            self.bat2_posy = line1_posy + geometry.line1_height;
        }
        self.bat1_posy = line1_posy;
    }

    /// C `draw_battery`: centered single-color text, then the red warning fill.
    ///
    /// Coordinates are area-local; the panel renderer has already translated
    /// the cairo context to the battery area origin.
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
            self.bat1_posy,
            self.bat2_posy,
            true,
            font_shadow,
            scale,
            false,
        );
        if self.warn_red {
            // C fills the whole area over the text with solid red.
            let _ = cr.save();
            cr.set_source_rgba(1.0, 0.0, 0.0, 1.0);
            cr.set_line_width(0.0);
            cr.new_path();
            cr.rectangle(
                0.0,
                0.0,
                f64::from(area.width.max(0)),
                f64::from(area.height.max(0)),
            );
            let _ = cr.fill();
            let _ = cr.restore();
        }
    }
}

/// C `full_width_area_is_under_mouse` for the battery area.
///
/// C assigns `battery->area._is_under_mouse = full_width_area_is_under_mouse`,
/// so both the normal and explicit full-width hit tests ignore the cross axis.
pub(crate) fn is_under_mouse(
    tree: &AreaTree,
    id: AreaId,
    x: i32,
    y: i32,
    ctx: &LayoutCtx<'_>,
    _full_width: bool,
) -> Option<bool> {
    let area = &tree[id];
    if !area.on_screen {
        return Some(false);
    }
    Some(if ctx.horizontal {
        x >= area.x && x <= area.x + area.width
    } else {
        y >= area.y && y <= area.y + area.height
    })
}

/// C `battery_compute_desired_size` for the layout dispatcher.
pub(crate) fn desired_size(tree: &AreaTree, id: AreaId, ctx: &LayoutCtx<'_>) -> i32 {
    let area = &tree[id];
    let (Some(widgets), Some(battery)) = (ctx.widgets, ctx.battery) else {
        return area.desired;
    };
    if battery.area_id != id {
        return area.desired;
    }
    battery.desired_size(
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

/// C `resize_battery` for the layout dispatcher.
pub(crate) fn resize(tree: &mut AreaTree, id: AreaId, ctx: &LayoutCtx<'_>) -> ResizeOutcome {
    if tree[id].size_mode != SizeMode::Fixed {
        return ResizeOutcome::Unchanged;
    }
    let (Some(widgets), Some(battery)) = (ctx.widgets, ctx.battery) else {
        return crate::widget::resize_to_desired(tree, id, ctx);
    };
    if battery.area_id != id {
        return crate::widget::resize_to_desired(tree, id, ctx);
    }

    let area = &tree[id];
    let mut geometry = AreaGeom::new(area.x, area.y, area.width, area.height);
    battery.resize(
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
