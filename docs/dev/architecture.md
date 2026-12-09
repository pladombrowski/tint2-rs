# Architecture

tint2-rs runs as one process with one thread and one XCB connection. The C
panel is the specification: the Rust code ports the same objects, ordering and
X11 protocol traffic, and only the intentional differences listed in
[divergences](divergences.md) are allowed to change behavior.

## One process, one thread, one XCB connection

The `tint2` binary opens a single `x11rb::xcb_ffi::XCBConnection` at session
start and keeps it for the process lifetime. Every panel window, tray window,
tooltip and XSETTINGS client uses that connection, and cairo's XCB backend
draws on it through a borrowed `cairo::XCBConnection` wrapper. There is no
worker thread and no async runtime: the connection is owned as `Rc<X11>`, not
`Arc<X11>`, so a second thread could not legally share it.

The process is not alone on the desktop. `tint2-send` is a short-lived helper
with its own connection, and every `execp` refresh, launcher and action child
is a separate process. The panel only talks to children through pipes and
SIGCHLD; it never shares memory with them.

### The poll loop

Each iteration does five things, in this order:

1. **Check pending signals.** Drain the signal self-pipe and return early when
   a restart or exit signal arrived.
2. **Choose the descriptor set and deadline.** `poll(2)` waits on the XCB
   socket, the signal self-pipe, every active executor read end and the
   optional power-supply uevent socket. The timeout is the earliest deadline
   among the clock, executor schedules, battery poll/blink, tooltip, thumbnail,
   XDND, urgency, systray, autohide, screen and startup-notification timers,
   clamped to at least 1 ms so an expired timer cannot spin.
3. **Readiness.** `poll_for_event` first, so a queued X event never sleeps
   behind a long timer. `EINTR` is reported as interrupted, not as an error,
   and the next iteration drains the self-pipe.
4. **Drain in C's order.** uevent socket, SIGCHLD reaping, executor pipes, one
   X event, expired timers. The loop deliberately handles one X event per wake,
   matching `main.c::run_tint2_event_loop`.
5. **Repaint dirty panels.** `render_dirty` runs at the end of the iteration:
   when any panel is dirty it shrinks the panels, paints those whose dirty flag
   is set, and advances the debug frame counter when a frame was painted.

The startup paint and the initial shrink happen in `run_session` before
`event_loop` starts; they are not part of the first loop iteration.

`SIGUSR1` rebuilds the session (config, theme, panels and runtime objects) over
the same X connection. `SIGUSR2` tears the session down and re-executes the
original argv. `SIGINT`, `SIGTERM` and `SIGHUP` exit cleanly; `SIGHUP` does not
reload.

## Crate map

| Crate | Responsibility | X11? |
|---|---|---|
| `tint2-core` | colors/ASB, geometry, value tokens, natural sort, timers, logging | no |
| `tint2-config` | model, parser, defaults, finalize, loader, debug writer | no |
| `tint2-x11` | connection, atoms, visuals, monitors, desktops, window/panel properties, tray, XSETTINGS | yes |
| `tint2-render` | cairo backgrounds/gradients/text, icon loading, SVG/XPM, icon themes | no |
| `tint2-ui` | area tree, layout engine, panel runtime, widget rendering | yes (window/pixmap ownership; render surface passed in) |
| `tint2-app` | CLI, event loop, runtime objects, actions, signals, selftest | yes |
| `tint2-send` | `show`, `hide`, `refresh-execp` EWMH/X11 helper | yes |

Dependencies point downward: `tint2-app` depends on the five library crates
(core, config, x11, render and ui), `tint2-ui` depends on config, core, render
and x11, and the leaf crates do not depend on the application. `tint2-send` is
a small standalone binary on x11rb; it uses `tint2-x11` only in its tests. The
workspace version, edition, MSRV and license come from the root `Cargo.toml`.

## Data flow

```mermaid
flowchart LR
  A[config file] --> B[tint2-config parser]
  B --> C[Config + finalize]
  C --> D[tint2-ui panel assembly]
  D --> E[area tree + layout]
  E --> F[tint2-render cairo]
  F --> G[tint2-x11 pixmap/window]
  H[X11 events] --> I[tint2-app event loop]
  I --> D
  I --> J[runtime objects: taskbar, tray, clock, execp, battery]
  J --> D
```

## Rendering model

The panel is built as an arena-backed **area tree** in C paint order: integer
ids, no reference cycles, positions relative to the panel window and children
drawn after their parent. Layout is X11-free; it reads background radius and
border widths from the config and produces the rectangles, paddings and
alignment that the renderer consumes.

Each panel owns a **temporary pixmap** the size of the panel window. A panel is
painted as a whole into that pixmap and then blitted to its window; C's
per-area pixmaps are replaced by per-area clipping. Areas still carry C's
`changed` and `redraw_needed` flags, and a change marks the panel dirty, but
there is no per-area pixmap cache yet (see [architecture
decisions](#architecture-decisions)).

Two transparency modes exist:

- **Real transparency** needs an ARGB visual and a compositor that owns
  `_NET_WM_CM_S0`; `panel_disable_transparency` or snapshot mode turns it off.
  The panel uses a depth-32 window and pixmap with an `AllocNone` colormap. The
  pixmap starts fully transparent and the panel background supplies its own
  alpha.
- **Fake transparency** uses the screen's depth (usually 24) and copies the
  wallpaper from the root pixmap into the temporary pixmap before drawing. A
  tiled wallpaper is copied in bounded `copy_area` spans, or painted as a
  repeating cairo pattern when the span count exceeds the cap.

Surface creation lives in `tint2-x11::visual`: `cairo_surface_for_pixmap`
creates a cairo XCB surface bound to the shared connection and the stored
`#[repr(C)]` visual mirror. Every surface, and its cairo XCB device, holds a
strong `Rc<X11>` keep-alive, so a surface derived with `create_similar` or
`create_for_rectangle` remains valid after the caller drops its own handle.

Snapshot mode (`-s`, the visual matrix and the geometry tests) keeps the panel
window unmapped and forces fake transparency, exactly like C's `snapshot_path`.
Autohide uses a separate hidden-strip pixmap so the visible and hidden states
can swap without rebuilding the panel.

## X11 interop and safety

The X11 layer is deliberately small and explicit:

- **One connection type.** All requests go through
  `x11rb::xcb_ffi::XCBConnection`; there is no Xlib connection and no second
  event queue.
- **Shared ownership.** `X11` is handed to panels and widgets as `Rc<X11>`.
  Cairo surfaces attach the same `Rc` as user data, which is what makes the
  connection and the private visual mirrors outlive a local surface handle.
- **ABI mirrors.** `XcbVisualTypeFfi` is a `#[repr(C)]` copy of
  `xcb_visualtype_t` with a compile-time layout assertion. Cairo consults the
  visual after surface creation, so the mirrors are stored inside `X11` rather
  than borrowed from a reply.
- **Colormap ownership.** `create_colormap(x11, None)` returns the screen's
  default colormap, which the server owns and the panel must never free.
  `create_colormap(x11, Some(visual))` allocates an `AllocNone` colormap owned
  by the panel and freed with the window.
- **Unsafe boundary.** `unsafe` is confined to C FFI, not spread across the
  protocol code: libc (`poll`, `sigaction`, `waitpid`, `execvp`, `sysconf`,
  clock calls), XCB through x11rb's `xcb_ffi`, cairo/pango/pangocairo and
  fontconfig for text parity, Imlib2 for icon scaling and librsvg/GObject for
  SVG rasterization. The renderer never calls Xlib; cairo uses its XCB backend.

## Runtime objects

Runtime state lives in `tint2-app/src/runtime/`, one module per subsystem. Each
module exposes the state machine and the timers the loop merges into its
deadline; panel rendering stays in `tint2-ui`.

- **Taskbar and EWMH.** `taskbar` keeps the task model synchronized with
  window events, groups task areas per panel and taskbar, sorts and persists
  task order, and publishes `_NET_WM_ICON_GEOMETRY` for minimize animations.
- **System tray and XEmbed.** `systray` owns the `_NET_SYSTEM_TRAY_S<n>`
  selection, answers `MANAGER` and dock requests, builds one embed parent per
  icon and captures icons with the XRender/damage path.
- **Launcher.** The app parses `.desktop` entries from the configured
  `launcher_apps_dir` list, resolves icons through the XSETTINGS/configured
  theme and launches the command with `%f`/`%F` URI substitution.
- **Clock.** `clock` schedules the next whole wall-clock second and refreshes
  the clock text without waking once per millisecond.
- **Battery.** `battery` reads `sysfs` under the configured prefix, formats
  the C text, runs the low/full/AC command state machine and the warning blink;
  `uevent` drains power-supply change notifications and triggers a rescan.
- **Executor.** `execp` owns the refresh child, its nonblocking stdout/stderr
  pipes and the parsed text/icon/tooltip output. The loop polls those pipes and
  reaps the child through the shared reaper.
- **Tooltip and thumbnail.** `tooltip` owns the tooltip window, placement,
  show/hide timers and content providers; `thumbnail` owns the per-window
  capture cache, its throttle and the delayed active-task recapture. Each has
  its own timers.
- **XDND.** `xdnd` accepts one external drag at a time, only over launcher
  icons, and starts the launcher command with the received URIs.
- **Startup notification.** `startup` sends `_NET_STARTUP_INFO` messages for
  launched children and clears the ID when the window maps, the child exits or
  the timeout expires.
- **XSETTINGS.** The client watches `_XSETTINGS_S<n>` for the icon theme and
  default font, and schedules a rebuild when either changes.
- **Autohide, screen and urgency.** `autohide` holds the per-panel show/hide
  timers, `screen` coalesces root-layout and compositor changes into a rebuild,
  and `urgency` drives the urgent task blink.

## Threading and signals

There is exactly one thread. The signal handler does one thing: write the
signal number to a nonblocking `O_CLOEXEC` self-pipe. That write is
async-signal-safe, and it wakes `poll(2)` with the byte intact. Everything else
runs on the main loop:

- `SIGCHLD` only sets a flag. `waitpid(-1, WNOHANG)` runs from the loop through
  the single `Children` reaper, because two reapers would steal each other's
  exit statuses and a handler must not allocate.
- `SIGUSR1` means "restart in place": tear down panels and runtime objects,
  reload the config and rebuild over the same connection.
- `SIGUSR2` means "re-exec": clean teardown, then `execvp` the original argv.
- `SIGINT`, `SIGTERM` and `SIGHUP` make the loop return and run `cleanup()`.

The production locks cover process-global library state and shared caches:
`timefmt` serializes the `$TZ` save/set/restore around `tzset`,
`font_options` guards the process-wide Xft/fontconfig defaults, `theme`
guards the icon-theme lookup cache, and `screen` guards the root-layout
restart debounce. Imlib2's current image has its own mutex, and test-only
registries have theirs. No lock is needed to share panel state because no
other thread can see it.

## Design constraints

- **C parity is the specification.** A behavior is correct when it matches C
  tint2 17.0.2, including quirks. Do not "fix" a C behavior silently; record an
  intentional change in [divergences](divergences.md) and, when it is visual,
  in the [matrix](matrix.md).
- **X11 only.** Wayland is out of scope. The panel needs an EWMH window manager
  and a compositor only for real transparency.
- **No async runtime.** `poll(2)` plus timers is the whole scheduler. Adding
  tokio or an executor that owns X11 state is not allowed.
- **No in-process plugin ABI.** Rust has no stable ABI, and a plugin panic must
  not kill the panel. Extensibility today is the `execp` protocol; a future
  widget API is out-of-process, not a dylib loaded into the panel.
- **One reaper, one connection.** Both are process globals. New subsystems must
  use the shared `Children` registry and the shared `Rc<X11>`.

## Where to add a feature

| Change | Start in |
|---|---|
| New config key, default or parser rule | `tint2-config` (`model.rs`, `parser.rs`, `defaults.rs`, `finalize.rs`) |
| New drawing primitive, gradient or text behavior | `tint2-render` |
| New widget, layout rule or area behavior | `tint2-ui` (`widget/`, `layout.rs`, `area.rs`) |
| New X11 protocol, atom, property or event | `tint2-x11` |
| New runtime state machine, timer or action | `tint2-app/src/runtime/` and wire it in `app.rs` |
| New CLI flag or dump mode | `tint2-app/src/args.rs` |
| New `tint2-send` command | `tint2-send/src/main.rs` and the matching EWMH helper in `tint2-x11` |

A feature that spans layers is added bottom-up: core/config types first, then
the X11 or render primitive, then the UI, then the runtime wiring, and finally
the CLI or config surface.

## Architecture decisions

- **System cairo and pango, not a pure-Rust stack.** Text metrics, hinting and
  glyph rasterization must match C, which links the same system libraries. The
  cost is a build-time dependency on cairo/pango/fontconfig and a runtime
  dependency on the fonts installed on the machine.
- **x11rb with `xcb_ffi`.** x11rb provides the protocol types and request
  builders, while its `xcb_ffi` connection gives cairo the raw
  `xcb_connection_t` it needs. This keeps one connection and one event queue
  without writing bindings by hand.
- **Imlib2 only for scaling.** Imlib2's area-box resampler is what C uses, so
  the FFI path takes already-decoded pixels, scales them and returns RGBA.
  Imlib2 never loads a file, and only the scaling entry points are called. The
  `imlib2` feature is on by default; without it the `image` crate's Triangle
  filter is used and icon pixels diverge.
- **resvg as a preflight, librsvg for pixels.** Every SVG first passes a resvg
  preflight that caps file size, depth, `<use>` count, external/data
  references and device coordinates. Documents within the icon budget are then
  rasterized by librsvg, matching the SVG loader inside Imlib2; resvg renders
  the bounded target-size fallback when librsvg cannot do so within the budget.
- **No per-area pixmap cache yet.** C allocates a pixmap per area to repaint
  only dirty areas. The Rust renderer clips each area and repaints the whole
  panel pixmap, which is simpler and correct, at the cost of more cairo work on
  a small panel. A cache is an optimization, not a behavior change.
- **Out-of-process plugins.** The planned plugin API speaks JSON-RPC over a
  socketpair to a separate process. The panel does not load shared objects, so
  a plugin process crash or a malformed protocol frame cannot take down the
  panel. Pango markup parsing remains in the panel and is allowlisted; plugin
  icon decoding is planned to move to an isolated helper.
- **No Xlib.** Even XSetInputFocus, selections and client messages go through
  XCB. This removes a second library, a second error handler and a second event
  queue from the process.

