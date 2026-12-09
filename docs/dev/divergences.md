# Intentional divergences from C tint2

> Historical note: section labels such as "Task 5" refer to the original
> porting plan and are kept for traceability. The behavior descriptions are
> current for tint2-rs 0.1.0. C tint2 17.0.2 is the reference; everything not
> listed here is intended to match.

## Scope

This file records places where the Rust rewrite deliberately differs from the
frozen C reference in `tint2/` (17.0.2). Everything else is intended to match
C behavior; when in doubt, the C source is the specification.

## Conventions

- "C" means the upstream tint2 17.0.2 source; the local reference tree is
  fetched as described in [upstream](upstream.md).
- Source references such as `panel.c:88` point into that upstream tree.
- Entries marked "Resolved by" keep the earlier record for traceability; the
  text before that marker describes the current behavior.
- The task labels in section headings are historical; the note above explains
  why they remain.

## Task 5: X11 connection, atoms, visuals, monitors

### Monitor normalization keeps every outer monitor

C's `get_monitors` sorts with `monitor_includes_monitor`, a non-total
comparator, and then scans the sorted array keeping monitor `i` only when it is
not contained in an earlier kept monitor. Because the comparator is not a strict
weak ordering, which member of a nested or duplicate group survives depends on
qsort's arbitrary order; later monitors can be dropped in those cases.

Rust's `normalize_monitors` removes any monitor contained in another monitor,
keeps every maximal (outer) rectangle, and sorts by `(x, y)`. The result is
order-independent and preserves the outer monitor's `primary`, `names` and
`dpi`. On real RandR outputs there are no duplicate monitors, so the panel sees
the same list as C; the difference only protects against bad servers or clone
setups.

### `_NET_SUPPORTING_WM_CHECK` is not overwritten

C `server_init_atoms` interns `_NET_SUPPORTING_WM_CHECK` and then immediately
overwrites that struct field with `_NET_WM_NAME` (server.c line 88). The atom
string `_NET_SUPPORTING_WM_CHECK` is still interned, but the C field is wrong.

Rust keeps both fields correct:
`Atoms::net_supporting_wm_check` is `_NET_SUPPORTING_WM_CHECK` and
`Atoms::net_wm_name` is `_NET_WM_NAME`. No C consumer reads the overwritten
field, so observable panel behavior is unchanged, and later Rust code can use
the EWMH atom correctly.

### `compute_dpi` invalid input and the 96 DPI monitor default

C's `compute_dpi` returns 0 when `mm_width` or `mm_height` is not positive.
Rust's `compute_dpi` does the same. `Monitor::new` initializes `dpi` to 96 and
`get_monitors` assigns `compute_dpi`'s result only when it is nonzero, so
monitors without valid EDID dimensions keep 96 DPI exactly like C.

### DPI on multi-output CRTCs: first vs last output

When one CRTC drives several outputs (mirror/clone), C calls `compute_dpi` for
every output and assigns `monitors[i].dpi` whenever the result is nonzero, so
the **last** output with valid EDID dimensions wins. Rust keeps the **first**
such output and ignores the rest (`dpi_set`).

With one output per CRTC, or outputs with identical physical sizes, both
produce the same DPI. They can differ only in clone setups whose outputs report
different physical dimensions; C's result then depends on the CRTC output
order, which is not a reliable EDID choice either. Rust prefers the first
reported output; document this if a future task requires exact C parity.

### cairo surface ownership and visual storage

C passes a `Visual *` straight to cairo and keeps the `xcb_connection_t` alive
for the process lifetime; a `cairo_surface_t` can outlive any local pointer.
Rust stores `#[repr(C)]` mirrors of `xcb_visualtype_t` for the default and ARGB
visuals inside `X11`, because cairo may consult the visual again after surface
creation. `cairo_surface_for_pixmap` selects the stored mirror.

Storing the mirrors in `X11` is not sufficient by itself: a returned
`cairo::Surface` has no lifetime parameter tying it to `X11`, so it could
outlive the connection and use freed memory. Therefore callers own `X11`
through `Rc<X11>`, and `cairo_surface_for_pixmap` attaches a strong `Rc<X11>`
as cairo user data (`SURFACE_KEEPALIVE`) to **both** the returned surface and
its shared cairo XCB device. The caller may drop its own `Rc<X11>` while
surfaces still exist.

Keeping the device alive matters for surfaces derived with
`create_similar`/`create_for_rectangle`, snapshots and groups: cairo gives them
a reference to the same device, not to the original surface, so the device's
keep-alive keeps the XCB connection and visual mirrors valid after the original
surface is destroyed. cairo may cache the XCB device for as long as the
connection is referenced, so `X11` can legitimately stay alive until cairo
finishes or destroys the device (often at process exit); callers must not
expect the surface or device drop to release `X11` synchronously. This changes
no pixels or protocol behavior.

### colormap ownership

`create_colormap(x11, None)` returns the screen's default colormap, which the
server owns and which must never be freed. `create_colormap(x11,
Some(visual))` allocates a new `AllocNone` colormap owned by the caller, who
must free it with `free_colormap` once no window or surface uses it. C has the
same split but keeps both in `server` globals and never documents it.

### RandR failure fallback

C checks `res != NULL` before using RandR CRTCs, but dereferences NULL
CRTC/output replies if an individual query fails. Rust falls back to Xinerama
rectangles when the RandR screen-resources or primary-output query fails with
`UnsupportedExtension` or an X11 error, and skips individual CRTC/output
queries that fail. Connection-level failures still propagate. Primary, names
and DPI are kept when the corresponding data is available.

### `Atom::NONE`

x11rb 0.14 defines `Atom` as `u32`, so the plan's `Atom::NONE` spelling cannot
exist. Callers pass `x11rb::protocol::xproto::AtomEnum::NONE.into()` for
`AnyPropertyType`; the wire value is 0, exactly like C's `None`.

### `send_client_message` matches `send_event32`

C `send_event32` builds a `ClientMessage` whose `event.window` is the target
window but sends the event to `server.root_win` with
`SubstructureRedirect | SubstructureNotify` and `propagate = false`.
`X11::send_client_message` reproduces that shape. Direct-to-window delivery is
not exposed yet; XEmbed can add a clearly named `send_client_message_direct`
when that protocol needs it.

## Task 6: EWMH desktops and window properties

### Window-state senders: C toggle plus the plan's explicit API

`toggle_window_state` matches C `toggle_window_shade`/`toggle_window_maximized`
exactly: `_NET_WM_STATE` data `[2, atom, 0, 0, 0]`. tint2 actions must use this
sender; maximizing sends two toggles, VERT then HORZ, like C.

`set_window_state(add)` is the plan-required explicit EWMH add/remove helper:
data `[1 or 0, atom, 0, 2, 0]` with pager source indication 2. C has no
equivalent call; it exists for callers that need explicit add/remove rather
than a toggle.

### Desktop viewport safety guards

`server_get_number_of_desktops` divides by the work-area width/height without
checking them, so a zero value crashes C. Rust returns no viewports (and then
one desktop) when either is not positive. It also refuses to allocate more
than 4096 derived viewports, so a malformed root property cannot exhaust
memory. Valid geometries produce the same viewports, order and count as C.

`read_desktops` performs one property read; C's startup `get_desktops` retries
for up to 15 seconds waiting for the WM. The caller owns that retry policy.

### Desktop names are padded with numeric fallbacks

C returns a possibly short name list and `taskbarname_init_panel` substitutes
`"1".."N"` for missing entries. Rust pads `Desktops::names` to `count`
immediately, so consumers see the same labels without repeating the fallback.

### Malformed windows and transient cycles

`get_window_coordinates` returns `None` for a destroyed/unreadable window
instead of leaving C's output arguments uninitialized; the desktop caller then
uses a zero rectangle and the monitor getter falls back to monitor 0. The
transient walk stops at a cycle instead of hanging. Monitor overlap areas are
computed in `i64` to avoid C's `int` overflow on extreme coordinates. All of
these only affect malformed state.

### Window text encoding

`get_window_title` and `get_window_name` decode valid UTF-8 as-is and treat
other bytes as ISO-8859-1, matching `Xutf8TextPropertyToTextList` for the
`STRING` encoding. COMPOUND_TEXT is not decoded; the systray name filter sees
ISO-8859-1 text. `get_active_window` returns `Option<Window>` and maps C's
window 0 to `None`.

## Task 7: Panel windows and struts

### `WM_NORMAL_HINTS` position is deterministic

C's `set_panel_window_geometry` declares `XSizeHints size_hints;` on the stack,
sets only `flags = PPosition | PMinSize | PMaxSize`, the min and max sizes, and
passes it to `XSetWMNormalHints`. Xlib writes the unfilled `x`/`y` fields from
uninitialized stack memory; observed C panels carry garbage such as `12, 0`.

Rust initializes the program-specified position to `0, 0`. Every flagged and
size field matches C, and the position is advisory (`PPosition`, not
`USPosition`), so no consumer behavior changes.

## Task 10: Config parser — objects, legacy activation and finalization

### `task_normal_*` keys are recognized and silently ignored

C 17.0.2 matches `task.*_font_color`, `task.*_icon_asb` and
`task.*_background_id`, splits the key on `_`, and calls `get_task_status` on
the state part. `get_task_status("normal")` returns `-1`, so C applies nothing
and prints no warning. Rust reproduces that observable behavior: the three
families recognize `task_normal_*` (and any other invalid state) without
reporting an unknown option, but no color, ASB, background, mask bit or
`has_content_tint` change. Bare `task_font_color` / `task_icon_asb` /
`task_background_id` (three split parts) still mean `TASK_NORMAL`, and
active/iconified/urgent forms still apply.

The Task 9 plan wording called `task_normal_*` an unknown key, which would
break the nordic fixture and `tint2/themes/vertical-neutral-icons.tint2rc`
(tint2conf emits these keys). C-parity is chosen instead.

### `panel_size` tokens stay raw and resolve per monitor

`Config::finalize` keeps `panel.width`/`panel.height` as the parsed tokens
(percentages remain `100` plus `fractional_width`) and applies only the
`panel_compute_size` zero defaults. Pixel conversion happens per monitor in
`PanelConfig::resolve_size(screen_w, screen_h, scale)`, which returns the final
**scaled** pixels; `PanelRuntime` passes the panel scale it computed
(`scale_relative_to_dpi` / `scale_relative_to_screen_height`). This deviates
from the Task 10 plan wording that put percentage conversion in `finalize`:
C computes it per `Panel` copy, and `panel_monitor = all` needs a different
result for each monitor (Task 11).

`resolve_size` mirrors C `panel_compute_size`/Task 11 ordering: it applies the
scale only to non-fractional axes (`int *= double`, truncating toward zero),
leaves fractional axes monitor-relative, then applies C's
`width + margin_x <= monitor.width` clamp. Percentage math is `i128`;
non-finite or non-positive scales fall back to `1.0`; the result is saturated
to `0..=i32::MAX`, so extreme margins/tokens/scales cannot overflow.

Vertical defaults are orientation-corrected: Task 11 defines token 1 as the
long dimension and token 2 as the thickness, so zero/absent tokens yield `100%`
long by `140` thick (`140x1080` on a 1920x1080 monitor), including
`panel_size = 0 0`. C's literal `panel_compute_size` default branch puts
`100`/fractional on the height token and `140` on the width token, which its
transposition turns into a full-width 140-pixel panel (`1920x140`); the Task 11
formula and its golden expectations are followed instead.

### Finalization keeps raw monitor selections

`Config::finalize(screen_w, screen_h)` does not resolve `panel_monitor`,
`systray_monitor` or `execp_monitor` names, `primary`, or out-of-range indices:
`tint2-config` has no monitor list. The `MonitorSelection` value produced by
`MonitorSelection::from_config_token` is retained. The runtime resolves it with
`MonitorSelection::resolve` against the live RandR outputs and applies C's
systray `MAX(0, config_get_monitor(value))` clamp.

### `execp_name` longer than 20 bytes is truncated

C warns `tint2: execp_name cannot be more than 20 bytes: '<value>'` and leaves
the name empty. Rust prints the same warning but keeps the first 20 bytes,
truncating at a UTF-8 code-point boundary. This is an intentional safe
divergence required by the Task 10 plan; a truncated prefix is more useful for
status scripts than an empty name.

### Task maximum size finalization defaults only zero values

`Config::finalize` fills `task.maximum_width == 0` from `screen_w` and
`task.maximum_height == 0` from `screen_h`. Explicit values are kept, so the
golden nordic config keeps `maximum_height = 32`. C's `init_taskbar` also
overwrites the unused axis: a vertical panel replaces `maximum_width` with the
monitor width, and a horizontal panel replaces `maximum_height` with the
monitor height. That per-panel overwrite is deferred to `PanelRuntime`,
consistent with the Task 8 note that monitor-dependent panel geometry lives in
the runtime.

### `panel_items` unknown characters log a warning

C silently ignores characters outside the known panel item set. Rust keeps
them ignored for layout purposes but appends
`tint2: invalid panel_items character '<c>'` to the parse report. This is a
post-parse scan, so these entries come after every per-line warning rather than
interleaved in file order. The key is not added to `unknown_keys`, so
key-completeness checks are unaffected.

### Separator implicit-object warning spelling

C's `get_or_create_last_separator` warning contains the typo
`should shart with 'separator = new'`. Rust uses
`should start with 'separator = new'`, matching the Task 10 plan text and the
execp/button messages.

### `items_set` is bookkeeping, never the writer's source of truth

`PanelConfig::items_set` starts as "the config contained `panel_items`".
`Config::finalize` also sets it to `true` after prepending the legacy `T`, so
after finalization it means "`panel_items` was present **or** the legacy `T`
was applied". The writer (Task 10b) must serialize `panel.items` and must never
use `items_set` to decide whether to emit the key.

### Debug writer exactness is scoped to the bundled fixtures

`writer::write_config` is a deterministic debug dump, not a `tint2conf`
replacement. Exact round-trip (`parse_str(default, write_config(&parsed)) ==
parsed`, no unknown keys, no warnings) is guaranteed for the 13 bundled
fixtures only: `nordic.tint2rc` plus every theme in `tint2/themes/`. The writer
uses a canonical key order independent of the input file order; arbitrary
parsed, finalized or programmatically built configs are best-effort and can
lose information:

- Finalized defaults have no config representation: `has_font` stays `false`
  while the filled font is emitted (reparse sets it `true`), inherited
  hover/pressed colors and task per-state values are derived, and
  `PanelConfig::scale_dpi_ref`/`scale_screen_ref` are copied from the global
  scale values.
- Colors whose `f64` channels are not representable in `#rrggbb` are
  quantized. The default separator color (0.5/0.5/0.5, alpha 0.9) is omitted
  so the parser default reproduces it; other such colors are programmatic.
- `has_content_tint` depends on parse order: a task background assigned before
  its referenced background gets a tint weight parses `false`, while the
  writer emits backgrounds first and the reparse computes `true`.
- Fields with no config key are dropped: gradient control points, background 0
  radius, mouse tilt actions, and the C `Maximize`/`Restore` mouse actions.
- Timeouts are six-decimal seconds, so sub-millisecond input digits can shift
  the parsed millisecond value by one. `color_stop` offsets no longer use the
  old six-decimal truncation: they use the shortest round-trippable `f64`
  percentage, so parse-origin offsets with 2, 6 and 12+ decimal places keep
  their precision; arbitrary programmatic offsets can still change by one ulp.
- Non-finite values: NaN is written as `0` (the parser has no NaN token);
  `+inf`/`-inf` are written as `1e400`/`-1e400`, which `c_atof` reads back as
  the same infinities. `#rrggbb` alpha and tint-weight percentages quantize or
  saturate non-finite input.
- `panel_items` and `panel_position` are always emitted, so a default or
  keyless config gains `items_set`/`position_set = true`.
- Values are raw single-line text: newlines would break the line format and
  trailing spaces are stripped by the parser; there is no escaping. An
  embedded `\r` is preserved by the parser and written raw, but it is not
  escaped and may be treated as a line break by other readers. The writer
  debug-asserts that values contain no newline.

## Task 12: Background, border and gradient rendering

### Fill radius is clamped at zero

C computes the fill path radius as `border.radius - border.width / 1.571`
(`util/area.c:552`) and passes it to `draw_rect` unclamped. When the result is
negative — radius 0 with any border width, or any radius smaller than
`border_width / 1.571` — the C path grows past the border inset, so the fill
extends under the border stroke by roughly `border_width / 1.571` pixels. With
an opaque border the stroke hides the bleed; with a translucent border C shows
the fill color through the stroke.

Rust clamps the fill path radius at zero (`(radius - width / 1.571).max(0.0)`),
keeping the fill strictly inside the border inset. This is required by the
Task 12 pixel contract that pixels outside the inset stay transparent
(`solid_fill_and_border_are_drawn_inside`). The gradient pass uses the same
clamped path, so gradients also stay inset. With an opaque border the visible
result matches C; with a translucent border C shows fill under the stroke and
Rust does not. Locked by
`translucent_border_does_not_show_fill_underneath` in
`crates/tint2-render/tests/background.rs`.

## Task 14: Icon loading, ASB and Freedesktop icon themes

### Brightness is an RGB offset after the HSV round trip

C `adjust_asb` converts RGB to HSV, adjusts saturation and alpha, converts
back, and only then adds `bright_adjust * 255` to each channel
(`util/common.c:651-654`). The `brightness` used in the HSV conversion is the
pixel's own maximum channel and is never changed. Rust
`IconImage::adjust_asb` follows that exactly: its `brightness` argument is an
offset percentage applied after the round trip, not a replacement for HSV V.
This is recorded because the parameter name is easy to read as "HSV
brightness"; the pixel behavior matches C.

### Non-positive sizes produce a 1x1 opaque white image

C `scale_icon` only special-cases `icon_size == 0`: it creates a 1x1 image and
calls `imlib_image_fill_rectangle(0, 0, 0, 0)`, which fills nothing, so the
result is transparent (`launcher/launcher.c:399-406`). Rust treats every
`size <= 0` as the task's required 1x1 opaque white image, both in
`IconImage::load` and `IconImage::scaled`. C only checks `!icon_size`; a
negative size with an original image reaches
`imlib_create_cropped_scaled_image` with a negative target, and without one it
reaches `imlib_create_image(icon_size, icon_size)`. Both are invalid, so Rust
treats every non-positive size the same. Locked by
`non_positive_icon_size_is_white_one_pixel` in
`crates/tint2-render/tests/icons.rs`.

### Raster decode failures return `None`

C `load_image` returns whatever imlib produces (`util/common.c:791-833`); on
failure the launcher retries `DEFAULT_ICON` and finally
`scale_icon(NULL, icon_size)`, which draws an opaque white square of the
requested size (`launcher/launcher.c:555-579`). Rust returns `None` from
`IconImage::load` instead of synthesizing the white square, so the caller can
choose its own fallback and tests can distinguish a missing/broken image from
a real one.

### SVG direct target-size rendering (historical, superseded)

**Superseded by the Task 34 phase A entry "SVG: Imlib2's svg loader, not the
HAVE_RSVG fallback" below.** The current Rust path uses librsvg at its
intrinsic size and copies the premultiplied words, matching C. The text here is
the historical Task 14 record.

C renders SVG through librsvg at its intrinsic size, saves a temporary PNG,
loads it with imlib, and then `scale_icon` rescales it to the requested square
(`util/common.c:798-827`, `launcher/launcher.c:407-424`). At Task 14 Rust
rendered the SVG directly at `size` with a non-uniform scale. Both distorted
the image to the requested square; only the resampling path differed. The
later librsvg-intrinsic implementation replaced that path.

### SVG and raster file hardening

C delegates all image handling to imlib with no file-size, nesting, external
reference or decoder-allocation limits. Rust deliberately adds availability
guards before Task 15 enables icon loading:

- `IconImage::load` rejects non-regular paths and files larger than 8 MiB
  (`MAX_ICON_FILE_BYTES`) before reading. SVG input is capped at 1 MiB
  (`MAX_SVG_BYTES`), read through a `limit + 1` `take`, and gzip magic
  (`1f 8b`) is rejected as unsupported SVGZ, so no inflation is attempted.
- SVG parsing sets usvg `max_depth = 64` (`MAX_SVG_DEPTH`) and pre-scans the
  bytes with a prefix-aware XML tag scanner: comments, CDATA, processing
  instructions and closing tags are skipped, every other `<!` declaration
  (DOCTYPE, ENTITY, ELEMENT, ATTLIST, NOTATION, ...) rejects the icon, and
  namespace prefixes are stripped. More than 16 local-name `<use>` tags inside
  entity-free markup (`MAX_SVG_USE_TAGS`) reject the icon before parsing.
  Malformed markup that cannot be scanned fails closed. External `<image>`
  references are denied by `resolve_string` returning `None` without any
  file-system or network access, and `resolve_data` denies every embedded data
  image without decoding it. This keeps imlib/usvg data-URI decoding, DTD
  entity expansion and SVGZ inflation out of the process; all are unsupported.
  Any denied image makes the whole icon fail closed (`None`) instead of
  silently rendering a partial icon.
- After parsing, the intrinsic SVG size must be finite and positive. The
  device scale is computed, every visible node's `abs_stroke_bounding_box`
  and the root `abs_layer_bounding_box` are scaled to device space, and any
  non-finite coordinate or extent, or any absolute value above 1e7
  (`MAX_SVG_DEVICE_COORD`), rejects the icon before `resvg::render`.
- Raster input uses `image::ImageReader` with content format guessing and
  `image::Limits` (`max_image_width`/`max_image_height` = 8192,
  `max_alloc` = 128 MiB), then re-checks the decoded width, height and pixel
  product against the shared icon budget. This closes ancillary-chunk and
  decoder-allocation bypasses that `image::open` without limits allowed.
- Residual risk: tiny-skia 0.12.0 can still abort the process on some exotic
  path/coordinate combinations even after the bounding-box preflight, and the
  heuristic device-coordinate checks do not inspect filter regions. The raster
  path also performs a second `ImageReader::open` after the metadata check, so
  a TOCTOU swap is possible for a local attacker with write access. `_NET_WM_ICON`
  size caps are deferred to Tasks 24/27. A subprocess renderer with OS resource
  limits and replacing the second open with a single checked handle are later
  hardening options.

### Theme index and cache limits

C reads any `index.theme` and accepts unlimited `Directories`/`Inherits`
entries. Rust adds availability caps for locally supplied icon themes:

- `index.theme` must be a regular file of at most 256 KiB; an oversized index
  rejects the theme instead of being read or falling back to a filesystem scan.
- `Directories` is capped at 4096 entries and `Inherits` at 64; entries beyond
  the caps are ignored. Directory sections are resolved through a
  `HashMap<String, usize>` built while parsing `Directories`, so a hostile
  index cannot force a quadratic section scan. Duplicate directory names keep
  the first entry's index, matching the previous linear lookup.
- A theme without an index is filesystem-scanned only up to the same 4096
  directory entries. The scan reads at most twice that many raw
  size-directory entries, caps each subdirectory read to the remaining slots,
  and uses a `HashSet` to de-duplicate names across locations, so a theme
  repeated in several icon locations is scanned once.
- Lazy fallback-theme discovery collects at most 1024 candidate names per
  location before sorting and caps the loaded list at 1024 after inheritance
  expansion, so a directory full of themes cannot grow the lookup list
  without bound.
- The in-memory lookup cache is capped at 4096 successful entries. Inserting a
  new key at the cap clears the cache; misses and the `DEFAULT_ICON` fallback
  are still never cached. Icon names longer than 1024 bytes bypass the cache
  but are still looked up.

### XPM named colors

C decodes XPM through imlib2. imlib2 1.12.7 does not fail on unknown or
invalid color names: it loads the image and renders those pixels as opaque
black. Rust's `xpm.rs` uses a builtin table of common X11/CSS names and hex
forms; an unknown name or malformed hex color becomes transparent, as the task
requires. `None` and named/hex colors present in the table behave like imlib;
the fallback for other names differs (opaque black in C, transparent in Rust).

### Theme lookup ordering and cross-theme matching

C `get_icon_path_helper` (`launcher/icon-theme-common.c:576-719`) locks the
next-larger and closest candidates to the first theme that produced a file
(`theme == next_larger_theme` / `theme == best_file_theme`), and it sorts each
theme's directories by absolute size difference before searching. Rust follows
the Task 14 contract instead: it compares the distance/size of every
`(theme, directory)` candidate, so a later theme wins with a strictly smaller
next-larger size or smaller distance, and only ties keep the first theme and
first directory in `index.theme` order. Lookup sizes `<= 0` are matched as 0;
C passes the raw value and can prefer a `Size`-less directory (size -1).

Inheritance uses breadth-first order in `Inherits` order. C
`load_themes_helper` inserts parents at the front of its queue
(`launcher/icon-theme-common.c:387-426`), which interleaves deeper levels
differently; theme order only matters when several themes provide the icon.

C calls `get_icon_path_helper` once for the default themes and again for the
fallback themes, and each call re-scans unthemed locations. Rust follows the
task order instead: default themes, then lazily loaded fallback themes, then
unthemed locations once. As a consequence the final `DEFAULT_ICON` fallback
looks at default/fallback themes only; C also checks unthemed locations for it
(`launcher/icon-theme-common.c:817-823`).

### Fallback themes are discovered in sorted order

C `load_fallbacks` reads each icon location with `g_dir_read_name`
(`launcher/icon-theme-common.c:441-467`), so fallback themes are considered in
file-system `readdir` order. Rust sorts the child names within each location
and uses the shared queued set to consider each fallback theme once across
locations, so discovery is deterministic; C's queued set also prevents
reloading a theme already seen. This only changes which fallback theme wins
when several provide the same icon.

### Index numeric fields are parsed as whole values

C reads `Size`, `MaxSize`, `MinSize` and `Threshold` with `sscanf("%d")`
(`launcher/icon-theme-common.c:159-175`), so a numeric prefix followed by
garbage is still accepted (`24px` parses as 24). Rust requires the whole
trimmed value to be a valid `i32`; a malformed suffix is ignored and leaves
the C default in place. Valid theme indexes behave identically.

### `IconTheme::load` can return `None`

C `load_themes` always returns a wrapper, even when the requested theme is
missing; the wrapper then searches whatever inherited/`hicolor` themes and
unthemed locations exist (`launcher/icon-theme-common.c:497-509`). Rust's
`IconTheme::load` and `load_system` return `None` when the requested theme,
its inheritance and `hicolor` are all absent, and always for an empty name.
This is an API-level difference: a caller that wants C's empty-wrapper
behavior for unthemed icons must handle `None` explicitly.

### An absent directory `Type` stays `Threshold`

C initializes every directory as `ICON_DIR_TYPE_THRESHOLD` and switches to
Scalable only for an explicit `Type` value other than `Fixed` or `Threshold`
(`launcher/icon-theme-common.c:146-184`). Rust matches: an absent `Type` stays
Threshold; an explicit unknown value becomes Scalable. The Task 14 note says
"unknown -> Scalable; directory default Threshold", which matches C. Locked by
`index_defaults` in `crates/tint2-render/tests/theme_lookup.rs`.

### No on-disk icon cache

C loads and saves `~/.cache/tint2/icon.cache`
(`launcher/icon-theme-common.c:469-495, 721-767`). Rust keeps successful
lookups in an in-memory map keyed by `(icon_name, size)`, never writes that
file, and never caches misses or the `DEFAULT_ICON` fallback. This avoids
corrupting a cache still used by a C tint2 process; `IconTheme::clear_cache`
drops the in-memory entries and the next XSETTINGS build starts fresh.

### Filesystem fallback scan fixed

C `load_theme_from_fs_dir` calls `g_file_test(<theme>/index.theme,
G_FILE_TEST_IS_DIR)` on the wrong path instead of the candidate child
directory (`launcher/icon-theme-common.c:210-248`), so it never adds a
directory and a theme without an index has no usable lookup directories. Rust
fixes the scan as intended: when a theme has no index or the index lists no
directories, every icon location's `<theme>/<size>` (or `<size>x<size>`)
directory contributes each immediate subdirectory as a Fixed entry with
`min_size == max_size == size`. Scanned entries are de-duplicated across
locations.

## Task 15: panel runtime, static objects and first visual parity

### Panel background radius clamped at render time

C `panel_compute_size` clones the panel background, clamps its
`border.radius` to the **pre-scale resolved** thickness / 2 and points only the
panel root area at the clone (`panel.c`). The thickness is always derived from
the `panel_size` height token: horizontal panels use the monitor height axis,
vertical panels the monitor width axis after transposition, and a fractional
`panel_size` height is resolved against that axis before scaling. Rust
computes the same value in `render::panel_background_thickness` and passes a
cloned background to the root background draw, logging the identical warning
once. Shared `tint2_config::Config` state is never mutated, other areas using
the same background keep their configured radius, and the visible pixels are
the same as C's cloned-background path.

### Wallpaper tiling uses a bounded copy list plus cairo repeat

C uses a `FillTiled` GC, which is a single server request. Rust reproduces the
common cases with a bounded list of `copy_area` spans (at most
`WALLPAPER_TILE_CAP`). When a root pixmap is so small that the span list would
exceed that cap (1x1/2x2 tiles), it switches to one cairo repeating pattern
fill of the root pixmap instead of painting a solid fallback. This keeps the
request count bounded for any source size and preserves the wallpaper pixels.

### No per-area pixmap cache yet

C draws each dirty `Area` into its own pixmap and then copies it into the panel
temporary pixmap (`util/area.c::draw_tree`). Task 15 draws the area tree
directly into the panel temporary pixmap in the same paint order and clips
each area to its rectangle. Pixels match for the static panel; the per-area
cache remains a performance optimization for Task 31+ and does not change
output.

## Task 18: Executor process lifecycle and parsing

### Negative `execp_continuous` is clamped to 0

C `read_execp` enters the non-continuous branch only when `!continuous` (i.e.
exactly `0`) and the continuous branch only when `continuous > 0`. A negative
`execp_continuous` therefore matches neither branch: C sets up the process and
buffers output but never updates text, icon or tooltip. Rust clamps negative
values to `0` in `ExecpRuntime::new` with a warning, so the executor performs
the intended one-shot non-continuous update at EOF. This only affects
malformed negative configuration values; `0` and positive values match C.

## Task 19: Executor rendering, tooltips and click commands

### Child exits were reaped by the 100 ms executor poll (resolved)

**Resolved by Task 31's unconditional SIGCHLD self-pipe.** The 100 ms poll
latency is gone: SIGCHLD is installed for the process lifetime, writes to the
self-pipe, and the event loop reaps `waitpid(-1, WNOHANG)` on the next wake.
Executors still require both pipe EOF and the exit status before finalizing
(the next entry); the difference is that the status arrives on the next loop
wake instead of up to 100 ms later. The single reaper remains authoritative:
no other code calls `waitpid`, so no completion is lost.

### Executor glyph antialiasing differs by 0.66% AE

**Resolved by Task 34 phase A.** The difference was cairo-xcb reporting Xft's
default font options instead of the options cairo-xlib uses; the panel and
tooltip contexts now apply the same Xft-derived options. The measurements
below are kept as the historical Task 19 record.

C draws each dirty area into its own area-sized pixmap and then copies it into
the panel pixmap; Task 19 draws the executor foreground directly into the
panel pixmap (the same direct-tree rendering already used by Task 15). Text
geometry, font, alignment, markup colors and icon pixels match C exactly, but
glyph antialiasing differs: on `tests/fixtures/configs/execp.tint2rc`
(520×40) 644 pixels differ (3.1% of the image), confined to text rows; the
harness metric is `AE=138.072`, `AE_ratio=0.006638077` (0.66%). The same
rasterization difference
already exists for static button text (0.36% AE), so it is not executor
specific. The default `visual-diff.sh` threshold (0.005) therefore fails on
this fixture even though the structural output matches; use:

```bash
scripts/visual-diff.sh --config tests/fixtures/configs/execp.tint2rc \
  --name execp --threshold 0.01
```

This is the recorded command for the Task 19 comparison artifacts and metrics.

### Executor finalization waits for both EOF and child exit

C `read_execp` finalizes as soon as both captured pipes report EOF
(`command_finished`), closes the pipes and may schedule the interval timer
without waiting for the child's `waitpid` status. Rust Task 18/19 finalizes
only when both pipes are at EOF **and** the shared reaper has delivered the
child exit (`try_finalize`). For example, `exec 1>&- 2>&-; sleep 2` makes C
consider the update finished immediately, while Rust keeps the child slot busy
for roughly 2 s before applying the empty output.

The reason is the single-reaper model: one runtime slot and one pid map entry
must not be reused while the old child is still unreaped, otherwise a new
refresh could start concurrently and `on_child_exit_pid` could not tell the
children apart. Task 31 can safely finalize on EOF if it keeps reaping the old
pid independently (tracking it outside the active child slot) and decides
whether an overlapping refresh is acceptable; until then the stricter rule
prevents overlapping processes. The visible difference is delayed
empty-output handling when a command daemonizes or closes its pipes before
exiting; normal commands exit immediately after closing them.

### Executor icon reloading is tied to output updates

C calls `reload_icon` from every geometry computation. With
`execp_cache_icon=1` imlib serves the cached image; with `execp_cache_icon=0`
it re-reads the file even if stdout did not change. Rust loads the natural
image when an output update arrives (or when caching is disabled), and the
panel frontend scales it to `execp_icon_w`/`execp_icon_h`. A file changed on
disk without a new output is therefore not picked up until the next update,
which avoids decoding the icon on every layout pass.

## Task 22: Launcher, desktop entries and icon display

### Desktop files accept CRLF line endings

C `read_desktop_file_full_path` strips only a trailing `\n`
(`launcher/apps-common.c:161-162`), so a file using CRLF leaves `\r` on the
section header and values; `[Desktop Entry]\r` is not recognized as the
desktop section. Rust strips one trailing `\r` after splitting on `\n`, while
leaving key/value spaces untouched. CRLF files therefore parse successfully
instead of being ignored.

### Desktop files are capped at 1 MiB

C reads desktop files with no size limit. Rust opens the file and reads at most
1 MiB + 1 byte, rejecting larger files as `InvalidData` before parsing. This
bounds allocation from malformed application directories. Normal desktop files
are a few KiB.

### Invalid UTF-8 values are decoded lossily

C stores file bytes directly in `DesktopEntry` strings. Rust decodes with
`String::from_utf8_lossy`, so invalid byte sequences become U+FFFD but valid
ASCII keys, sections, and `Exec` values still parse. The exact invalid bytes
are not preserved in fields or tooltips.

### Application-directory recursion is loop-safe and depth-limited

C recurses through subdirectories without tracking visited directories or a
depth limit (`launcher/apps-common.c:225-270`, `config.c:176-213`). Rust keeps a
canonical-directory `HashSet` and caps recursion at 64 levels in both
`find_desktop_path_in_dir` and `load_launcher_app_dir`. Symlink loops are
skipped and pathological nesting cannot overflow the stack. Ordering for
normal trees is unchanged: subdirectories first, natural case-insensitive
sort, then `.desktop` files.

### Theme reload rebuilds failed entries instead of keeping stale commands

C `launcher_default_icon_theme_changed` frees every icon and reloads the
configured path list, so a file that has disappeared becomes a hidden icon
with empty command/image. Rust’s theme reload does the same without rescanning
`launcher_apps_dir`: existing source paths are re-read, missing entries are
cleared, and newly added desktop files wait for a restart. A **click** reload
still hides a failed icon but keeps its stale command so the click can execute
it, matching `launcher_action`.

### Empty icon theme names select `hicolor`

C `load_icon_themes` resolves an empty configured/XSETTINGS name to the
`hicolor` fallback. Rust normalizes empty names to `hicolor` at startup and on
live XSETTINGS reload; `Some("")` remains present in the configuration for the
`launcher_icon_theme_override` gate. This is C parity, recorded because the
override decision is easy to get wrong when the string is empty.

### Fallback theme order remains Task 14’s documented divergence

Launcher default icons use the icon-theme lookup described in the Task 14
section above. In particular, fallback themes are discovered in sorted name
order while C uses `readdir` order, so a missing requested icon can resolve to
a different fallback theme’s `application-x-executable` asset. Fixture
launcher smoke tests isolate `XDG_DATA_HOME` so both binaries load identical
assets; the launcher grid itself matches C.

## Task 30: Task thumbnails and external XDND

### Thumbnail resampling and letterbox pixels

C `get_window_thumbnail_ximage` performs a fixed 7-tap sample into an RGB24
surface and then `smooth_thumbnail`'s second pass. Rust uses the plan's box
filter (`IconImage::scaled`, `FilterType::Triangle`) and an ARGB surface. The
dimensions, aspect cap and horizontal letterbox geometry match C; the margins
are transparent instead of C's opaque black, and resampled pixels can differ by
a few units. Locked by `thumbnail_scales_to_width_and_caps_height_at_0618`.

A failed capture keeps the previously cached image, matching C
`task_refresh_thumbnail`'s early return without destroying the old surface.

### Thumbnail source budget and SHM requirements

C rejects only unusual `bits_per_pixel` values and otherwise passes window
dimensions straight to `XGetImage`/`XShmCreateImage`. Rust rejects source
windows above 16384 pixels on one side or 64 M pixels before the `GetImage`
request, logging under `DEBUG_THUMBNAILS`. This allows 8K outputs while bounding
the reply allocation.

C enables the SHM path only when `TINT2_THUMBNAIL_SHM`, MIT-SHM and a compositing
manager are present. Rust requires only the environment flag and MIT-SHM 1.2,
falling back to plain `GetImage`; the compositor is not relevant to reading a
client window's pixels.

### No 10 s background refresh of active thumbnails

C `THUMB_MODE_ALL` re-captures active thumbnails every 10 s. Task 30 implements
the activation-time 500 ms second capture and the mapped-tooltip 1 s refresh but
does not add the 10 s background cycle; a thumbnail otherwise stays cached until
one of those timers or a new active transition replaces it.

### XDND launches argv directly instead of using `sh -c`

C concatenates the launcher `Exec`, substitutes double-quoted URLs, and runs
the result through a shell. Rust tokenizes `Exec` with `shell_words` and spawns
the resulting program/arguments directly. Only argv elements exactly equal to
`%F` or `%f` are replaced; an element that contains a field code
(`sh -c 'echo %F'`, `"$(echo %F)"`, `--file=%F`) is rejected, as is a field
code in an interpreter code position (`sh -c %F`, `sh -lc %F`, `python -c %F`,
`node -e %F`).
Rejections are logged under `DEBUG_DND` and answered with a failed
`XdndFinished`. The interpreter guard is best-effort and name-based over the
argv prefix: it scans every token (not just the effective program), unwraps
`env`/`sudo`/`nice`/`timeout`/`busybox`, expands `env -S`, and understands
common short/long interpreter options. Recognized names are `sh`, `ash`,
`bash`, `dash`, `zsh`, `ksh`, `mksh`, `python*`, `perl*`, `ruby*`, `node*` and
`php*` (including `php -r`/`-R`). Renamed, self-built or symlinked interpreters
that are not recognized are the user's responsibility. Any exact `%F`/`%f`
argument is rejected even when the user intended it literally. Interpreters are
supported only through the safe positional form `sh -c '... "$@"' sh %F`, where
URIs are literal argv, never program text.

Final recognized interpreter/code positions:

| Interpreter | Code options |
|---|---|
| `sh`, `ash`, `bash`, `dash`, `zsh`, `ksh`, `mksh` | `-c` (any short cluster containing `c`) |
| `python*` | `-c` |
| `perl*` | `-e`, `-E` |
| `ruby*` | `-e` (`-E` is an encoding argument, not code) |
| `node*`, `nodejs` | `-e`, `-p`, `--eval`, `--print` |
| `php*` | `-r`, `-R`, `-B`, `-E`, `--run` |

Interpreter options that consume filename, encoding, module or configuration
arguments are skipped while scanning so later code options are still detected.
This eliminates shell injection from URI data and means shell operators, pipes,
redirections and `VAR=value` prefixes in `Exec` are not interpreted for external
drops. A terminal launcher runs `x-terminal-emulator -e <argv...>`; there is no
shell fallback.

A final URI without a trailing newline is accepted; C stops at the last newline
and silently drops it. Invalid UTF-8 is decoded lossily to U+FFFD because the
executor API takes `String`; C passes raw bytes to the shell. A filename with
invalid UTF-8 can therefore differ from C.

### XDND limits and autohide behavior

C reads an unbounded `XdndTypeList` and selection payload. Rust caps the type
list at 64 atoms and the payload at 1 MiB before parsing, logging with
`DEBUG_DND`; oversized payloads fail `XdndFinished`. An accepted drop has a 5 s
selection timeout and fails closed if the source disappears.

On every `XdndPosition` over a task, C calls `task_handle_mouse_event(task,
TOGGLE)`. Rust never toggles tasks during a drag; it only shows a hidden autohide
panel. AutohideRuntime is the single owner of the
`hidden_panel_shown_for_dnd` set: every panel shown for one drag is tracked in
`AutohideRuntime` and hidden through the normal `hide_panel` path on
`XdndLeave`; `XdndRuntime` no longer keeps a duplicate panel set.
The XDND drop path has no drag source and never reorders launchers, matching C.

## Task 31: Event loop, signals, reload and screen integration

### `SIGUSR2` preserves the PID (the plan's test sketch is wrong)

The plan's Task 31 test sketch expects `SIGUSR2` to change the panel PID. The C
authority (`src/main.c::tint2`) calls `execvp(argv[0], argv)`, and `execve`
replaces the process image while keeping the PID. Rust does the same with
`libc::execvp` on the original `argv` after the ordered teardown. The lifecycle
test and `scripts/smoke-lifecycle.sh` assert the C behavior: same PID, new
window, config re-read. X resource ids may be *reused* by the new connection, so
"recreated" is proven by a changed `panel_window_name`/geometry and the absence
of the old name, not by a numeric id difference.

### XSETTINGS default-font changes reinitialize instead of rebuilding fonts

C `default_font_changed()` recreates each widget's `PangoFontDescription` in
place. Rust stores fonts inside the panel widgets and has no in-place font
replacement API, so a live `Gtk/FontName` change requests the same session
reinitialization as `SIGUSR1` (same PID, same X connection, panels and tasks
rebuilt with the new font). The selected XSETTINGS font is applied to the config
before panels are built, both at startup and after the restart, so the visible
result matches C. Widgets with an explicit configured font keep it (`has_font`
is preserved). Icon-theme changes still reload in place as Task 22 implemented.

### While hidden, XDND Enter/Drop are not discarded

C's `handle_x_event_autohide` discards every event for a hidden panel except
`XdndPosition`; an `XdndEnter` that arrives first is dropped, leaving the source
unknown. Rust passes every XDND ClientMessage (`XdndEnter`, `XdndPosition`,
`XdndLeave`, `XdndDrop`) through while hidden, still processing only Position as
the show trigger via `show_panel` and discarding all non-XDND events.
`AutohideRuntime` tracks every panel shown this way and `XdndLeave` hides all of
them through `hide_panel`. This lets the source be recorded so the Position
status reaches it; it follows the plan's "discard all X events except XDND"
requirement rather than the narrower C branch.

### `power_supply` uevent socket

`event::wait` accepts an optional extra fd and the loop keeps the C order
(uevent, SIGCHLD, execp pipes, one X event, timers). Task 37 opens a nonblocking
`NETLINK_KOBJECT_UEVENT` socket only when a `B` panel item exists, like C.
`change` rereads the current batteries and `add`/`remove` rescans sysfs. If the
socket cannot be created, startup continues on the 30 s battery timer and the
failure is logged once, matching C's non-fatal behavior. The nordic config has a
`B` item, so the socket is opened on the live desktop even though no battery
hardware exists; no `power_supply` event exercises the callback there.

### `SIGCHLD` is always installed

C installs the SIGCHLD self-pipe only when an executor or startup notification
needs it. Rust installs the handler unconditionally (one byte to the self-pipe)
and reaps with `waitpid(-1, WNOHANG)` on every wake. The empty case is cheap and
the single reaper stays authoritative; no status can be lost when a child is
spawned before the first executor exists.

### The X connection survives `SIGUSR1` (C reopens the Display)

Task 31 requires the restart to reuse the same X connection. C's `cleanup()`
closes the Display and the next `tint2()` calls `XOpenDisplay` again. Rust keeps
one `Rc<X11>` for the whole process, preserving atoms and avoiding a reconnect
race, and re-reads the root geometry at the start of every session so a screen
resize still updates the config finalization and monitor fallback dimensions.
Panel windows, colormaps, the visual/theme, tray selection and task list are
rebuilt exactly as C rebuilds them after a reconnect.

### Root `ConfigureNotify` bursts coalesce in-process (C discards them on reconnect)

A single monitor/layout change can deliver several root `ConfigureNotify`
events. C handles the first one and restarts; `cleanup()` closes the Display, so
the duplicates still queued for the old connection are discarded when the next
`XOpenDisplay` starts. Rust keeps one X connection across restarts (above), so
those duplicates would reach the rebuilt session and each trigger another full
restart. `runtime::screen` therefore keeps a process-wide, restart-surviving
debounce: the first root-layout restart is recorded, and further root
`ConfigureNotify` restarts within 250 ms are ignored. An ignored event does not
extend the window, so the next layout change outside it restarts normally. The
debounce applies only to root `ConfigureNotify`; compositor owner/MANAGER
restarts and explicit `SIGUSR1` are never suppressed. `drain_pending_x_events`
still removes events already queued when a session ends; the 250 ms window
covers the duplicates that arrive after that drain.

## Task 32: `tint2-send` compatibility helper

### `refresh-execp` arguments are validated before the walk

C validates the execp name inside the per-window callback, so an invalid
invocation prints nothing when no `tint2`-named window exists, prints the error
once per matching window when one does, and always exits 0. The Task 32 tests
require missing, empty and over-20-byte names to fail with exit status 1, so the
Rust helper validates once up front and prints the C error text exactly once.

### `WM_NAME` is compared as exact bytes

C copies `WM_NAME` into a NUL-terminated buffer and uses `strcmp`, so a property
whose first six bytes are `tint2` followed by a NUL byte also matches. The Rust
helper compares the raw property bytes to `tint2` exactly, as Task 32 specifies;
only a property of exactly six bytes matches.

### Non-UTF-8 arguments are logged lossily

Actions are compared and execp names are copied as raw argv bytes, matching C's
byte-oriented handling. stderr renders invalid UTF-8 with replacement
characters; C's `fprintf("%s", ...)` writes the raw bytes.

### Install path

The binary target is named `tint2-send`. The project installs its binaries into
`~/.local/bin` by default, which supersedes the original `/usr/local/bin` note.
Installation is covered by `scripts/install-tint2-rs.sh`; this task only builds
`target/<profile>/tint2-send`. Until it is installed, `command -v tint2-send`
resolves to the distro `/usr/bin/tint2-send`. Both versions emit identical
helper-controlled event fields and ClientMessage payloads (the server-assigned
sequence number is excluded), which the `tint2-send` comparison test verifies
whenever the C binary is present.

## Earlier tasks (recorded for completeness)

These are outside Task 5, but are already implemented intentional divergences:

- **`c_atoi` overflow** (`crates/tint2-core/src/value.rs`): C `atoi` on
  out-of-range input is undefined; Rust saturates to `i32::MIN`/`i32::MAX` so
  malformed configuration values stay deterministic.
- **Negative alpha/channel quantization** (`crates/tint2-core/src/color.rs`):
  C casts a negative `double` to unsigned (undefined, observed as wrapping);
  Rust's `quantize_u8` saturates negative values to 0. This only affects
  malformed negative inputs.

### Task 33 full-theme snapshot pixel parity is deferred to Task 34

**Resolved by Task 34 phase A.** The full-theme test is no longer ignored and
passes at 0.2319% AE; see "Task 34 phase A: rasterization parity" below. The
deferral and measurements below are kept as the historical Task 33 record.

`-s` snapshots match C exactly for panel geometry, widget geometry, orientation
and text-free backgrounds. The full bundled themes still differ because of the
already documented glyph and icon antialiasing divergence (Task 26 recorded
0.36% AE for static button text and 0.66% for executor text). On a fresh
1280x800 Xephyr lab with `themes/horizontal-dark-transparent.tint2rc` the
C/Rust snapshot difference is 6.45% of pixels by exact RGB equality (3.54% at
a >2 channel threshold, MAE 0.597); the vertical theme is 3.50% with matching
orientation. Removing the text/icon items from the same theme
(`panel_items = S`) gives 0.083% AE, below the 0.5% target, proving the
snapshot background/fake-transparency path itself matches.

`crates/tint2-app/tests/cli_modes.rs` therefore keeps the background-only
<=0.5% test active and marks the full-theme comparison
`#[ignore = "Task 34: glyph/icon rasterization parity"]`. Task 34 must fix the
rasterization difference, re-enable that test, and restore the <=0.5% assertion;
Task 33 does not claim full-theme pixel parity.

Task 33 also records these intentional diagnostics differences:

- C's `DEBUG_FRAMES` saves all panels every event-loop iteration. Rust saves only
  passes that actually painted (and gives every panel in that pass the same
  frame number), as requested by the quality review. `-s` writes no frames in
  either implementation.
- Rust's `DEBUG_FPS` frame number is the cumulative painted-pass count and the
  line contains only real FPS/sample statistics; C's fabricated
  processing/rendering/flushing percentages are omitted.
- C never assigns `battery_dump_geometry` to the battery area, so C prints no
  battery `Text 1/2` lines. Rust prints them as required by Task 33; the C
  geometry comparison uses a hidden battery area and a separate Rust-only test
  covers the battery text lines.

## Task 34 phase A: rasterization parity

Task 34 phase A removes the glyph and icon rasterization differences recorded
for Tasks 19/33. After the changes below, the previously ignored
`horizontal_theme_snapshot_matches_c_layout_and_orientation` test is active and
passes at 0.2319% AE on a 1280x800 Xephyr lab (limit 0.5%); the text-only
snapshots at 96 DPI and at panel scale 1.25 match C exactly (AE 0), and a PNG
button-icon crop matches exactly (AE 0). The residual 0.23% is the rounded
corner/border antialiasing divergence already present in the background-only
0.083% comparison: C renders each area into its own Xlib pixmap while this port
draws the area tree directly into the panel XCB pixmap.

### Xft font options for XCB contexts

C draws text on cairo-xlib surfaces. cairo-xlib reads Xft's display defaults,
which come from the root `RESOURCE_MANAGER` property; the XCB surfaces used
here report cairo's built-in `DEFAULT` options instead. `tint2-render`'s
`font_options` module reads the same four resources as Xft
(`Xft.antialias`, `Xft.hinting`, `Xft.hintstyle`, `Xft.rgba`), maps them to
cairo `Antialias`/`HintStyle`/`HintMetrics`/`SubpixelOrder`, and applies the
result to the panel and tooltip XCB draw contexts.

The parser reproduces cairo-xlib's `_cairo_xlib_init_screen_font_options`
(`cairo-xlib-screen.c`), measured against cairo 1.18.6 and the installed
fontconfig 2.18.3:

| Resource value | cairo-xlib result |
|---|---|
| antialias/hinting `t T y Y 1`, `on`, `oN` | true |
| antialias/hinting `f F n N 0`, `off`, `oFf` | false |
| antialias/hinting `OFF`, `OfF`, `enable`, `2`, `unknown`, empty | unrecognized: resource ignored, default true |
| hintstyle `hintnone`/`hintslight`/`hintmedium`/`hintfull` | NONE / SLIGHT / MEDIUM / FULL (case-insensitive) |
| hintstyle `unknown` | NONE (fontconfig's `unknown` is `FC_RGBA_UNKNOWN` 0 = `FC_HINT_NONE`) |
| hintstyle `none`, `medium` | DEFAULT (fontconfig maps these names to RGBA NONE 5 and weight MEDIUM 100) |
| hintstyle `slight`, `hintfoo`, `xyz`, empty | FULL (no constant and no `strtol` digits) |
| hintstyle `0`/`1`/`2`/`3`/`0x2` | NONE / SLIGHT / MEDIUM / FULL / MEDIUM |
| rgba `rgb`/`bgr`/`vrgb`/`vbgr` | SUBPIXEL + RGB/BGR/VRGB/VBGR |
| rgba `none`, `unknown`, unparseable | DEFAULT order (hence GRAY antialias) |

Implementation notes and accepted differences:

- The app reads `RESOURCE_MANAGER` (type `STRING`) with a bounded
  `get_property` of at most 1 MiB before building panels. An absent property, a
  different type, a failed request or an oversized property keeps the Xft
  defaults.
- Resource resolution follows XGetDefault for the observed cases: an exact
  `Xft.<key>` spec beats a `*`/loose spec regardless of line order, and the
  last line wins among equal specs. Class/application spellings such as
  `Xft.Antialias` or `tint2.Xft.antialias` were verified not to affect the
  frozen C binary and are ignored.
- `Xft.hintstyle` and `Xft.rgba` call the system fontconfig `FcNameConstant`
  through FFI and then emulate C `strtol(..., 0)`, exactly like cairo-xlib's
  `get_integer_default`. This is why the literal `unknown` yields NONE and why
  numeric values work.
- Hint metrics are always `ON`: cairo-xlib hardcodes them and Xft has no
  resource for them.
- `Xft.lcdfilter` is read by cairo-xlib into cairo's *private* LCD-filter field
  (`_cairo_font_options_set_lcd_filter`), which has no public
  `cairo_font_options_t` setter and is not exposed by cairo-rs. This port
  therefore leaves cairo's default LCD filter in place. With the Xft default
  grayscale antialiasing the LCD filter has no effect; with an explicit
  subpixel `Xft.rgba` plus a non-default `Xft.lcdfilter`, C and Rust glyphs can
  differ. The default and the values used by the resource matrix (no
  lcdfilter) match exactly.
- Measurement contexts (Pango layouts on image surfaces) keep cairo's defaults.
  C measures on an Xlib surface, but Pango's logical extents are identical with
  either hint configuration; the measured sizes already matched C before this
  task and the unit/integration tests keep them matching.
- A later `Xft.*` resource change is only picked up on the next session start
  (`SIGUSR1`/`SIGHUP`/XSETTINGS restart), like cairo's per-screen Xft cache
  inside one Display.

### Imlib2 icon scaling

`tint2-render` now links the system Imlib2 behind a default-enabled `imlib2`
feature and scales launcher, button, task and executor icons with
`imlib_create_cropped_scaled_image`, matching C's area-box downscale and
Catmull-Rom bicubic upscale. The wrapper receives only already-decoded,
dimension-budgeted RGBA and never gives Imlib2 a file to load; all existing
file-size, raster-dimension and SVG preflight limits still run first. Calls are
serialized because Imlib2 keeps one process-global context.

The source alpha flag reproduces C's two call sites. C's PNG loader clears
`has_alpha` when every pixel is opaque, so launcher/button/executor icons pass
`ImlibAlpha::Auto`; C `task_update_icon` forces `has_alpha(1)` even for opaque
`_NET_WM_ICON` data, so task icons pass `ImlibAlpha::Force`. In particular, a
fully opaque task icon can lose alpha at the sampled edges, exactly like C.
When Imlib2 fails, or with the feature disabled, scaling falls back to the
`image` crate Triangle filter and logs under `DEBUG_ICONS`. Task thumbnails
still use Triangle: they are not an Imlib2 path in C.

### SVG: Imlib2's svg loader, not the HAVE_RSVG fallback

The installed Imlib2 has its SVG loader enabled, so C `imlib_load_image`
succeeds for `.svg` and never reaches `util/common.c`'s `HAVE_RSVG` fallback.
That loader (`loader_svg.c`) uses librsvg's `rsvg_handle_render_document` into
a cairo ARGB32 surface at the intrinsic size and **leaves the premultiplied
cairo pixels in place**; Imlib2 then treats them as straight ARGB data. The
quirk is observable (straight `(51,51,51,10)` is stored as `(2,2,2,10)`), and
matching it is required for C pixels. `tint2-render`'s `rsvg` module mirrors
the loader: `rsvg_handle_get_intrinsic_dimensions` / viewBox / ink-rect
selection with C `lrint` and 96-DPI unit conversion, `rsvg_handle_render_document`
into a cairo image surface, and the premultiplied words copied out unchanged.
The existing resvg preflight still runs first (file size, SVGZ/DTD,
external/data image denial, `<use>` and device-coordinate caps) and its
coordinate cap is now also applied at natural scale so it guards both renderers.

Accepted differences in this path:

- Rendering starts from the bytes that were preflighted
  (`rsvg_handle_new_from_data`) instead of having librsvg re-open the path
  (`rsvg_handle_new_from_file`), closing a time-of-check/time-of-use window.
  Rasterization is the same librsvg call and the same bytes, so pixels match.
- If librsvg cannot rasterize a document that resvg accepts, or its intrinsic
  size exceeds the icon budget, the resvg target-size render remains as a
  bounded fallback and logs under `DEBUG_ICONS`. C would either render through
  librsvg or fail the icon; this only affects pathological documents.
- GObjects are unreffed in-process instead of rendering in a forked child and
  writing a temporary PNG. The pixels are identical; the temporary file and the
  fork-specific file-size cleanup disappear.
- The surface is cleared with `CAIRO_OPERATOR_SOURCE` and then switched back to
  cairo's default `OVER` before `rsvg_handle_render_document`, exactly like the
  loader's `memset` plus default operator. Leaving `SOURCE` active would make
  overlapping translucent shapes replace each other; the layered-SVG fixture
  and C-vs-Rust `--dump-image-data` comparison lock the composited words.
- Like `imlib_load_image`, content is sniffed after raster and XPM detection
  fail: Imlib2 `loader_svg.c`'s signature rules (at least 32 bytes, a `<svg`
  prefix, or an XML/comment/SVG-DOCTYPE prefix followed by `<svg` in the first
  4096 bytes) load an SVG under any or no extension. SVGZ is still denied. The
  normal resvg preflight runs before librsvg.

### SVG security hardening (Rust-only bounds and reference denial)

The frozen C loader has no pixmap-size cap and relies on the SVG parser for
resource policy. Two additional Rust-only checks run before any renderer; they
do not change normal icon pixels (the 8x8 layered fixture and the theme's
`tint2conf.svg` still match C exactly):

- **librsvg allocation cap.** `rsvg` will not allocate an intrinsic pixmap
  larger than `MAX_LIBRSVG_PIXELS` (2048x2048 = 4,194,304 pixels, itself bounded
  by the project-wide `MAX_ICON_PIXELS`). `IconImage::load` keeps such documents
  on the bounded resvg target-size render (so a 4096x4096 SVG requested as a
  16px icon still yields a 16x16 icon without a 64 MiB surface), and
  `IconImage::load_natural` rejects them because a natural-size load cannot be
  scaled down first. Both paths log under `DEBUG_ICONS`. Normal 16-256px icons
  stay on the librsvg path, so C parity is unchanged. C has no such bound.
- **Raw external-reference denial.** `svg_references_are_local` scans the raw
  (maximum 1 MiB) document before parsing: every `href`/`xlink:href` value and
  every CSS `url(...)` in tag attributes, text, `<style>` content, CDATA
  sections and processing instructions must be a non-empty local `#fragment`
  (`[A-Za-z0-9_.-]`); `@import`, `<?xml-stylesheet` and XInclude elements are
  rejected outright. External schemes (`http`, `https`, `ftp`, `file`, `data`),
  relative and absolute paths, entity-encoded values and quoted external URLs
  therefore fail closed. Comments are skipped so documentation URLs do not
  false-positive, while CDATA is scanned because it commonly carries CSS. The
  resvg preflight still runs afterwards (file size, SVGZ/DTD, `<use>` and
  coordinate caps), and librsvg receives no external resource loader.

  This scanner is best-effort defense in depth, not a CSS parser. It does not
  decode CSS backslash escapes, so a document that obfuscates the `@import` or
  `url(` tokens themselves (for example `@im\70ort` or `u\72l(...)`) can evade
  the raw token match. Such a document still cannot make the renderers load an
  external resource: the resvg resolvers deny every external/data image
  reference, librsvg has no resource loader, and no network or filesystem
  fetcher is installed for CSS or fonts. Document this residual if a future
  task raises the threat model; a full CSS parser is deliberately out of scope.

### Software icon blend for fake transparency

C composites icons with `imlib_render_image_on_drawable`, which in
fake-transparency mode reads the destination drawable, blends with Imlib2's
x86-64 fixed-point formula, and writes the result back. cairo's `OVER`
rounding differs by ±1 on many anti-aliased icon edges, which alone kept about
1% of the theme image different. The panel renderer now attaches an
`IconBlitter` (cairo user data on the panel surface) that reads the icon
rectangle from the panel pixmap, applies Imlib2's formula
`dst += ((2 * (src - dst) + 1) * (alpha * 128 + alpha / 2)) >> 16` with
round-to-negative-infinity shifts, and paints the opaque result with
`Operator::Source`. Tooltips keep cairo's `set_source_surface` path because C's
tooltip code uses cairo there, and real transparency keeps cairo's normal
compositing because C switches to `XRenderComposite` instead of the software
blender. A read-back or non-integral placement falls back to the cairo path.

## Task 34 phase B2: text, icons, multi-monitor and desktops

The B2 matrix adds 54 cases (101 total with B1): static and live text, button
and task icons, a two-head Xinerama lab, and desktop counts/names. All rows
pass except the documented B2-DIVERGENCE rows below.

### Nordic task width and panel desired size were the empty-tray fix

The earlier nordic observation (C task width 237 vs Rust 240, panel desired
1404 vs 1394) no longer reproduces after B1's empty-systray reserve fix. The
old 9 px taskbar delta divided across the three tasks explains the 3 px task
width difference. Current C/Rust geometry trees agree on every box: on the
1280x800 lab the fixture gives panel desired 1372, taskbar 754 and task 248,
while the clock-appended fixture gives desired 1404 on both sizes (desired is
content-driven, not monitor-width-driven). The remaining nordic tree
difference is only `Text: w/h = 0` and `Icon: x/w = 0` on C's first frame:
C dumps the tree before its first text/icon measurement, while Rust dumps the
measured values. That is debug-dump timing, not taskbar_distribute_size or
first-visible-task layout, so the matrix's structural filter excludes those
lines and compares rendered pixels instead.

### Explicit vertical zero thickness keeps Task 11's mapping

`panel_size = 95% 0` is a B2-DIVERGENCE: C treats a literal zero height token
as 100% fractional height and transposes it to a full-width panel
(1280x760 on the lab), while Rust keeps Task 11's token mapping (token 1 =
long dimension, token 2 = thickness) and uses the 140 px default thickness
(140x760). The existing zero/absent-thickness divergence above explains the
approved Task 11 choice; B2 adds an explicit matrix row so it cannot silently
regress. Explicit nonzero percentages and paddingxlr vertical cases pass.

### Rounded borders differ only in cairo backend antialias

C draws through cairo-xlib and Rust through cairo-xcb. A rounded rectangle
with a border rasterizes the same path with a handful of edge pixels differing
by the backend's antialias/rounding (measured: 106 pixels on a 400x40 panel
with radius 20 and a 4 px border, max per-pixel delta 30). A standalone C
program rendering the identical path through cairo-xlib and cairo-xcb shows
the same 107-pixel difference, so this is not the tint2 path, the radius
clamp, or gradient-offset math. The matrix marks it B2-DIVERGENCE; fill-only
radius, border-only radius 0, vertical/horizontal gradients, and radial
gradients with `color_stop` are exact.

### Missing icons use a different fallback theme file

When a button icon path does not exist, C and Rust both request the default
`application-x-executable` icon, but the fallback theme order is Task 14's
documented divergence (C `readdir` order vs Rust sorted names). In this
environment C picks `Numix/32/mimetypes/application-x-executable.svg` and Rust
picks `AdwaitaLegacy/32x32/mimetypes/application-x-executable.png`, so the
missing-icon case is B2-DIVERGENCE with the same layout box. PNG, SVG, XPM,
multi-size `_NET_WM_ICON`, and task icon ASB extremes are exact or within the
matrix threshold.

### Multi-monitor lab limitations

Xephyr `--heads 2` exposes Xinerama heads without RandR output names or a
primary. `panel_monitor = all` creates one panel per head (verified by window
count, x/width, task `_NET_WM_ICON_GEOMETRY`, and absolute strut ranges:
0..1279 and 1280..2303). `primary` resolves to head 0, numeric `1`/`2` map to
heads 0/1, an out-of-range index falls back to head 0, and an unmatched name
falls back to all, matching C. Tooltips keep the documented safe divergence:
Rust includes the monitor origin in the clamp, C clamps against the virtual
screen edges, which is only observable off monitor 0.

## Task 37: embedded defaults, config path and battery uevents

### Default config creation

The search order matches C `config_read_default_path`: an existing
`$XDG_CONFIG_HOME/tint2/tint2rc` (or `~/.config`) wins; otherwise the first
existing `$XDG_CONFIG_DIRS/tint2/tint2rc` is copied; otherwise the embedded
`themes/tint2rc` is written. Directories are created with mode 0700. A `-c`
path is read directly and creates nothing. The loader lives in
`tint2-config::loader` and the assets in `tint2-app::assets`, rather than the
plan's single `loader.rs`, so the path policy is testable without X11.

### Default task icon search includes `$XDG_DATA_HOME`

C `load_default_task_icon` iterates only `g_get_system_data_dirs()`. Rust also
checks `$XDG_DATA_HOME` first (the plan's extension) and adds `/opt/share` to
the fallback list. The first existing, decodable `tint2/default_icon.png` wins;
a missing/corrupt candidate falls through to the embedded 48x48 C array. In
this environment `/usr/share/tint2/default_icon.png` exists, so the file path
is the one used; the pixels match the array.

## Task 38: minimal startup notification

### `new`/`remove` only, no libsn context

Rust sends spec-compliant `_NET_STARTUP_INFO_BEGIN`/`_NET_STARTUP_INFO`
messages (unique source window, leading NUL sentinel, space-separated fields,
quoted values) and puts the ID in the child's `DESKTOP_STARTUP_ID`. Pending IDs
are removed when a window publishes a matching `_NET_STARTUP_ID`, when the
child exits, or after 30 s. C's libsn additionally synchronizes the event time
and sends `completed`; those are intentionally out of scope (the plan's
approved trade-off). `ICON`/`DESKTOP` are supported by the message builder but
the generic `Executor` call sites do not carry icon/desktop metadata yet, so
those fields are omitted in practice. `startup_notifications = 0` (the C
default and the live config) skips all work and does not set the env var.


