# Testing

Testing a panel means testing three different things: pure logic (parsing,
layout, colors), X11 protocol behavior (windows, EWMH, tray, rendering) and
pixel parity against the C reference. The suite is split along those lines so
the normal `cargo test` run needs no desktop and the lab only runs when asked.

## Test layers

| Layer | Command | Needs X11? | What it proves |
|---|---|---|---|
| Unit tests | `cargo test --workspace --lib` | no | parser, geometry, colors, timers |
| Integration | `cargo test --workspace --tests` | some skip | CLI, lifecycle, exec, tray protocol |
| X11 lab | `TINT2_TEST_DISPLAY=:99 cargo test --workspace` | yes | windows, EWMH, rendering |
| Embedded self-test | `tint2 --test` | no | installed binary smoke |
| Visual diff | `scripts/visual-diff.sh` | yes | C vs Rust pixels/geometry |
| Visual matrix | `scripts/visual-matrix.sh` | yes | 101-case regression matrix |
| Soak | `scripts/soak.sh` | live | CPU/RSS/leak budget |

`cargo test --workspace --locked` runs the first two layers. X11 tests gate
themselves on the environment: the `tint2-x11` unit tests use the shared
`test_display_required` helper, while the app integration suites have their
own helpers that skip when no non-live display is configured. A plain
workspace test on a headless machine still exercises the logic.

## The X11 lab

The lab is a private Xephyr display with Openbox, three deterministic
`xmessage` fixtures, a solid or tiled wallpaper and an optional picom. It never
uses the caller's display for the panel under test; Xephyr is a client of that
display, but every window manager, panel and fixture runs on the lab display.
The lab needs the packages listed in [building](building.md), including
`python3-xlib` for the compositor-owner probe in `xephyr-lab.sh`.

Start it, run the suite and stop it:

```bash
scripts/xephyr-lab.sh --display 99 --geometry 1280x800 --no-composite
export DISPLAY=:99
TINT2_TEST_DISPLAY=:99 cargo test --workspace --locked
scripts/stop-lab.sh --display 99
```

A healthy start prints a pidfile, the Xephyr/Openbox/picom processes, the
fixtures, the wallpaper mode and a final `export DISPLAY=:99` line. A healthy
stop prints `stop-lab: lab :99 stopped; pidfile removed` and exits 0. The lab
pidfile is `${TMPDIR:-/tmp}/tint2-rs-lab/display-99.pid`; the stop script only
signals PIDs whose comm, start time and role-specific command line still match
the pidfile.

For the two-head layout used by the monitor tests:

```bash
scripts/xephyr-lab.sh --display 101 --geometry 1280x800 \
  --heads 2 --geometry2 1024x768 --no-composite
scripts/stop-lab.sh --display 101
```

Use `--composite` instead of `--no-composite` for real-transparency tests. The
two tests that require two Xinerama heads are marked `#[ignore]`; run them
explicitly in that lab with `cargo test -- --ignored`.

The five exact Imlib2 golden tests in `tint2-render/tests/icons.rs` are
`#[ignore]` because the resampler bytes vary with the installed Imlib2 build.
Run them on the reference build (Imlib2 1.12.7 here) with
`cargo test -p tint2-render --test icons -- --ignored`. The XPM tests accept
the one-byte rounding difference between 1.12.7 and Ubuntu 24.04.

Three task-layout/pixel goldens in `tint2-ui/tests/task_render.rs` are
also `#[ignore]` because Pango/fontconfig and Imlib2 versions change the exact
widths and alpha. Run them on the reference desktop with
`cargo test -p tint2-ui --test task_render -- --ignored`.

If a test run fails before stopping the lab, run `scripts/stop-lab.sh
--display 99` manually. The stop script is safe to run twice and returns 0 for
an already-stopped lab. `--keep-logs` preserves the lab directory for
inspection.

## X11 test safety

Always use a private lab. The gate differs by suite, so a green run with a
broken lab is not evidence of coverage.

- **Never `:0`.** `TINT2_TEST_DISPLAY=:0`, `:0.0`, `:00`, `unix:0`,
  `localhost:0`, `[::1]:0` and a bare host name are all treated as the live
  display and are refused. Starting panels, changing desktops, redirecting
  windows or owning tray selections on the live session would disturb the
  running desktop.
- **`tint2-x11` unit tests are strict.** They use `test_display_required`: an
  explicit `TINT2_TEST_DISPLAY` that is empty, names a live display or cannot
  connect is a panic, so a typo cannot turn the crate's X11 tests into a no-op.
- **App integration suites are mixed.** `lifecycle`, `systray_protocol`,
  `xdnd` and `startup` have their own display helpers. They skip a live
  display, including an explicit `:0`, and may skip an explicit display they
  cannot reach.
- **Check the lab before testing.** Run `xdpyinfo -display :99` (or the
  display you chose) and confirm it succeeds before starting the suite. Do not
  rely on a test failure to catch `TINT2_TEST_DISPLAY` pointing at the wrong
  display.
- **Window-manager asynchrony.** Openbox still redirects `ConfigureWindow` for
  unmapped panel windows and applies it from its own event loop.
  `Connection::sync()` only waits for the X server, not for the WM, so X11
  tests that change geometry must poll with a deadline (`wait_for_geometry` in
  `tint2-x11`) instead of asserting immediately.

The lab scripts follow the same rule. `xephyr-lab.sh` refuses to reuse an
existing pidfile, `stop-lab.sh` verifies process identity before signalling,
`visual-matrix.sh` starts its own labs and `visual-diff.sh` requires a lab that
is already running. None of them runs a panel on the caller's display.

## C reference tests

Differential tests compare against a frozen C tint2 17.0.2. The override is
`TINT2_C_BINARY`; when it is unset, the reference is `/usr/bin/tint2`. The file
must exist and answer `--version` with exactly `tint2 version 17.0.2`. A Rust
build reports `tint2 version 17.0.2 (tint2-rs 0.1.0)`, so pointing
`TINT2_C_BINARY` at the Rust binary makes the differential test skip instead of
comparing a build with itself. When the reference is absent, every C-dependent
test skips with a message; the core suite never requires C to run.

The lifecycle tray comparison and the `tint2-send` comparison use the distro
paths `/usr/bin/tint2` and `/usr/bin/tint2-send` directly rather than
`TINT2_C_BINARY`, and skip when those files are missing.

To install the reference, keep the distro tint2 package or build 17.0.2 in a
private tree and set:

```bash
TINT2_C_BINARY=/path/to/c/tint2 cargo test --workspace --locked
```

The differential pixel tests additionally need the lab's fonts and ImageMagick;
their assertions are described in [visual-matrix](visual-matrix.md).

## Parallelism

Most tests are independent, but the X11 tests share process-global state:

- The lifecycle suite takes a process-wide `TEST_LOCK`, because it starts and
  stops real panel processes and manipulates selections.
- Signal installation, the single `waitpid(-1)` reaper and the selftest's
  forked children are process globals; tests that touch them serialize.
- The lab itself has one active desktop, one tray selection and one wallpaper
  per display, so tests in different modules can interfere through the server.

Run the lifecycle suite and the lab suite serially:

```bash
cargo test -p tint2-app --test lifecycle -- --test-threads=1
TINT2_TEST_DISPLAY=:99 cargo test --workspace --locked -- --test-threads=1
```

The default parallel run is still valid for the unit and most integration
tests. If a failure only appears in parallel, check for a missing lock before
changing the test. The scheduled X11 integration workflow runs the workspace
suite with `-- --test-threads=1` so tests from different modules do not share
the lab desktop concurrently.

## Fixtures

Fixtures are part of the public repository and must stay deterministic:

- `tests/fixtures/nordic.tint2rc` is a realistic Mabox-style configuration
  shared by the Rust and C runs. It is the reference for parser and rendering
  tests.
- `tests/fixtures/tray_client.rs` and `tests/fixtures/xdnd_source.rs` are
  fixture binaries built by `tint2-app`; `xclient.rs` and `sn_consumer.rs`
  live beside the app tests.
- New fixtures are synthetic: fixed geometry, fixed colors, no clock-dependent
  text unless the test injects the time, and no personal paths. Generated
  configs and images go under `${TMPDIR:-/tmp}`, never into the repository.

Do not add a fixture that reads the user's home directory, the live session or
network resources. A test that needs a file path should create a temporary
directory and remove it on drop.

## CI mapping

Three GitHub Actions workflows cover the layers:

- **CI** (`.github/workflows/ci.yml`) runs on every push to `main`, every pull
  request and manual dispatch. On Ubuntu 24.04 with Rust 1.97.1 it runs
  `fmt`, `clippy` with warnings denied, `test` (unit, integration and
  doctests, without `TINT2_TEST_DISPLAY`, so X11 tests skip safely),
  `rustdoc` with warnings denied, the docs checker and the private-marker
  grep.
- **X11 integration** (`.github/workflows/x11.yml`) runs manually and weekly
  (Sunday 04:00 UTC); it is not a pull-request check. It starts Xvfb as the
  outer display, starts the Xephyr lab on `:99`, runs
  `TINT2_TEST_DISPLAY=:99 cargo test --workspace --locked` and stops the lab.
  A lab-only regression does not block normal development.
- **Release** (`.github/workflows/release.yml`) builds and packages a `vX.Y.Z`
  tag; it is a publishing step, not a test layer. See
  [releasing](releasing.md).

The visual diff, visual matrix and soak are not part of CI: the first two need
a C reference and a fixed font set, and the soak needs a live session. Run
them locally before a release and record the result in the matrix or in the
release notes.

## Debugging a failure

Start with the test's own output:

```bash
cargo test -p tint2-app --test lifecycle -- --nocapture --test-threads=1
RUST_BACKTRACE=1 cargo test -p tint2-ui --test panel_runtime -- --nocapture
```

- `--nocapture` shows `tint2:` log lines and the skip messages that a normal
  run swallows.
- `RUST_BACKTRACE=1` (or `full`) prints a backtrace on panic. The main CI
  workflow sets it for every job.
- For a panel failure, run the failing configuration by hand in the lab with
  the relevant debug switch: `DEBUG_GEOMETRY=1` for the area tree,
  `DEBUG_TASKS=1` for the task model, `DEBUG_ICONS=1` for icon lookup,
  `DEBUG_TIMERS=1` for timer scheduling and `DEBUG_FPS=1`/`DEBUG_FRAMES=1` for
  paint frequency.
- For a pixel failure, inspect the artifacts: `visual-diff.sh` writes
  `*-c.png`, `*-rust.png` (or `*-a.png`/`*-b.png` with `--same-binary`),
  `*-diff.png` and `*-metrics.txt` under its output directory;
  `visual-matrix.sh` keeps cases, snapshots and trees under
  `${TMPDIR:-/tmp}/tint2-rs-matrix`.
- For a lab failure, read the lab directory logs (the stop script prints its
  path, or pass `--keep-logs`) and confirm that `xdpyinfo -display :99` works
  before re-running the test.
