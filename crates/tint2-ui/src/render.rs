//! Panel composition: wallpaper fill, area tree painting and final blit.
//!
//! Mirrors C `panel_clear_background`, `draw_tree` and `draw` from
//! `panel.c`/`util/area.c`: the temporary pixmap is filled with the wallpaper
//! (fake transparency) or cleared (real transparency), the panel root area
//! draws its background, then every visible child paints background,
//! gradients and foreground in tree order. Areas are clipped to their own
//! rectangle, like C's per-area pixmaps.

use std::rc::Rc;

use cairo::{Context, Extend, Filter, Matrix, Operator, Surface, SurfacePattern};
use tint2_config::{Background, Config, MouseState};
use tint2_core::tint2_log;
use tint2_render::{
    AreaGeom, GradientRef, clear_transparent, draw_background, draw_background_with_effects,
};
use tint2_x11::{Monitor, PanelPlacement, PanelPosition, X11, X11Error, cairo_surface_for_pixmap};
use x11rb::connection::Connection as _;
use x11rb::protocol::xproto::{ChangeWindowAttributesAux, ConnectionExt as _, Pixmap};

use crate::area::{Area, AreaId, AreaTree};
use crate::kind::AreaKind;
use crate::panel::PanelRuntime;
use crate::widget;

/// Maximum number of `copy_area` calls used by the wallpaper fast path.
///
/// A 1x1 root pixmap would otherwise need one copy per panel pixel. When the
/// estimated span count exceeds this bound, the renderer switches to a single
/// cairo `SurfacePattern` fill with `Extend::Repeat` instead of issuing the
/// copies; the wallpaper pixels are preserved.
pub const WALLPAPER_TILE_CAP: usize = 4096;

/// One wallpaper copy from a root-pixmap source rectangle to the panel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct TileSpan {
    pub src_x: i32,
    pub src_y: i32,
    pub dest_x: i32,
    pub dest_y: i32,
    pub width: i32,
    pub height: i32,
}

fn ceil_div(value: i32, divisor: i32) -> i64 {
    (i64::from(value) + i64::from(divisor) - 1) / i64::from(divisor)
}

/// Computes the bounded list of copy spans for a tiled wallpaper.
///
/// `origin` is the panel's absolute root-window origin; source coordinates wrap
/// with `rem_euclid`, so negative monitor origins work. Returns `None` when the
/// estimated span count exceeds [`WALLPAPER_TILE_CAP`] or an input is not
/// positive.
pub fn tile_spans(
    origin: (i32, i32),
    width: i32,
    height: i32,
    root_width: i32,
    root_height: i32,
) -> Option<Vec<TileSpan>> {
    if width <= 0 || height <= 0 || root_width <= 0 || root_height <= 0 {
        return None;
    }
    let rows = usize::try_from(ceil_div(height, root_height))
        .ok()?
        .saturating_add(1);
    let columns = usize::try_from(ceil_div(width, root_width))
        .ok()?
        .saturating_add(1);
    if rows.checked_mul(columns)? > WALLPAPER_TILE_CAP {
        return None;
    }

    let mut spans = Vec::new();
    let mut y = 0;
    while y < height {
        let source_y =
            (i64::from(origin.1) + i64::from(y)).rem_euclid(i64::from(root_height)) as i32;
        let row_height = (root_height - source_y).min(height - y);
        let mut x = 0;
        while x < width {
            let source_x =
                (i64::from(origin.0) + i64::from(x)).rem_euclid(i64::from(root_width)) as i32;
            let span_width = (root_width - source_x).min(width - x);
            spans.push(TileSpan {
                src_x: source_x,
                src_y: source_y,
                dest_x: x,
                dest_y: y,
                width: span_width,
                height: row_height,
            });
            x += span_width;
        }
        y += row_height;
    }
    Some(spans)
}

/// Paints a repeated wallpaper pattern with one cairo fill.
///
/// Used when the bounded `copy_area` span list is too large (for example a 1x1
/// or 2x2 root pixmap). `origin` is the absolute root coordinate of the panel;
/// the pattern translation makes destination `(0, 0)` sample
/// `(origin % source_size)` and [`Extend::Repeat`] wraps the rest. Nearest
/// filtering matches X `FillTiled`'s unfiltered tile copy.
pub fn paint_repeating_pattern(
    cr: &Context,
    surface: &Surface,
    origin: (i32, i32),
    source_width: i32,
    source_height: i32,
    width: i32,
    height: i32,
) {
    if source_width <= 0 || source_height <= 0 || width <= 0 || height <= 0 {
        return;
    }
    let source_x = origin.0.rem_euclid(source_width);
    let source_y = origin.1.rem_euclid(source_height);
    let pattern = SurfacePattern::create(surface);
    pattern.set_extend(Extend::Repeat);
    pattern.set_filter(Filter::Nearest);
    let mut matrix = Matrix::identity();
    matrix.translate(f64::from(source_x), f64::from(source_y));
    pattern.set_matrix(matrix);
    let _ = cr.save();
    if cr.set_source(&pattern).is_ok() {
        cr.new_path();
        cr.rectangle(0.0, 0.0, f64::from(width), f64::from(height));
        let _ = cr.fill();
    }
    let _ = cr.restore();
}

/// Absolute wallpaper origin from the window's translated root coordinates.
///
/// C `panel_clear_background` translates the panel window and, while hidden,
/// subtracts the visible strip offset so the wallpaper under the visible panel
/// is sampled. Top/left hidden strips use offset 0.
pub fn wallpaper_origin(
    translated: (i32, i32),
    placement: &PanelPlacement,
    hidden: bool,
) -> (i32, i32) {
    let (mut x, mut y) = translated;
    if hidden {
        if placement.horizontal && placement.position.contains(PanelPosition::BOTTOM) {
            y -= placement.height - placement.hidden_height;
        } else if !placement.horizontal && placement.position.contains(PanelPosition::RIGHT) {
            x -= placement.width - placement.hidden_width;
        }
    }
    (x, y)
}

/// Source offset of the hidden strip inside the full visible panel pixmap.
///
/// C `handle_panel_refresh` uses `(0, 0)` for top/left panels, the bottom strip
/// for a horizontal bottom panel and the right strip for a vertical right
/// panel.
pub fn hidden_strip_offset(placement: &PanelPlacement) -> (i32, i32) {
    let mut x = 0;
    let mut y = 0;
    if placement.horizontal {
        if placement.position.contains(PanelPosition::BOTTOM) {
            y = placement.height - placement.hidden_height;
        }
    } else if placement.position.contains(PanelPosition::RIGHT) {
        x = placement.width - placement.hidden_width;
    }
    (x, y)
}

/// Pre-scale resolved panel thickness used by C's radius clamp.
///
/// C `panel_compute_size` resolves the thickness from the second `panel_size`
/// token (`panel_size` height) for **both** orientations, honoring
/// `fractional_height`, and clamps the background radius before applying
/// `panel->scale`. Horizontal panels use the monitor height axis; vertical
/// panels use the monitor width axis (the transposed thickness).
pub fn panel_background_thickness(cfg: &Config, monitor: &Monitor) -> i32 {
    let raw_height = i64::from(cfg.panel.height);
    let thickness = if cfg.panel.fractional_height {
        let axis = if cfg.panel.horizontal {
            i64::from(monitor.height) - i64::from(cfg.panel.margin_y)
        } else {
            i64::from(monitor.width) - i64::from(cfg.panel.margin_x)
        };
        axis.saturating_mul(raw_height) / 100
    } else {
        raw_height
    };
    thickness.clamp(0, i64::from(i32::MAX)) as i32
}

/// C `panel_compute_size`'s oversized panel-radius clamp.
///
/// C compares the configured radius with the pre-scale resolved thickness
/// (see [`panel_background_thickness`]) before applying `panel->scale`. C
/// clones the background and points only the panel root at the clone; Rust
/// returns a clone for the root draw instead of mutating shared [`Config`]
/// state, so other users of the same background keep the configured radius.
pub fn clamped_panel_background(
    background: &Background,
    pre_scale_thickness: i32,
) -> Option<Background> {
    let limit = pre_scale_thickness / 2;
    if background.radius > limit {
        let mut clamped = background.clone();
        clamped.radius = limit;
        Some(clamped)
    } else {
        None
    }
}

/// Paints `runtime` and copies the temporary pixmap to the panel window.
pub fn render_panel(
    runtime: &mut PanelRuntime,
    x11: &Rc<X11>,
    cfg: &Config,
) -> Result<(), X11Error> {
    let width = runtime.area[runtime.panel_area].width.max(0);
    let height = runtime.area[runtime.panel_area].height.max(0);
    if width == 0 || height == 0 {
        return Ok(());
    }
    ensure_temp_pixmap(runtime, x11, width, height)?;
    let Some(pixmap) = runtime.temp_pixmap else {
        return Ok(());
    };

    let surface = cairo_surface_for_pixmap(
        x11,
        pixmap,
        runtime.depth,
        width.min(i32::from(u16::MAX)) as u16,
        height.min(i32::from(u16::MAX)) as u16,
    )?;
    // Fake transparency makes C composite icons with Imlib2's software blend;
    // teach the icon drawer to reproduce it against this pixmap.
    if !runtime.real_transparency && runtime.depth != 32 {
        crate::icon_blit::install(
            &surface,
            crate::icon_blit::IconBlitter::new(
                x11,
                pixmap,
                width,
                height,
                runtime.depth,
                &runtime.visual,
            ),
        );
    }
    let cr = Context::new(&surface)?;
    // C draws on cairo-xlib surfaces, whose Xft-derived hinting options differ
    // from cairo-xcb's defaults; reproduce them before any text is laid out.
    tint2_render::apply_global_font_options(&cr);

    if runtime.real_transparency {
        clear_transparent(&cr, width, height);
    } else {
        paint_black(&cr, width, height);
        fill_wallpaper(runtime, x11, &cr, pixmap, width, height)?;
    }

    let root_background = cfg
        .backgrounds
        .get(runtime.area[runtime.panel_area].background);
    let pre_scale_thickness = panel_background_thickness(cfg, &runtime.monitor_info);
    let clamped_root = root_background
        .and_then(|background| clamped_panel_background(background, pre_scale_thickness));
    if clamped_root.is_some() && !runtime.radius_warning_logged {
        tint2_log!("panel_background_id rounded is too big... please fix your tint2rc");
        runtime.radius_warning_logged = true;
    }

    let painter = Painter {
        cfg,
        horizontal: runtime.horizontal,
        scale: runtime.scale,
        panel: AreaGeom::new(0, 0, width, height),
        panel_area: runtime.panel_area,
        panel_background: clamped_root.as_ref(),
        icons: &runtime.icons,
        layouts: &runtime.objects.button_layouts,
        separator_lengths: &runtime.objects.separator_lengths,
        clock: runtime.clock.as_ref(),
        execps: &runtime.execps,
        battery: runtime.battery.as_ref(),
        launcher: runtime.launcher.as_ref(),
        taskbars: runtime.taskbars.as_ref(),
        systray: runtime.systray.as_ref(),
        hidden: runtime.is_hidden(),
        metrics: &runtime.metrics,
    };
    painter.draw_area(&cr, &runtime.area, runtime.panel_area);

    surface.flush();
    surface.status()?;
    drop(cr);
    drop(surface);

    if runtime.snapshot {
        // Snapshot mode: the unmapped window receives nothing, but flush the
        // pixmap drawing so it is complete if a caller reads it next.
        x11.flush()?;
        return Ok(());
    }

    if runtime.is_hidden() {
        let (strip_x, strip_y) = hidden_strip_offset(&runtime.placement);
        let hidden_width = runtime.placement.hidden_width.max(0);
        let hidden_height = runtime.placement.hidden_height.max(0);
        let Some(hidden_pixmap) = ensure_hidden_pixmap(runtime, x11, hidden_width, hidden_height)?
        else {
            return Ok(());
        };
        x11.conn.copy_area(
            pixmap,
            hidden_pixmap,
            runtime.gc,
            strip_x as i16,
            strip_y as i16,
            0,
            0,
            hidden_width.min(i32::from(u16::MAX)) as u16,
            hidden_height.min(i32::from(u16::MAX)) as u16,
        )?;
        x11.conn.copy_area(
            hidden_pixmap,
            runtime.window.window,
            runtime.gc,
            0,
            0,
            0,
            0,
            hidden_width.min(i32::from(u16::MAX)) as u16,
            hidden_height.min(i32::from(u16::MAX)) as u16,
        )?;
        x11.conn.change_window_attributes(
            runtime.window.window,
            &ChangeWindowAttributesAux::new().background_pixmap(Some(hidden_pixmap)),
        )?;
    } else {
        if runtime.hidden_pixmap.is_some() {
            x11.conn.change_window_attributes(
                runtime.window.window,
                &ChangeWindowAttributesAux::new().background_pixmap(Some(0)),
            )?;
            if let Some(old) = runtime.hidden_pixmap.take() {
                let _ = x11.conn.free_pixmap(old);
            }
            runtime.hidden_pixmap_size = (0, 0);
        }
        x11.conn.copy_area(
            pixmap,
            runtime.window.window,
            runtime.gc,
            0,
            0,
            0,
            0,
            width.min(i32::from(u16::MAX)) as u16,
            height.min(i32::from(u16::MAX)) as u16,
        )?;
    }
    x11.flush()?;
    Ok(())
}

/// Reuses the hidden strip pixmap when its size matches, recreating it when the
/// hidden dimensions change.
fn ensure_hidden_pixmap(
    runtime: &mut PanelRuntime,
    x11: &Rc<X11>,
    width: i32,
    height: i32,
) -> Result<Option<Pixmap>, X11Error> {
    if width <= 0 || height <= 0 {
        return Ok(None);
    }
    if runtime.hidden_pixmap.is_some() && runtime.hidden_pixmap_size == (width, height) {
        return Ok(runtime.hidden_pixmap);
    }
    if let Some(old) = runtime.hidden_pixmap.take() {
        x11.conn.free_pixmap(old)?;
    }
    let pixmap = x11.conn.generate_id().map_err(X11Error::from)?;
    x11.conn.create_pixmap(
        runtime.depth,
        pixmap,
        x11.root,
        width.min(i32::from(u16::MAX)) as u16,
        height.min(i32::from(u16::MAX)) as u16,
    )?;
    runtime.hidden_pixmap = Some(pixmap);
    runtime.hidden_pixmap_size = (width, height);
    Ok(Some(pixmap))
}

fn ensure_temp_pixmap(
    runtime: &mut PanelRuntime,
    x11: &Rc<X11>,
    width: i32,
    height: i32,
) -> Result<(), X11Error> {
    if runtime.temp_pixmap.is_some() && runtime.temp_size == (width, height) {
        return Ok(());
    }
    if let Some(old) = runtime.temp_pixmap.take() {
        x11.conn.free_pixmap(old)?;
    }
    let pixmap = x11.conn.generate_id().map_err(X11Error::from)?;
    x11.conn.create_pixmap(
        runtime.depth,
        pixmap,
        x11.root,
        width.min(i32::from(u16::MAX)) as u16,
        height.min(i32::from(u16::MAX)) as u16,
    )?;
    runtime.temp_pixmap = Some(pixmap);
    runtime.temp_size = (width, height);
    Ok(())
}

/// Opaque black base for fake transparency when no root wallpaper exists.
fn paint_black(cr: &Context, width: i32, height: i32) {
    let _ = cr.save();
    cr.set_operator(Operator::Source);
    cr.set_source_rgb(0.0, 0.0, 0.0);
    cr.new_path();
    cr.rectangle(0.0, 0.0, f64::from(width), f64::from(height));
    let _ = cr.fill();
    let _ = cr.restore();
}

/// Fills the panel pixmap with the root wallpaper.
///
/// The panel origin comes from the server's translated window coordinates, not
/// the configured placement, so a WM-moved panel samples the wallpaper under
/// its real position. C uses a `FillTiled` GC with tile origin `(0, 0)`.
/// Common cases use the bounded [`tile_spans`] fast path (`copy_area`). When
/// the span estimate exceeds [`WALLPAPER_TILE_CAP`] (for example a 1x1 or 2x2
/// root pixmap), the renderer paints one cairo repeating `SurfacePattern` of
/// the root pixmap instead of issuing millions of requests.
fn fill_wallpaper(
    runtime: &PanelRuntime,
    x11: &Rc<X11>,
    cr: &Context,
    destination: Pixmap,
    width: i32,
    height: i32,
) -> Result<(), X11Error> {
    let Some(source) = x11.root_pixmap() else {
        // C's GC keeps the default solid fill when no root pixmap is found, so
        // the black base above matches the observable result.
        return Ok(());
    };
    let geometry = x11.conn.get_geometry(source)?.reply()?;
    let source_width = i32::from(geometry.width);
    let source_height = i32::from(geometry.height);
    if source_width <= 0 || source_height <= 0 {
        return Ok(());
    }

    let translated = x11
        .conn
        .translate_coordinates(runtime.window.window, x11.root, 0, 0)
        .ok()
        .and_then(|cookie| cookie.reply().ok())
        .map_or((runtime.placement.x, runtime.placement.y), |reply| {
            (i32::from(reply.dst_x), i32::from(reply.dst_y))
        });
    let origin = wallpaper_origin(translated, &runtime.placement, runtime.is_hidden());
    let Some(spans) = tile_spans(origin, width, height, source_width, source_height) else {
        // Too many copy_area spans (1x1/2x2 tiles): one native repeating
        // pattern fill instead. This path is bounded for any source size.
        let surface = cairo_surface_for_pixmap(
            x11,
            source,
            geometry.depth,
            source_width.min(i32::from(u16::MAX)) as u16,
            source_height.min(i32::from(u16::MAX)) as u16,
        )?;
        paint_repeating_pattern(
            cr,
            &surface,
            origin,
            source_width,
            source_height,
            width,
            height,
        );
        return Ok(());
    };
    // `paint_black` above is buffered by cairo. Flush it before the raw X
    // copy_area requests, otherwise the later cairo flush paints black over
    // the wallpaper and translucent backgrounds blend against black instead
    // of the desktop (C clears the pixmap synchronously first).
    cr.target().flush();
    for span in spans {
        x11.conn.copy_area(
            source,
            destination,
            runtime.gc,
            span.src_x as i16,
            span.src_y as i16,
            span.dest_x as i16,
            span.dest_y as i16,
            span.width as u16,
            span.height as u16,
        )?;
    }
    // The pixmap was changed behind cairo's back; tell the surface so a
    // fallback image (if cairo made one) cannot be reused for the translucent
    // background fill.
    cr.target().mark_dirty();
    Ok(())
}

struct Painter<'a> {
    cfg: &'a Config,
    horizontal: bool,
    scale: f64,
    panel: AreaGeom,
    panel_area: AreaId,
    panel_background: Option<&'a Background>,
    icons: &'a [Option<tint2_render::IconImage>],
    layouts: &'a [widget::ButtonLayout],
    separator_lengths: &'a [i32],
    clock: Option<&'a widget::ClockWidget>,
    execps: &'a [widget::ExecpWidget],
    battery: Option<&'a widget::BatteryWidget>,
    launcher: Option<&'a widget::LauncherWidget>,
    taskbars: Option<&'a widget::TaskbarState>,
    systray: Option<&'a widget::SystrayWidget>,
    /// C skips `refresh_systray_icons` while the panel is hidden; keep the
    /// captured icons out of the hidden strip as well.
    hidden: bool,
    metrics: &'a tint2_render::TextMetrics,
}

impl Painter<'_> {
    fn draw_area(&self, cr: &Context, tree: &AreaTree, id: AreaId) {
        let area = &tree[id];
        if !area.on_screen {
            return;
        }
        let _ = cr.save();
        cr.translate(f64::from(area.x), f64::from(area.y));
        cr.new_path();
        cr.rectangle(
            0.0,
            0.0,
            f64::from(area.width.max(0)),
            f64::from(area.height.max(0)),
        );
        cr.clip();
        self.draw_background(cr, tree, id);
        self.draw_foreground(cr, tree, id);
        let _ = cr.restore();

        for child in tree.children(id) {
            self.draw_area(cr, tree, child);
        }
    }

    fn draw_background(&self, cr: &Context, tree: &AreaTree, id: AreaId) {
        let area = &tree[id];
        if let AreaKind::Task { .. } = area.kind {
            self.draw_task_background(cr, tree, id, area);
            return;
        }
        let background = if id == self.panel_area {
            self.panel_background
                .or_else(|| self.cfg.backgrounds.get(area.background))
        } else {
            self.cfg.backgrounds.get(area.background)
        };
        let Some(background) = background else {
            return;
        };
        let geometry = AreaGeom::new(area.x, area.y, area.width, area.height);
        let parent = area
            .parent
            .and_then(|parent| tree.get(parent))
            .map(|parent| AreaGeom::new(parent.x, parent.y, parent.width, parent.height))
            .unwrap_or(geometry);
        let gradients = area_gradients(
            self.cfg,
            background,
            geometry,
            parent,
            self.panel,
            MouseState::Normal,
        );
        draw_background(
            cr,
            &geometry,
            background,
            MouseState::Normal,
            None,
            &gradients,
        );
    }

    /// Task background with state colors, hover/pressed variants and the
    /// mean-icon content tint, C `draw_background` + `task_get_content_color`.
    fn draw_task_background(&self, cr: &Context, tree: &AreaTree, id: AreaId, area: &Area) {
        let Some(state) = self.taskbars else {
            return;
        };
        let Some(view) = state.view_for_area(id) else {
            return;
        };
        let Some(background) = self.cfg.backgrounds.get(view.background_index()) else {
            return;
        };
        let clamped_background;
        let background = if background.radius > view.background_radius {
            clamped_background = Background {
                radius: view.background_radius,
                ..background.clone()
            };
            &clamped_background
        } else {
            background
        };
        let geometry = AreaGeom::new(area.x, area.y, area.width, area.height);
        let parent = area
            .parent
            .and_then(|parent| tree.get(parent))
            .map(|parent| AreaGeom::new(parent.x, parent.y, parent.width, parent.height))
            .unwrap_or(geometry);
        let mouse_state = view.mouse_state;
        let gradients = area_gradients(
            self.cfg,
            background,
            geometry,
            parent,
            self.panel,
            mouse_state,
        );
        draw_background_with_effects(
            cr,
            &geometry,
            background,
            mouse_state,
            Some(view.current_content_color()),
            &gradients,
            self.cfg.panel.mouse_effects,
            self.cfg.panel.mouse_effects,
            self.cfg.panel.mouse_effects,
        );
    }

    fn draw_foreground(&self, cr: &Context, tree: &AreaTree, id: AreaId) {
        let area = &tree[id];
        match area.kind {
            AreaKind::Task { .. } => {
                let Some(state) = self.taskbars else {
                    return;
                };
                let Some(view) = state.view_for_area(id) else {
                    return;
                };
                widget::task::draw(cr, area, view, self.cfg.panel.font_shadow, self.scale);
            }
            AreaKind::Button { index } => {
                let Some(config) = self.cfg.buttons.get(index) else {
                    return;
                };
                let layout = self.layouts.get(index).copied().unwrap_or_default();
                let icon = self.icons.get(index).and_then(Option::as_ref);
                widget::draw_button(
                    cr,
                    config,
                    &layout,
                    icon,
                    self.cfg.panel.font_shadow,
                    self.scale,
                );
            }
            AreaKind::Separator { index } => {
                let Some(config) = self.cfg.separators.get(index) else {
                    return;
                };
                let length = self.separator_lengths.get(index).copied().unwrap_or(0);
                widget::draw_separator(cr, area, config, length, self.horizontal);
            }
            AreaKind::Clock => {
                if let Some(clock) = self.clock {
                    clock.draw(cr, area, self.cfg.panel.font_shadow, self.scale);
                }
            }
            AreaKind::Battery => {
                if let Some(battery) = self.battery {
                    battery.draw(cr, area, self.cfg.panel.font_shadow, self.scale);
                }
            }
            AreaKind::Execp { index } => {
                if let Some(widget) = self
                    .execps
                    .iter()
                    .find(|widget| widget.config_index == index)
                {
                    widget::draw_execp(cr, widget, self.cfg.panel.font_shadow, self.scale);
                }
            }
            AreaKind::LauncherIcon { index } => {
                if let Some(icon) = self.launcher.and_then(|launcher| launcher.icons.get(index)) {
                    icon.draw(cr, self.cfg.panel.mouse_effects);
                }
            }
            AreaKind::Systray => {
                if !self.hidden
                    && let Some(systray) = self.systray
                {
                    systray.draw(cr, area);
                }
            }
            AreaKind::TaskbarName { desktop } => {
                let Some(state) = self.taskbars else {
                    return;
                };
                let Some(text) = state.name_texts.get(desktop) else {
                    return;
                };
                let color = if desktop == state.current_desktop {
                    self.cfg.taskbar.name.active_font_color
                } else {
                    self.cfg.taskbar.name.font_color
                };
                let font = state.name_font.clone();
                widget::taskbarname::draw(
                    cr,
                    area,
                    text,
                    &font,
                    color,
                    self.cfg.panel.font_shadow,
                    self.metrics,
                    self.scale,
                );
            }
            _ => {}
        }
    }
}

/// Builds the gradient references for one area background and mouse state.
fn area_gradients<'a>(
    cfg: &'a Config,
    background: &Background,
    area: AreaGeom,
    parent: AreaGeom,
    panel: AreaGeom,
    mouse_state: MouseState,
) -> Vec<GradientRef<'a>> {
    let mut result = Vec::new();
    if let Some(gradient) = background.gradient_ids[mouse_state as usize]
        && let Some(class) = cfg.gradients.get(gradient)
    {
        result.push(GradientRef {
            class,
            area,
            parent,
            panel,
        });
    }
    result
}
