# Command line

`tint2` keeps the tint2 17.0.2 command-line contract: the visible options
match the C panel, the helper is still `tint2-send`, and the signals and
environment switches keep their names. The hidden diagnostic dumps are
additions for testing and bug reports; they do not change the normal CLI
contract and may change between releases.

## Options

| Option | Meaning |
|---|---|
| `-c FILE` | Load FILE instead of the default config path. |
| `-s FILE` | Write a panel snapshot to FILE and exit. |
| `-v`, `--version` | Print `tint2 version 17.0.2 (tint2-rs 0.1.0)`. |
| `-h`, `--help` | Print usage and exit. |
| `--test` | Run the 34 embedded checks; exit status stays 0 like C. |
| `--test-verbose` | Same, with failure details. |
| `--dump-image-data FILE NAME` | Dump ARGB image data for icon comparison. |
| `--battery-sys-prefix DIR` | Read battery data below DIR instead of `/sys/class/power_supply`. |
| `FILE` (positional) | Treated as the config path, like `-c FILE`. |

`-s FILE` renders one panel off-screen and writes it to FILE as a PNG, then
exits; the configured panel is not mapped. `--test` and `--test-verbose` run
without opening X11. `--dump-image-data FILE NAME` loads the image at FILE
and writes the C files `NAME.h` and `NAME.c` in the current directory, in the
same `DATA32` format as the C icon dumps; NAME is used as the C symbol and
must not be empty or contain path separators.

`--battery-sys-prefix DIR` is accepted for C compatibility but is not listed
by `--help`: it prepends DIR to `sys/class/power_supply` for battery reads in
tests and normal runs. A single positional FILE must be the last argument and
behaves like `-c FILE`; a positional argument before the end is an error.
`-h` and `-v` take effect as soon as they are reached, even if later
arguments are invalid.

## Hidden diagnostic dumps

| Hidden diagnostic | Output |
|---|---|
| `--dump-config` | canonical `key = value` config |
| `--dump-geometry` | C area/geometry tree on stderr |
| `--dump-tasks` | tab-separated EWMH task list |
| `--dump-tooltip` | tooltip text and geometry |
| `--dump-monitors` | monitor list with x/y/w/h/dpi/primary/names |

These flags are not shown by `--help` and are not part of the compatibility
contract. They exist so scripts can compare tint2-rs with C tint2. A normal
run never enters a dump mode.

`--dump-geometry` prints the C `area_dump_geometry` tree on stderr; the other
dumps write plain records on stdout so scripts do not need to strip the
`tint2: ` log prefix. `--dump-config` reads the configuration and does not
need X11; `--dump-geometry`, `--dump-tasks`, `--dump-tooltip` and
`--dump-monitors` read live X11 state and need a running display. `-c FILE`
selects the configuration for the dumps that load one (`--dump-config`,
`--dump-geometry`, `--dump-tasks` and `--dump-tooltip`).

## tint2-send

| `tint2-send` command | Meaning |
|---|---|
| `show` | Show all panels. |
| `hide` | Hide all panels. |
| `refresh-execp NAME` | Refresh the executor whose `execp_name` is NAME. |

`tint2-send` finds windows whose legacy `WM_NAME` is exactly `tint2` and sends
them synthetic crossing events or `_TINT2_REFRESH_EXECP`. With no action it
prints usage and exits 1. `refresh-execp` requires a non-empty name of at
most 20 bytes; a missing, empty or oversized name exits 1. An unknown action
prints `Error: unknown action NAME`, sends nothing and exits 0, like C. A
failed X11 connection exits 1.

## Signals

| Signal | Effect |
|---|---|
| `SIGUSR1` | Reload the config in place; same PID. |
| `SIGUSR2` | Re-exec the original argv; same PID, new image. |
| `SIGTERM`, `SIGINT`, `SIGHUP` | Clean exit. `SIGHUP` does not reload. |

Send a signal by name, for example:

```bash
pkill -USR1 -x tint2
pkill -USR2 -x tint2
pkill -TERM -x tint2
```

`SIGUSR1` keeps the X connection and rebuilds the session from the same
config path, so it is the fast path after editing the configuration.
`SIGUSR2` re-execs the original argv with the same PID, which is the right
choice after replacing the binary. `SIGHUP` is an exit signal here, not a
reload, matching tint2 17.0.2.

## Exit status

- `-h`/`--help` and `-v`/`--version` print and exit 0.
- CLI misuse (unknown option, missing option value, misplaced positional
  argument, missing `--dump-image-data` arguments) prints an error and the
  usage text, then exits 1.
- `--test` and `--test-verbose` exit 0 even when a check fails; the C
  contract reserves the exit status for CLI misuse and leaves test results in
  the output.
- A normal panel run exits 0 after `SIGTERM`, `SIGINT` or `SIGHUP`.
- `-s` and the hidden dumps exit 1 when they cannot read the configuration or
  open X11. A nonexistent `-c FILE` is a startup error and exits 1.
- `--dump-image-data` exits 1 when it cannot write the output files. A
  missing or unreadable input image logs `Could not load image from file` and
  exits 0, matching C.
- `tint2-send` exits 1 for a missing action, a missing/empty/oversized
  `refresh-execp` name, or an X11 connection failure; an unknown action exits
  0 after printing the error.

## Environment

| Environment | Effect |
|---|---|
| `DEBUG_GEOMETRY` | geometry tree each render |
| `DEBUG_GRADIENTS` | gradient diagnostics |
| `DEBUG_ICONS` | icon lookup diagnostics |
| `DEBUG_ACTIONS` | task action and urgency diagnostics |
| `DEBUG_BATTERY` | battery text, visibility and geometry dump |
| `DEBUG_DND` | XDND diagnostics |
| `DEBUG_EXECP` | executor geometry and text dump |
| `DEBUG_LAUNCHER` | launcher hover and geometry/tooltip dump |
| `DEBUG_TASKS` | task list and tracking diagnostics |
| `DEBUG_THUMBNAILS` | thumbnail capture diagnostics |
| `DEBUG_TOOLTIP` | tooltip log and startup dump |
| `DEBUG_FPS`, `DEBUG_FRAMES`, `TRACING_FPS_THRESHOLD` | frame tracing |
| `DEBUG_TIMERS` | timer diagnostics |
| `DEBUG_EXECUTORS` | executor diagnostics |
| `DEBUG_BLINK` | urgency blink diagnostics |
| `SYSTRAY_PROFILING` | tray profiling |
| `TINT2_TEST_DISPLAY` | private X11 test display; tests never use `:0` |

The debug flags are enabled by presence, not by value: `DEBUG_GEOMETRY=1` and
`DEBUG_GEOMETRY=true` behave the same. `TRACING_FPS_THRESHOLD` takes a float
and defaults to 60 when unset or invalid. `TINT2_TEST_DISPLAY` is for the
X11-gated test suite; it must name a private display, and the tests fail
rather than fall back when it is explicitly set but cannot be opened.

```bash
DEBUG_GEOMETRY=1 tint2 -c "$HOME/.config/tint2/tint2rc" 2> geometry.log
TINT2_TEST_DISPLAY=:99 cargo test -p tint2-app --test systray_render
```

## See also

- [Installation](install.md) — dependencies, build and PATH setup.
- [Quick start](quickstart.md) — first run, config path and reload signals.
- [Troubleshooting](troubleshooting.md) — runtime problems and known limits.
