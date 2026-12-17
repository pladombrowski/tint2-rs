<p align="center">
  <img src="assets/branding/logo.svg" alt="tint2-rs" width="560">
</p>

<h1 align="center">tint2-rs</h1>

<p align="center">
  <strong>A drop-in Rust successor to tint2 17.0.2 for X11, Openbox and Mabox Linux.</strong><br>
  Same configuration. Same panel. A memory-safe core built to evolve.
</p>

<p align="center">
  <a href="https://github.com/pladombrowski/tint2-rs/actions/workflows/ci.yml"><img alt="CI" src="https://github.com/pladombrowski/tint2-rs/actions/workflows/ci.yml/badge.svg"></a>
  <a href="LICENSE"><img alt="License: GPL-2.0-only" src="https://img.shields.io/badge/license-GPL--2.0--only-blue.svg"></a>
  <img alt="Rust 1.97.1" src="https://img.shields.io/badge/rust-1.97.1-orange.svg">
  <a href="https://github.com/pladombrowski/tint2-rs/releases"><img alt="Release" src="https://img.shields.io/github/v/release/pladombrowski/tint2-rs?include_prereleases"></a>
</p>

> Status: **0.1.0** — feature-compatible with tint2 17.0.2 on X11. It is ready
> for daily use and testing, not yet a distro-default replacement. Wayland is
> out of scope, `tint2conf` is still the distro GTK editor, and the plugin API
> is a design proposal whose protocol draft is planned for 0.3; the SDK comes
> later.

![tint2-rs running a horizontal panel with Apps and Files buttons, a taskbar and a clock](docs/assets/screenshot-showcase.png)

`tint2-rs` is a from-scratch Rust implementation of the tint2 panel. It reads
the existing `~/.config/tint2/tint2rc` (or any config passed with `-c`), keeps
the `tint2` and `tint2-send` binary names, and targets the same X11/Openbox
integrations that Mabox Linux uses. The C tint2 17.0.2 tree is the behavioral
specification; the Rust workspace is the implementation.

## Why tint2-rs?

- **Drop-in by design.** The config parser accepts the 186 tint2 17.0.2 keys,
  the binary is still `tint2`, the helper is still `tint2-send`, and the panel
  window keeps the `tint2` name that Mabox scripts look for.
- **Compatible, not approximated.** A 101-case C-vs-Rust visual matrix compares
  geometry trees and pixels in Xephyr: 95 cases are within the 0.5% pixel
  threshold and 6 are documented intentional differences.
- **Memory-safe where it matters.** Configuration parsing, escaping, desktop
  entry handling, X11 property decoding and icon/SVG input preflight are safe
  Rust with explicit bounds on hostile input. The remaining `unsafe` code is
  the C-library FFI boundary: libc, XCB, cairo/pango/fontconfig, imlib2 and
  librsvg.
- **Built to evolve.** A focused seven-crate workspace, an X11-free layout and
  rendering core, and a planned out-of-process plugin protocol with explicit
  capabilities. Pango markup parsing remains in-panel and is allowlisted;
  plugin icon decoding is planned to move to an isolated helper. `network` is
  advisory outside the full sandbox.
- **Lean in daily use.** About 0.22% of one core idle and roughly 80 MB RSS in
  a two-monitor, two-panel, four-executor, two-taskbar session. See
  [performance](docs/dev/performance.md).

## Features

- All panel item types: taskbar, launcher, systray, clock, battery, executor,
  buttons, separators and freespace.
- Multi-monitor panels and multi-desktop taskbars, per-monitor placement and
  struts.
- Real transparency through a compositor and fake transparency from the root
  wallpaper.
- Backgrounds, borders, gradients, rounded corners, ASB icon adjustment and
  PNG/SVG/XPM icons.
- Task actions, drag and drop, thumbnails, tooltips, urgency and autohide.
- XEmbed and `snixembed` system trays; XDND drops; XSETTINGS.
- Startup notification, `tint2-send`, config reload and in-place restart.
- CLI compatibility: `-c`, `-s`, `-v`, `--test`, `--test-verbose`,
  `--dump-image-data` and the hidden diagnostic dumps.
- The bundled tint2 themes load unchanged.

## Install

For a ready-to-run binary, use the [prebuilt release tarball](INSTALL.md); it
needs no Rust toolchain or `git` on the target machine.

### Arch Linux / Mabox

```bash
sudo pacman -S --needed base-devel git rust libxcb xcb-util cairo pango \
  librsvg imlib2 libxrender libxinerama libxrandr libxdamage libxcomposite
```

The `rust` package provides `cargo`. Use `rustup` if the distro Rust is older
than 1.97.1.

An Arch package recipe is in [`packaging/aur/`](packaging/aur/README.md); it
is not yet published in the AUR. See [installation](docs/user/install.md) for
the package build, `tint2conf` caveat and rollback commands.

### Debian / Ubuntu

```bash
sudo apt install build-essential pkg-config git libx11-dev libxcb1-dev \
  libxcb-composite0-dev libxcb-damage0-dev libxcb-randr0-dev \
  libxcb-xinerama0-dev libxcb-shape0-dev libxcb-render0-dev \
  libxcb-shm0-dev libxcb-util-dev libcairo2-dev libpango1.0-dev \
  librsvg2-dev libimlib2-dev libxrender-dev libxinerama-dev \
  libxrandr-dev libxdamage-dev libxcomposite-dev
```

Install Rust 1.97.1 or newer with `rustup`; the distro toolchain may be older.

### Build and install

```bash
git clone https://github.com/pladombrowski/tint2-rs.git
cd tint2-rs
cargo build --workspace --release --locked
scripts/install-tint2-rs.sh
```

`install-tint2-rs.sh` installs to `~/.local/bin` by default. Mabox already puts
that directory ahead of `/usr/bin`; on a stock Arch/Debian session add it
explicitly so the Rust panel wins without touching the distro package:

```bash
export PATH="$HOME/.local/bin:$PATH"
hash -r
```

`--system` installs to `/usr/local/bin` through sudo and still refuses
package-owned paths. Fedora package names are in
[installation](docs/user/install.md).

### Verify

```bash
tint2 --version    # tint2 version 17.0.2 (tint2-rs 0.1.0)
tint2 --test       # 34 embedded checks
```

## Quick start

```bash
# Use an existing config
tint2 -c ~/.config/tint2/tint2rc

# Or let tint2-rs create the default config on first run
tint2

# Control a running panel
tint2-send show
tint2-send hide
tint2-send refresh-execp my-executor
killall -SIGUSR1 tint2    # reload config in place
killall -SIGUSR2 tint2    # re-exec the original argv
```

The default config is `$XDG_CONFIG_HOME/tint2/tint2rc`, then the first
`$XDG_CONFIG_DIRS/tint2/tint2rc`, then the embedded tint2 theme. See
[quick start](docs/user/quickstart.md).

## Configuration

A minimal panel:

```ini
# Background 1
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

The full 186-key reference, object syntax, gradients, executors and examples
are in [configuration](docs/user/configuration.md). Existing tint2 themes and
`tint2conf` files work unchanged.

## Compatibility

| Area | Status |
|---|---|
| tint2 17.0.2 config keys | 186/186 accepted |
| Panel items | taskbar, launcher, systray, clock, battery, executor, button, separator, freespace |
| Multi-monitor / multi-desktop | yes, including `panel_monitor = all` |
| Transparency | real (depth 32 + compositor) and fake (root wallpaper) |
| System tray | XEmbed and `snixembed` |
| Task interactions | click, scroll, drag and drop, urgency, thumbnails |
| `tint2-send` | `show`, `hide`, `refresh-execp` |
| Signals | `SIGUSR1` reload, `SIGUSR2` re-exec, `SIGTERM`/`SIGINT`/`SIGHUP` exit |
| `tint2conf` | distro GTK editor remains usable with Rust-written configs |
| Wayland | not supported |
| Plugin API | design proposal, not in 0.1.0 |

Intentional differences are listed in [divergences](docs/dev/divergences.md)
and summarized in [compatibility](docs/user/compatibility.md).

## Command line

| Command | Purpose |
|---|---|
| `tint2 -c FILE` | load a specific config |
| `tint2 -s FILE` | write a panel snapshot and exit |
| `tint2 -v`, `--version` | print the version |
| `tint2 -h`, `--help` | print usage |
| `tint2 --test` | run the 34 embedded self-checks |
| `tint2 --test-verbose` | self-checks with failure details |
| `tint2 --dump-image-data FILE NAME` | dump image data for icon comparison |
| `tint2-send show` / `hide` | show or hide all panels |
| `tint2-send refresh-execp NAME` | refresh one executor |

Hidden diagnostic dumps (`--dump-config`, `--dump-geometry`, `--dump-tasks`,
`--dump-tooltip`, `--dump-monitors`) are documented in
[command line](docs/user/cli.md).

## Performance

Measured on a two-monitor Mabox/Openbox session with two panels, four
executors and two taskbars:

| Metric | Result |
|---|---|
| Idle CPU (30 min mean) | 0.222% of one core |
| Idle CPU (max sample) | 0.77% |
| RSS (steady state) | ~80 MB |
| Threads | 2 |
| Panic / X Error lines | 0 |

The methodology, lab comparison and soak limits are in
[performance](docs/dev/performance.md). Performance is data, not a promise:
run `scripts/soak.sh` on your own session if you need a budget.

## Documentation

| Document | What it covers |
|---|---|
| [Full documentation index](docs/README.md) | every user and developer page |
| [Installation](docs/user/install.md) | dependencies, build, install, rollback |
| [Quick start](docs/user/quickstart.md) | first run, config path, signals |
| [Configuration reference](docs/user/configuration.md) | every key and object |
| [Themes and icons](docs/user/themes.md) | bundled themes, tint2conf, ASB |
| [CLI](docs/user/cli.md) | options, signals, debug switches |
| [Migration](docs/user/migration.md) | replace C tint2 without breaking the session |
| [Compatibility](docs/user/compatibility.md) | feature matrix and limits |
| [Troubleshooting](docs/user/troubleshooting.md) | panel, tray, icons, compositor |
| [Architecture](docs/dev/architecture.md) | crates, data flow, event loop |
| [Testing](docs/dev/testing.md) | cargo, Xephyr lab, visual matrix |
| [Plugin design](docs/dev/plugin-system.md) | the planned widget/plugin API |
| [Roadmap](docs/dev/roadmap.md) | 0.2 packaging, 0.3 plugins, 1.0 |

## Roadmap

- **0.1 (now):** tint2 17.0.2 compatibility, public repository and docs.
- **0.2:** packaging, Mabox integration tests, install/uninstall polish and
  broader distro coverage.
- **0.3:** out-of-process plugin protocol draft and one CLI reference plugin;
  no SDK yet.
- **0.4:** plugin widgets/actions, the SDK draft and reference examples.
- **0.5:** SDK stabilization, sandbox hardening, desktop polish and an editor
  decision.
- **1.0:** frozen plugin API, long-term compatibility and a documented
  deprecation policy.

The detailed plan is in [roadmap](docs/dev/roadmap.md).

## Contributing

Bug reports, theme compatibility reports, packaging help and code reviews are
welcome. Start with [CONTRIBUTING.md](CONTRIBUTING.md), run
`cargo test --workspace` and use the Xephyr lab for panel changes. Security
issues go through [SECURITY.md](SECURITY.md), not a public issue.

## License

GPL-2.0-only. tint2-rs is an independent rewrite, not the upstream tint2
project; see [NOTICE.md](NOTICE.md) for upstream attribution and asset
provenance.
