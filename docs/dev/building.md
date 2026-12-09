# Building

tint2-rs is a Rust workspace that links system X11, cairo, pango, librsvg and
Imlib2 libraries. This page covers the toolchain, the distro packages, the
build profiles, the development checks and the failures that most often stop a
first build.

## Toolchain

The repository pins the compiler in `rust-toolchain.toml`:

```toml
[toolchain]
channel = "1.97.1"
components = ["rustfmt", "clippy"]
```

`rustup` installs that toolchain on the first `cargo` command inside the
checkout. The workspace uses edition 2024, `rust-version = "1.97"` and version
`0.1.0`, all inherited from the root `Cargo.toml`. Verify the active toolchain
before reporting a build failure:

```bash
rustup show
rustc --version
cargo --version
```

The MSRV is a hard floor. A distro `rust` package older than 1.97.1 must be
replaced by rustup, and `~/.cargo/bin` must precede `/usr/bin` in `PATH`.

## System libraries

The development packages are required even when the runtime libraries are
already installed, because the build scripts use `pkg-config` and the linker
needs the unversioned `.so` symlinks.

| Distribution | Packages |
|---|---|
| Arch Linux / Mabox | `base-devel git rust libxcb xcb-util cairo pango librsvg imlib2 libxrender libxinerama libxrandr libxdamage libxcomposite` |
| Debian / Ubuntu | `build-essential pkg-config git libx11-dev libxcb1-dev libxcb-composite0-dev libxcb-damage0-dev libxcb-randr0-dev libxcb-xinerama0-dev libxcb-shape0-dev libxcb-render0-dev libxcb-shm0-dev libxcb-util-dev libcairo2-dev libpango1.0-dev librsvg2-dev libimlib2-dev libxrender-dev libxinerama-dev libxrandr-dev libxdamage-dev libxcomposite-dev` |
| Fedora | `git rust cargo gcc pkgconf-pkg-config libxcb-devel xcb-util-devel cairo-devel pango-devel librsvg2-devel imlib2-devel libXrender-devel libXinerama-devel libXrandr-devel libXdamage-devel libXcomposite-devel` |

Install Rust 1.97.1 or newer with rustup when the distro package is older:

```bash
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y
source "$HOME/.cargo/env"
rustup toolchain install 1.97.1
```

The X11 test lab needs extra tools: `xorg-server-xephyr` on Arch,
`xserver-xephyr` on Debian/Ubuntu and `xorg-x11-server-Xephyr` on Fedora, plus
`openbox`, `picom`, `feh`, `xdotool`, `xorg-xmessage` `xorg-xprop`
`xorg-xwininfo` `xorg-xdpyinfo` on Arch (`x11-utils` on Debian/Ubuntu,
`xorg-x11-utils` on Fedora), `wmctrl`, ImageMagick (`compare`, `identify`) and
Python Xlib (`python-xlib` on Arch, `python3-xlib` on Debian/Ubuntu and
Fedora). `xvfb` is needed only for the X11 GitHub Actions workflow, which
runs Xvfb around Xephyr.

## Build profiles

Build the workspace and both installed binaries with the locked dependency set:

```bash
cargo build --workspace --release --locked
```

The release profile uses thin LTO, one codegen unit, `panic = "abort"` and
stripped debug info. It produces:

- `target/release/tint2` — the panel.
- `target/release/tint2-send` — the show/hide/refresh helper.

The workspace also builds the test fixture binaries `xclient`, `tray_client`,
`xdnd_source` and `sn_consumer`; they are never installed. For a debug build
with symbols and faster incremental compiles, drop `--release`:

```bash
cargo build --workspace --locked
```

`--locked` makes cargo fail instead of silently updating `Cargo.lock`. Drop it
only when you intend to change dependencies, and commit the resulting lockfile.

### Building the renderer without Imlib2

`tint2-render` has one default feature, `imlib2`, which enables the FFI path
used for C-compatible icon scaling. Disable it to compile and test the
fallback:

```bash
cargo check -p tint2-render --no-default-features --locked
cargo test  -p tint2-render --no-default-features --locked
```

With the feature off, icon scaling uses the `image` crate's Triangle filter and
logs `imlib2 scaling unavailable ... using Triangle` under `DEBUG_ICONS`.
Pixels will not match C for scaled icons, so this build is for development and
tests, not for a release.

The flag applies to the `tint2-render` package. The `tint2` binary always
enables the default feature through `tint2-ui` and `tint2-app`, so
`cargo build --workspace --no-default-features --locked` still links Imlib2.
Build the crate on its own to exercise the fallback.

## Workspace layout

```text
Cargo.toml            workspace members, shared dependencies and release profile
Cargo.lock            committed dependency lock
crates/tint2-core/    colors, geometry, tokens, natural sort, timers, logging
crates/tint2-config/  config model, parser, defaults, finalize, loader, writer
crates/tint2-x11/     XCB connection, atoms, visuals, monitors, panels, tray
crates/tint2-render/  cairo drawing, text, icon loading, themes, SVG/XPM
crates/tint2-ui/      area tree, layout, panel runtime, widgets, tooltip window
crates/tint2-app/     tint2 binary, event loop, runtime modules, selftest
crates/tint2-send/    tint2-send binary
assets/               bundled themes and the default icon
tests/fixtures/       shared C/Rust fixtures (tray client, XDND source, config)
scripts/              lab, differential test, matrix and soak tools
```

The dependency direction is one-way: leaf crates never depend on the
application. Build or check one layer while iterating:

```bash
cargo check -p tint2-config --locked
cargo test -p tint2-ui --lib --locked
cargo build -p tint2-app --locked
```

`cargo check` is much faster than a release build and catches type errors
before the linker. Debug builds keep Cargo's incremental cache; release builds
with LTO recompile the final link whenever any crate changes, so use release
only for performance and pixel measurements.

## Formatting, linting, tests and docs

Run the same checks the CI workflow runs before sending a change:

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --locked
```

- `cargo fmt --all` applies the formatting; `--check` only reports.
- Clippy covers all targets, including integration tests and the fixture
  binaries. Warnings are errors.
- The test command compiles the workspace and runs unit and integration tests.
  Tests that need X11 skip unless a lab is configured; see
  [testing](testing.md).
- `cargo doc --no-deps` builds this crate documentation only. Warnings are
  errors, so a broken intra-doc link fails the check.

## X11 lab environment variables

| Variable | Meaning |
|---|---|
| `TINT2_TEST_DISPLAY` | Private X display for X11-gated tests, for example `:99`. It wins over `DISPLAY`. |
| `DISPLAY` | Session display. Tests use it only when it is not display `:0`. |
| `TINT2_C_BINARY` | C reference binary for differential tests. Defaults to `/usr/bin/tint2`; tests skip when it is absent or reports a different version. |

Tests refuse display `:0` on purpose: starting panels, changing desktops,
redirecting windows and owning tray selections on the live session would
disturb the running desktop. A private Xephyr or Xvfb display is required. The
`tint2-x11` unit tests treat an explicit `TINT2_TEST_DISPLAY` as mandatory:
empty, live or unreachable is a panic. App integration suites skip a live
display and may skip an unreachable explicit one, so start the lab and verify
the connection before running the workspace suite:

```bash
scripts/xephyr-lab.sh --display 99 --geometry 1280x800 --no-composite
export DISPLAY=:99
TINT2_TEST_DISPLAY=:99 cargo test --workspace --locked
scripts/stop-lab.sh --display 99
```

A successful start ends with:

```text
xephyr-lab: lab ready on display :99 (pidfile ${TMPDIR:-/tmp}/tint2-rs-lab/display-99.pid)
xephyr-lab: Xephyr=... Openbox=... picom=none
xephyr-lab: fixtures=... wallpaper=solid composite=0
export DISPLAY=:99
```

The last line exists so a caller can pipe the output through `tail -n 1` and
`eval` the result instead of exporting `DISPLAY` by hand. Do not start the same
display twice; the pidfile makes the second start fail. See
[testing](testing.md) for stopping a lab after a failed test run.

## Cross-compilation and packaging

The supported target is `x86_64-unknown-linux-gnu` on a glibc distribution.
The binary is not self-contained: it loads the system cairo, pango,
pangocairo, fontconfig, librsvg, Imlib2, libxcb and the X11 extension
libraries at runtime. Check the exact set on a build host with:

```bash
ldd target/release/tint2
ldd target/release/tint2-send
```

A release tarball must therefore declare the runtime packages of the target
distribution (the same names without `-dev`/`-devel`), not just ship the two
binaries. Fonts are runtime data: a minimal image without a usable sans font
renders missing glyphs even though the binary starts.

Cross-compiling works only with a sysroot that contains the X11, cairo, pango,
librsvg and Imlib2 development files for the target. Set
`PKG_CONFIG_SYSROOT_DIR`, `PKG_CONFIG_LIBDIR` and the target linker in
`.cargo/config.toml` or the environment; `x11rb` itself is pure Rust, but its
`xcb_ffi` connection links the target `libxcb`.

A static musl binary is not supported or guaranteed. cairo, pango, fontconfig,
librsvg and Imlib2 expect system libraries and data files, and a fully static
build would need all of them built for musl plus a font configuration at
runtime. Do not promise a static artifact in packaging metadata.

## Common build failures

**`Package xcb-... was not found` or a missing XCB header.** The XCB extension
development package is missing. Install the full package list for the distro;
on Debian/Ubuntu the per-extension packages are separate
(`libxcb-composite0-dev`, `libxcb-damage0-dev`, `libxcb-randr0-dev`,
`libxcb-xinerama0-dev`, `libxcb-shape0-dev`, `libxcb-render0-dev`,
`libxcb-shm0-dev`).

**`pkg-config` itself is not installed.** Install `pkg-config` on
Debian/Ubuntu, `pkgconf-pkg-config` on Fedora or `base-devel` on Arch. The
error usually says `pkg-config` exited with status 127 or that the command was
not found.

**`The system library 'Imlib2' required by crate ... was not found`.** Install
`imlib2` on Arch, `libimlib2-dev` on Debian/Ubuntu or `imlib2-devel` on
Fedora. If only the runtime library is present, the linker cannot find
`-lImlib2`.

**`rustc 1.9x is not supported` or an edition-2024 error.** The active
compiler is older than 1.97.1. Run `rustup show` inside the checkout; if it
does not select 1.97.1, install rustup and put `~/.cargo/bin` first in `PATH`.

**A cairo or pango pkg-config version error.** The system library is older
than the crate requires (cairo 1.14 and pango 1.40 are the minimums declared by
`cairo-sys-rs`/`pango-sys`; newer features raise them). Use a current distro
release or a newer cairo/pango from your distribution; do not patch the
version check, because the ABI used by the renderer must be present.

**`error: linking with cc failed` after a successful compile.** Read the first
undefined symbol, not the last line. It is usually an X11 extension library
whose development package is missing, or a mixture of distro and rustup
linkers. `cargo clean` and a rebuild with the full package list is faster than
guessing individual libraries.

**The build is extremely slow.** Release LTO is expected to be slow. Use
`cargo check --workspace` or a debug build for the edit/compile loop, and keep
release builds for measurements and packaging.

## Reproducibility

The workspace side is pinned:

- `rust-toolchain.toml` selects Rust 1.97.1 with rustfmt and clippy.
- `Cargo.lock` is committed and every documented build uses `--locked`.
- The release profile (thin LTO, one codegen unit, `panic = "abort"`, stripped
  debug info) is in the root `Cargo.toml`.
- The CI and release workflows run on Ubuntu 24.04 with Rust 1.97.1 and the
  X11 and rendering development packages.

The system side is not pinned. cairo, pango, fontconfig, librsvg, Imlib2, the
installed fonts and even the fontconfig cache can change glyph rasterization
and antialiasing. That is why the visual matrix uses a small AE threshold and
why a pixel-perfect result is expected only on the reference environment. For
release artifacts, build in a fixed container or CI image and record the
runner label (the release workflow uses `ubuntu-24.04`) or the image digest
with the artifact; rebuilding on a different distro is not guaranteed to
produce bit-identical pixels.


