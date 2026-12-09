# Themes and icons

tint2-rs reads the same `tint2rc` format as tint2 17.0.2 and embeds the 12
themes that shipped with the C release. A theme file is an ordinary
configuration file: everything here is built from the keys documented in the
[configuration reference](configuration.md).

## Bundled themes

The files live in `assets/themes/` in the source tree and are embedded in the
`tint2` binary. To try one, point `-c` at the file; no installation is needed.
The installer copies only the two binaries, so copy a theme file yourself if
you want to keep it.

| File | Layout | Character |
|---|---|---|
| `tint2rc` | bottom center, horizontal, 30 px | The default theme, also used as the embedded fallback when no config exists. Translucent black panel and rounded task buttons. |
| `horizontal-dark-opaque.tint2rc` | bottom center, horizontal, 32 px | Opaque `#111111` panel and tasks, rounded corners. |
| `horizontal-dark-transparent.tint2rc` | bottom center, horizontal, 32 px | The dark theme with an 80% black panel and translucent task states. |
| `horizontal-light-opaque.tint2rc` | bottom center, horizontal, 32 px | Opaque `#eeeeee` light panel and tasks. |
| `horizontal-light-transparent.tint2rc` | bottom center, horizontal, 32 px | The light theme with a mostly transparent panel and hover states. |
| `horizontal-icon-only.tint2rc` | bottom center, horizontal, 32 px | Same dark style; `task_text = 0` and `task_icon = 1`, with a separator between the launcher and the taskbar. |
| `horizontal-text-only.tint2rc` | bottom center, horizontal, 32 px | Same dark style; `task_text = 1` and `task_icon = 0`. |
| `vertical-dark-opaque.tint2rc` | left side, vertical, 152 px | Opaque dark vertical panel with a multi-desktop taskbar. |
| `vertical-dark-transparent.tint2rc` | left side, vertical, 152 px | The dark vertical theme with translucent panel and task states. |
| `vertical-light-opaque.tint2rc` | left side, vertical, 152 px | Opaque light vertical panel. |
| `vertical-light-transparent.tint2rc` | left side, vertical, 152 px | The light vertical theme with a mostly transparent panel. |
| `vertical-neutral-icons.tint2rc` | center left, vertical, 36 px | A narrow vertical panel with neutral gray task backgrounds and muted task icon ASB values (`task_icon_asb = 90 0 0`, iconified tasks at 35% alpha). |

The horizontal themes put `panel_position = bottom center horizontal` and
mostly use `panel_items = LTSC`; the icon-only variant uses `L:T:SC` to insert
a separator between the launcher and the taskbar. The vertical dark and light
themes use `bottom left vertical` with `panel_items = CSTL`; the neutral theme
uses `center left vertical`. All themes set `panel_monitor = all` except
`vertical-neutral-icons.tint2rc`, which targets monitor 1. The icon-only and
text-only themes use a multi-desktop taskbar. Exact pixels and every key are
in the files themselves.

## Showcase screenshots

The synthetic configurations in `assets/showcase/` are used only to produce
the public screenshots; they are not installed as bundled themes.

![Horizontal showcase panel with Apps and Files buttons, a taskbar and a clock](../assets/screenshot-horizontal.png)

![Vertical showcase panel with a taskbar and a clock](../assets/screenshot-vertical.png)

## Switching a theme

> **Warning:** The panel must not run twice while you compare themes. Stop the
> current panel before starting another one; two panels on one monitor reserve
> overlapping struts and fight over the tray selection.

Copy the file into your config directory, stop any current panel, and run the
new theme:

```bash
cp assets/themes/horizontal-dark-transparent.tint2rc \
  "$HOME/.config/tint2/theme.tint2rc"
pkill -TERM -x tint2
tint2 -c "$HOME/.config/tint2/theme.tint2rc"
```

`pkill -TERM -x tint2` stops the current panel. A private `-c` test should run
on a separate display instead, for example the Xephyr lab in
[migration](migration.md#3-test-on-a-private-display), so the live panel stays
up.

`killall -SIGUSR1 tint2` reloads the configuration in place (or use
`pkill -USR1 -x tint2` when `killall` is not installed). Reload re-reads the
path given at startup, so editing that file is enough. Switching to a
different `-c` path needs a restart: stop the panel with `pkill -TERM -x tint2`
and start it again with the new path.

You can also keep one file and change the keys. The common choices are
`panel_background_id`, `task_background_id`, `task_active_background_id`,
`task_font_color`, `task_icon_asb`, `systray_background_id`,
`clock_background_id` and `panel_position`. A reload after each edit shows the
result without losing the task list.

## tint2conf

The distro `tint2conf` GTK editor still reads and writes tint2 configuration
text, so it can edit a file that tint2-rs runs. tint2-rs does not ship a
`tint2conf` binary and does not launch the distro one. The distro editor is a
separate process; when it saves, it signals the running panel to reload.

The Rust `--dump-config` writer is a debug serializer, not a `tint2conf`
replacement. It prints a canonical key order for comparisons and is exact only
for the bundled fixtures; arbitrary configs can lose order, comments or
unrepresentable values. Use the distro editor for interactive editing and the
[hidden diagnostic dump](cli.md#hidden-diagnostic-dumps) only for inspection.

## Backgrounds, borders and gradients

A background starts at a `rounded` line and owns every background key that
follows it until the next `rounded`. Backgrounds are numbered in file order
from `1`; id `0` is the built-in fully transparent background. An id outside
the defined range also resolves to `0`, exactly like C tint2.

Gradients work the same way. Each `gradient = vertical`, `horizontal` or
`radial` line opens a gradient object, numbered from `1`, with `0` as the
built-in transparent gradient. Declare gradients before the backgrounds that
reference them: a `gradient_id` that points forward is ignored. A background
can layer `gradient_id`, `gradient_id_hover` and `gradient_id_pressed` on top
of its solid colors. Vertical gradients run top to bottom, horizontal
gradients left to right, and radial gradients from the center to the corners.
The legacy `hover_gradient_id` and `pressed_gradient_id` spellings are
accepted as aliases for `gradient_id_hover` and `gradient_id_pressed`; an
out-of-range id is ignored, leaving the background without that gradient. See
the [gradient section](configuration.md#gradients).

To reuse one background, point several owner keys at the same id:

```ini
# Background 1
rounded = 4
border_width = 1
background_color = #202020 100
border_color = #404040 100

panel_background_id = 1
taskbar_background_id = 1
systray_background_id = 1
clock_background_id = 1
task_background_id = 0
task_active_background_id = 1
```

The owner keys include `panel_background_id`, `taskbar_background_id`,
`taskbar_active_background_id`, `taskbar_name_background_id`,
`taskbar_name_active_background_id`, `task_background_id`,
`task_active_background_id`, `task_urgent_background_id`,
`task_iconified_background_id`, `launcher_background_id`,
`launcher_icon_background_id`, `button_background_id`,
`systray_background_id`, `clock_background_id`, `battery_background_id`,
`execp_background_id`, `separator_background_id` and `tooltip_background_id`.

`border_width` sets the stroke thickness, `border_sides = LRTB` selects the
sides, and `border_color`/`background_color` take a hex color plus an opacity
from 0 to 100. `rounded` changes the shape only; an outline needs a positive
`border_width` and a visible border color. `background_color_hover` defaults
to the normal state, the pressed color defaults to the hover state, and the
matching border keys behave the same. `border_content_tint_weight` and
`background_content_tint_weight` mix the border or fill with the content
color (for tasks, the average window icon color).

One rendering detail differs from C when the border is translucent. C computes
the fill radius as `radius - border_width / 1.571` without a floor; when that
is negative, the fill grows under the border stroke. tint2-rs clamps the fill
radius at zero, so the fill stays inside the border inset. With an opaque
border the visible result is the same; with a translucent border C can show
the fill through the stroke and tint2-rs does not. The panel root background
also clamps its radius to half the panel thickness, as C does, and logs the
same warning. This is recorded in [divergences](../dev/divergences.md).

## Icons

The supported icon formats are **PNG, SVG and XPM**, plus the `_NET_WM_ICON`
pixmap that applications publish for the taskbar and system tray. Other file
formats are not promised: a build may decode one through a system library, but
only these three are part of the documented contract.

An icon is found in one of three ways:

1. An absolute path in a desktop entry's `Icon=` key, in `button_icon`, or in
   the first output line of an executor with `execp_has_icon = 1`.
2. A bare icon name resolved through the freedesktop icon theme, used by
   launchers, buttons and the default fallback icons.
3. Window-provided data: `_NET_WM_ICON` for tasks and the client's pixmap for
   system tray icons.

The launcher theme comes from XSETTINGS when a settings manager is running.
`launcher_icon_theme = name` requests a specific theme, but is ignored unless
`launcher_icon_theme_override = 1`; with the override, the configured theme
wins. An empty configured name or an empty XSETTINGS name resolves to
`hicolor`. The lookup follows the theme's `Inherits` list, then lazily loaded
fallback themes, then unthemed icon files. A launcher icon that is still
missing falls back to `application-x-executable` and finally to a white
square; a task without `_NET_WM_ICON` uses the default task icon described
below.

The standard icon locations are:

```text
$XDG_DATA_HOME/.icons
~/.icons
~/.local/share/icons
each $XDG_DATA_DIRS entry, with /.icons and /.pixmaps
/usr/local/share/icons, /usr/local/share/pixmaps
/usr/share/icons, /usr/share/pixmaps
/opt/share/icons, /opt/share/pixmaps
```

Fallback themes are discovered in sorted name order. C tint2 uses `readdir`
order, so when two fallback themes provide the same icon the chosen file can
differ; see [compatibility](compatibility.md#filesystem-lookup) and the
[fallback-theme notes](../dev/divergences.md). To make the choice stable, set
an explicit `launcher_icon_theme` with `launcher_icon_theme_override = 1`.

The default task icon is searched as
`$XDG_DATA_HOME/tint2/default_icon.png` first, then
`$XDG_DATA_DIRS/tint2/default_icon.png` in order (the default data
directories are `/usr/local/share:/usr/share:/opt/share`). The first existing,
decodable file wins; a missing or corrupt file falls through, and the embedded
48x48 icon is the last resort. This adds `$XDG_DATA_HOME` and `/opt/share` to
the C search and is recorded in [divergences](../dev/divergences.md).

Sizes are controlled per widget: `launcher_icon_size`, `systray_icon_size`,
`button_max_icon_size`, `execp_icon_w`/`execp_icon_h`; task icons have no size
key and follow the task button's vertical padding. `launcher_icon_asb`,
`systray_icon_asb` and `task_icon_asb` take `alpha saturation brightness`:
alpha is 0 to 100, and saturation/brightness are -100 to 100. `task_icon_asb`
also has `task_active_icon_asb`, `task_urgent_icon_asb` and
`task_iconified_icon_asb` state forms. Brightness is added after the HSV round
trip, matching C.

XPM files use a built-in table for common X11/CSS color names and hex values.
An unknown or malformed color becomes transparent; imlib2 in C renders it
opaque black. This only affects XPMs with unusual color names and is listed
in [divergences](../dev/divergences.md).

## SVG and hostile input

tint2-rs adds fixed limits before any icon or theme file is decoded. The
limits are the same for every caller: launcher, button, task, executor and
fallback icons.

**Icon files**

- `IconImage::load` accepts regular files only and rejects a file larger than
  **8 MiB** before reading it.
- SVG input is capped at **1 MiB**. The reader takes at most limit + 1 byte,
  and gzip magic (`1f 8b`) is rejected as unsupported SVGZ, so no decompression
  is attempted.
- Raster decoding allows at most **8192 pixels** on either side and **128 MiB**
  of decoder allocation, then re-checks the decoded width, height and pixel
  count against the icon budget.

**SVG parsing**

- The nesting depth is capped at **64**.
- A prefix-aware XML scanner rejects any `<!` declaration, including
  `DOCTYPE`, `ENTITY`, `ELEMENT`, `ATTLIST` and `NOTATION`. DTD and entity
  expansion are therefore unsupported, and malformed markup that cannot be
  scanned fails closed.
- More than **16** `<use>` tags in entity-free markup rejects the icon before
  parsing.
- Every external `<image>` reference and every embedded `data:` image is
  denied without filesystem or network access. The raw document is also
  scanned: each `href`/`xlink:href` and CSS `url(...)` must be a non-empty
  local `#fragment`; `@import`, `<?xml-stylesheet` and XInclude are rejected
  outright, as are `http`, `https`, `ftp`, `file` and `data` references.
- After parsing, the intrinsic size must be finite and positive. Any
  non-finite device coordinate or extent, or an absolute coordinate above
  **1e7**, rejects the icon before rendering.
- Librsvg is not asked to allocate an intrinsic surface larger than
  **2048x2048** (4,194,304 pixels). Larger documents stay on the bounded
  target-size render when a scaled icon was requested; a natural-size load
  rejects them.

**Icon themes**

- `index.theme` must be a regular file of at most **256 KiB**.
- `Directories` is capped at **4096** entries and `Inherits` at **64**;
  entries beyond the caps are ignored.
- A theme without an index is scanned up to **4096** directory entries.
  Lazy fallback discovery collects at most **1024** candidate names per
  location and loads at most **1024** themes after inheritance expansion.

**Fail-closed result**

A file rejected by any of these checks produces **no icon**. The caller uses
its normal fallback (a launcher white square, the task default icon, or no
image); it does not draw a partially decoded image, and the panel keeps
running. Missing or rejected icons fail closed; lookup diagnostics require `DEBUG_ICONS=1`.
For example, `DEBUG_ICONS=1 tint2 -c "$HOME/.config/tint2/tint2rc" 2> icons.log`.

These are availability bounds, not a sandbox. Files that pass them are still
decoded by the in-process SVG and raster libraries, and a local attacker with
write access could swap a file between the metadata check and the second open.
The guards keep oversized, recursive and externally referencing files out of
the process; they do not make the decoders crash-proof. The exact bounds and
accepted residual risks are recorded in
[divergences](../dev/divergences.md).

## Theme reload and cache

tint2-rs never reads or writes `~/.cache/tint2/icon.cache`. Icon lookups are
cached in memory, keyed by `(icon name, size)`; only successful lookups are cached:
misses and the `DEFAULT_ICON` fallback are looked up again. The cache is
capped at **4096** entries; inserting a new key at the cap clears it. Icon
names longer than 1024 bytes bypass the cache but are still looked up.

An XSETTINGS icon-theme change clears the in-memory entries, and the next
theme build starts fresh. Nothing is written to disk, so a C tint2 process
using the same `~/.cache/tint2/icon.cache` is not disturbed by a running
tint2-rs panel. `SIGUSR1` rebuilds the session from the same config path, which
picks up config edits and rebuilds the icon state; `SIGUSR2` re-execs the
original argv after a binary change. Both are described in the
[command line](cli.md#signals).

## Creating a theme

Save this as `my-theme.tint2rc`:

```ini
# Background 1: panel and active task
rounded = 0
border_width = 0
background_color = #111111 100
border_color = #111111 100

# Panel with one taskbar
panel_items = T
panel_size = 100% 30
panel_position = bottom center horizontal
panel_background_id = 1

# Taskbar
taskbar_mode = single_desktop
taskbar_background_id = 0
task_background_id = 0
task_active_background_id = 1
task_font = sans 9
task_font_color = #ffffff 100
```

That is one background object, one panel and one taskbar. Check that the
parser accepts it:

```bash
tint2 --dump-config -c my-theme.tint2rc
tint2 -c my-theme.tint2rc
```

To make it the default without `-c`, copy it to
`$XDG_CONFIG_HOME/tint2/tint2rc` (`~/.config/tint2/tint2rc` when the variable
is unset). Every key, default and object type is in the
[configuration reference](configuration.md); the
[quick start](quickstart.md) shows the same layout with a systray and clock.
