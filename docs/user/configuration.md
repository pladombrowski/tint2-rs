# Configuration reference

This is the complete configuration reference for tint2-rs 0.1.0. It documents
the tint2 17.0.2 file format, which tint2-rs accepts unchanged.

- Config files are plain text, one `key = value` per line.
- `#` starts a comment. Blank lines are ignored.
- Trailing `\r` from CRLF files is accepted.
- Unknown keys are reported as warnings; known keys keep tint2 semantics.
- `tint2 --dump-config -c FILE` prints the canonical parsed values.

Adapted from the tint2 17.0.2 manual (GPL-2.0-only).

The command-line options are in [cli.md](cli.md). Installation is in
[install.md](install.md). Intentional behavior differences are in
[divergences](../dev/divergences.md).

## Table of contents

1. [Configuration file grammar](#configuration-file-grammar)
2. [Backgrounds and borders](#backgrounds-and-borders)
3. [Gradients](#gradients)
4. [Panel](#panel)
5. [Launcher](#launcher)
6. [Taskbar and pager](#taskbar-and-pager)
7. [Mouse actions for taskbar buttons](#mouse-actions-for-taskbar-buttons)
8. [System tray](#system-tray)
9. [Clock](#clock)
10. [Tooltip](#tooltip)
11. [Battery](#battery)
12. [Executor](#executor)
13. [Button](#button)
14. [Separator](#separator)
15. [Complete example](#example-configuration)
16. [All accepted keys](#all-accepted-keys)

## Configuration file grammar

A config is a sequence of lines:

```ini
# comment
key = value
```

Object-creating keys start a new object and apply to the following lines:
`rounded` (which opens a background), `gradient`, `button`, `execp` and
`separator`. Backgrounds and gradients are referenced by index later
(`panel_background_id`, `gradient_id`, and so on). Index 0 is the built-in
transparent background (and the built-in gradient); the first object defined
in the file is 1. Buttons, executors and separators are consumed in definition
order by their letters in `panel_items` and have no index key.

### Colors, alpha and ASB

- `#rrggbb` is an sRGB color.
- A trailing percentage is alpha: `#111111 100` is opaque, `#111111 50` is
  half transparent. The default alpha is 50 for backgrounds, borders,
  gradients and most panel widgets, 100 for task font colors and 10 for
  `tooltip_font_color`.
- ASB values are three integers: alpha 0..100, saturation -100..100 and
  brightness -100..100. They adjust an icon or a background's content tint.
- Invalid colors are treated as black; alpha is clamped where the C panel
  clamps it.

### Sizes, percentages and time

- Bare numbers are pixels.
- `%` sizes are relative to the monitor or the parent area, as documented in
  each section. `panel_size = 95% 80` means 95% of the monitor width and
  80 pixels high.
- Timeouts (`autohide_*_timeout`, `tooltip_*_timeout`) are seconds and accept
  decimals.
- `execp_interval` is whole seconds (integer; negative values clamp to 0 with a
  warning).
- `battery_hide` is a battery percentage (or `never`), not a time.
- Fonts use Pango descriptions such as `Sans 10`, `sans bold 9` or
  `Noto Sans 11`.

### Panel items string

`panel_items` is an ordered string:

| Char | Object |
|---|---|
| `P` | button |
| `L` | launcher |
| `T` | taskbar |
| `S` | systray |
| `B` | battery |
| `E` | executor |
| `C` | clock |
| `F` | freespace |
| `:` | separator |

Each character consumes the next object of that type in definition order. When
the `panel_items` key is absent, tint2-rs starts from the legacy taskbar-only
layout, and legacy activation keys such as `systray`, `battery` and
`time1_format` can still add their item. When the key is present but empty, the
panel has no items, and legacy activation keys do not add any. See the
compatibility notes in [divergences](../dev/divergences.md).

### Legacy activation keys

Older tint2 configs enabled widgets without `panel_items`. tint2-rs keeps that
behavior for compatibility:

- `systray = boolean (0 or 1)`: when `panel_items` is absent, appends `S`
  for each non-zero occurrence; duplicate `systray` keys are not deduplicated.
- `systray_padding = ...`: when `panel_items` is absent, appends `S` once,
  unless an earlier `systray = 1` already added one; repeated
  `systray_padding` keys do not append it again.
- `battery = boolean (0 or 1)`: when `panel_items` is absent and the value is
  non-zero, appends `B`.
- `time1_format = ...`: when `panel_items` is absent, appends `C` (even when
  the format value is empty).

These keys only add panel items, and only when `panel_items` is absent; the
value of `time1_format` itself still applies. Once `panel_items` is present,
the implicit append is disabled. `primary_monitor_first`, `task_width`,
`tooltip`, `hover_gradient_id` and `pressed_gradient_id` are other accepted
compatibility spellings; each is described next to the key it replaces.

## Backgrounds and borders

Backgrounds are defined with the following options:

**Define gradients first.** A `gradient_id` used before its gradient is
defined is ignored, so declare every gradient before the backgrounds that
reference it.

- `rounded = number_of_pixels` : the corner radius. This key opens a new
  background; the keys that follow belong to it.

- `border_width = integer` : the border width in pixels.

- `border_sides = LRTB` : the sides to draw the border on (left, right, top,
  bottom). If not specified, all sides are used. An empty or invalid value
  disables the border width.

- `background_color = color opacity`
  - `color` is specified in hex RGB, e.g. #ff0000 is red.
  - `opacity` varies from 0 to 100, where 0 is fully transparent and 100 is
    fully opaque. For a transparent panel you need a running desktop
    compositor (such as picom or compiz).

- `border_color = color opacity`
  - `color` is specified in hex RGB, e.g. #ff0000 is red.
  - `opacity` varies from 0 to 100, where 0 is fully transparent and 100 is
    fully opaque.

- `background_color_hover = color opacity` (default: same as
  `background_color`)
  - Used when the mouse hovers a widget with `mouse_effects = 1`.
  - `color` is specified in hex RGB, e.g. #ff0000 is red.
  - `opacity` varies from 0 to 100.

- `border_color_hover = color opacity` (default: same as `border_color`)
  - Used when the mouse hovers a widget with `mouse_effects = 1`.

- `background_color_pressed = color opacity` (default: same as
  `background_color_hover`)
  - Used while a widget is pressed with `mouse_effects = 1`.

- `border_color_pressed = color opacity` (default: same as
  `border_color_hover`)
  - Used while a widget is pressed with `mouse_effects = 1`.

- `border_content_tint_weight = integer` : mixes the border color with the
  content color (for tasks, the average color of the window icon). Values must
  be between 0 (no mixing) and 100 (fully replaces the color).

- `background_content_tint_weight = integer` : mixes the background color with
  the content color (for tasks, the average color of the window icon). Values
  must be between 0 and 100.

You can define as many backgrounds as you want. For example, the following
config defines two backgrounds:

```
rounded = 1
border_width = 0
background_color = #282828 100
border_color = #000000 0

rounded = 1
border_width = 0
background_color = #f6b655 90
border_color = #cccccc 40
```

tint2-rs automatically identifies each background with a number starting from
1 (1, 2, ...). Afterwards, you can apply a background to objects (panel,
taskbar, task, clock, systray) using the background id, for example:

```
panel_background_id = 1
taskbar_background_id = 0
task_background_id = 0
task_active_background_id = 2
systray_background_id = 0
clock_background_id = 0
```

Identifier 0 refers to a special background that is fully transparent;
identifier 1 applies the first background defined in the config file, and so
on. An id outside the defined range falls back to 0, exactly like C tint2.

The fill path radius is clamped at zero in tint2-rs. With an opaque border the
pixels match C tint2; with a translucent border C can show the fill color
under the border stroke and tint2-rs keeps the fill inside the border inset.
See the fill-radius entry in [divergences](../dev/divergences.md).

### Common mistakes

- Defining `panel_background_id` before the target background exists, or
  leaving `background_color` unset. Backgrounds are read in file order, and an
  unset fill is transparent, so the panel looks like it has no background.
- Referring to an undefined background id. The id silently becomes 0, which is
  fully transparent, so the widget appears to have no background.
- Using `rounded` without a positive `border_width` and expecting a drawn
  rounded outline. `rounded` only changes the shape; the outline needs a
  border width and a visible `border_color`.
- Defining a gradient with fewer than two colors. A gradient needs
  `start_color` and `end_color`; missing colors are transparent, so the
  gradient is invisible.
- Referencing a gradient before it is defined. A `gradient_id` that points to
  a gradient declared later in the file is ignored.

## Gradients

Backgrounds also allow specifying gradient layers that are drawn on top of the
solid color background.

First define one or more gradients in the config file, each starting with
`gradient = TYPE`. These must be added before backgrounds, because the gradient
index must already exist when `gradient_id` is parsed; declare gradients before
any `gradient_id` that references them.

Then gradients can be added by index to backgrounds, using
`gradient_id = INDEX`, `gradient_id_hover = INDEX` and
`gradient_id_pressed = INDEX`, where `INDEX` is the gradient index, starting
from 1. `hover_gradient_id` and `pressed_gradient_id` are accepted as legacy
aliases for the hover and pressed forms. An index outside the defined range is
ignored, leaving the background without that gradient.

### Gradient types

Gradients vary the color between fixed control points:

- vertical gradients: top-to-bottom;
- horizontal gradients: left-to-right;
- radial gradients: center-to-corners.

The user must specify the start and end colors, and can optionally add extra
color stops in between using the `color_stop` option, as explained below.

#### Vertical gradient, with color varying from the top edge to the bottom edge, two colors

```
gradient = vertical
start_color = #rrggbb opacity
end_color = #rrggbb opacity
```

#### Horizontal gradient, with color varying from the left edge to the right edge, two colors

```
gradient = horizontal
start_color = #rrggbb opacity
end_color = #rrggbb opacity
```

#### Radial gradient, with color varying from the center to the corner, two colors

```
gradient = radial
start_color = #rrggbb opacity
end_color = #rrggbb opacity
```

#### Adding extra color stops (0% and 100% remain fixed, more colors at x% between the start and end control points)

```
color_stop = percentage #rrggbb opacity
```

### Gradient examples

```
# Gradient 1: thin film effect
gradient = horizontal
start_color = #111122 30
end_color = #112211 30
color_stop = 60 #221111 30

# Gradient 2: radial glow
gradient = radial
start_color = #ffffff 20
end_color = #ffffff 0

# Gradient 3: elegant black
gradient = vertical
start_color = #444444 100
end_color = #222222 100

# Gradient 4: elegant black
gradient = horizontal
start_color = #111111 100
end_color = #222222 100

# Background 1: Active desktop name
rounded = 2
border_width = 1
border_sides = TBLR
background_color = #555555 10
border_color = #ffffff 60
background_color_hover = #555555 10
border_color_hover = #ffffff 60
background_color_pressed = #555555 10
border_color_pressed = #ffffff 60
gradient_id = 3
gradient_id_hover = 4
gradient_id_pressed = 2
```

Gradients use the same clamped fill path as solid backgrounds: the gradient
stays inside the border inset, so a translucent border does not reveal
gradient pixels under the stroke.

## Panel

- `panel_items = LTSBC` defines the items tint2-rs shows and their order. Each
  letter refers to an item:
  - `L` shows the Launcher
  - `T` shows the Taskbar
  - `S` shows the Systray (also called notification area)
  - `B` shows the Battery status
  - `C` shows the Clock
  - `F` adds an extensible spacer (freespace). You can specify more than one.
    Has no effect if `T` is also present.
  - `E` adds an executor plugin. You can specify more than one.
  - `P` adds a push button. You can specify more than one.
  - `:` adds a separator. You can specify more than one.

  For example, `panel_items = STC` shows the systray, the taskbar and the
  clock, from left to right. Each letter consumes the next object of that type
  in definition order. Unknown letters are ignored for layout and reported as
  `tint2: invalid panel_items character '<c>'`.

- `panel_monitor = monitor (all or primary or 1 or 2 or ...)` : which monitor
  tint2-rs draws the panel on.
  - The first monitor is `1`.
  - `0` selects `all`, matching C tint2's `config_get_monitor`.
  - `primary` selects the primary RandR output.
  - The default is `1`, the first monitor.
  - A monitor name is matched against the RandR output names; an unmatched
    name falls back to `all`.
  - `panel_monitor = all` creates one panel per monitor. Percentage sizes and
    `scale_relative_to_*` values are resolved separately for every monitor.

- `primary_monitor_first = boolean (0 or 1)` : deprecated. The key is
  recognized for compatibility, prints a deprecation warning and has no
  effect; use `panel_monitor = primary` instead.

- `panel_position = vertical_position horizontal_position orientation`
  - `vertical_position` is one of: `bottom`, `top`, `center`
  - `horizontal_position` is one of: `left`, `right`, `center`
  - `orientation` is one of: `horizontal`, `vertical`

  A missing `panel_position` defaults to `bottom center horizontal`.

- `panel_size = width height`
  - `width` and `height` can be specified without units (e.g. `123`) as
    pixels, or followed by `%` as percentages of the monitor size (e.g.
    `50%`). Use `100%` for full monitor width/height.
  - The raw tokens are kept until the monitor size is known and then resolved
    for each panel, so `panel_monitor = all` can produce a different pixel
    size per monitor.
  - A zero or missing token uses the orientation defaults: horizontal panels
    default to `100%` width and 32 pixels high; vertical panels treat the
    first token as the long dimension and the second as the thickness, with
    zero tokens resolving to `100%` long by 140 pixels thick.
  - For a vertical panel, on a 1920x1080 monitor, `panel_size = 0 0` yields a
    full-height 140-wide panel in tint2-rs, while C yields a 140-high
    full-width panel; see [divergences](../dev/divergences.md).
  - Percentage dimensions are computed from the monitor size minus the
    corresponding `panel_margin`, and the final size is clamped so the panel
    plus its margin fits the monitor.

  ```
  # The panel's width is 94% the size of the monitor, the height is 30 pixels:
  panel_size = 94% 30
  ```

- `scale_relative_to_dpi = integer` : If set to a non-zero value, HiDPI
  scaling is enabled. Each panel is visible on a different monitor, so each
  panel has a specific scaling factor. The factor is the ratio between the
  monitor DPI (obtained from the dimensions in pixels and millimeters from
  RandR) and this reference DPI, which is the DPI for which existing user
  configs looked normal.

- `scale_relative_to_screen_height = integer` : Similar to
  `scale_relative_to_dpi`, except the scaling factor is the ratio between the
  monitor height and this value. The effect is cumulative with
  `scale_relative_to_dpi`: if both options are present, the factors are
  multiplied. A computed factor outside `1/8 ..= 8` is reset to `1.0`.

- `panel_shrink = boolean (0 or 1)` : If set to 1, the panel shrinks to a
  compact size dynamically.

- `panel_margin = horizontal_margin vertical_margin` : The margins define the
  distance between the panel and the horizontal/vertical monitor edge. Use `0`
  to obtain a panel with the same size as the edge of the monitor (no margin).

- `panel_padding = horizontal_padding vertical_padding spacing` : Padding
  inside the panel and the spacing between its items.

- `font_shadow = boolean (0 or 1)` : Whether to draw a shadow behind panel
  text.

- `panel_background_id = integer` : Which background to use for the panel.

- `wm_menu = boolean (0 or 1)` : Defines if tint2-rs forwards unhandled mouse
  events to your window manager. Useful for window managers such as Openbox,
  which display the start menu if you right click on the desktop.

- `panel_dock = boolean (0 or 1)` : Defines if tint2-rs is placed into the
  window manager's dock. For the Openbox window manager it is advised to also
  use a modifier for the moveButton option, otherwise the mouse click is not
  forwarded to tint2-rs (in `~/.config/openbox/rc.xml`).

- `panel_pivot_struts = boolean (0 or 1)` : Defines if tint2-rs lies to the
  window manager about its orientation (horizontal vs vertical) when
  requesting reserved space with STRUTs (see `strut_policy` below). On some
  window managers this allows placing a panel in the middle of the virtual
  screen, e.g. on the bottom edge of the top monitor in a vertical
  dual-monitor setup.

- `panel_layer = bottom/normal/top` : Places tint2-rs into the
  bottom/normal/top layer. This specifies whether the panel can be covered by
  other windows. The default is the bottom layer; with real transparency,
  normal or top may be a nice alternative. Any value other than `bottom` or
  `top` selects `normal`.

- `strut_policy = follow_size/minimum/none` : STRUTs are used by the window
  manager to decide the size of maximized windows. On multi-monitor
  (Xinerama) setups the panel generally must be placed at the edge (not in
  the middle) of the virtual screen for this to work correctly, though on some
  window managers `panel_pivot_struts` works around this limitation. The
  default is `follow_size`.
  - `follow_size` means that maximized windows always resize to have a common
    edge with tint2-rs.
  - `minimum` means that maximized windows always expand to have a common
    edge with the hidden panel. This is useful if `autohide` is enabled.
  - `none` means that maximized windows use the full screen size.

  Any value other than `follow_size` or `none` selects `minimum`.

- `panel_window_name = string` : Defines the name of the panel's window. The
  default is `tint2`. An empty value keeps the previous name. `tint2-send`
  looks for windows whose `WM_NAME` is exactly `tint2`, so renaming the panel
  makes the helper unable to find it.

- `disable_transparency = boolean (0 or 1)` : Whether to disable transparency
  instead of detecting if it is supported. Useful on broken graphics stacks.

- `mouse_effects = boolean (0 or 1)` : Whether to enable mouse hover effects
  for clickable items.

- `mouse_hover_icon_asb = alpha (0 to 100) saturation (-100 to 100) brightness (-100 to 100)`
  : Adjusts the icon color and transparency on mouse hover (works only when
  `mouse_effects = 1`).

- `mouse_pressed_icon_asb = alpha (0 to 100) saturation (-100 to 100) brightness (-100 to 100)`
  : Adjusts the icon color and transparency on mouse press (works only when
  `mouse_effects = 1`).

- `autohide = boolean (0 or 1)` : Whether to enable panel hiding when the
  mouse cursor exits the panel.

- `autohide_show_timeout = float` : Show timeout in seconds after the mouse
  cursor enters the panel. Use `.` as decimal separator.

- `autohide_hide_timeout = float` : Hide timeout in seconds after the mouse
  cursor exits the panel. Use `.` as decimal separator.

- `autohide_height = integer` : Panel height (width for vertical panels) in
  hidden mode. A value of 0 is raised to 1, because autohide needs a visible
  edge.

## Launcher

- `launcher_item_app = path_to_application` : Each `launcher_item_app` must be
  a file path to a `.desktop` file following the freedesktop.org
  [specification](http://standards.freedesktop.org/desktop-entry-spec/desktop-entry-spec-latest.html).
  Paths may begin with `~`, which is expanded to the user's home directory. If
  only a file name is specified, the file is searched in the standard
  application directories (`$XDG_DATA_HOME/applications`,
  `~/.local/share/applications`, `$XDG_DATA_DIRS/applications`,
  `/usr/local/share/applications`, `/usr/share/applications`,
  `/opt/share/applications`).

- `launcher_apps_dir = path_to_directory` : Specifies a path to a directory
  from which the launcher loads all `.desktop` files. All subdirectories are
  explored recursively. Can be used multiple times. The path may begin with
  `~`, which is expanded to the user's home directory.

  tint2-rs accepts CRLF desktop files, reads at most 1 MiB per file, and
  limits directory recursion to 64 levels while skipping symlink loops.
  Files are ordered as C tint2 orders them: subdirectories first, natural
  case-insensitive sort, then `.desktop` files.

- `launcher_background_id = integer` : Defines which background to use.

- `launcher_icon_background_id = integer` : Defines which background to use
  for icons.

- `launcher_padding = horizontal_padding vertical_padding spacing`

- `launcher_icon_size = integer` : The launcher icon size, in pixels.

- `launcher_icon_theme = name_of_theme` : (Optional) Uses the specified icon
  theme to display shortcut icons. tint2-rs detects and uses the icon theme of
  your desktop if an XSETTINGS manager is running (which you probably do),
  unless `launcher_icon_theme_override = 1`. An empty configured name, or an
  empty XSETTINGS name, resolves to `hicolor`.

- `launcher_icon_theme_override = boolean (0 or 1)` : Whether
  `launcher_icon_theme` overrides the value obtained from the XSETTINGS
  manager.

- `launcher_icon_asb = alpha (0 to 100) saturation (-100 to 100) brightness (-100 to 100)`
  : Adjusts the icon color and transparency.

- `launcher_tooltip = boolean (0 or 1)` : Whether to show tooltips for the
  launcher icons.

- `startup_notifications = boolean (0 or 1)` : Whether to show startup
  notifications when starting applications from the launcher.

tint2-rs keeps successful icon lookups in memory and never writes
`~/.cache/tint2/icon.cache`, so a C tint2 process using the same cache is not
disturbed. Icon decoding is bounded: files larger than 8 MiB and SVGs larger
than 1 MiB or deeper than 64 nested groups are rejected. A desktop entry whose
`Exec` is invalid is hidden; a later icon-theme reload clears missing entries
and waits for a restart to pick up newly added files.

## Taskbar and pager

- `taskbar_mode = single_desktop/multi_desktop`
  - `single_desktop` : Shows a normal taskbar listing the tasks running on the
    current virtual desktop (also known as a workspace).
  - `multi_desktop` : Pager-like capability. Shows multiple taskbars, one per
    virtual desktop, with which you can drag-and-drop tasks between virtual
    desktops and switch between virtual desktops.

  These are the only two modes in tint2 17.0.2. Any other value, including
  `multi_monitor`, selects `single_desktop`; there is no separate
  `multi_monitor` mode. Use one `panel_monitor` setting per panel, or
  `panel_monitor = all`, to place taskbars on several monitors.

- `taskbar_hide_if_empty = boolean (0 or 1)` : If enabled, in multi-desktop
  mode the taskbars corresponding to empty desktops other than the current
  desktop are hidden.

- `taskbar_distribute_size = boolean (0 or 1)` : If enabled, in multi-desktop
  mode the available size is distributed between taskbars proportionally to
  the number of tasks. Default: disabled.

- `taskbar_padding = horizontal_padding vertical_padding spacing`

- `taskbar_background_id = integer` : Which background to use.

- `taskbar_active_background_id = integer` : Which background to use for the
  taskbar of the current virtual desktop. If unset, it follows
  `taskbar_background_id`.

- `taskbar_hide_inactive_tasks = boolean (0 or 1)` : If enabled, the taskbar
  shows only the active task.

- `taskbar_hide_different_monitor = boolean (0 or 1)` : If enabled, the
  taskbar shows only the tasks from the current monitor. Useful when running
  different tint2-rs instances on different monitors, each with its own
  config.

- `taskbar_hide_different_desktop = boolean (0 or 1)` : If enabled, the
  taskbar shows only the tasks from the current desktop. Useful to make
  multi-desktop taskbars more compact while still allowing desktop switching
  with a mouse click.

- `taskbar_always_show_all_desktop_tasks = boolean (0 or 1)` : Has effect only
  if `taskbar_mode = multi_desktop`. If enabled, tasks that appear on all
  desktops are shown on all taskbars. Otherwise they are shown only on the
  taskbar of the current desktop.

- `taskbar_sort_order = none/title/application/center/mru/lru` : Specifies the
  sort order of tasks on the taskbar.
  - `none` : No sorting. New tasks are appended at the end when they appear.
  - `title` : Sorts tasks by title.
  - `application` : Sorts tasks by application name.
  - `center` : Sorts tasks by their window centers.
  - `mru` : Shows the most recently used tasks first.
  - `lru` : Shows the most recently used tasks last.

  Any other value selects `none`.

- `task_align = left/center/right` : Specifies the alignment of the tasks on
  the taskbar. Default: left.

- `taskbar_name = boolean (0 or 1)` : Whether to show the virtual desktop name
  in the taskbar.

- `taskbar_name_padding = horizontal_padding vertical_padding` :
  Padding for the virtual desktop name.

- `taskbar_name_background_id = integer` : Which background to use for the
  desktop name.

- `taskbar_name_font = [FAMILY-LIST] [STYLE-OPTIONS] [SIZE]` : Font
  configuration for the desktop name.

- `taskbar_name_font_color = color opacity (0 to 100)` : Font color for the
  desktop name.

- `taskbar_name_active_background_id = integer` : Which background to use for
  the name of the current desktop.

- `taskbar_name_active_font_color = color opacity (0 to 100)` : Font color for
  the name of the current desktop.

Desktop names come from the window manager. If a desktop has no name,
tint2-rs uses its number (`1`..`N`) as the label, matching C tint2.

### Taskbar buttons

The following options configure the task buttons in the taskbar:

- `task_icon = boolean (0 or 1)` : Whether to display the task icon. There is
  no explicit option to control the task icon size; it depends on the vertical
  padding set with `task_padding`.

- `task_text = boolean (0 or 1)` : Whether to display the task text.

- `task_centered = boolean (0 or 1)` : Whether the task text is centered.

- `task_tooltip = boolean (0 or 1)` : Whether to show tooltips for tasks.
  `tooltip` is accepted as a deprecated alias.

- `task_thumbnail = boolean (0 or 1)` : Whether to show thumbnail tooltips for
  tasks.

- `task_thumbnail_size = width` : Thumbnail width. Values below 8 are raised
  to 8. The thumbnail height is capped at 0.618 of the width.

- `task_maximum_size = width height`
  - `width` is used with horizontal panels to limit task size. Use
    `width = 0` to get the full taskbar width.
  - `height` is used with vertical panels.
  - `task_width` is accepted as a legacy alias; it sets the maximum width and
    a maximum height of 30.

- `task_padding = horizontal_padding vertical_padding spacing`

- `urgent_nb_of_blink = integer` : Number of blinks on 'get attention'
  events. The default is 14.

- `task_font = [FAMILY-LIST] [STYLE-OPTIONS] [SIZE]`

- `task_font_color = color opacity (0 to 100)`

- `task_icon_asb = alpha (0 to 100) saturation (-100 to 100) brightness (-100 to 100)`
  : Adjusts the task icon's color and transparency.

- `task_background_id = integer` : Which background to use for non-selected
  tasks.

For the next 3 options STATUS can be `active`, `iconified` or `urgent`:

- `task_STATUS_font_color = color opacity (0 to 100)`
- `task_STATUS_icon_asb = alpha (0 to 100) saturation (-100 to 100) brightness (-100 to 100)`
  : Adjusts the task icon's color and transparency.
- `task_STATUS_background_id = integer` : Which background to use for the
  task.

The bare forms `task_font_color`, `task_icon_asb` and `task_background_id`
apply to normal (non-selected) tasks. `task_normal_*` forms are recognized for
compatibility but apply nothing and print no warning, matching C tint2's
`get_task_status("normal")` result. Thumbnail capture is bounded: source
windows above 16384 pixels on one side or 64 megapixels are rejected.

## Mouse actions for taskbar buttons

The possible mouse events are: `left`, `middle`, `right`, `scroll_up`,
`scroll_down`.

The possible mouse actions are: `none`, `close`, `toggle`, `iconify`, `shade`,
`toggle_iconify`, `maximize_restore`, `desktop_left`, `desktop_right`,
`next_task`, `prev_task`.

Use `mouse_event = action`, where `mouse_event` is one of `mouse_left`,
`mouse_middle`, `mouse_right`, `mouse_scroll_up` or `mouse_scroll_down`, to
customize the actions. Example:

```
  mouse_middle = none
  mouse_right = close
  mouse_scroll_up = toggle
  mouse_scroll_down = iconify
```

An invalid action is ignored and reported with
`tint2: Error: unrecognized action '<value>'`. The default for `mouse_left` is
`toggle_iconify`; the other buttons default to `none`.

The action semantics:

- `none` : If `wm_menu = 1` is set, the mouse event is forwarded to the window
  manager. Otherwise it is ignored.
- `close` : close the task
- `toggle` : toggle the task
- `iconify` : iconify (minimize) the task
- `toggle_iconify` : toggle or iconify the task
- `maximize_restore` : maximize or restore the task
- `shade` : shade (collapse) the task
- `desktop_left` : send the task to the desktop on the left
- `desktop_right` : send the task to the desktop on the right
- `next_task` : send the focus to the next task
- `prev_task` : send the focus to the previous task

## System tray

- `systray_padding = horizontal_padding vertical_padding spacing` : Padding
  for the systray icons. In a legacy config without `panel_items`, the first
  `systray_padding` key also appends `S` once, unless an earlier `systray = 1`
  already added it.

- `systray_background_id = integer` : Which background to use.

- `systray_sort = ascending/descending/left2right/right2left` : Specifies the
  sorting order for the icons in the systray: ascending or descending
  alphabetical order of the icon title, or always add icons to the right/left.
  With `left2right` or `right2left` the order can differ after a panel restart.

- `systray_icon_size = max_icon_size` : Set the maximum system tray icon size
  to this number of pixels. Set to `0` for automatic icon sizing.

- `systray_icon_asb = alpha (0 to 100) saturation (-100 to 100) brightness (-100 to 100)`
  : Adjust the systray icons' color and transparency.

- `systray_monitor = integer (1, 2, ...), primary or a monitor name` : On which
  monitor to draw the systray. The first monitor is `1`. `primary` selects the
  primary RandR output. `all`, `0` and an out-of-range index fall back to the
  first panel, matching C tint2's `systray_on_monitor` fallback.

- `systray_name_filter = string` : POSIX regular expression to identify icon
  names to be hidden. For example, `^audacious$` hides icons with the exact
  name `audacious`, while `aud` hides any icon having `aud` in the name. An
  invalid expression is logged once and then ignored.

## Clock

- `time1_format = %H:%M` : The format used by the first line of the clock.
  - `time1_format`, `time2_format` and `clock_tooltip` use `strftime` syntax.
  - To hide the clock, comment out `time1_format` (optionally
    `time2_format`).
  - In a legacy config without `panel_items`, setting `time1_format` appends
    `C` to the item order, like C tint2.

- `time1_timezone = :US/Hawaii`
  - `time1_timezone`, `time2_timezone` and `clock_tooltip_timezone` can specify
    a timezone. If you do not specify a value, the system-wide timezone is
    used. Timezones are usually found in `/usr/share/zoneinfo`. If your
    timezones are in a different directory, specify the absolute path, e.g.
    `time1_timezone = :/different/zoneinfo/dir/US/Hawaii`. Always prepend the
    timezone with a `:`.

- `time1_font = [FAMILY-LIST] [STYLE-OPTIONS] [SIZE]`

- `time2_format = %A %d %B`

- `time2_timezone = :Europe/Berlin`

- `time2_font = [FAMILY-LIST] [STYLE-OPTIONS] [SIZE]`

- `clock_font_color = color opacity (0 to 100)`

- `clock_padding = horizontal_padding vertical_padding spacing`

- `clock_background_id = integer` : Which background to use.

- `clock_tooltip = %a, %d. %b %Y` : Format for the clock's tooltip. The clock
  has a tooltip only when this key is set; the format is localized through the
  current locale and `strftime`.

- `clock_tooltip_timezone = :UTC`

- `clock_lclick_command = text` : Command to execute on left click.

- `clock_rclick_command = text` : Command to execute on right click.

- `clock_mclick_command = text` : Command to execute on middle click.

- `clock_uwheel_command = text` : Command to execute on wheel scroll up.

- `clock_dwheel_command = text` : Command to execute on wheel scroll down.

`time2_format` is optional but only shown when `time1_format` is non-empty;
there is no date-only clock. Each line uses its own timezone and font.

## Tooltip

- `tooltip_padding = horizontal_padding vertical_padding`

- `tooltip_show_timeout = float` : Delay to show the tooltip in seconds. Use
  `.` as decimal separator. The default is 0.

- `tooltip_hide_timeout = float` : Delay to hide the tooltip in seconds. Use
  `.` as decimal separator. The default is 0.

- `tooltip_background_id = integer` : Which background to use for tooltips.
  With fake transparency the alpha channel and corner radius options are not
  respected.

- `tooltip_font_color = color opacity (0 to 100)`

- `tooltip_font = [FAMILY-LIST] [STYLE-OPTIONS] [SIZE]`

Tooltips are provided by the widget under the pointer:

- tasks use `task_tooltip`;
- launcher icons use `launcher_tooltip`;
- the battery uses `battery_tooltip`;
- the clock uses `clock_tooltip`;
- buttons use `button_tooltip`;
- executors use `execp_tooltip`, or the command's standard error when no
  explicit tooltip is configured.

A widget with its tooltip switch off, or with no tooltip text, does not open
the tooltip window.

## Battery

- `battery_hide = never/integer (0 to 100)` : At what battery percentage the
  battery item is hidden. `never` and `0` disable hiding; with a value from 1
  to 100 the item is visible while the battery percentage is below that value.

- `battery_low_status = integer` : At what battery percentage the low command
  is executed. Values outside 0..100 are treated as 0.

- `battery_low_cmd = xmessage 'tint2: Battery low!'` : Command to execute when
  the battery is low.

- `battery_full_cmd = notify-send "battery full"` : Command to execute when
  the battery is full.

- `bat1_font = [FAMILY-LIST] [STYLE-OPTIONS] [SIZE]`

- `bat2_font = [FAMILY-LIST] [STYLE-OPTIONS] [SIZE]`

- `battery_font_color = color opacity (0 to 100)`

- `bat1_format = FORMAT_STRING` : Format for battery line 1. Default: `%p`
  when neither battery format is configured. Format specification:
  - `%s`: State (charging, discharging, full, unknown).
  - `%m`: Minutes left until completely charged/discharged (estimated).
  - `%h`: Hours left until completely charged/discharged (estimated).
  - `%t`: Time left. Shows `hrs:mins` when charging/discharging, or `Full`
    when full.
  - `%p`: Percentage. Includes the `%` sign.
  - `%P`: Percentage. Without the `%` sign.

- `bat2_format = FORMAT_STRING` : Format for battery line 2. Default: `%t`
  when neither battery format is configured.

- `battery_padding = horizontal_padding vertical_padding spacing`

- `battery_background_id = integer` : Which background to use for the battery.

- `battery_tooltip = boolean (0 or 1)` : Enable/disable battery tooltips. The
  default is 1. This is the accepted key name. Only the upstream 17.0.2 manual
  spells it `battery_tooltip_enabled`; the C source and the Rust parser use
  `battery_tooltip`.

- `battery_lclick_command = text` : Command to execute on left click.

- `battery_rclick_command = text` : Command to execute on right click.

- `battery_mclick_command = text` : Command to execute on middle click.

- `battery_uwheel_command = text` : Command to execute on wheel scroll up.

- `battery_dwheel_command = text` : Command to execute on wheel scroll down.

- `ac_connected_cmd = text` : Command to execute when the power adapter is
  plugged in.

- `ac_disconnected_cmd = text` : Command to execute when the power adapter is
  unplugged.

tint2-rs reads batteries from `/sys/class/power_supply`, exactly like C tint2.
Entries whose `type` is `Battery` need a non-empty `present` and `status`; the
charge level comes from `energy_now`/`energy_full` with `power_now`, or from
`charge_now`/`charge_full` with `current_now` when the energy pair is absent.
Mains entries with `type = Mains` are read from `online`. `--battery-sys-prefix
DIR` prepends `DIR` to `sys/class/power_supply`, which lets tests and bug
reports replay a captured sysfs tree.

## Executor

- `execp = new` : Begins the configuration of a new executor plugin. Multiple
  such plugins are supported; use multiple `E`s in `panel_items`. A key from
  this section that appears before any `execp = new` creates an implicit
  executor and reports
  `tint2: Warning: execp items should start with 'execp = new'`.

- `execp_name = text` : A name that can be used with
  `tint2-send refresh-execp NAME` to re-execute the command. Names are limited
  to 20 bytes. A longer name is truncated at a UTF-8 character boundary with
  `tint2: execp_name cannot be more than 20 bytes: '<value>'`, and the
  truncated prefix is kept.

- `execp_command = text` : Command to execute.

- `execp_interval = integer` : The command is executed again this many seconds
  after it exits. If zero, the command is executed only once. The default is
  30.

- `execp_continuous = integer` : If non-zero, the last `execp_continuous` lines
  from the output of the command are displayed every `execp_continuous` lines.
  This is useful for showing the output of commands that run indefinitely, such
  as `ping 127.0.0.1`. If zero, the output is displayed after the command
  finishes executing. A negative value is clamped to 0 with a warning; see
  [divergences](../dev/divergences.md).

- `execp_has_icon = boolean (0 or 1)` : If `execp_has_icon = 1`, the first line
  printed by the command is interpreted as a path to an image file.

- `execp_cache_icon = boolean (0 or 1)` : If `execp_cache_icon = 0`, the image
  is reloaded each time the command output changes. This is useful if the
  image file is changed on disk by the program executed by `execp_command`.
  The default is 1.

- `execp_icon_w = integer` : Use `execp_icon_w` and `execp_icon_h` to resize
  the image. If one of them is zero or missing, the image is rescaled
  proportionally. If both are zero or missing, the image is not rescaled.

- `execp_icon_h = integer` : See `execp_icon_w`.

- `execp_tooltip = text` : The tooltip. If left empty, no tooltip is displayed.
  If missing, the standard error of the command is shown as a tooltip. An ANSI
  clear-screen sequence resets the contents (bash: `printf '\e[2J'`, C:
  `printf("\x1b[2J");`). If the standard error is empty, the tooltip shows
  information about when the command was last executed.

- `execp_font = [FAMILY-LIST] [STYLE-OPTIONS] [SIZE]` : The font used to draw
  the text.

- `execp_font_color = color opacity` : The font color.

- `execp_markup = boolean (0 or 1)` : If non-zero, the output of the command is
  treated as Pango markup, which allows rich text formatting. The format is
  [documented here](https://docs.gtk.org/Pango/pango_markup.html).
  Using this with commands that print data downloaded from the Internet is a
  possible security risk.

- `execp_background_id = integer` : Which background to use.

- `execp_centered = boolean (0 or 1)` : Whether to center the text. The
  default is 1.

- `execp_padding = horizontal_padding vertical_padding spacing_between_icon_and_text`

- `execp_monitor = integer (1, 2, ...), primary, all or a monitor name` : On
  which monitor to draw the executor. The first monitor is `1`. `all` shows the
  executor on every panel; `primary` selects the primary RandR output; an
  unmatched name falls back to `all`. The command itself runs once per config,
  not once per panel. The default is `all`.

- `execp_lclick_command = text` : Command to execute on left click. If not
  defined, clicking forces an immediate refresh of `execp_command`.
- `execp_mclick_command = text` : Command to execute on middle click. If not
  defined, clicking forces an immediate refresh of `execp_command`.
- `execp_rclick_command = text` : Command to execute on right click. If not
  defined, clicking forces an immediate refresh of `execp_command`.
- `execp_uwheel_command = text` : Command to execute on wheel scroll up. If
  not defined, scrolling forces an immediate refresh of `execp_command`.
- `execp_dwheel_command = text` : Command to execute on wheel scroll down. If
  not defined, scrolling forces an immediate refresh of `execp_command`.

Executor output is plain text unless `execp_markup = 1`. Without an icon, the
whole standard output is the text with exactly one trailing newline removed.
With `execp_has_icon = 1`, the first line is the icon path and the rest is the
text. The standard-error tooltip is right-trimmed of trailing spaces and
newlines, keeps only the text after the last `ESC[2J`, and is capped at 4096
bytes. In continuous mode the standard error refreshes the tooltip on every
read.

Executor refresh children are reaped by the panel. Click commands run with the
same `TINT2_*` environment variables as other panel commands; executor clicks
also receive `EXECP_X`, `EXECP_Y`, `EXECP_W` and `EXECP_H`. A click command is
not killed when the executor is destroyed, matching C tint2.

### Executor samples

#### Print the hostname

```
execp = new
execp_command = hostname
execp_interval = 0
```

#### Print disk usage for the root partition every 10 seconds

```
execp = new
execp_command = df -h | awk '/\/$/ { print $6 ": " $2 " " $5}'
execp_interval = 10
```

#### Button with icon and rich text, executes command when clicked

```
execp = new
execp_command = echo /usr/share/icons/elementary-xfce/emblems/24/emblem-colors-blue.png; echo '<span foreground="#7f7">Click</span> <span foreground="#77f">me</span> <span foreground="#f77">pls</span>'
execp_has_icon = 1
execp_interval = 0
execp_centered = 1
execp_font = sans 9
execp_markup = 1
execp_font_color = #aaffaa 100
execp_padding = 2 0
execp_tooltip = I will tell you a secret...
execp_lclick_command = zenity --info "--text=$(uname -sr)"
execp_background_id = 2
```

#### Desktop pager with text

```
execp = new
execp_command = xprop -root -spy | awk '/^_NET_CURRENT_DESKTOP/ { print "Workspace " ($3 + 1) ; fflush(); }'
execp_interval = 1
execp_continuous = 1
```

#### Desktop pager with icon

```
execp = new
execp_command = xprop -root -spy | awk -v home="$HOME" '/^_NET_CURRENT_DESKTOP/ { print home "/.config/myPager/" ($3 + 1) ".png\n" ; fflush(); }'
execp_interval = 1
execp_has_icon = 1
execp_cache_icon = 1
execp_continuous = 2
```

#### Round-trip time to the gateway, refreshed every second

```
execp = new
execp_command = ping -i 1 -c 1 -W 1 -O -D -n $(ip route | grep default | grep via | grep -o '[0-9]*\.[0-9]*\.[0-9]*\.[0-9]*') | awk '/no/ { print "<span foreground=\"#faa\">timeout</span>"; fflush(); }; /time=/ { gsub(/time=/, "", $8); printf "<span foreground=\"#7af\">%3.0f %s</span>\n", $8, $9; fflush(); } '
execp_continuous = 0
execp_interval = 1
execp_markup = 1
```

#### Memory usage

```
# Note the use of "stdbuf -oL" to force the program to flush the output line by line.
execp = new
execp_command = free -b -s1 | stdbuf -oL awk '/^Mem:/ { printf "Mem: %s %.0f%%\n", $2, 100 * ($2 - $7) / $2 }' | stdbuf -oL numfmt --to=iec-i --field=2 -d' '
execp_interval = 1
execp_continuous = 1
```

#### Network load

```
execp = new
execp_command = stdbuf -oL bwm-ng -o csv -t 1000 | stdbuf -oL awk -F ';' '/total/ { printf "Net: %.0f Mb/s\n", ($5*8/1.0e6) }'
execp_continuous = 1
execp_interval = 1
```

## Button

- `button = new` : Begins the configuration of a new button. Multiple such
  plugins are supported; use multiple `P`s in `panel_items`. A key from this
  section that appears before any `button = new` creates an implicit button
  and reports
  `tint2: Warning: button items should start with 'button = new'`.

- `button_icon = text` : Name or path of an icon, or empty. The name is looked
  up through the configured icon theme, then through the fallback themes.

- `button_text = text` : Text to display, or empty.

- `button_tooltip = text` : The tooltip, or empty.

- `button_font = [FAMILY-LIST] [STYLE-OPTIONS] [SIZE]` : The font used to draw
  the text.

- `button_font_color = color opacity` : The font color.

- `button_background_id = integer` : Which background to use.

- `button_centered = boolean (0 or 1)` : Whether to center the text. The
  default is 1.

- `button_padding = horizontal_padding vertical_padding spacing_between_icon_and_text`

- `button_max_icon_size = integer` : Sets a limit to the icon size. Otherwise
  the icon expands to the edges.

- `button_lclick_command = text` : Command to execute on left click.
- `button_mclick_command = text` : Command to execute on middle click.
- `button_rclick_command = text` : Command to execute on right click.
- `button_uwheel_command = text` : Command to execute on wheel scroll up.
- `button_dwheel_command = text` : Command to execute on wheel scroll down.

A button without a command for a given mouse event does nothing for that
event. Commands run with the usual `TINT2_*` environment variables.

## Separator

- `separator = new` : Begins the configuration of a new separator. Multiple
  such plugins are supported; use multiple `:`s in `panel_items`. A separator
  key that appears before any `separator = new` creates an implicit separator
  and reports
  `tint2: Warning: separator items should start with 'separator = new'`.
  This message fixes the C typo `should shart with`; the behavior is the same
  (see [divergences](../dev/divergences.md)).

- `separator_background_id = integer` : Which background to use. The default
  is 0 (transparent).

- `separator_color = color opacity` : The foreground color. The default is
  50% gray with alpha 90.

- `separator_style = [empty | line | dots]` : The separator style. The default
  is `dots`. `empty` reserves the configured padding and size without drawing
  a mark.

- `separator_size = integer` : The thickness of the separator, not including
  the border and padding. For `line`, this is the line thickness; for `dots`,
  it is the dot diameter. The default is 3.

- `separator_padding = side_padding cap_padding` : The padding to add to the
  sides of the separator, in pixels. The default is `1 0`.

Button, separator and executor objects are used in the order they appear in the
file. Each `P`, `:`, or `E` in `panel_items` consumes the next object of its
type; extra objects with no matching panel item are not drawn.

## Example configuration

The smallest useful panel is a taskbar, a systray and a clock on a solid
background:

```ini
# Background 1: dark, opaque, no border
rounded = 0
border_width = 0
background_color = #111111 100
border_color = #111111 100

panel_items = TSC
panel_size = 100% 30
panel_position = bottom center horizontal
panel_background_id = 1
time1_format = %H:%M
```

The complete example below exercises every object type and most sections of
this reference. Save it as `~/.config/tint2/tint2rc` or pass it with
`tint2 -c FILE`. Icon names, desktop paths and click commands are examples;
replace them with programs installed on your system.

```ini
#-------------------------------------
# Gradients
#-------------------------------------
gradient = vertical
start_color = #3a3f4b 100
end_color = #23262d 100

gradient = horizontal
start_color = #4a90d9 100
end_color = #2b5d8a 100

#-------------------------------------
# Backgrounds
#-------------------------------------
# Background 1: panel
rounded = 6
border_width = 1
border_sides = TBLR
background_color = #23262d 95
border_color = #3a3f4b 90
background_color_hover = #2b2f38 95
border_color_hover = #4a90d9 90
background_color_pressed = #1d2026 95
border_color_pressed = #4a90d9 100
gradient_id = 1
gradient_id_hover = 2

# Background 2: active task
rounded = 4
border_width = 0
background_color = #4a90d9 80
border_color = #000000 0

# Background 3: tooltip
rounded = 4
border_width = 1
background_color = #1d2026 95
border_color = #4a90d9 80

# Background 4: button
rounded = 4
border_width = 1
background_color = #2b2f38 90
border_color = #3a3f4b 80

#-------------------------------------
# Panel
#-------------------------------------
panel_items = LTSCBEP:
panel_monitor = primary
panel_position = bottom center horizontal
panel_size = 100% 34
panel_margin = 0 0
panel_padding = 4 4 4
panel_shrink = 0
panel_background_id = 1
panel_layer = normal
panel_dock = 1
panel_pivot_struts = 0
panel_window_name = tint2
wm_menu = 1
strut_policy = follow_size
font_shadow = 1
disable_transparency = 0
mouse_effects = 1
mouse_hover_icon_asb = 100 0 10
mouse_pressed_icon_asb = 100 0 -5
autohide = 0
autohide_show_timeout = 0.3
autohide_hide_timeout = 0.5
autohide_height = 4
scale_relative_to_dpi = 0
scale_relative_to_screen_height = 0

#-------------------------------------
# Launcher
#-------------------------------------
launcher_item_app = /usr/share/applications/firefox.desktop
launcher_item_app = /usr/share/applications/xterm.desktop
launcher_apps_dir = ~/.local/share/applications
launcher_background_id = 0
launcher_icon_background_id = 0
launcher_padding = 2 0 4
launcher_icon_size = 24
launcher_icon_theme = hicolor
launcher_icon_theme_override = 0
launcher_icon_asb = 100 0 0
launcher_tooltip = 1
startup_notifications = 1

#-------------------------------------
# Taskbar
#-------------------------------------
taskbar_mode = single_desktop
taskbar_hide_if_empty = 1
taskbar_distribute_size = 1
taskbar_padding = 2 0 2
taskbar_background_id = 0
taskbar_active_background_id = 0
taskbar_hide_inactive_tasks = 0
taskbar_hide_different_monitor = 0
taskbar_hide_different_desktop = 0
taskbar_always_show_all_desktop_tasks = 1
taskbar_sort_order = title
task_align = center
taskbar_name = 1
taskbar_name_padding = 4 0
taskbar_name_background_id = 0
taskbar_name_font = sans bold 9
taskbar_name_font_color = #e6e6e6 100
taskbar_name_active_background_id = 0
taskbar_name_active_font_color = #4a90d9 100

#-------------------------------------
# Task buttons
#-------------------------------------
task_icon = 1
task_text = 1
task_centered = 1
task_tooltip = 1
task_thumbnail = 1
task_thumbnail_size = 256
task_maximum_size = 220 32
task_padding = 2 2 2
urgent_nb_of_blink = 10
task_font = sans 9
task_font_color = #e6e6e6 100
task_icon_asb = 100 0 0
task_background_id = 0
task_active_font_color = #ffffff 100
task_active_icon_asb = 100 0 10
task_active_background_id = 2
task_iconified_font_color = #8a8f98 100
task_iconified_icon_asb = 100 -40 0
task_iconified_background_id = 0
task_urgent_font_color = #ff6b6b 100
task_urgent_icon_asb = 100 0 0
task_urgent_background_id = 0

#-------------------------------------
# Mouse actions
#-------------------------------------
mouse_left = toggle_iconify
mouse_middle = none
mouse_right = close
mouse_scroll_up = toggle
mouse_scroll_down = iconify

#-------------------------------------
# System tray
#-------------------------------------
systray_padding = 2 0 2
systray_background_id = 0
systray_sort = ascending
systray_icon_size = 22
systray_icon_asb = 100 0 0
systray_monitor = primary
systray_name_filter = ^audacious$

#-------------------------------------
# Clock
#-------------------------------------
time1_format = %H:%M
time1_timezone = :UTC
time1_font = sans bold 10
time2_format = %a %d %b
time2_timezone = :UTC
time2_font = sans 8
clock_font_color = #e6e6e6 100
clock_padding = 6 0 6
clock_background_id = 0
clock_tooltip = %A %d %B %Y
clock_tooltip_timezone = :UTC
clock_lclick_command = gsimplecal
clock_rclick_command = gsimplecal
clock_mclick_command = date
clock_uwheel_command = date
clock_dwheel_command = date

#-------------------------------------
# Tooltip
#-------------------------------------
tooltip_padding = 4 2
tooltip_show_timeout = 0.5
tooltip_hide_timeout = 0.2
tooltip_background_id = 3
tooltip_font_color = #e6e6e6 100
tooltip_font = sans 9

#-------------------------------------
# Battery
#-------------------------------------
battery_hide = never
battery_low_status = 20
battery_low_cmd = notify-send "Battery low"
battery_full_cmd = notify-send "Battery full"
bat1_format = %p
bat2_format = %t
bat1_font = sans bold 9
bat2_font = sans 8
battery_font_color = #e6e6e6 100
battery_padding = 2 0 2
battery_background_id = 0
battery_tooltip = 1
battery_lclick_command = xterm -e top
battery_rclick_command = true
battery_mclick_command = true
battery_uwheel_command = true
battery_dwheel_command = true
ac_connected_cmd = notify-send "Adapter connected"
ac_disconnected_cmd = notify-send "Adapter disconnected"

#-------------------------------------
# Executor
#-------------------------------------
execp = new
execp_name = host
execp_command = hostname
execp_interval = 30
execp_continuous = 0
execp_has_icon = 0
execp_cache_icon = 1
execp_font = sans 9
execp_font_color = #e6e6e6 100
execp_markup = 0
execp_background_id = 0
execp_centered = 1
execp_padding = 4 0 2
execp_monitor = all
execp_tooltip = Host name
execp_lclick_command = xterm

#-------------------------------------
# Button
#-------------------------------------
button = new
button_icon = system-run
button_text = Run
button_tooltip = Open a terminal
button_font = sans bold 9
button_font_color = #e6e6e6 100
button_background_id = 4
button_centered = 1
button_padding = 4 2 4
button_max_icon_size = 20
button_lclick_command = xterm
button_mclick_command = xterm
button_rclick_command = xterm
button_uwheel_command = true
button_dwheel_command = true

#-------------------------------------
# Separator
#-------------------------------------
separator = new
separator_background_id = 0
separator_color = #4a90d9 80
separator_style = line
separator_size = 1
separator_padding = 4 0
```

To inspect what the parser understood, run:

```bash
tint2 --dump-config -c ~/.config/tint2/tint2rc
```

The dump prints canonical `key = value` lines and reports unknown keys or
invalid values on standard error.

## All accepted keys

The Rust parser accepts the 186 keys from tint2 17.0.2. The block below is the
authoritative checklist; see the sections above for meaning and defaults. It is
generated from `crates/tint2-config/tests/data/c_keys.txt` and must be
regenerated when accepted keys change. It lists the 186 canonical keys, not
every `task_*` regex family string; the per-state task forms documented above
are matched by pattern.

```text
ac_connected_cmd
ac_disconnected_cmd
autohide
autohide_height
autohide_hide_timeout
autohide_show_timeout
background_color
background_color_hover
background_color_pressed
background_content_tint_weight
bat1_font
bat1_format
bat2_font
bat2_format
battery
battery_background_id
battery_dwheel_command
battery_font_color
battery_full_cmd
battery_hide
battery_lclick_command
battery_low_cmd
battery_low_status
battery_mclick_command
battery_padding
battery_rclick_command
battery_tooltip
battery_uwheel_command
border_color
border_color_hover
border_color_pressed
border_content_tint_weight
border_sides
border_width
button
button_background_id
button_centered
button_dwheel_command
button_font
button_font_color
button_icon
button_lclick_command
button_max_icon_size
button_mclick_command
button_padding
button_rclick_command
button_text
button_tooltip
button_uwheel_command
clock_background_id
clock_dwheel_command
clock_font_color
clock_lclick_command
clock_mclick_command
clock_padding
clock_rclick_command
clock_tooltip
clock_tooltip_timezone
clock_uwheel_command
color_stop
disable_transparency
end_color
execp
execp_background_id
execp_cache_icon
execp_centered
execp_command
execp_continuous
execp_dwheel_command
execp_font
execp_font_color
execp_has_icon
execp_icon_h
execp_icon_w
execp_interval
execp_lclick_command
execp_markup
execp_mclick_command
execp_monitor
execp_name
execp_padding
execp_rclick_command
execp_tooltip
execp_uwheel_command
font_shadow
gradient
gradient_id
gradient_id_hover
gradient_id_pressed
hover_gradient_id
launcher_apps_dir
launcher_background_id
launcher_icon_asb
launcher_icon_background_id
launcher_icon_size
launcher_icon_theme
launcher_icon_theme_override
launcher_item_app
launcher_padding
launcher_tooltip
mouse_effects
mouse_hover_icon_asb
mouse_left
mouse_middle
mouse_pressed_icon_asb
mouse_right
mouse_scroll_down
mouse_scroll_up
panel_background_id
panel_dock
panel_items
panel_layer
panel_margin
panel_monitor
panel_padding
panel_pivot_struts
panel_position
panel_shrink
panel_size
panel_window_name
pressed_gradient_id
primary_monitor_first
rounded
scale_relative_to_dpi
scale_relative_to_screen_height
separator
separator_background_id
separator_color
separator_padding
separator_size
separator_style
start_color
startup_notifications
strut_policy
systray
systray_background_id
systray_icon_asb
systray_icon_size
systray_monitor
systray_name_filter
systray_padding
systray_sort
task_align
task_centered
task_font
task_icon
task_maximum_size
task_padding
task_text
task_thumbnail
task_thumbnail_size
task_tooltip
task_width
taskbar_active_background_id
taskbar_always_show_all_desktop_tasks
taskbar_background_id
taskbar_distribute_size
taskbar_hide_different_desktop
taskbar_hide_different_monitor
taskbar_hide_if_empty
taskbar_hide_inactive_tasks
taskbar_mode
taskbar_name
taskbar_name_active_background_id
taskbar_name_active_font_color
taskbar_name_background_id
taskbar_name_font
taskbar_name_font_color
taskbar_name_padding
taskbar_padding
taskbar_sort_order
time1_font
time1_format
time1_timezone
time2_font
time2_format
time2_timezone
tooltip
tooltip_background_id
tooltip_font
tooltip_font_color
tooltip_hide_timeout
tooltip_padding
tooltip_show_timeout
urgent_nb_of_blink
wm_menu
```

