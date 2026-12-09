//! Executor widget measurement, drawing and per-panel state, ported from
//! `tint2/src/execplugin/execplugin.c`.
//!
//! C keeps one `ExecpBackend` per configured executor shared by every panel
//! and one `Execp` frontend per panel. The process/output state lives in
//! `tint2-app` ([`crate::ExecpView`] is its display snapshot); this module
//! owns the frontend: configured font/colors, the loaded icon and the computed
//! icon/text rectangles C stores in `ExecpFrontend`.
//!
//! Tooltip text is not duplicated on the frontend. The Task 23 tooltip window
//! must call `tint2_app::runtime::execp::tooltip_for`: it owns the timing text
//! and applies the C user/stderr precedence against live process state.

use std::sync::Arc;

use cairo::Context;
use tint2_config::{Background, Color, DEFAULT_FONT, ExecpConfig};
use tint2_render::{FontSpec, IconImage, ImlibAlpha, TextMetrics};

use crate::area::{Area, AreaId, AreaTree, SizeMode};
use crate::layout::{BorderWidths, LayoutCtx, ResizeOutcome};

use super::button::draw_icon;

/// Display state copied from one app `ExecpRuntime` for one panel.
///
/// `on_screen` is the frontend's monitor filter: C creates a hidden dummy
/// frontend on panels not selected by `execp_monitor`. A hidden view still
/// carries text/icon so the state stays available when the monitor filter
/// allows it; only the area visibility changes.
#[derive(Clone, Debug, Default)]
pub struct ExecpView {
    /// Index into `Config::execps` / the application's runtime vector.
    pub config_index: usize,
    /// This panel shows the executor (`execp_monitor` matched).
    pub on_screen: bool,
    pub text: String,
    /// Natural icon shared by every panel; the frontend scales it.
    pub icon: Option<Arc<IconImage>>,
    pub icon_path: Option<String>,
}

/// C `ExecpFrontend` icon/text rectangles inside the area.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ExecpLayout {
    pub icon_x: i32,
    pub icon_y: i32,
    pub icon_w: i32,
    pub icon_h: i32,
    pub text_x: i32,
    pub text_y: i32,
    pub text_w: i32,
    pub text_h: i32,
}

/// One panel's executor frontend: configured appearance plus display state.
#[derive(Clone, Debug)]
pub struct ExecpWidget {
    pub area_id: AreaId,
    pub config_index: usize,
    pub text: String,
    /// Loaded icon, already scaled to the configured `icon_w`/`icon_h`.
    pub icon: Option<IconImage>,
    /// Natural image the scaled `icon` was produced from (Arc identity cache).
    icon_source: Option<Arc<IconImage>>,
    /// Requested `(icon_w, icon_h)` used for the cached scaled image.
    icon_request: (i32, i32),
    /// Counts `scaled_icon` calls in unit tests (Arc cache regression).
    #[cfg(test)]
    icon_rescales: usize,
    pub icon_path: Option<String>,
    pub markup: bool,
    pub centered: bool,
    pub font: FontSpec,
    pub color: Color,
    pub has_icon: bool,
    pub border_left: i32,
    pub border_h: i32,
    pub border_v: i32,
    /// Last computed C `ExecpFrontend` rectangles.
    pub layout: ExecpLayout,
}

/// Result of C `execp_compute_icon_text_geometry`.
struct Measured {
    horiz_padding: i32,
    interior_padding: i32,
    icon_w: i32,
    icon_h: i32,
    text_next_line: bool,
    text_w: i32,
    text_h: i32,
    new_size: i32,
    /// C `resized`: the desired size differed, even when the horizontal 6 px
    /// hysteresis kept the current width.
    resized: bool,
}

fn padding(area: &Area, scale: f64, horizontal: bool) -> (i32, i32, i32) {
    let horiz = if horizontal {
        area.padding_xlr
    } else {
        area.padding_y
    };
    let vert = if horizontal {
        area.padding_y
    } else {
        area.padding_xlr
    };
    (
        (f64::from(horiz) * scale) as i32,
        (f64::from(vert) * scale) as i32,
        (f64::from(area.padding_x) * scale) as i32,
    )
}

/// C `execp_compute_icon_text_geometry`.
#[allow(clippy::too_many_arguments)]
fn measure(
    widget: &ExecpWidget,
    area: &Area,
    horizontal: bool,
    panel_width: i32,
    panel_height: i32,
    metrics: &TextMetrics,
    scale: f64,
) -> Measured {
    let (horiz_padding, vert_padding, interior_padding) = padding(area, scale, horizontal);
    let (icon_w, icon_h) = match (&widget.icon, widget.has_icon) {
        (Some(icon), true) => (icon.width.max(0), icon.height.max(0)),
        _ => (0, 0),
    };

    let text_next_line = !horizontal && icon_w > area.width / 2;
    let (available_w, available_h) = if horizontal {
        // C quirk kept: the available height subtracts the left/right border
        // width, not the top/bottom one.
        (
            panel_width,
            area.height - 2 * vert_padding - widget.border_h,
        )
    } else {
        let available_w = if !text_next_line {
            area.width
                - icon_w
                - if icon_w != 0 { interior_padding } else { 0 }
                - 2 * horiz_padding
                - widget.border_h
        } else {
            area.width - 2 * horiz_padding - widget.border_h
        };
        (available_w, panel_height)
    };
    // C measures even an empty string; Pango reports its line height. The
    // early (0, 0) return of `TextMetrics::measure` exists for the text-area
    // widgets, so execp asks for the empty line height explicitly.
    let (text_w, text_h) = if widget.text.is_empty() {
        (0, metrics.measure_empty_height(&widget.font, scale))
    } else {
        metrics.measure(
            &widget.font,
            &widget.text,
            available_w,
            available_h,
            widget.markup,
            scale,
        )
    };

    let mut new_size = if horizontal {
        let mut size = text_w;
        if icon_w != 0 {
            size += interior_padding + icon_w;
        }
        size + 2 * horiz_padding + widget.border_h
    } else if !text_next_line {
        (text_h + 2 * vert_padding + widget.border_v)
            .max(icon_h + 2 * vert_padding + widget.border_v)
    } else if !widget.text.is_empty() {
        icon_h + interior_padding + text_h + 2 * vert_padding + widget.border_v
    } else {
        icon_h + 2 * vert_padding + widget.border_v
    };

    let resized = if horizontal {
        if new_size < area.width && (area.width - new_size).abs() < 6 {
            // Limit the number of resizes, like C.
            new_size = area.width;
            true
        } else {
            new_size != area.width
        }
    } else {
        new_size != area.height
    };

    Measured {
        horiz_padding,
        interior_padding,
        icon_w,
        icon_h,
        text_next_line,
        text_w,
        text_h,
        new_size,
        resized,
    }
}

/// C `execp_compute_desired_size` for the layout dispatcher.
pub(crate) fn desired_size(tree: &AreaTree, id: AreaId, ctx: &LayoutCtx<'_>) -> i32 {
    let area = &tree[id];
    let (Some(widgets), Some(widget)) = (ctx.widgets, find_widget(ctx, id)) else {
        return area.desired;
    };
    measure(
        widget,
        area,
        ctx.horizontal,
        widgets.panel_width,
        widgets.panel_height,
        widgets.metrics,
        widgets.scale,
    )
    .new_size
}

/// C `resize_execp`.
pub(crate) fn resize(tree: &mut AreaTree, id: AreaId, ctx: &LayoutCtx<'_>) -> ResizeOutcome {
    if tree[id].size_mode != SizeMode::Fixed {
        return ResizeOutcome::Unchanged;
    }
    let (Some(widgets), Some(widget)) = (ctx.widgets, find_widget(ctx, id)) else {
        return crate::widget::resize_to_desired(tree, id, ctx);
    };
    let measured = measure(
        widget,
        &tree[id],
        ctx.horizontal,
        widgets.panel_width,
        widgets.panel_height,
        widgets.metrics,
        widgets.scale,
    );
    let area = &mut tree[id];
    if ctx.horizontal {
        area.width = measured.new_size;
    } else {
        area.height = measured.new_size;
    }
    if measured.resized {
        ResizeOutcome::Changed
    } else {
        ResizeOutcome::Unchanged
    }
}

fn find_widget<'a>(ctx: &LayoutCtx<'a>, id: AreaId) -> Option<&'a ExecpWidget> {
    ctx.execps.iter().find(|widget| widget.area_id == id)
}

/// C `draw_execp`: background already drawn by the panel renderer, icon first,
/// then text at the stored `ExecpFrontend` positions.
pub(crate) fn draw(cr: &Context, widget: &ExecpWidget, font_shadow: bool, scale: f64) {
    if let Some(icon) = widget.icon.as_ref().filter(|_| widget.has_icon) {
        draw_icon(cr, icon, widget.layout.icon_x, widget.layout.icon_y);
    }
    tint2_render::draw_text_at(
        cr,
        &widget.text,
        &widget.font,
        widget.layout.text_x,
        widget.layout.text_y,
        widget.layout.text_w,
        widget.layout.text_h,
        widget.color,
        widget.centered,
        // C builds the shadow layout only inside the `has_markup` branch.
        font_shadow && widget.markup,
        scale,
        widget.markup,
    );
}

/// C `reload_icon` scaling rules: fit to `icon_w`/`icon_h` when set, keeping
/// the aspect ratio when only one dimension is configured, minimum 1 px.
fn scaled_icon(icon: &IconImage, request_w: i32, request_h: i32) -> IconImage {
    let mut width = icon.width;
    let mut height = icon.height;
    if width > 0 && height > 0 {
        if request_w != 0 {
            if request_h == 0 {
                height = (0.5 + f64::from(height) * f64::from(request_w) / f64::from(width)) as i32;
                width = request_w;
            } else {
                width = request_w;
                height = request_h;
            }
        } else if request_h != 0 {
            width = (0.5 + f64::from(width) * f64::from(request_h) / f64::from(height)) as i32;
            height = request_h;
        }
        width = width.max(1);
        height = height.max(1);
    }
    if width == icon.width && height == icon.height {
        icon.clone()
    } else {
        // C `execp_update_icon` scales the `load_image` result directly, so the
        // Imlib2 source alpha flag follows the loaded file.
        icon.scaled_imlib(width, height, ImlibAlpha::Auto)
    }
}

fn borders(backgrounds: &[Background], background: usize) -> BorderWidths {
    backgrounds
        .get(background)
        .or_else(|| backgrounds.first())
        .map(BorderWidths::from_background)
        .unwrap_or_default()
}

impl ExecpWidget {
    /// Builds the per-panel frontend for `config[config_index]`.
    pub fn new(
        config_index: usize,
        config: &ExecpConfig,
        backgrounds: &[Background],
        area_id: AreaId,
    ) -> Self {
        let borders = borders(backgrounds, config.background);
        Self {
            area_id,
            config_index,
            text: String::new(),
            icon: None,
            icon_source: None,
            icon_request: (0, 0),
            #[cfg(test)]
            icon_rescales: 0,
            icon_path: None,
            markup: config.has_markup,
            centered: config.centered,
            font: FontSpec::parse(config.font.as_deref().unwrap_or(DEFAULT_FONT)),
            color: config.font_color,
            has_icon: config.has_icon,
            border_left: borders.left,
            border_h: borders.left_right(),
            border_v: borders.top_bottom(),
            layout: ExecpLayout::default(),
        }
    }

    /// Copies a display snapshot and the mutable appearance fields.
    ///
    /// Returns true when text, icon, font or an appearance value changed and
    /// the area needs a relayout/repaint. Padding is written into `area`
    /// (the layout's single source of truth) rather than duplicated on the
    /// widget. Border widths are not refreshed here: `execp_background_id` is
    /// immutable for a running panel, and a background change requires a
    /// panel rebuild (matching C, where the background is resolved during
    /// init).
    pub fn apply(&mut self, config: &ExecpConfig, area: &mut Area, view: &ExecpView) -> bool {
        let mut changed = false;
        if self.text != view.text {
            self.text.clone_from(&view.text);
            changed = true;
        }
        if self.icon_path != view.icon_path {
            self.icon_path.clone_from(&view.icon_path);
            changed = true;
        }

        let request = (config.icon_w, config.icon_h);
        let source = view.icon.as_ref().filter(|_| config.has_icon).cloned();
        let source_changed = match (&source, &self.icon_source) {
            (Some(new), Some(old)) => !Arc::ptr_eq(new, old),
            (None, None) => false,
            _ => true,
        };
        if source_changed || request != self.icon_request || self.has_icon != config.has_icon {
            // Arc identity avoids cloning/rescaling the same shared image on
            // every sync; a cache_icon=0 re-read produces a new Arc even when
            // the path is unchanged, so changed pixels are still detected.
            let icon = source
                .as_deref()
                .map(|icon| scaled_icon(icon, request.0, request.1));
            #[cfg(test)]
            if source.is_some() {
                self.icon_rescales += 1;
            }
            if icon != self.icon {
                self.icon = icon;
                changed = true;
            }
            self.icon_source = source;
            self.icon_request = request;
        }
        self.has_icon = config.has_icon;

        let font = FontSpec::parse(config.font.as_deref().unwrap_or(DEFAULT_FONT));
        if self.font != font {
            self.font = font;
            changed = true;
        }
        if self.markup != config.has_markup {
            self.markup = config.has_markup;
            changed = true;
        }
        if self.centered != config.centered {
            self.centered = config.centered;
            changed = true;
        }
        if self.color != config.font_color {
            self.color = config.font_color;
            changed = true;
        }
        // The area owns padding so measurement/drawing cannot diverge from a
        // duplicate copy. Configs are normally immutable, but syncing here
        // keeps a test/mutated config correct as well.
        if area.padding_xlr != config.padding_xlr
            || area.padding_y != config.padding_y
            || area.padding_x != config.padding_x
        {
            area.padding_xlr = config.padding_xlr;
            area.padding_y = config.padding_y;
            area.padding_x = config.padding_x;
            changed = true;
        }
        changed
    }

    /// C `execp_update_post_read`'s visibility test: an empty executor with no
    /// icon is hidden.
    pub fn has_display(&self) -> bool {
        !self.text.is_empty() || self.icon.is_some()
    }

    /// Recomputes the icon/text rectangles from the final area geometry, C
    /// `resize_execp`'s position block. The panel runtime calls this after
    /// every layout (the pure resize pass cannot mutate widget state through
    /// the shared [`LayoutCtx`]).
    pub fn refresh_layout(
        &mut self,
        area: &Area,
        panel_width: i32,
        panel_height: i32,
        metrics: &TextMetrics,
        scale: f64,
        horizontal: bool,
    ) {
        let measured = measure(
            self,
            area,
            horizontal,
            panel_width,
            panel_height,
            metrics,
            scale,
        );
        let mut layout = ExecpLayout {
            icon_w: measured.icon_w,
            icon_h: measured.icon_h,
            text_w: measured.text_w,
            text_h: measured.text_h,
            ..ExecpLayout::default()
        };

        if self.centered {
            if measured.icon_w != 0 {
                if !measured.text_next_line {
                    layout.icon_y = (area.height - measured.icon_h) / 2;
                    layout.icon_x = (area.width
                        - measured.text_w
                        - measured.interior_padding
                        - measured.icon_w)
                        / 2;
                    layout.text_y = (area.height - measured.text_h) / 2;
                    layout.text_x = layout.icon_x + measured.icon_w + measured.interior_padding;
                } else if !self.text.is_empty() {
                    layout.icon_y = (area.height
                        - measured.icon_h
                        - measured.interior_padding
                        - measured.text_h)
                        / 2;
                    layout.icon_x = (area.width - measured.icon_w) / 2;
                    layout.text_y = layout.icon_y + measured.icon_h + measured.interior_padding;
                    layout.text_x = (area.width - measured.text_w) / 2;
                } else {
                    layout.icon_y = (area.height - measured.icon_h) / 2;
                    layout.icon_x = (area.width - measured.icon_w) / 2;
                    layout.text_y = layout.icon_y + measured.icon_h + measured.interior_padding;
                    layout.text_x = (area.width - measured.text_w) / 2;
                }
            } else {
                layout.text_y = (area.height - measured.text_h) / 2;
                layout.text_x = (area.width - measured.text_w) / 2;
            }
        } else if measured.icon_w != 0 {
            if !measured.text_next_line {
                layout.icon_y = (area.height - measured.icon_h) / 2;
                layout.icon_x = self.border_left + measured.horiz_padding;
                layout.text_y = (area.height - measured.text_h) / 2;
                layout.text_x = layout.icon_x + measured.icon_w + measured.interior_padding;
            } else if !self.text.is_empty() {
                layout.icon_y =
                    (area.height - measured.icon_h - measured.interior_padding - measured.text_h)
                        / 2;
                layout.icon_x = self.border_left + measured.horiz_padding;
                layout.text_y = layout.icon_y + measured.icon_h + measured.interior_padding;
                layout.text_x = layout.icon_x;
            } else {
                layout.icon_y = (area.height - measured.icon_h) / 2;
                layout.icon_x = self.border_left + measured.horiz_padding;
                layout.text_y = layout.icon_y + measured.icon_h + measured.interior_padding;
                layout.text_x = layout.icon_x;
            }
        } else {
            layout.text_y = (area.height - measured.text_h) / 2;
            layout.text_x = self.border_left + measured.horiz_padding;
        }
        self.layout = layout;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use cairo::{Context, Format, ImageSurface};

    fn red_icon() -> IconImage {
        IconImage {
            width: 4,
            height: 4,
            pixels: [255, 0, 0, 255].repeat(16),
        }
    }

    fn view(text: &str) -> ExecpView {
        ExecpView {
            config_index: 0,
            on_screen: true,
            text: text.to_owned(),
            ..ExecpView::default()
        }
    }

    #[test]
    fn same_arc_icon_is_not_rescaled_or_changed() {
        let mut config = ExecpConfig {
            has_icon: true,
            icon_w: 8,
            icon_h: 8,
            ..Default::default()
        };
        let mut widget = ExecpWidget::new(0, &config, &[], 0);
        let mut area = Area::new("execp");
        let icon = Arc::new(red_icon());
        let mut first = view("x");
        first.icon = Some(Arc::clone(&icon));
        first.icon_path = Some("/tmp/icon.png".to_owned());
        assert!(widget.apply(&config, &mut area, &first));
        let rescaled = widget.icon_rescales;
        assert!(rescaled >= 1);

        let mut second = first.clone();
        second.icon = Some(icon);
        assert!(
            !widget.apply(&config, &mut area, &second),
            "the same Arc and request must be a display no-op"
        );
        assert_eq!(widget.icon_rescales, rescaled);

        // A changed request still rescales the cached natural image.
        config.icon_w = 12;
        assert!(widget.apply(&config, &mut area, &second));
        assert_eq!(
            (
                widget.icon.as_ref().unwrap().width,
                widget.icon.as_ref().unwrap().height
            ),
            (12, 8),
            "C uses both configured icon dimensions verbatim"
        );
        assert!(widget.icon_rescales > rescaled);
    }

    #[test]
    fn appearance_changes_report_changed_and_sync_area_padding() {
        let mut config = ExecpConfig::default();
        let mut widget = ExecpWidget::new(0, &config, &[], 0);
        let mut area = Area::new("execp");
        let view = view("x");
        assert!(widget.apply(&config, &mut area, &view));

        config.font = Some("Sans 12".to_owned());
        assert!(widget.apply(&config, &mut area, &view));
        assert_eq!(widget.font.raw, "Sans 12");

        config.font_color = Color::rgb8(255, 0, 0);
        assert!(widget.apply(&config, &mut area, &view));
        assert_eq!(widget.color, Color::rgb8(255, 0, 0));

        config.has_markup = true;
        assert!(widget.apply(&config, &mut area, &view));
        assert!(widget.markup);

        config.centered = false;
        assert!(widget.apply(&config, &mut area, &view));
        assert!(!widget.centered);

        config.padding_xlr = 5;
        config.padding_y = 2;
        config.padding_x = 3;
        assert!(widget.apply(&config, &mut area, &view));
        assert_eq!(
            (area.padding_xlr, area.padding_y, area.padding_x),
            (5, 2, 3),
            "padding lives on the area, not on a duplicate widget copy"
        );
        assert!(!widget.apply(&config, &mut area, &view));
    }

    fn black_shadow_pixels(markup: bool) -> usize {
        let config = ExecpConfig {
            font: Some("Sans 10".to_owned()),
            has_markup: markup,
            centered: true,
            ..Default::default()
        };
        let mut widget = ExecpWidget::new(0, &config, &[], 0);
        let mut area = Area::new("execp");
        area.width = 100;
        area.height = 30;
        let view = view("X");
        widget.apply(&config, &mut area, &view);
        let metrics = TextMetrics::new();
        widget.refresh_layout(&area, 100, 30, &metrics, 1.0, true);

        let mut surface = ImageSurface::create(Format::ARgb32, 100, 30).unwrap();
        {
            let cr = Context::new(&surface).unwrap();
            draw(&cr, &widget, true, 1.0);
        }
        surface.flush();
        let width = surface.width();
        let height = surface.height();
        let stride = surface.stride() as usize;
        let data = surface.data().unwrap();
        let mut count = 0;
        for y in 0..height {
            for x in 0..width {
                let offset = y as usize * stride + x as usize * 4;
                let word = u32::from_ne_bytes([
                    data[offset],
                    data[offset + 1],
                    data[offset + 2],
                    data[offset + 3],
                ]);
                let alpha = (word >> 24) & 0xff;
                let red = (word >> 16) & 0xff;
                let green = (word >> 8) & 0xff;
                let blue = word & 0xff;
                // Shadow pixels are opaque black; the default execp font color
                // is black with alpha 0.5, so require full alpha to exclude
                // ordinary glyph ink.
                if alpha == 0xff && red == 0 && green == 0 && blue == 0 {
                    count += 1;
                }
            }
        }
        count
    }

    #[test]
    fn execp_shadow_is_gated_on_markup() {
        assert_eq!(
            black_shadow_pixels(false),
            0,
            "C draw_execp never shadows plain text"
        );
        assert!(
            black_shadow_pixels(true) > 0,
            "markup execp text keeps the C shadow"
        );
    }
}
