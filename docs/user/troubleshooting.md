# Troubleshooting

Start with the symptom table, then use the logs and debug switches to narrow
the cause. When the panel is healthy, `tint2 --test` and a foreground run on a
private display are the fastest checks.

## Symptom, cause and fix

| Symptom | Check | Fix |
|---|---|---|
| `command not found` | `command -v tint2` | Add `~/.local/bin` to `PATH`, then `hash -r`. |
| Panel exits immediately | stderr/log; the `-c` path | Fix the reported config error or start it with a valid `DISPLAY`. |
| Panel has no tasks | `_NET_CLIENT_LIST`; the WM supports EWMH | Run an EWMH window manager, then restart the panel. |
| Tray is empty | `_NET_SYSTEM_TRAY_S0`; `snixembed` | Start the tray client and check which process owns the selection. |
| Icons missing | `DEBUG_ICONS=1`; the configured theme name | Install the theme or set an explicit icon path. |
| Fake transparency is black | `_XROOTPMAP_ID`; a compositor is running | Set the wallpaper with `feh`/`xsetroot`, or run `picom`. |
| Autohide is stuck | Pointer position; `autohide_height` | Leave and re-enter the screen edge. |
| Wrong DPI or font size | `DEBUG_GEOMETRY=1`; XSETTINGS | Set `scale_relative_to_dpi` or the widget font explicitly. |
| Executor is blank | `DEBUG_EXECUTORS=1`; run the command manually | Check the command's stdout and its exit status. |
| Panel disappeared after a compositor change | The log around the change | Restart the panel; it should rebuild itself when the compositor owner changes. |

## Logs

The panel writes diagnostics to stderr with a `tint2: ` prefix. The first
line names the config file:

```bash
tint2 -c "$HOME/.config/tint2/tint2rc" 2> tint2.log
head -20 tint2.log
```

Config warnings appear before the panel is built, for example an unknown key
or an invalid value. If the panel exits immediately, the last line is the
error. For a systemd user unit:

```bash
journalctl --user -u tint2.service -b -f
```

An X11 connection error (`cannot connect to X11`) means the command ran
without a usable `DISPLAY`, for example from a bare TTY. `--test`,
`--dump-config`, `-h` and `-v` run without X11; the panel itself does not.

## Debug switches

Debug switches are enabled by presence, not by value:
`DEBUG_GEOMETRY=1` and `DEBUG_GEOMETRY=true` behave the same. They write to
stderr and are diagnostic additions, not part of the compatibility contract.

| Switch | What it prints |
|---|---|
| `DEBUG_ICONS` | icon theme lookup, missing icons and SVG/renderer fallbacks |
| `DEBUG_GEOMETRY` | the area/geometry tree on each painted render |
| `DEBUG_EXECUTORS`, `DEBUG_EXECP` | executor process, output and refresh details |
| `DEBUG_LAUNCHER` | launcher desktop-file and icon loading |
| `DEBUG_DND` | XDND type/payload limits and rejected drops |
| `DEBUG_THUMBNAILS` | thumbnail source limits and capture failures |
| `DEBUG_TASKS` | task list and `_NET_WM_ICON` details |
| `DEBUG_BATTERY` | battery sysfs/uevent reads |
| `DEBUG_TIMERS` | timer scheduling |
| `DEBUG_FRAMES`, `DEBUG_FPS` | painted-pass tracing and frame statistics |

Example:

```bash
DEBUG_ICONS=1 DEBUG_GEOMETRY=1 \
  tint2 -c "$HOME/.config/tint2/tint2rc" 2> debug.log
```

The debug switches are also summarized with the FPS threshold variable in the
[command line](cli.md#environment). Leave debug switches off for normal use;
`DEBUG_GEOMETRY` in particular produces a line per painted pass.

## `--test` and the diagnostic dumps

`--test` runs the 34 embedded checks without opening X11:

```bash
tint2 --version
tint2 --test
tint2 --test-verbose
```

A healthy install prints `tint2: all 34 tests succeeded.` The exit status
stays 0 even when a check fails, matching C, so read the output. `--version`
prints `tint2 version 17.0.2 (tint2-rs 0.1.0)`; the C panel omits the
parenthesized suffix.

For a config-only check, `--dump-config` parses the file and prints canonical
`key = value` lines:

```bash
tint2 --dump-config -c "$HOME/.config/tint2/tint2rc"
```

For live state, the hidden dumps help a bug report:
`--dump-monitors` lists monitors with x/y/w/h/dpi/primary/names,
`--dump-geometry` prints the area tree, `--dump-tasks` lists EWMH tasks and
`--dump-tooltip` prints tooltip text and geometry. They are documented in the
[command line](cli.md#hidden-diagnostic-dumps).

## Private Xephyr display

Never test a new config on the live `:0` session. The repository lab starts
Xephyr, Openbox and fixtures on a private display and refuses `:0` or a display
that is already in use:

```bash
eval "$(./scripts/xephyr-lab.sh --display 99 | tail -n 1)"
target/release/tint2 -c "$HOME/.config/tint2/tint2rc" 2> tint2-lab.log
```

The `eval` exports `DISPLAY=:99`; the panel and every other command in that
shell use the lab. Stop the panel with Ctrl+C and the lab with:

```bash
./scripts/stop-lab.sh --display 99
```

The X11-gated test suite uses the same isolation through
`TINT2_TEST_DISPLAY`:

```bash
TINT2_TEST_DISPLAY=:99 cargo test -p tint2-app --test systray_render
```

The harness refuses the live display instead of falling back to it. Nothing in
the lab touches your real panel, wallpaper, tray or config.

## Reporting a bug

Use the bug report issue template in the project's
[issue tracker](https://github.com/pladombrowski/tint2-rs/issues) and include:

- `tint2 --version` and the output of `tint2 --test-verbose`.
- Distribution and version, window manager and version, compositor and
  version, and whether the session is X11 (never Wayland).
- Monitor layout: `xrandr --listmonitors` and `tint2 --dump-monitors`.
- The config file, with private paths and command arguments redacted.
- The full stderr log from a foreground run on the affected display:
  `tint2 -c "$HOME/.config/tint2/tint2rc" 2> tint2.log`.
- What you did, what you expected and what happened; a screenshot is useful
  for visual cases.

`DEBUG_ICONS`, `DEBUG_GEOMETRY`, `DEBUG_EXECUTORS` or `DEBUG_DND` can make a
targeted report much easier, but keep a normal-run log too. Do not include
passwords, tokens, private window titles or files from your home directory.

## Recovery and rollback

If the Rust panel will not start, run the packaged panel with the same
arguments from a terminal:

```bash
pkill -TERM -x tint2
/usr/bin/tint2 -c "$HOME/.config/tint2/tint2rc" &
```

The package is still installed. `/usr/bin/tint2 --version` prints the C
version without the `(tint2-rs 0.1.0)` suffix, confirming the rollback.

If a config edit broke the panel, start from the copy taken before migration
or from the default path:

```bash
tint2 -c "$HOME/.config/tint2/tint2rc.before-tint2-rs"
```

To remove the user install entirely and fall back to the distro binary:

```bash
rm -f "$HOME/.local/bin/tint2" "$HOME/.local/bin/tint2-send"
hash -r
```

If two panels were started by mistake, stop both and start one; two panels on
one monitor reserve overlapping struts and race for the tray selection. A
normal `SIGTERM` is enough. If a process is stuck, `pkill -KILL -x tint2` is
the last resort; the X server releases the windows, struts and tray selection
when the client disconnects.

See [installation](install.md#uninstall--rollback) for removing a system
install and [migration](migration.md#7-rollback) for the live-session rollback.

