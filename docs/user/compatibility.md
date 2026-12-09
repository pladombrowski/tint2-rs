# Compatibility with tint2 17.0.2

tint2-rs targets the frozen tint2 17.0.2 behavior on X11. "Yes" below means
the feature is implemented and covered by the project's tests or visual
matrix, not that every window manager, compositor, icon theme or monitor
layout has been exercised. The exact differences are recorded in
[divergences](../dev/divergences.md); this page is the summary.

## Feature matrix

| Area | tint2 17.0.2 | tint2-rs 0.1.0 |
|---|---|---|
| Config keys | 186 | 186 accepted |
| Panel positions | all | all |
| Horizontal/vertical | yes | yes |
| Multi-monitor | RandR/Xinerama | RandR/Xinerama, per-monitor panels |
| Multi-desktop | EWMH | EWMH |
| Real/fake transparency | yes | yes |
| Backgrounds/borders/gradients | yes | yes, documented radius clamp |
| Taskbar/task actions | yes | yes |
| Launcher | yes | yes |
| Systray XEmbed | yes | yes |
| snixembed | yes | yes |
| Clock | yes | yes |
| Battery | sysfs + uevents | sysfs + uevents |
| Executor | yes | yes |
| Buttons/separators/freespace | yes | yes |
| Tooltips/thumbnails | yes | yes; 10 s background thumbnail refresh not implemented |
| XDND | shell-based | argv-based, rejects shell field-code injection |
| Startup notification | libsn | minimal direct freedesktop sender |
| XSETTINGS | yes | yes |
| Struts/autohide/layers | yes | yes |
| `tint2-send` | yes | yes |
| `tint2conf` | yes | not ported; distro binary works |
| Wayland | no | no |
| Plugins | no | design only |

`tint2conf` is not part of the Rust workspace. The distro GTK editor still
reads and writes the text format; see [themes](themes.md#tint2conf). Plugins
are a design proposal: a protocol draft is planned for 0.3, with the SDK
later, not a 0.1.0 feature; see the
[roadmap](../../README.md#roadmap). Wayland is out of scope: the panel is an
X11 client.

The rest of this page groups the intentional differences by subject. Every
item links to the full record in [divergences](../dev/divergences.md).

## Known intentional differences

### Rendering

- Rounded borders rasterize a handful of edge pixels differently: C uses
  cairo-xlib and tint2-rs cairo-xcb. On a 400x40 panel with radius 20 and a
  4 px border the measured difference is 106 pixels, maximum per-pixel delta
  30; a standalone program shows the same backend difference. Fill-only
  corners, radius 0, and vertical, horizontal and radial gradients match.
  [details](../dev/divergences.md)
- The fill radius is clamped at zero. C lets a negative
  `radius - border_width / 1.571` grow the fill under the stroke; tint2-rs
  keeps it inside the border inset. Opaque borders look the same; a
  translucent border does not show the fill underneath.
  [details](../dev/divergences.md)
- Task thumbnails use a cairo/`image` box filter and transparent letterbox
  margins, where C uses a fixed 7-tap sample and opaque black margins.
  Dimensions, aspect cap and letterbox geometry match; resampled pixels can
  differ by a few units.
  [details](../dev/divergences.md)
- Active task thumbnails have no 10-second background refresh. They update on
  activation (including the 500 ms second capture) and while the tooltip is
  mapped; otherwise the last image stays cached.
  [details](../dev/divergences.md)
- Wallpaper tiling uses a bounded list of `copy_area` spans and switches to
  one cairo repeating pattern for very small root pixmaps, instead of C's
  single `FillTiled` request. The wallpaper pixels are preserved.
  [details](../dev/divergences.md)
- There is no per-area pixmap cache yet. The area tree is drawn directly into
  the panel pixmap; static pixels match and the difference is performance
  headroom, not output.
  [details](../dev/divergences.md)
- XPM colors that are not in the built-in X11/CSS name table become
  transparent; imlib2 in C renders them opaque black.
  [details](../dev/divergences.md)
- A non-positive icon size produces a 1x1 opaque white image, where C's
  zero-size path produces a transparent image. This only affects malformed
  sizes.
  [details](../dev/divergences.md)

### Filesystem lookup

- No on-disk icon cache is used. Successful lookups stay in an in-memory map
  and `~/.cache/tint2/icon.cache` is never read or written, so a C tint2
  process using that cache is not disturbed.
  [details](../dev/divergences.md)
- Fallback icon themes are discovered in sorted name order instead of
  `readdir` order, and the lookup compares every `(theme, directory)`
  candidate rather than locking to the first theme that produced a file. A
  missing icon can therefore come from a different fallback theme. Setting
  `launcher_icon_theme` with `launcher_icon_theme_override = 1` pins the
  result.
  [details](../dev/divergences.md)
- Theme inheritance is walked breadth-first in `Inherits` order; C inserts
  parents at the front of its queue. Theme order only matters when several
  themes provide the same icon.
  [details](../dev/divergences.md)
- A theme without an `index.theme`, or with no directories in it, is scanned
  from each icon location's size directory. C's scan checks the wrong path and
  finds nothing; tint2-rs fixes it and de-duplicates entries across locations.
  [details](../dev/divergences.md)
- Icon index numbers must be whole values. C accepts `24px` as 24; tint2-rs
  ignores the malformed field and keeps the default. Valid indexes behave
  identically.
  [details](../dev/divergences.md)
- The default task icon search starts at
  `$XDG_DATA_HOME/tint2/default_icon.png`, then the `$XDG_DATA_DIRS` entries
  (including `/opt/share`). C starts at the system data directories. The first
  existing decodable file wins, with the embedded 48x48 icon as fallback.
  [details](../dev/divergences.md)
- Desktop files accept CRLF line endings, are capped at 1 MiB, decode invalid
  UTF-8 lossily, and recurse at most 64 directories deep while skipping
  symlink loops. Normal `.desktop` files parse and order exactly like C.
  [details](../dev/divergences.md)
- A theme reload re-reads existing launcher source paths and clears missing
  entries, but does not rescan `launcher_apps_dir`: newly added desktop files
  need a restart. A click reload keeps a failed entry's command, as C does.
  [details](../dev/divergences.md)

### Executor and launcher timing

- `SIGCHLD` is installed unconditionally and children are reaped on every
  event-loop wake by a single authoritative reaper; there is no fixed 100 ms
  completion delay.
  [details](../dev/divergences.md)
- An executor update finalizes only when both output pipes reach EOF **and**
  the child is reaped. A command that closes its pipes, daemonizes and keeps
  running delays the empty output by roughly its remaining lifetime; a normal
  command exits immediately after closing them.
  [details](../dev/divergences.md)
- Executor icon files are re-read only when a new output update arrives; with
  `execp_cache_icon = 0` the file is re-read on each output update even when
  its path did not change. Changing only the icon file on disk does not update
  the panel until the next update.
  [details](../dev/divergences.md)
- A negative `execp_continuous` is clamped to `0` with a warning, so the
  executor performs one non-continuous update at EOF. C sets up the process
  but never updates text, icon or tooltip for a negative value.
  [details](../dev/divergences.md)
- An `execp_name` longer than 20 bytes is truncated at a UTF-8 boundary and
  kept, so status scripts can still target it. C prints the same warning but
  leaves the name empty.
  [details](../dev/divergences.md)
- During an external drag, XDND never toggles a task. Position events only
  show a hidden autohide panel; leave hides it again through the normal
  autohide path. The drop path also never reorders launchers, matching C.
  [details](../dev/divergences.md)
- Root `ConfigureNotify` restarts are coalesced for 250 ms after the first
  layout restart, because one X connection now survives a restart. Explicit
  `SIGUSR1` and compositor owner changes are never suppressed.
  [details](../dev/divergences.md)

### Startup notification

- The sender emits spec-compliant `_NET_STARTUP_INFO_BEGIN` and
  `_NET_STARTUP_INFO` messages from a unique source window, with the leading
  NUL sentinel, space-separated fields and quoted values. It puts the ID in
  the child's `DESKTOP_STARTUP_ID`.
  [details](../dev/divergences.md)
- Only the `new` and `remove` messages are sent. C's libsn additionally
  synchronizes the event time and sends `completed`. A pending ID is dropped
  when a window publishes a matching `_NET_STARTUP_ID`, when the child exits,
  or after 30 seconds.
  [details](../dev/divergences.md)
- `startup_notifications = 0`, the C default, skips all notification work and
  does not set the environment variable.
  [details](../dev/divergences.md)
- The message builder can carry `ICON` and `DESKTOP`, but the generic executor
  launcher does not supply that metadata yet, so those fields are omitted in
  practice. [details](../dev/divergences.md)

### Security hardening

- Icon files are limited to 8 MiB and SVG files to 1 MiB. SVGZ (gzip),
  `DOCTYPE`/`ENTITY` and any other `<!` declaration are rejected; nesting is
  capped at 64 and `<use>` at 16 tags. External and embedded `data:` images
  are denied, only local `#fragment` references are allowed, and device
  coordinates above 1e7 reject the icon. Librsvg natural-size surfaces are
  capped at 2048x2048. A rejected file produces no icon (fail closed).
  [details](../dev/divergences.md)
- Raster input is decoded with an 8192-pixel side limit and a 128 MiB
  allocation limit, then re-checked against the icon budget.
  [details](../dev/divergences.md)
- Icon theme indexes are limited to 256 KiB, 4096 directories and 64
  `Inherits` entries; a theme without an index is scanned up to 4096
  directories, and fallback discovery loads at most 1024 themes.
  [details](../dev/divergences.md)
- Desktop files are limited to 1 MiB, invalid UTF-8 is replaced, and
  application-directory recursion stops at 64 levels with a canonical-path
  set that skips symlink loops.
  [details](../dev/divergences.md)
- XDND limits the type list to 64 atoms and the selection payload to 1 MiB,
  with a 5-second selection timeout. Drops are spawned as argv, not through a
  shell; a `%F`/`%f` field code embedded in another argument, or placed in an
  interpreter code position, is rejected and answered with a failed
  `XdndFinished`. Shell operators, pipes, redirections and `VAR=value`
  prefixes in `Exec` are not interpreted for external drops.
  [details](../dev/divergences.md)
- Thumbnail capture rejects source windows above 16384 pixels on a side or
  64 M pixels before issuing the image request, bounding the reply allocation.
  SHM is used only when `TINT2_THUMBNAIL_SHM` and MIT-SHM 1.2 are available,
  with a plain `GetImage` fallback.
  [details](../dev/divergences.md)
- These are availability bounds, not a sandbox. The icon and SVG decoders
  still run in-process, and the exact residual risks are recorded with each
  limit.
  [details](../dev/divergences.md)

## Reporting a compatibility problem

A difference that is not listed here or in
[divergences](../dev/divergences.md) is a compatibility bug. Capture the
version, distribution, window manager, compositor, monitor layout, the config
and a foreground log, then open an issue with the
[diagnostic bundle](troubleshooting.md#reporting-a-bug). The visual matrix
pages show how C and Rust renders are compared, which makes a pixel report
much easier to act on.

