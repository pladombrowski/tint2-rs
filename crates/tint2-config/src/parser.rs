//! Config file parser, ported from tint2 17.0.2 `src/config.c`.
//!
//! `add_entry` is the Rust counterpart of C `add_entry()`: one `match` arm
//! per config key, grouped in the same order as C (backgrounds, gradients,
//! panel, taskbar, task then the object widgets, mouse actions and legacy
//! activation).
//!
//! Parsing never panics on malformed input: multi-token arms tolerate missing
//! tokens (the numeric margin/padding/size arms no-op without a leading token),
//! single-token keys treat an empty value as an empty string (C `atoi` 0),
//! numbers use C `atoi`/`atof` prefix semantics, and vector accesses are
//! checked. `Config::finalize` is deliberately *not* called here; tests and
//! callers do that explicitly.

pub use tint2_core::value::parse_line;

use std::path::Path;

use tint2_core::value::{c_atoi, expand_tilde, extract_values};

use crate::model::*;
use crate::parse_report::{ConfigError, ParseReport};

/// C's static `read_*` flags, which track whether the last opened background
/// has explicit hover/pressed colors.
///
/// C keeps these as file-scope statics and resets them at every `rounded`;
/// they are per-parse state here so a parser instance cannot leak them.
struct ParseState {
    read_bg_color_hover: bool,
    read_border_color_hover: bool,
    read_bg_color_press: bool,
    read_border_color_press: bool,
    /// C static `systray_enabled`, used only by the legacy `systray_padding`
    /// arm to append `S` to `panel_items_order` at most once.
    systray_enabled: bool,
}

impl ParseState {
    /// Resumes from the last background's explicit-configuration flags, so a
    /// second `parse_str` call behaves like C continuing the same file.
    fn new(config: &Config) -> Self {
        let last = config.backgrounds.last();
        ParseState {
            read_bg_color_hover: last.is_some_and(|bg| bg.fill_hover_set),
            read_border_color_hover: last.is_some_and(|bg| bg.border_hover_set),
            read_bg_color_press: last.is_some_and(|bg| bg.fill_pressed_set),
            read_border_color_press: last.is_some_and(|bg| bg.border_pressed_set),
            // An explicit panel_items win and a legacy S appended by an
            // earlier parse_str call both count as "already enabled".
            systray_enabled: config.panel.items.contains('S'),
        }
    }

    /// C resets all four flags when `rounded` opens a new background.
    fn reset(&mut self) {
        self.read_bg_color_hover = false;
        self.read_border_color_hover = false;
        self.read_bg_color_press = false;
        self.read_border_color_press = false;
    }
}

/// Reads and parses a config file into fresh [`Config::default_tint2`] state.
///
/// The returned config is **not** finalized; call [`Config::finalize`] after
/// parsing, exactly like C `config_read_file` applies its post-parse defaults.
pub fn parse_file(path: &Path) -> Result<(Config, ParseReport), ConfigError> {
    let text = std::fs::read_to_string(path).map_err(|source| ConfigError::Io {
        path: path.to_path_buf(),
        source,
    })?;
    let mut config = Config::default_tint2();
    let report = parse_str(&mut config, &text)?;
    Ok((config, report))
}

/// Parses config text into `config`, collecting warnings and unknown keys.
///
/// Lines are processed like C `config_read_file` + `parse_line`: comment lines
/// and lines without `=` are skipped, the split is at the first `=`, and both
/// sides are stripped with GLib whitespace rules. Parsing always succeeds;
/// malformed values only produce warnings.
pub fn parse_str(config: &mut Config, text: &str) -> Result<ParseReport, ConfigError> {
    let mut report = ParseReport::default();
    let mut state = ParseState::new(config);

    // split_inclusive mirrors getline(): each slice ends in '\n' except the
    // last line, and parse_line strips a trailing '\r' like g_strstrip.
    for line in text.split_inclusive('\n') {
        if let Some((key, value)) = parse_line(line) {
            add_entry(config, &key, &value, &mut report, &mut state);
        }
    }

    // C ignores unknown panel_items letters without a message. Log them for
    // the CLI after all line warnings: this is a post-parse scan, so the
    // warnings are not interleaved in file order with per-line warnings.
    for character in config.panel.items.chars() {
        if !"LTBSCF:EP".contains(character) {
            report.warn(format!(
                "tint2: invalid panel_items character '{character}'"
            ));
        }
    }

    Ok(report)
}

/// C `extract_values` token lookup: missing tokens act as empty strings.
fn token(tokens: &[String], index: usize) -> &str {
    tokens.get(index).map_or("", String::as_str)
}

/// C-locale whitespace, used by `atof`.
fn is_c_space(byte: u8) -> bool {
    matches!(byte, b' ' | b'\t' | b'\n' | b'\x0b' | b'\x0c' | b'\r')
}

/// C `atof` (decimal `strtod` prefix) semantics.
///
/// Optional whitespace and sign, then a decimal mantissa and optional
/// exponent; parsing stops at the first character that cannot continue the
/// number. Unlike C this does not accept hex floats, `inf` or `nan`; config
/// keys using it (`autohide_*_timeout`, `tooltip_*_timeout`,
/// `scale_relative_to_*`, `color_stop`) only ever contain decimal numbers.
fn c_atof(s: &str) -> f64 {
    let bytes = s.as_bytes();
    let mut index = 0;
    while index < bytes.len() && is_c_space(bytes[index]) {
        index += 1;
    }
    let start = index;

    if index < bytes.len() && (bytes[index] == b'+' || bytes[index] == b'-') {
        index += 1;
    }

    let mut has_digits = false;
    while index < bytes.len() && bytes[index].is_ascii_digit() {
        index += 1;
        has_digits = true;
    }
    if index < bytes.len() && bytes[index] == b'.' {
        index += 1;
        while index < bytes.len() && bytes[index].is_ascii_digit() {
            index += 1;
            has_digits = true;
        }
    }
    if !has_digits {
        return 0.0;
    }

    // Only consume an exponent when it has at least one digit, like strtod.
    if index < bytes.len() && (bytes[index] == b'e' || bytes[index] == b'E') {
        let mut end = index + 1;
        if end < bytes.len() && (bytes[end] == b'+' || bytes[end] == b'-') {
            end += 1;
        }
        let digits_start = end;
        while end < bytes.len() && bytes[end].is_ascii_digit() {
            end += 1;
        }
        if end > digits_start {
            index = end;
        }
    }

    s[start..index].parse::<f64>().unwrap_or(0.0)
}

/// Parses a color from already-split tokens: RGB first, alpha percent second.
///
/// Missing alpha uses `default_alpha`; an empty or non-numeric alpha is
/// `atoi("") == 0`, and alpha is not clamped (C behavior).
fn parse_color_tokens(tokens: &[String], default_alpha: f64) -> Color {
    let mut color = Color::parse_rgb(token(tokens, 0));
    color.alpha = match tokens.get(1) {
        Some(percent) => f64::from(c_atoi(percent)) / 100.0,
        None => default_alpha,
    };
    color
}

/// Parses `RGB [alpha]` with at most three space-separated tokens.
fn parse_color(spec: &str, default_alpha: f64) -> Color {
    parse_color_tokens(&extract_values(spec, 3), default_alpha)
}

/// C `panel_size` token handling: text before the first `%` plus the
/// percentage flag. `atoi` parses the fraction digits (`"100%"` -> 100).
fn split_percent(token: &str) -> (&str, bool) {
    match token.find('%') {
        Some(position) => (&token[..position], true),
        None => (token, false),
    }
}

/// Valid index into a background/gradient array, or `None` (C `-1`).
fn index_in_range(value: &str, count: usize) -> Option<usize> {
    let id = c_atoi(value);
    if id >= 0 && (id as usize) < count {
        Some(id as usize)
    } else {
        None
    }
}

/// Background id with C's out-of-range fallback to 0.
fn background_id(value: &str, count: usize) -> usize {
    index_in_range(value, count).unwrap_or(0)
}

/// Whether `key` belongs to a `task*_FAMILY` key family.
///
/// C uses the unanchored regex `task.*_FAMILY`. This check is suffix-anchored
/// instead: the key must contain `task`, and the text after the first `task`
/// must end with `_FAMILY`. Every real C key of these families has that shape,
/// so the accepted keys are the same.
fn task_matches_family(key: &str, family: &str) -> bool {
    let suffix = format!("_{family}");
    match key.find("task") {
        Some(position) => key[position + "task".len()..].ends_with(&suffix),
        None => false,
    }
}

/// Maps C `get_task_status` tokens.
///
/// `normal` and every unknown token return `None`, matching C's `-1`. The
/// caller still recognizes the matching key family and silently ignores it,
/// exactly like C's regex arms (no value applied, no invalid-option warning).
fn task_state_from_status(status: &str) -> Option<TaskState> {
    match status {
        "active" => Some(TaskState::Active),
        "iconified" => Some(TaskState::Iconified),
        "urgent" => Some(TaskState::Urgent),
        _ => None,
    }
}

/// Resolves the [`TaskState`] for a `task*_FAMILY` key like C.
///
/// C splits the key on `_` and uses `Normal` when the split has exactly three
/// parts, otherwise `get_task_status(parts[1])`. Any other part count still
/// reads `parts[1]`; `normal` and unknown states return `None` (C `-1`), and
/// the caller ignores those keys without applying a value or warning.
fn task_state_from_key(key: &str, family: &str) -> Option<TaskState> {
    if !task_matches_family(key, family) {
        return None;
    }
    let parts: Vec<&str> = key.split('_').collect();
    if parts.len() == 3 {
        Some(TaskState::Normal)
    } else {
        task_state_from_status(parts.get(1).copied().unwrap_or(""))
    }
}

/// Byte-length truncation that never splits a UTF-8 code point.
fn truncate_utf8(s: &str, max: usize) -> &str {
    if s.len() <= max {
        return s;
    }
    let mut end = max;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    &s[..end]
}

/// C `get_or_create_last_execp()`: warn once when no `execp = new` has been
/// seen, then return the last object.
fn execp_mut<'a>(config: &'a mut Config, report: &mut ParseReport) -> &'a mut ExecpConfig {
    if config.execps.is_empty() {
        report.warn("tint2: Warning: execp items should start with 'execp = new'");
        config.execps.push(ExecpConfig::default());
    }
    let index = config.execps.len() - 1;
    &mut config.execps[index]
}

/// C `get_or_create_last_button()`.
fn button_mut<'a>(config: &'a mut Config, report: &mut ParseReport) -> &'a mut ButtonConfig {
    if config.buttons.is_empty() {
        report.warn("tint2: Warning: button items should start with 'button = new'");
        config.buttons.push(ButtonConfig::default());
    }
    let index = config.buttons.len() - 1;
    &mut config.buttons[index]
}

/// C `get_or_create_last_separator()`.
fn separator_mut<'a>(config: &'a mut Config, report: &mut ParseReport) -> &'a mut SeparatorConfig {
    if config.separators.is_empty() {
        report.warn("tint2: Warning: separator items should start with 'separator = new'");
        config.separators.push(SeparatorConfig::default());
    }
    let index = config.separators.len() - 1;
    &mut config.separators[index]
}

/// C `if (strlen(value) > 0) strdup(value)`: empty values leave the old value.
fn set_if_non_empty(slot: &mut Option<String>, value: &str) {
    if !value.is_empty() {
        *slot = Some(value.to_owned());
    }
}

/// C `free_and_null(...)` followed by `if (strlen(value) > 0) strdup(value)`:
/// execp/button commands are cleared by an empty key.
fn set_command(slot: &mut Option<String>, value: &str) {
    *slot = (!value.is_empty()).then(|| value.to_owned());
}

/// C `extract_values` + three `atoi` calls for `*_icon_asb`.
fn asb_from_tokens(tokens: &[String]) -> Asb {
    Asb::new(
        c_atoi(token(tokens, 0)),
        c_atoi(token(tokens, 1)),
        c_atoi(token(tokens, 2)),
    )
}

/// C `get_action` applied to one `mouse_*` slot.
fn set_mouse_action(action: &mut MouseAction, value: &str, report: &mut ParseReport) {
    match MouseAction::from_config_str(value) {
        Some(parsed) => *action = parsed,
        None => report.warn(format!(
            "tint2: Error: unrecognized action '{value}'. Please fix your config file."
        )),
    }
}

/// One config key/value, mirroring C `add_entry`.
fn add_entry(
    config: &mut Config,
    key: &str,
    value: &str,
    report: &mut ParseReport,
    state: &mut ParseState,
) {
    match key {
        /* Background and border */
        "scale_relative_to_dpi" => config.ui_scale_dpi_ref = c_atof(value),
        "scale_relative_to_screen_height" => config.ui_scale_monitor_size_ref = c_atof(value),
        "rounded" => {
            // 'rounded' opens a new background. Inherit the previous
            // background's unset hover/pressed colors in C order first.
            if let Some(background) = config.backgrounds.last_mut() {
                if !state.read_bg_color_hover {
                    background.fill_hover = background.fill;
                }
                if !state.read_border_color_hover {
                    background.border_hover = background.border;
                }
                if !state.read_bg_color_press {
                    background.fill_pressed = background.fill_hover;
                }
                if !state.read_border_color_press {
                    background.border_pressed = background.border_hover;
                }
            }
            config.backgrounds.push(Background {
                radius: c_atoi(value),
                ..Background::default()
            });
            state.reset();
        }
        "border_width" => {
            if let Some(background) = config.backgrounds.last_mut() {
                background.border_width = c_atoi(value);
            }
        }
        "border_sides" => {
            if let Some(background) = config.backgrounds.last_mut() {
                background.border_mask = BorderSides::from_letters(value);
                if background.border_mask.is_empty() {
                    background.border_width = 0;
                }
            }
        }
        "background_color" => {
            if let Some(background) = config.backgrounds.last_mut() {
                background.fill = parse_color(value, 0.5);
            }
        }
        "border_color" => {
            if let Some(background) = config.backgrounds.last_mut() {
                background.border = parse_color(value, 0.5);
            }
        }
        "background_color_hover" => {
            if let Some(background) = config.backgrounds.last_mut() {
                background.fill_hover = parse_color(value, 0.5);
                background.fill_hover_set = true;
            }
            state.read_bg_color_hover = true;
        }
        "border_color_hover" => {
            if let Some(background) = config.backgrounds.last_mut() {
                background.border_hover = parse_color(value, 0.5);
                background.border_hover_set = true;
            }
            state.read_border_color_hover = true;
        }
        "background_color_pressed" => {
            if let Some(background) = config.backgrounds.last_mut() {
                background.fill_pressed = parse_color(value, 0.5);
                background.fill_pressed_set = true;
            }
            state.read_bg_color_press = true;
        }
        "border_color_pressed" => {
            if let Some(background) = config.backgrounds.last_mut() {
                background.border_pressed = parse_color(value, 0.5);
                background.border_pressed_set = true;
            }
            state.read_border_color_press = true;
        }
        "gradient_id" => {
            let count = config.gradients.len();
            if let (Some(background), Some(id)) =
                (config.backgrounds.last_mut(), index_in_range(value, count))
            {
                background.gradient_ids[MouseState::Normal as usize] = Some(id);
            }
        }
        "gradient_id_hover" | "hover_gradient_id" => {
            let count = config.gradients.len();
            if let (Some(background), Some(id)) =
                (config.backgrounds.last_mut(), index_in_range(value, count))
            {
                background.gradient_ids[MouseState::Over as usize] = Some(id);
            }
        }
        "gradient_id_pressed" | "pressed_gradient_id" => {
            let count = config.gradients.len();
            if let (Some(background), Some(id)) =
                (config.backgrounds.last_mut(), index_in_range(value, count))
            {
                background.gradient_ids[MouseState::Down as usize] = Some(id);
            }
        }
        "border_content_tint_weight" => {
            if let Some(background) = config.backgrounds.last_mut() {
                background.border_content_tint_weight =
                    (f64::from(c_atoi(value)) / 100.0).clamp(0.0, 1.0);
            }
        }
        "background_content_tint_weight" => {
            if let Some(background) = config.backgrounds.last_mut() {
                background.fill_content_tint_weight =
                    (f64::from(c_atoi(value)) / 100.0).clamp(0.0, 1.0);
            }
        }

        /* Gradients */
        "gradient" => {
            let kind = match value {
                "horizontal" => GradientKind::Horizontal,
                "vertical" => GradientKind::Vertical,
                "radial" => GradientKind::Radial,
                _ => {
                    report.warn(format!("tint2: Invalid gradient type: {value}"));
                    GradientKind::Vertical
                }
            };
            config.gradients.push(Gradient::new(kind));
        }
        "start_color" => {
            if let Some(gradient) = config.gradients.last_mut() {
                gradient.start_color = parse_color(value, 0.5);
            }
        }
        "end_color" => {
            if let Some(gradient) = config.gradients.last_mut() {
                gradient.end_color = parse_color(value, 0.5);
            }
        }
        "color_stop" => {
            let tokens = extract_values(value, 3);
            let offset = c_atof(token(&tokens, 0)) / 100.0;
            let color = parse_color_tokens(tokens.get(1..).unwrap_or_default(), 0.5);
            if let Some(gradient) = config.gradients.last_mut() {
                gradient.stops.push(ColorStop { color, offset });
            }
        }

        /* Panel */
        "panel_monitor" => config.panel.monitor = MonitorSelection::from_config_token(value),
        "panel_shrink" => config.panel.shrink = c_atoi(value) != 0,
        "panel_size" => {
            let tokens = extract_values(value, 3);
            if let Some(width) = tokens.first() {
                let (digits, fractional) = split_percent(width);
                config.panel.width = c_atoi(digits);
                if fractional {
                    config.panel.fractional_width = true;
                }
                if config.panel.width == 0 {
                    // full width mode
                    config.panel.width = 100;
                    config.panel.fractional_width = true;
                }
            }
            if let Some(height) = tokens.get(1) {
                let (digits, fractional) = split_percent(height);
                config.panel.height = c_atoi(digits);
                if fractional {
                    config.panel.fractional_height = true;
                }
            }
        }
        "panel_items" => {
            config.panel.items_set = true;
            config.panel.items = value.to_owned();
            // C `new_config_file = TRUE` plus the `S` scan: legacy append
            // arms are disabled from here on and the systray flag follows the
            // explicit string.
            state.systray_enabled = value.contains('S');
        }
        "panel_margin" => {
            let tokens = extract_values(value, 3);
            if let Some(x) = tokens.first() {
                config.panel.margin_x = c_atoi(x);
                if let Some(y) = tokens.get(1) {
                    config.panel.margin_y = c_atoi(y);
                }
            }
        }
        "panel_padding" => {
            let tokens = extract_values(value, 3);
            if let Some(first) = tokens.first() {
                config.panel.padding_xlr = c_atoi(first);
                config.panel.padding_x = config.panel.padding_xlr;
                if let Some(padding_y) = tokens.get(1) {
                    config.panel.padding_y = c_atoi(padding_y);
                }
                if let Some(spacing) = tokens.get(2) {
                    config.panel.padding_x = c_atoi(spacing);
                }
            }
        }
        "panel_position" => {
            config.panel.position_set = true;
            let tokens = extract_values(value, 3);
            config.panel.position = match token(&tokens, 0) {
                "top" => Position::TOP,
                "bottom" => Position::BOTTOM,
                _ => Position::CENTER,
            };
            config.panel.position |= match tokens.get(1).map(String::as_str) {
                Some("left") => Position::LEFT,
                Some("right") => Position::RIGHT,
                Some(_) | None => Position::CENTER,
            };
            config.panel.horizontal = tokens.get(2).is_none_or(|axis| axis != "vertical");
        }
        "font_shadow" => config.panel.font_shadow = c_atoi(value) != 0,
        "panel_background_id" => {
            config.panel.background = background_id(value, config.backgrounds.len());
        }
        "wm_menu" => config.panel.wm_menu = c_atoi(value) != 0,
        "panel_dock" => config.panel.dock = c_atoi(value) != 0,
        "panel_pivot_struts" => config.panel.pivot_struts = c_atoi(value) != 0,
        "urgent_nb_of_blink" => config.panel.urgent_blink_count = c_atoi(value),
        "panel_layer" => {
            config.panel.layer = match value {
                "bottom" => Layer::Bottom,
                "top" => Layer::Top,
                _ => Layer::Normal,
            };
        }
        "disable_transparency" => config.panel.disable_transparency = c_atoi(value) != 0,
        "panel_window_name" => {
            if !value.is_empty() {
                config.panel.window_name = value.to_owned();
            }
        }
        "autohide" => config.panel.autohide = c_atoi(value) != 0,
        "autohide_show_timeout" => {
            config.panel.autohide_show_ms = (1000.0 * c_atof(value)) as i32;
        }
        "autohide_hide_timeout" => {
            config.panel.autohide_hide_ms = (1000.0 * c_atof(value)) as i32;
        }
        "strut_policy" => {
            config.panel.strut_policy = match value {
                "follow_size" => StrutPolicy::FollowSize,
                "none" => StrutPolicy::None,
                _ => StrutPolicy::Minimum,
            };
        }
        "autohide_height" => {
            config.panel.autohide_height = c_atoi(value);
            if config.panel.autohide_height == 0 {
                // autohide needs height > 0
                config.panel.autohide_height = 1;
            }
        }

        /* Taskbar */
        "taskbar_mode" => {
            config.taskbar.mode = if value == "multi_desktop" {
                TaskbarMode::MultiDesktop
            } else {
                TaskbarMode::SingleDesktop
            };
        }
        "taskbar_distribute_size" => config.taskbar.distribute_size = c_atoi(value) != 0,
        "taskbar_padding" => {
            let tokens = extract_values(value, 3);
            if let Some(first) = tokens.first() {
                config.taskbar.padding_xlr = c_atoi(first);
                config.taskbar.padding_x = config.taskbar.padding_xlr;
                if let Some(padding_y) = tokens.get(1) {
                    config.taskbar.padding_y = c_atoi(padding_y);
                }
                if let Some(spacing) = tokens.get(2) {
                    config.taskbar.padding_x = c_atoi(spacing);
                }
            }
        }
        "taskbar_background_id" => {
            let id = background_id(value, config.backgrounds.len());
            config.taskbar.set_background_id(TaskbarState::Normal, id);
        }
        "taskbar_active_background_id" => {
            let id = background_id(value, config.backgrounds.len());
            config.taskbar.set_background_id(TaskbarState::Active, id);
        }
        "taskbar_name" => config.taskbar.name.enabled = c_atoi(value) != 0,
        "taskbar_name_padding" => {
            let tokens = extract_values(value, 3);
            if let Some(first) = tokens.first() {
                config.taskbar.name.padding_xlr = c_atoi(first);
                config.taskbar.name.padding_x = config.taskbar.name.padding_xlr;
                if let Some(padding_y) = tokens.get(1) {
                    config.taskbar.name.padding_y = c_atoi(padding_y);
                }
            }
        }
        "taskbar_name_background_id" => {
            let id = background_id(value, config.backgrounds.len());
            config
                .taskbar
                .set_background_name_id(TaskbarState::Normal, id);
        }
        "taskbar_name_active_background_id" => {
            let id = background_id(value, config.backgrounds.len());
            config
                .taskbar
                .set_background_name_id(TaskbarState::Active, id);
        }
        "taskbar_name_font" => {
            config.taskbar.name.font = Some(value.to_owned());
            config.taskbar.name.has_font = true;
        }
        "taskbar_name_font_color" => {
            config.taskbar.name.font_color = parse_color(value, 0.5);
        }
        "taskbar_name_active_font_color" => {
            config.taskbar.name.active_font_color = parse_color(value, 0.5);
        }
        "taskbar_hide_inactive_tasks" => {
            config.taskbar.hide_inactive_tasks = c_atoi(value) != 0;
        }
        "taskbar_hide_different_monitor" => {
            config.taskbar.hide_different_monitor = c_atoi(value) != 0;
        }
        "taskbar_hide_different_desktop" => {
            config.taskbar.hide_different_desktop = c_atoi(value) != 0;
        }
        "taskbar_hide_if_empty" => config.taskbar.hide_if_empty = c_atoi(value) != 0,
        "taskbar_always_show_all_desktop_tasks" => {
            config.taskbar.always_show_all_desktop_tasks = c_atoi(value) != 0;
        }
        "taskbar_sort_order" => {
            config.taskbar.sort = match value {
                "center" => TaskbarSort::Center,
                "title" => TaskbarSort::Title,
                "application" => TaskbarSort::Application,
                "lru" => TaskbarSort::Lru,
                "mru" => TaskbarSort::Mrv,
                _ => TaskbarSort::NoSort,
            };
        }
        "task_align" => {
            config.taskbar.alignment = match value {
                "center" => Alignment::Center,
                "right" => Alignment::Right,
                _ => Alignment::Left,
            };
        }

        /* Task */
        "task_text" => config.task.text = c_atoi(value) != 0,
        "task_icon" => config.task.icon = c_atoi(value) != 0,
        "task_centered" => config.task.centered = c_atoi(value) != 0,
        "task_width" => {
            // old parameter, kept for backward compatibility
            config.task.maximum_width = c_atoi(value);
            config.task.maximum_height = 30;
        }
        "task_maximum_size" => {
            let tokens = extract_values(value, 3);
            if let Some(width) = tokens.first() {
                config.task.maximum_width = c_atoi(width);
                config.task.maximum_height = match tokens.get(1) {
                    Some(height) => c_atoi(height),
                    None => config.task.maximum_width,
                };
            }
        }
        "task_padding" => {
            let tokens = extract_values(value, 3);
            if let Some(first) = tokens.first() {
                config.task.padding_xlr = c_atoi(first);
                config.task.padding_x = config.task.padding_xlr;
                if let Some(padding_y) = tokens.get(1) {
                    config.task.padding_y = c_atoi(padding_y);
                }
                if let Some(spacing) = tokens.get(2) {
                    config.task.padding_x = c_atoi(spacing);
                }
            }
        }
        "task_font" => {
            config.task.font = Some(value.to_owned());
            config.task.has_font = true;
        }
        // "tooltip" is deprecated but kept for backwards compatibility.
        "task_tooltip" | "tooltip" => config.task.tooltip = c_atoi(value) != 0,
        "task_thumbnail" => config.task.thumbnail = c_atoi(value) != 0,
        "task_thumbnail_size" => {
            config.task.thumbnail_width = c_atoi(value).max(8);
        }

        /* Systray */
        "systray_padding" => {
            // Legacy config (no panel_items seen): enable the systray and
            // append S, but only the first time (C `systray_enabled == 0`).
            if !config.panel.items_set && !state.systray_enabled {
                state.systray_enabled = true;
                config.panel.items.push('S');
            }
            let tokens = extract_values(value, 3);
            if let Some(first) = tokens.first() {
                config.systray.padding_xlr = c_atoi(first);
                config.systray.padding_x = config.systray.padding_xlr;
                if let Some(padding_y) = tokens.get(1) {
                    config.systray.padding_y = c_atoi(padding_y);
                }
                if let Some(spacing) = tokens.get(2) {
                    config.systray.padding_x = c_atoi(spacing);
                }
            }
        }
        "systray_background_id" => {
            config.systray.background = background_id(value, config.backgrounds.len());
        }
        "systray_sort" => {
            // An unknown value leaves the previous sort method (C keeps it).
            config.systray.sort = match value {
                "descending" => SystraySort::Descending,
                "ascending" => SystraySort::Ascending,
                "left2right" => SystraySort::Left2Right,
                "right2left" => SystraySort::Right2Left,
                _ => config.systray.sort,
            };
        }
        "systray_icon_size" => config.systray.icon_size = c_atoi(value),
        "systray_icon_asb" => {
            config.systray.icon_asb = asb_from_tokens(&extract_values(value, 3));
        }
        "systray_monitor" => {
            // C clamps to `MAX(0, config_get_monitor(value))` at runtime; the
            // raw selection is kept here (see Config::finalize docs).
            config.systray.monitor = MonitorSelection::from_config_token(value);
        }
        "systray_name_filter" => {
            if config.systray.name_filter.is_some() {
                report.warn(
                    "tint2: Error: duplicate option 'systray_name_filter'. Please use it only once. See https://gitlab.com/o9000/tint2/issues/652",
                );
            }
            config.systray.name_filter = Some(value.to_owned());
        }

        /* Launcher */
        "launcher_padding" => {
            let tokens = extract_values(value, 3);
            if let Some(first) = tokens.first() {
                config.launcher.padding_xlr = c_atoi(first);
                config.launcher.padding_x = config.launcher.padding_xlr;
                if let Some(padding_y) = tokens.get(1) {
                    config.launcher.padding_y = c_atoi(padding_y);
                }
                if let Some(spacing) = tokens.get(2) {
                    config.launcher.padding_x = c_atoi(spacing);
                }
            }
        }
        "launcher_background_id" => {
            config.launcher.background = background_id(value, config.backgrounds.len());
        }
        "launcher_icon_background_id" => {
            config.launcher.icon_background = background_id(value, config.backgrounds.len());
        }
        "launcher_icon_size" => config.launcher.icon_size = c_atoi(value),
        "launcher_item_app" => config.launcher.item_apps.push(expand_tilde(value)),
        "launcher_apps_dir" => config.launcher.apps_dirs.push(expand_tilde(value)),
        "launcher_icon_theme" => {
            // Stored even when empty: C frees the XSETTINGS-derived default
            // and keeps an empty configured theme.
            config.launcher.icon_theme = Some(value.to_owned());
        }
        "launcher_icon_theme_override" => {
            config.launcher.icon_theme_override = c_atoi(value) != 0;
        }
        "launcher_icon_asb" => {
            config.launcher.icon_asb = asb_from_tokens(&extract_values(value, 3));
        }
        "launcher_tooltip" => config.launcher.tooltip = c_atoi(value) != 0,

        /* Clock */
        "time1_format" => {
            // Legacy config: C appends a C to panel_items_order even when the
            // value is empty (clock_enabled = TRUE is unconditional there).
            if !config.panel.items_set {
                config.panel.items.push('C');
            }
            set_if_non_empty(&mut config.clock.time1_format, value);
        }
        "time2_format" => set_if_non_empty(&mut config.clock.time2_format, value),
        "time1_font" => {
            config.clock.time1_font = Some(value.to_owned());
            config.clock.time1_has_font = true;
        }
        "time1_timezone" => set_if_non_empty(&mut config.clock.time1_timezone, value),
        "time2_timezone" => set_if_non_empty(&mut config.clock.time2_timezone, value),
        "time2_font" => {
            config.clock.time2_font = Some(value.to_owned());
            config.clock.time2_has_font = true;
        }
        "clock_font_color" => config.clock.font_color = parse_color(value, 0.5),
        "clock_padding" => {
            let tokens = extract_values(value, 3);
            if let Some(first) = tokens.first() {
                config.clock.padding_xlr = c_atoi(first);
                config.clock.padding_x = config.clock.padding_xlr;
                if let Some(padding_y) = tokens.get(1) {
                    config.clock.padding_y = c_atoi(padding_y);
                }
                if let Some(spacing) = tokens.get(2) {
                    config.clock.padding_x = c_atoi(spacing);
                }
            }
        }
        "clock_background_id" => {
            config.clock.background = background_id(value, config.backgrounds.len());
        }
        "clock_tooltip" => set_if_non_empty(&mut config.clock.tooltip_format, value),
        "clock_tooltip_timezone" => {
            set_if_non_empty(&mut config.clock.tooltip_timezone, value);
        }
        "clock_lclick_command" => set_if_non_empty(&mut config.clock.lclick_command, value),
        "clock_mclick_command" => set_if_non_empty(&mut config.clock.mclick_command, value),
        "clock_rclick_command" => set_if_non_empty(&mut config.clock.rclick_command, value),
        "clock_uwheel_command" => set_if_non_empty(&mut config.clock.uwheel_command, value),
        "clock_dwheel_command" => set_if_non_empty(&mut config.clock.dwheel_command, value),

        /* Battery */
        "battery_low_status" => {
            let status = c_atoi(value);
            config.battery.low_status = if (0..=100).contains(&status) {
                status as i8
            } else {
                0
            };
        }
        "battery_lclick_command" => set_if_non_empty(&mut config.battery.lclick_command, value),
        "battery_mclick_command" => set_if_non_empty(&mut config.battery.mclick_command, value),
        "battery_rclick_command" => set_if_non_empty(&mut config.battery.rclick_command, value),
        "battery_uwheel_command" => set_if_non_empty(&mut config.battery.uwheel_command, value),
        "battery_dwheel_command" => set_if_non_empty(&mut config.battery.dwheel_command, value),
        "battery_low_cmd" => set_if_non_empty(&mut config.battery.low_cmd, value),
        "battery_full_cmd" => set_if_non_empty(&mut config.battery.full_cmd, value),
        "ac_connected_cmd" => set_if_non_empty(&mut config.battery.ac_connected_cmd, value),
        "ac_disconnected_cmd" => {
            set_if_non_empty(&mut config.battery.ac_disconnected_cmd, value);
        }
        "bat1_font" => {
            config.battery.bat1_font = Some(value.to_owned());
            config.battery.bat1_has_font = true;
        }
        "bat2_font" => {
            config.battery.bat2_font = Some(value.to_owned());
            config.battery.bat2_has_font = true;
        }
        "bat1_format" => set_if_non_empty(&mut config.battery.bat1_format, value),
        "bat2_format" => set_if_non_empty(&mut config.battery.bat2_format, value),
        "battery_font_color" => config.battery.font_color = parse_color(value, 0.5),
        "battery_padding" => {
            let tokens = extract_values(value, 3);
            if let Some(first) = tokens.first() {
                config.battery.padding_xlr = c_atoi(first);
                config.battery.padding_x = config.battery.padding_xlr;
                if let Some(padding_y) = tokens.get(1) {
                    config.battery.padding_y = c_atoi(padding_y);
                }
                if let Some(spacing) = tokens.get(2) {
                    config.battery.padding_x = c_atoi(spacing);
                }
            }
        }
        "battery_background_id" => {
            config.battery.background = background_id(value, config.backgrounds.len());
        }
        "battery_hide" => {
            let hide = c_atoi(value);
            config.battery.percentage_hide = if hide == 0 { 101 } else { hide };
        }
        "battery_tooltip" => config.battery.tooltip = c_atoi(value) != 0,

        /* Separator */
        "separator" => config.separators.push(SeparatorConfig::default()),
        "separator_background_id" => {
            let id = background_id(value, config.backgrounds.len());
            separator_mut(config, report).background = id;
        }
        "separator_color" => {
            separator_mut(config, report).color = parse_color(value, 0.5);
        }
        "separator_style" => {
            let separator = separator_mut(config, report);
            match value {
                "empty" => separator.style = SeparatorStyle::Empty,
                "line" => separator.style = SeparatorStyle::Line,
                "dots" => separator.style = SeparatorStyle::Dots,
                // An invalid value leaves the previous style (C keeps it).
                _ => report.warn(format!("tint2: Invalid separator_style value: {value}")),
            }
        }
        "separator_size" => {
            separator_mut(config, report).thickness = c_atoi(value);
        }
        "separator_padding" => {
            let tokens = extract_values(value, 3);
            if let Some(first) = tokens.first() {
                let separator = separator_mut(config, report);
                separator.padding_xlr = c_atoi(first);
                separator.padding_x = separator.padding_xlr;
                if let Some(padding_y) = tokens.get(1) {
                    separator.padding_y = c_atoi(padding_y);
                }
                if let Some(spacing) = tokens.get(2) {
                    separator.padding_x = c_atoi(spacing);
                }
            }
        }

        /* Execp */
        "execp" => config.execps.push(ExecpConfig::default()),
        "execp_name" => {
            let execp = execp_mut(config, report);
            execp.name.clear();
            if value.len() > 20 {
                report.warn(format!(
                    "tint2: execp_name cannot be more than 20 bytes: '{value}'"
                ));
                // C leaves the name empty; the plan requires a 20-byte
                // truncation at a UTF-8 boundary instead.
                execp.name = truncate_utf8(value, 20).to_owned();
            } else if !value.is_empty() {
                execp.name = value.to_owned();
            }
        }
        "execp_command" => {
            let execp = execp_mut(config, report);
            set_command(&mut execp.command, value);
        }
        "execp_interval" => {
            let interval = c_atoi(value);
            let execp = execp_mut(config, report);
            execp.interval = 0;
            if interval < 0 {
                report.warn("tint2: execp_interval must be an integer >= 0");
            } else {
                execp.interval = interval;
            }
        }
        "execp_monitor" => {
            let execp = execp_mut(config, report);
            execp.monitor = MonitorSelection::from_config_token(value);
        }
        "execp_has_icon" => execp_mut(config, report).has_icon = c_atoi(value) != 0,
        "execp_continuous" => execp_mut(config, report).continuous = c_atoi(value),
        "execp_markup" => execp_mut(config, report).has_markup = c_atoi(value) != 0,
        "execp_cache_icon" => execp_mut(config, report).cache_icon = c_atoi(value) != 0,
        "execp_tooltip" => {
            let execp = execp_mut(config, report);
            // Unlike the formats, an empty tooltip still marks a user tooltip.
            execp.tooltip = Some(value.to_owned());
            execp.has_user_tooltip = true;
        }
        "execp_font" => {
            let execp = execp_mut(config, report);
            execp.font = Some(value.to_owned());
            execp.has_font = true;
        }
        "execp_font_color" => {
            execp_mut(config, report).font_color = parse_color(value, 0.5);
        }
        "execp_padding" => {
            let tokens = extract_values(value, 3);
            if let Some(first) = tokens.first() {
                let execp = execp_mut(config, report);
                execp.padding_xlr = c_atoi(first);
                execp.padding_x = c_atoi(first);
                execp.padding_y = match tokens.get(1) {
                    Some(padding_y) => c_atoi(padding_y),
                    None => 0,
                };
                if let Some(spacing) = tokens.get(2) {
                    execp.padding_x = c_atoi(spacing);
                }
            }
        }
        "execp_background_id" => {
            let id = background_id(value, config.backgrounds.len());
            execp_mut(config, report).background = id;
        }
        "execp_centered" => execp_mut(config, report).centered = c_atoi(value) != 0,
        "execp_icon_w" => {
            let width = c_atoi(value);
            let execp = execp_mut(config, report);
            if width < 0 {
                report.warn("tint2: execp_icon_w must be an integer >= 0");
            } else {
                execp.icon_w = width;
            }
        }
        "execp_icon_h" => {
            let height = c_atoi(value);
            let execp = execp_mut(config, report);
            if height < 0 {
                report.warn("tint2: execp_icon_h must be an integer >= 0");
            } else {
                execp.icon_h = height;
            }
        }
        "execp_lclick_command" => {
            let execp = execp_mut(config, report);
            set_command(&mut execp.lclick_command, value);
        }
        "execp_mclick_command" => {
            let execp = execp_mut(config, report);
            set_command(&mut execp.mclick_command, value);
        }
        "execp_rclick_command" => {
            let execp = execp_mut(config, report);
            set_command(&mut execp.rclick_command, value);
        }
        "execp_uwheel_command" => {
            let execp = execp_mut(config, report);
            set_command(&mut execp.uwheel_command, value);
        }
        "execp_dwheel_command" => {
            let execp = execp_mut(config, report);
            set_command(&mut execp.dwheel_command, value);
        }

        /* Button */
        "button" => config.buttons.push(ButtonConfig::default()),
        "button_icon" => {
            // Empty icon names do not create an implicit button in C.
            if !value.is_empty() {
                let icon = expand_tilde(value);
                button_mut(config, report).icon_name = Some(icon);
            }
        }
        "button_text" => {
            if !value.is_empty() {
                button_mut(config, report).text = Some(value.to_owned());
            }
        }
        "button_tooltip" => {
            if !value.is_empty() {
                button_mut(config, report).tooltip = Some(value.to_owned());
            }
        }
        "button_font" => {
            let button = button_mut(config, report);
            button.font = Some(value.to_owned());
            button.has_font = true;
        }
        "button_font_color" => {
            button_mut(config, report).font_color = parse_color(value, 0.5);
        }
        "button_padding" => {
            let tokens = extract_values(value, 3);
            if let Some(first) = tokens.first() {
                let button = button_mut(config, report);
                button.padding_xlr = c_atoi(first);
                button.padding_x = c_atoi(first);
                button.padding_y = match tokens.get(1) {
                    Some(padding_y) => c_atoi(padding_y),
                    None => 0,
                };
                if let Some(spacing) = tokens.get(2) {
                    button.padding_x = c_atoi(spacing);
                }
            }
        }
        "button_max_icon_size" => {
            button_mut(config, report).max_icon_size = c_atoi(value).max(0);
        }
        "button_background_id" => {
            let id = background_id(value, config.backgrounds.len());
            button_mut(config, report).background = id;
        }
        "button_centered" => button_mut(config, report).centered = c_atoi(value) != 0,
        "button_lclick_command" => {
            let button = button_mut(config, report);
            set_command(&mut button.lclick_command, value);
        }
        "button_mclick_command" => {
            let button = button_mut(config, report);
            set_command(&mut button.mclick_command, value);
        }
        "button_rclick_command" => {
            let button = button_mut(config, report);
            set_command(&mut button.rclick_command, value);
        }
        "button_uwheel_command" => {
            let button = button_mut(config, report);
            set_command(&mut button.uwheel_command, value);
        }
        "button_dwheel_command" => {
            let button = button_mut(config, report);
            set_command(&mut button.dwheel_command, value);
        }

        /* Tooltip */
        "tooltip_show_timeout" => {
            config.tooltip.show_timeout_ms = (1000.0 * c_atof(value)) as i32;
        }
        "tooltip_hide_timeout" => {
            config.tooltip.hide_timeout_ms = (1000.0 * c_atof(value)) as i32;
        }
        "tooltip_padding" => {
            let tokens = extract_values(value, 3);
            if let Some(first) = tokens.first() {
                config.tooltip.padding_x = c_atoi(first);
            }
            if let Some(padding_y) = tokens.get(1) {
                config.tooltip.padding_y = c_atoi(padding_y);
            }
        }
        "tooltip_background_id" => {
            config.tooltip.background = background_id(value, config.backgrounds.len());
        }
        "tooltip_font_color" => config.tooltip.font_color = parse_color(value, 0.1),
        "tooltip_font" => {
            config.tooltip.font = Some(value.to_owned());
            config.tooltip.has_font = true;
        }

        /* Mouse actions */
        "mouse_left" => set_mouse_action(&mut config.mouse.left, value, report),
        "mouse_middle" => set_mouse_action(&mut config.mouse.middle, value, report),
        "mouse_right" => set_mouse_action(&mut config.mouse.right, value, report),
        "mouse_scroll_up" => set_mouse_action(&mut config.mouse.scroll_up, value, report),
        "mouse_scroll_down" => {
            set_mouse_action(&mut config.mouse.scroll_down, value, report);
        }
        "mouse_effects" => config.panel.mouse_effects = c_atoi(value) != 0,
        "mouse_hover_icon_asb" => {
            config.panel.mouse_over_asb = asb_from_tokens(&extract_values(value, 3));
        }
        "mouse_pressed_icon_asb" => {
            config.panel.mouse_pressed_asb = asb_from_tokens(&extract_values(value, 3));
        }

        /* Legacy and deprecated options */
        "systray" => {
            if !config.panel.items_set {
                state.systray_enabled = c_atoi(value) != 0;
                if state.systray_enabled {
                    config.panel.items.push('S');
                }
            }
        }
        "battery" => {
            if !config.panel.items_set && c_atoi(value) != 0 {
                config.panel.items.push('B');
            }
        }
        "primary_monitor_first" => report.warn(
            "tint2: deprecated config option \"primary_monitor_first\"\n       Please see the documentation regarding the alternatives.",
        ),
        "startup_notifications" => config.startup_notifications = c_atoi(value) != 0,

        _ => {
            if task_matches_family(key, "font_color") {
                // C's regex arm matches the key, but `get_task_status("normal")`
                // and unknown states return -1: the option is recognized and
                // silently ignored (no value applied, no warning).
                if let Some(task_state) = task_state_from_key(key, "font_color") {
                    let index = task_state as usize;
                    config.task.font_color[index] = parse_color(value, 1.0);
                    config.task.font_color_mask |= 1 << index;
                }
            } else if task_matches_family(key, "icon_asb") {
                if let Some(task_state) = task_state_from_key(key, "icon_asb") {
                    let tokens = extract_values(value, 3);
                    let index = task_state as usize;
                    config.task.icon_asb[index] = Asb::new(
                        c_atoi(token(&tokens, 0)),
                        c_atoi(token(&tokens, 1)),
                        c_atoi(token(&tokens, 2)),
                    );
                    config.task.asb_mask |= 1 << index;
                }
            } else if task_matches_family(key, "background_id") {
                if let Some(task_state) = task_state_from_key(key, "background_id") {
                    let index = task_state as usize;
                    let id = background_id(value, config.backgrounds.len());
                    config.task.background[index] = id;
                    config.task.background_mask |= 1 << index;
                    // C also points the task Area at the normal background;
                    // the model has no separate Area background, consumers use
                    // `background[TaskState::Normal]`.
                    if let Some(background) = config.backgrounds.get(id)
                        && (background.fill_content_tint_weight > 0.0
                            || background.border_content_tint_weight > 0.0)
                    {
                        config.task.has_content_tint = true;
                    }
                }
            } else {
                report.invalid_option(key);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn c_atof_parses_decimal_prefixes() {
        assert_eq!(c_atof("1.5"), 1.5);
        assert_eq!(c_atof("  2"), 2.0);
        assert_eq!(c_atof("+3.25"), 3.25);
        assert_eq!(c_atof("-0.5"), -0.5);
        assert_eq!(c_atof(".5"), 0.5);
        assert_eq!(c_atof("1."), 1.0);
        assert_eq!(c_atof("2e3"), 2000.0);
        assert_eq!(c_atof("1.5e-2"), 0.015);
        assert_eq!(
            c_atof("1e"),
            1.0,
            "an exponent without digits is not consumed"
        );
        assert_eq!(c_atof("12abc"), 12.0);
        assert_eq!(c_atof("1.2.3"), 1.2);
        assert_eq!(c_atof(""), 0.0);
        assert_eq!(c_atof("abc"), 0.0);
        assert_eq!(c_atof("-"), 0.0);
        assert_eq!(c_atof("."), 0.0);
    }

    #[test]
    fn parse_color_uses_defaults_and_c_alpha() {
        let color = parse_color("#112233", 0.5);
        assert_eq!(color.rgb8_tuple(), (0x11, 0x22, 0x33));
        assert!((color.alpha - 0.5).abs() < 1e-9);

        let color = parse_color("#112233 40", 0.5);
        assert!((color.alpha - 0.4).abs() < 1e-9);

        let color = parse_color("#112233 40 99", 0.5);
        assert!((color.alpha - 0.4).abs() < 1e-9);

        let color = parse_color("#112233 ", 1.0);
        assert_eq!(color.alpha, 0.0, "an empty second token is atoi(\"\")");

        let color = parse_color("not-a-color", 1.0);
        assert_eq!(color.rgb8_tuple(), (0, 0, 0));
        assert_eq!(color.alpha, 1.0);

        let color = parse_color("#112233 150", 0.5);
        assert!((color.alpha - 1.5).abs() < 1e-9, "alpha is not clamped");
    }

    #[test]
    fn split_percent_truncates_at_first_percent() {
        assert_eq!(split_percent("100%"), ("100", true));
        assert_eq!(split_percent("50%20"), ("50", true));
        assert_eq!(split_percent("152"), ("152", false));
        assert_eq!(split_percent("%"), ("", true));
    }

    #[test]
    fn task_family_matching_mirrors_c_regex() {
        for (key, expected) in [
            ("task_font_color", TaskState::Normal),
            ("task_active_font_color", TaskState::Active),
            ("task_iconified_font_color", TaskState::Iconified),
            ("task_urgent_font_color", TaskState::Urgent),
            // C uses g_strv_length() == 3 for normal; any other length reads
            // part 1, so extra parts still resolve from the state token.
            ("task_active_extra_font_color", TaskState::Active),
            // Unanchored regex: the prefix before "task" is ignored.
            ("xtask_font_color", TaskState::Normal),
        ] {
            assert_eq!(
                task_state_from_key(key, "font_color"),
                Some(expected),
                "{key}"
            );
        }

        for key in [
            // C get_task_status("normal") is -1: the family matches but the
            // state resolves to nothing, so the key is silently ignored.
            "task_normal_font_color",
            "task_font_color_extra",
            "taskbar_name_font_color",
            "task__font_color",
        ] {
            assert_eq!(task_state_from_key(key, "font_color"), None, "{key}");
        }

        assert_eq!(task_state_from_key("task_font_color", "icon_asb"), None);
        assert_eq!(
            task_state_from_key("task_urgent_icon_asb", "icon_asb"),
            Some(TaskState::Urgent)
        );
    }
}
