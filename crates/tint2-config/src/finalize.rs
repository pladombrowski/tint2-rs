//! Post-parse finalization, ported from the tail of C `config_read_file()`
//! plus `init_*()` and the raw `panel_compute_size()` defaults.
//!
//! Deliberate deviation: [`Config::finalize`] does **not** resolve
//! [`MonitorSelection`] names, `primary` or out-of-range indices, because
//! `tint2-config` has no monitor list. `panel_monitor`, `systray_monitor` and
//! `execp_monitor` keep the [`MonitorSelection::from_config_token`] value;
//! the runtime resolves them with [`MonitorSelection::resolve`] against the
//! live RandR outputs.
//!
//! `panel_size` tokens are also kept raw (percentages stay percentages).
//! C computes them per `Panel` copy; the Rust runtime calls
//! [`PanelConfig::resolve_size`] once per monitor, because a `panel_monitor =
//! all` config needs a different pixel size per monitor. `screen_w`/`screen_h`
//! in [`Config::finalize`] only feed the task maximum-size fallbacks.

use crate::defaults::{default_font_bold, default_font_minus_one_point};
use crate::model::*;

impl PanelConfig {
    /// Converts the raw `panel_size` tokens to final pixels for one monitor.
    ///
    /// Call this from `PanelRuntime` for every panel/monitor, after
    /// [`Config::finalize`], passing the panel scale the runtime computed
    /// (`scale_relative_to_dpi` / `scale_relative_to_screen_height`). The
    /// method applies the scale to non-fractional axes before C's monitor
    /// clamp; fractional axes stay monitor-relative and are not scaled.
    ///
    /// Scale bounds are the caller's job: C `init_panels` rejects a computed
    /// scale outside `1/8 ..= 8` and resets it to `1.0` (`panel.c`). The
    /// runtime must apply that policy before calling `resolve_size`; this
    /// method only replaces non-finite or non-positive scales with `1.0`.
    ///
    /// Formulas match C `panel_compute_size` with the Task 11 token mapping:
    /// for vertical panels the first `panel_size` token is the long dimension
    /// and the second token is the thickness.
    ///
    /// Percentage arithmetic is [`i128`]; the scale uses C's truncating
    /// `int *= double` cast. Non-finite or non-positive scales fall back to
    /// `1.0`, and the result is clamped to `0..=i32::MAX`, so extreme
    /// margins/tokens/scales cannot overflow or panic.
    pub fn resolve_size(&self, screen_w: i32, screen_h: i32, scale: f64) -> (i32, i32) {
        let scale = if scale.is_finite() && scale > 0.0 {
            scale
        } else {
            1.0
        };
        let screen_w = i128::from(screen_w);
        let screen_h = i128::from(screen_h);
        let margin_x = i128::from(self.margin_x);
        let margin_y = i128::from(self.margin_y);
        let width = i128::from(self.width);
        let height = i128::from(self.height);

        let (width, height) = if self.horizontal {
            let width = if self.fractional_width {
                (screen_w - margin_x) * width / 100
            } else {
                scale_dimension(self.width, scale)
            };
            let height = if self.fractional_height {
                (screen_h - margin_y) * height / 100
            } else {
                scale_dimension(self.height, scale)
            };
            (width, height)
        } else {
            // C transposes the axes: token 1 controls the long dimension
            // (screen height) and token 2 controls the thickness (screen width).
            let long = if self.fractional_width {
                (screen_h - margin_y) * width / 100
            } else {
                scale_dimension(self.width, scale)
            };
            let thick = if self.fractional_height {
                (screen_w - margin_x) * height / 100
            } else {
                scale_dimension(self.height, scale)
            };
            (thick, long)
        };

        // C panel_compute_size clamps the result into the monitor, margins
        // included, after scaling. Do it in i128 before saturating to i32.
        let width = if width + margin_x > screen_w {
            screen_w - margin_x
        } else {
            width
        };
        let height = if height + margin_y > screen_h {
            screen_h - margin_y
        } else {
            height
        };

        (saturate_size(width), saturate_size(height))
    }
}

/// C `int *= double` for one non-fractional axis: truncates toward zero and
/// saturates at the `i32` bounds, so an extreme scale cannot panic.
fn scale_dimension(value: i32, scale: f64) -> i128 {
    let scaled = f64::from(value) * scale;
    if scaled.is_nan() {
        return 0;
    }
    if scaled >= f64::from(i32::MAX) {
        return i128::from(i32::MAX);
    }
    if scaled <= f64::from(i32::MIN) {
        return i128::from(i32::MIN);
    }
    scaled.trunc() as i128
}

/// Clamps a resolved dimension to a sane non-negative `i32`.
fn saturate_size(value: i128) -> i32 {
    value.clamp(0, i128::from(i32::MAX)) as i32
}

/// C `panel_compute_size()` zero-token defaults, applied idempotently by
/// [`Config::finalize`].
///
/// C applies these defaults and then immediately converts to pixels in the
/// same function. Rust keeps the tokens raw so every monitor can resolve them
/// with [`PanelConfig::resolve_size`].
///
/// Vertical orientation: the Task 11 mapping makes token 1 the long dimension
/// and token 2 the thickness, so zero/absent tokens default to `width = 100%`
/// (long) and `height = 140` (thick). C's literal default branch assigns
/// 100/fractional to the height token and 140 to the width token, which
/// transposes to a full-width 140-pixel panel; see
/// `docs/specs/divergences.md`.
fn apply_raw_size_defaults(panel: &mut PanelConfig) {
    if panel.horizontal {
        if panel.width == 0 {
            panel.fractional_width = true;
            panel.width = 100;
        }
        if panel.height == 0 {
            panel.fractional_height = false;
            panel.height = 32;
        }
    } else {
        if panel.width == 0 {
            panel.fractional_width = true;
            panel.width = 100;
        }
        if panel.height == 0 {
            panel.fractional_height = false;
            panel.height = 140;
        }
    }
}

impl Config {
    /// Applies the post-parse defaults that C distributes across
    /// `config_read_file()`, `init_taskbar()`, `init_taskbar_panel()`,
    /// `init_battery_panel()`, the `*_init_fonts()` helpers and the raw
    /// `panel_compute_size()` token defaults.
    ///
    /// `screen_w`/`screen_h` only feed the task maximum-size fallbacks. They
    /// are **not** used to convert `panel_size` to pixels: the tokens stay
    /// raw, and `PanelRuntime` calls [`PanelConfig::resolve_size`] per monitor.
    ///
    /// Idempotent: calling it again (even with different dimensions) leaves an
    /// already finalized config unchanged. `panel.items_set` and the
    /// background `*_set` flags record that the corresponding defaults were
    /// applied, mirroring C's statics.
    pub fn finalize(&mut self, screen_w: i32, screen_h: i32) {
        // config_read_file(): no panel_position key -> bottom, horizontal.
        if !self.panel.position_set {
            self.panel.horizontal = true;
            self.panel.position = Position::BOTTOM;
        }
        // config_read_file(): legacy config without panel_items -> "T".
        // Mark as applied so a repeated finalize() does not prepend again.
        if !self.panel.items_set {
            self.panel.items.insert(0, 'T');
            self.panel.items_set = true;
        }
        // panel_compute_size(): raw token defaults only, never pixels.
        apply_raw_size_defaults(&mut self.panel);
        self.panel.scale_dpi_ref = self.ui_scale_dpi_ref;
        self.panel.scale_screen_ref = self.ui_scale_monitor_size_ref;

        // config_read_file(): inherit unset hover/pressed colors, in C order.
        // Gradient IDs are deliberately not inherited (C only copies colors).
        for background in &mut self.backgrounds {
            if !background.fill_hover_set {
                background.fill_hover = background.fill;
            }
            if !background.border_hover_set {
                background.border_hover = background.border;
            }
            if !background.fill_pressed_set {
                background.fill_pressed = background.fill_hover;
            }
            if !background.border_pressed_set {
                background.border_pressed = background.border_hover;
            }
        }

        // init_taskbar().
        if !self.task.text && !self.task.icon {
            self.task.text = true;
            self.task.icon = true;
        }
        if self.task.font.is_none() {
            self.task.font = Some(default_font_minus_one_point());
        }
        if self.task.thumbnail_width < 8 {
            self.task.thumbnail_width = 210;
        }
        // init_taskbar() maximum size fallbacks. Explicit values are kept:
        // note that C overwrites `maximum_height` for horizontal panels and
        // `maximum_width` for vertical panels, but the Rust model preserves
        // configured values (the golden nordic test relies on this) and the
        // runtime derives the unused axis from the panel/taskbar geometry.
        if self.task.maximum_width == 0 {
            self.task.maximum_width = screen_w;
        }
        if self.task.maximum_height == 0 {
            self.task.maximum_height = screen_h;
        }

        // init_taskbar_panel(): per-state fallbacks, in C order.
        let normal = TaskState::Normal as usize;
        let active = TaskState::Active as usize;
        let iconified = TaskState::Iconified as usize;
        let urgent = TaskState::Urgent as usize;
        let task = &mut self.task;
        if task.asb_mask & (1 << normal) == 0 {
            task.icon_asb[normal] = Asb::new(100, 0, 0);
        }
        if task.asb_mask & (1 << active) == 0 {
            task.icon_asb[active] = task.icon_asb[normal];
        }
        if task.asb_mask & (1 << iconified) == 0 {
            task.icon_asb[iconified] = task.icon_asb[normal];
        }
        if task.asb_mask & (1 << urgent) == 0 {
            task.icon_asb[urgent] = task.icon_asb[active];
        }
        if task.font_color_mask & (1 << normal) == 0 {
            task.font_color[normal] = Color {
                rgb: [1.0, 1.0, 1.0],
                alpha: 1.0,
            };
        }
        if task.font_color_mask & (1 << active) == 0 {
            task.font_color[active] = task.font_color[normal];
        }
        if task.font_color_mask & (1 << iconified) == 0 {
            task.font_color[iconified] = task.font_color[normal];
        }
        if task.font_color_mask & (1 << urgent) == 0 {
            task.font_color[urgent] = task.font_color[active];
        }
        if task.background_mask & (1 << normal) == 0 {
            task.background[normal] = 0;
        }
        if task.background_mask & (1 << active) == 0 {
            task.background[active] = task.background[normal];
        }
        if task.background_mask & (1 << iconified) == 0 {
            task.background[iconified] = task.background[normal];
        }
        if task.background_mask & (1 << urgent) == 0 {
            task.background[urgent] = task.background[active];
        }

        // init_taskbar_panel(): taskbar / taskbarname backgrounds.
        // C discards an explicit active value when normal is unset. The parsers
        // use TaskbarConfig::set_*_id, which already copies the first normal
        // value to active; the second branch only serves programmatic configs.
        let tb_normal = TaskbarState::Normal as usize;
        let tb_active = TaskbarState::Active as usize;
        let taskbar = &mut self.taskbar;
        if taskbar.background_mask & (1 << tb_normal) == 0 {
            taskbar.background[tb_normal] = 0;
            taskbar.background[tb_active] = 0;
        } else if taskbar.background_mask & (1 << tb_active) == 0 {
            taskbar.background[tb_active] = taskbar.background[tb_normal];
        }
        if taskbar.background_name_mask & (1 << tb_normal) == 0 {
            taskbar.background_name[tb_normal] = 0;
            taskbar.background_name[tb_active] = 0;
        } else if taskbar.background_name_mask & (1 << tb_active) == 0 {
            taskbar.background_name[tb_active] = taskbar.background_name[tb_normal];
        }

        // taskbarname_init_fonts().
        if self.taskbar.name.font.is_none() {
            self.taskbar.name.font = Some(default_font_bold());
        }
        // clock_init_fonts(): line 1 bold at the default size; line 2 is
        // derived from the default font, not from line 1.
        if self.clock.time1_font.is_none() {
            self.clock.time1_font = Some(default_font_bold());
        }
        if self.clock.time2_font.is_none() {
            self.clock.time2_font = Some(default_font_minus_one_point());
        }
        // battery_init_fonts().
        if self.battery.bat1_font.is_none() {
            self.battery.bat1_font = Some(default_font_minus_one_point());
        }
        if self.battery.bat2_font.is_none() {
            self.battery.bat2_font = Some(default_font_minus_one_point());
        }
        // init_battery_panel(): both formats default together.
        if self.battery.bat1_format.is_none() && self.battery.bat2_format.is_none() {
            self.battery.bat1_format = Some("%p".to_owned());
            self.battery.bat2_format = Some("%t".to_owned());
        }
        // tooltip_init_fonts().
        if self.tooltip.font.is_none() {
            self.tooltip.font = Some(DEFAULT_FONT.to_owned());
        }
        // button_init_fonts(), execp_init_fonts().
        for button in &mut self.buttons {
            if button.font.is_none() {
                button.font = Some(DEFAULT_FONT.to_owned());
            }
        }
        for execp in &mut self.execps {
            if execp.font.is_none() {
                execp.font = Some(DEFAULT_FONT.to_owned());
            }
        }
    }
}
