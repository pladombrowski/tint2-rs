//! Configured button measurement and drawing, ported from
//! `tint2/src/button/button.c`.
//!
//! `resize`/`desired_size` reproduce `resize_button`/`button_compute_desired_size`
//! using the shared [`TextMetrics`]; [`generate_layout`] stores the icon and
//! text rectangles C keeps in `ButtonFrontend`; [`draw`] renders them.

use cairo::{Context, Format, ImageSurface};
use tint2_config::{ButtonConfig, DEFAULT_FONT};
use tint2_render::{FontSpec, IconImage, TextMetrics, draw_text_line};

use crate::area::{Area, AreaId, AreaTree, SizeMode};
use crate::kind::AreaKind;
use crate::layout::{BorderWidths, LayoutCtx, ResizeOutcome};

/// C `ButtonFrontend` geometry: icon and text rectangles inside the area.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ButtonLayout {
    pub icon_x: i32,
    pub icon_y: i32,
    pub icon_w: i32,
    pub icon_h: i32,
    pub text_x: i32,
    pub text_y: i32,
    pub text_w: i32,
    pub text_h: i32,
}

/// Measurements shared by the resize and desired-size paths.
struct Measured {
    text_w: i32,
    text_h: i32,
    icon_w: i32,
    icon_h: i32,
    horiz_padding: i32,
    vert_padding: i32,
    interior_padding: i32,
    borders: BorderWidths,
    main_size: i32,
}

fn borders(ctx: &LayoutCtx<'_>, area: &Area) -> BorderWidths {
    ctx.border_widths(area)
}

/// C `(panel_horizontal ? paddingxlr : paddingy) * panel->scale`.
fn horizontal_padding(area: &Area, scale: f64, horizontal: bool) -> i32 {
    let padding = if horizontal {
        area.padding_xlr
    } else {
        area.padding_y
    };
    (f64::from(padding) * scale) as i32
}

/// C `(panel_horizontal ? paddingy : paddingxlr) * panel->scale`.
fn vertical_padding(area: &Area, scale: f64, horizontal: bool) -> i32 {
    let padding = if horizontal {
        area.padding_y
    } else {
        area.padding_xlr
    };
    (f64::from(padding) * scale) as i32
}

/// C `resize_button`'s cross-axis icon size.
pub(crate) fn icon_size(
    area: &Area,
    config: &ButtonConfig,
    scale: f64,
    borders: BorderWidths,
    horizontal: bool,
) -> i32 {
    if config.icon_name.is_none() {
        return 0;
    }
    let horiz_padding = horizontal_padding(area, scale, horizontal);
    let vert_padding = vertical_padding(area, scale, horizontal);
    let mut size = if horizontal {
        area.height - borders.top_bottom() - 2 * vert_padding
    } else {
        area.width - borders.left_right() - 2 * horiz_padding
    };
    if config.max_icon_size != 0 {
        size = size.min((f64::from(config.max_icon_size) * scale) as i32);
    }
    size
}

impl Measured {
    fn main_width(&self) -> i32 {
        self.text_w
            + self.icon_w
            + if self.text_w != 0 && self.icon_w != 0 {
                self.interior_padding
            } else {
                0
            }
            + 2 * self.horiz_padding
            + self.borders.left_right()
    }

    fn main_height(&self) -> i32 {
        let text = self.text_h + 2 * self.vert_padding + self.borders.top_bottom();
        let icon = self.icon_h + 2 * self.vert_padding + self.borders.top_bottom();
        text.max(icon)
    }
}

#[allow(clippy::too_many_arguments)]
fn measure(
    area: &Area,
    config: &ButtonConfig,
    scale: f64,
    horizontal: bool,
    panel_width: i32,
    panel_height: i32,
    borders: BorderWidths,
    metrics: &TextMetrics,
    desired: bool,
) -> Measured {
    let horiz_padding = horizontal_padding(area, scale, horizontal);
    let vert_padding = vertical_padding(area, scale, horizontal);
    let interior_padding = (f64::from(area.padding_x) * scale) as i32;
    let icon = icon_size(area, config, scale, borders, horizontal);

    let (available_w, available_h) = if horizontal {
        // C `button_compute_desired_size` measures against the whole panel;
        // `resize_button` limits the height to the child area instead.
        let height = if desired {
            panel_height
        } else {
            // C quirk kept for parity: this subtracts the left/right border
            // width from the height.
            area.height - 2 * area.padding_y - borders.left_right()
        };
        (panel_width, height)
    } else {
        (
            area.width
                - icon
                - if icon != 0 { interior_padding } else { 0 }
                - 2 * horiz_padding
                - borders.left_right(),
            panel_height,
        )
    };

    let (text_w, text_h) = match &config.text {
        Some(text) => {
            let font = FontSpec::parse(config.font.as_deref().unwrap_or(DEFAULT_FONT));
            metrics.measure(&font, text, available_w, available_h, false, scale)
        }
        None => (0, 0),
    };

    let mut measured = Measured {
        text_w,
        text_h,
        icon_w: icon,
        icon_h: icon,
        horiz_padding,
        vert_padding,
        interior_padding,
        borders,
        main_size: 0,
    };
    measured.main_size = if horizontal {
        measured.main_width()
    } else {
        measured.main_height()
    };
    measured
}

/// C `button_compute_desired_size`.
pub(crate) fn desired_size(tree: &AreaTree, id: AreaId, ctx: &LayoutCtx<'_>) -> i32 {
    let area = &tree[id];
    let Some(widgets) = ctx.widgets else {
        return area.desired;
    };
    let AreaKind::Button { index } = area.kind else {
        return area.desired;
    };
    let Some(config) = widgets.buttons.get(index) else {
        return area.desired;
    };
    measure(
        area,
        config,
        widgets.scale,
        ctx.horizontal,
        widgets.panel_width,
        widgets.panel_height,
        borders(ctx, area),
        widgets.metrics,
        true,
    )
    .main_size
}

/// C `resize_button`.
pub(crate) fn resize(tree: &mut AreaTree, id: AreaId, ctx: &LayoutCtx<'_>) -> ResizeOutcome {
    let area = &tree[id];
    if area.size_mode != SizeMode::Fixed {
        return ResizeOutcome::Unchanged;
    }
    let Some(widgets) = ctx.widgets else {
        // Geometry-only tests (no widget context) keep the Task 11 placeholder
        // contract: a fixed area takes its configured `desired` size.
        return crate::widget::resize_to_desired(tree, id, ctx);
    };
    let AreaKind::Button { index } = area.kind else {
        return ResizeOutcome::Unchanged;
    };
    let Some(config) = widgets.buttons.get(index) else {
        return ResizeOutcome::Unchanged;
    };

    let measured = measure(
        area,
        config,
        widgets.scale,
        ctx.horizontal,
        widgets.panel_width,
        widgets.panel_height,
        borders(ctx, area),
        widgets.metrics,
        false,
    );

    let area = &mut tree[id];
    let current = if ctx.horizontal {
        area.width
    } else {
        area.height
    };
    if current == measured.main_size {
        return ResizeOutcome::Unchanged;
    }
    if ctx.horizontal {
        area.width = measured.main_size;
    } else {
        area.height = measured.main_size;
    }
    ResizeOutcome::Changed
}

/// Computes C `ButtonFrontend` icon/text positions from the final area size.
#[allow(clippy::too_many_arguments)]
pub(crate) fn generate_layout(
    area: &Area,
    config: &ButtonConfig,
    scale: f64,
    horizontal: bool,
    panel_width: i32,
    panel_height: i32,
    borders: BorderWidths,
    metrics: &TextMetrics,
) -> ButtonLayout {
    let measured = measure(
        area,
        config,
        scale,
        horizontal,
        panel_width,
        panel_height,
        borders,
        metrics,
        false,
    );
    let mut layout = ButtonLayout {
        icon_w: measured.icon_w,
        icon_h: measured.icon_h,
        text_w: measured.text_w,
        text_h: measured.text_h,
        ..ButtonLayout::default()
    };

    if config.centered {
        if measured.icon_w != 0 {
            layout.icon_y = (area.height - measured.icon_h) / 2;
            layout.icon_x = (area.width
                - measured.text_w
                - if measured.text_w != 0 {
                    measured.interior_padding
                } else {
                    0
                }
                - measured.icon_w)
                / 2;
            layout.text_y = (area.height - measured.text_h) / 2;
            layout.text_x = layout.icon_x + measured.icon_w + measured.interior_padding;
        } else {
            layout.text_y = (area.height - measured.text_h) / 2;
            layout.text_x = (area.width - measured.text_w) / 2;
        }
    } else if measured.icon_w != 0 {
        layout.icon_y = (area.height - measured.icon_h) / 2;
        layout.icon_x = measured.borders.left + measured.horiz_padding;
        layout.text_y = (area.height - measured.text_h) / 2;
        layout.text_x = layout.icon_x + measured.icon_w + measured.interior_padding;
    } else {
        layout.text_y = (area.height - measured.text_h) / 2;
        layout.text_x = measured.borders.left + measured.horiz_padding;
    }
    layout
}

/// C `draw_button`: icon first, then text at the stored `ButtonFrontend`
/// positions.
pub(crate) fn draw(
    cr: &Context,
    config: &ButtonConfig,
    layout: &ButtonLayout,
    icon: Option<&IconImage>,
    font_shadow: bool,
    scale: f64,
) {
    if let Some(icon) = icon {
        draw_icon(cr, icon, layout.icon_x, layout.icon_y);
    }
    if let Some(text) = &config.text {
        let font = FontSpec::parse(config.font.as_deref().unwrap_or(DEFAULT_FONT));
        draw_text_line(
            cr,
            text,
            &font,
            layout.text_x,
            layout.text_y,
            layout.text_w,
            config.font_color,
            config.centered,
            font_shadow,
            scale,
        );
    }
}

/// Draws one icon at area-local `(x, y)` with straight-alpha RGBA converted to
/// cairo's premultiplied ARGB32.
pub(crate) fn draw_icon(cr: &Context, image: &IconImage, x: i32, y: i32) {
    draw_icon_at(cr, image, f64::from(x), f64::from(y));
}

/// [`draw_icon`] with fractional coordinates, used by tooltips whose padding is
/// multiplied by the panel scale (C keeps the result as a double).
pub(crate) fn draw_icon_at(cr: &Context, image: &IconImage, x: f64, y: f64) {
    let Ok(width) = u32::try_from(image.width) else {
        return;
    };
    let Ok(height) = u32::try_from(image.height) else {
        return;
    };
    if width == 0 || height == 0 {
        return;
    }
    // Panel icons go through C's Imlib2 software blend when the panel pixmap
    // is opaque; tooltips and other surfaces keep cairo's OVER path.
    if let Some(blitter) = crate::icon_blit::current(cr)
        && blitter.draw(cr, image, x, y)
    {
        return;
    }
    let Ok(mut surface) = ImageSurface::create(Format::ARgb32, image.width, image.height) else {
        return;
    };
    let stride = match usize::try_from(surface.stride()) {
        Ok(stride) => stride,
        Err(_) => return,
    };
    let Ok(mut data) = surface.data() else {
        return;
    };
    for row in 0..height as usize {
        for column in 0..width as usize {
            let source = (row * width as usize + column) * 4;
            if source + 3 >= image.pixels.len() {
                return;
            }
            let (r, g, b, a) = (
                u32::from(image.pixels[source]),
                u32::from(image.pixels[source + 1]),
                u32::from(image.pixels[source + 2]),
                u32::from(image.pixels[source + 3]),
            );
            let premultiply = |channel: u32| (channel * a + 127) / 255;
            let pixel = (a << 24) | (premultiply(r) << 16) | (premultiply(g) << 8) | premultiply(b);
            let target = row * stride + column * 4;
            data[target..target + 4].copy_from_slice(&pixel.to_ne_bytes());
        }
    }
    drop(data);
    let _ = cr.save();
    let _ = cr.set_source_surface(&surface, x, y);
    cr.paint().ok();
    let _ = cr.restore();
}
