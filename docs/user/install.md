# Installing tint2-rs

tint2-rs is a source-built, drop-in replacement for tint2 17.0.2. It installs
the `tint2` panel and the `tint2-send` helper, reads the existing tint2
configuration, and can sit next to the distro package so the original binary
stays available for rollback. For the first run after installation, see the
[quick start](quickstart.md); for every switch and signal, see the
[command line](cli.md).

## Requirements

- An X11 session. **Wayland is not supported.**
- An EWMH-compliant window manager. Openbox is the reference environment, and
  Mabox Linux sessions are supported directly.
- Rust 1.97.1 or newer with `cargo`. The committed `rust-toolchain.toml` pins
  1.97.1, so rustup installs the right toolchain automatically.
- A C toolchain (`cc`) and `pkg-config` for the native libraries.
- cairo and pango.
- libxcb with the composite, damage, randr, xinerama, shape, render and shm
  extensions, plus the matching X11 render, xinerama, randr, damage and
  composite libraries.
- librsvg for SVG icons and imlib2 for C-compatible icon scaling.

The panel links these libraries at build time, so the matching `-dev`/`-devel`
packages are required even when the runtime libraries are already installed.

## Package dependencies

Install the packages for your distribution, then build as described below.

### Arch Linux / Mabox

```bash
sudo pacman -S --needed base-devel git rust libxcb xcb-util cairo pango \
  librsvg imlib2 libxrender libxinerama libxrandr libxdamage libxcomposite
```

The `rust` package provides `cargo`. Check `rustc --version`; if it is older
than 1.97.1, use the rustup commands under Debian / Ubuntu below.

### Debian / Ubuntu

```bash
sudo apt install build-essential pkg-config git libx11-dev libxcb1-dev \
  libxcb-composite0-dev libxcb-damage0-dev libxcb-randr0-dev \
  libxcb-xinerama0-dev libxcb-shape0-dev libxcb-render0-dev \
  libxcb-shm0-dev libxcb-util-dev libcairo2-dev libpango1.0-dev \
  librsvg2-dev libimlib2-dev libxrender-dev libxinerama-dev \
  libxrandr-dev libxdamage-dev libxcomposite-dev
```

Install Rust 1.97.1 or newer with rustup; the distro toolchain may be older.

```bash
curl --proto '=https' --tlsv1.2 -sSf https://sh.rustup.rs | sh -s -- -y
source "$HOME/.cargo/env"
rustup toolchain install 1.97.1
```

### Fedora

```bash
sudo dnf install git rust cargo gcc pkgconf-pkg-config libxcb-devel \
  xcb-util-devel cairo-devel pango-devel librsvg2-devel imlib2-devel \
  libXrender-devel libXinerama-devel libXrandr-devel libXdamage-devel \
  libXcomposite-devel
```

If the packaged `rustc` is older than 1.97.1, run the rustup commands from
the Debian / Ubuntu section. Put `~/.cargo/bin` before `/usr/bin` in `PATH` so
the rustup toolchain wins over the packaged one.

## Build

Clone the public repository and build the workspace with the locked dependency
set:

```bash
git clone https://github.com/pladombrowski/tint2-rs.git
cd tint2-rs
cargo build --workspace --release --locked
```

The build produces the two installed binaries under `target/release/`:

- `tint2` — the panel itself.
- `tint2-send` — the helper that shows, hides or refreshes a running panel.

The workspace also builds the test fixture binaries (`xclient`, `tray_client`,
`xdnd_source`, `sn_consumer`); they are not installed.

The release profile uses thin LTO, one codegen unit, `panic = "abort"` and
stripped debug info, so the binaries are optimized for size and startup.
`--locked` makes the build use the committed `Cargo.lock`; drop it only when
you intend to update dependencies.

## Install

The installer does not build, so create the release binaries first. From the
repository root, install both binaries into `~/.local/bin`:

```bash
scripts/install-tint2-rs.sh
```

Or install into `/usr/local/bin` through sudo:

```bash
scripts/install-tint2-rs.sh --system
```

The installer refuses `/usr/bin`, `/bin` and any file owned by a package
manager, stages each binary as `<name>.new` in the destination directory,
sets mode `0755` and atomically renames it over the target. It then runs the
installed `tint2 --version` and `tint2 --test`, prints both installed paths
with their `sha256sum`s, and warns when `command -v tint2` resolves to a
different binary.

### Arch Linux / Mabox package recipe

The repository contains an Arch/AUR-ready recipe under `packaging/aur/`. It
builds the tagged release archive (`v$pkgver`) rather than the local working
tree and installs `/usr/bin/tint2`, `/usr/bin/tint2-send`,
`/etc/xdg/tint2/tint2rc`, the bundled themes, the default icon, the license
and the documentation as a real package. From a checkout:

```bash
cd packaging/aur
makepkg -si
```

The package declares `provides=('tint2')` and conflicts with `tint2`,
`tint2-git` and `tint2-svn`. It does not set `replaces`, so the package swap
is explicit. The recipe being in the repository does not mean it is already
published in the AUR or accepted by Mabox Linux.

The Arch `tint2` package also owns `/usr/bin/tint2conf`, the GTK theme editor.
Because the packages conflict, installing `tint2-rs` removes `tint2conf`; the
package's post-install message says so. Keep the distro package cached or use
`tint2conf` before switching if you need the editor.

Package rollback stops the Rust panel, restores the C panel and `tint2conf`
without touching configuration files, and restarts the panel:

```bash
pkill -TERM -x tint2
sudo pacman -R tint2-rs
sudo pacman -S tint2
mb-tint2-session &
```

Logging out and back in restarts the session panel if `mb-tint2-session` is
not available or you prefer a clean session.

## Verify the install

These checks cover the user installer (`scripts/install-tint2-rs.sh`, which
installs to `~/.local/bin`, or `/usr/local/bin` with `--system`):

```bash
command -v tint2
tint2 --version
tint2 --test
```

For the user installer, `command -v tint2` must print the selected install
path (`~/.local/bin/tint2` for the default install, `/usr/local/bin/tint2` for
`--system`). For the Arch package recipe, `command -v tint2` prints
`/usr/bin/tint2`; the version and test output are the same. The other commands
print:

```text
tint2 version 17.0.2 (tint2-rs 0.1.0)
tint2: all 34 tests succeeded.
```

`--test` runs the embedded checks without opening X11, so it works over SSH
and in a build script.

For the user installer, PATH order decides which panel starts. Mabox already
puts `~/.local/bin` ahead of `/usr/bin`. A stock Arch or Debian session may
not, so run this in the current shell:

```bash
export PATH="$HOME/.local/bin:$PATH"
hash -r
```

Add the same `export` to your shell startup file (for example `~/.bashrc` or
`~/.profile`) to keep it after the next login. If `command -v tint2` still
prints `/usr/bin/tint2` after a user install, the distro package wins and you
are running the C panel, not tint2-rs. A package install from the Arch recipe
owns `/usr/bin/tint2`, so that path is expected there.

## Start at login

Choose one mechanism. Running more than one starts more than one panel.

### Openbox

Add the panel to `~/.config/openbox/autostart`:

```bash
mkdir -p "$HOME/.config/openbox"
echo 'tint2 -c "$HOME/.config/tint2/tint2rc" &' >> "$HOME/.config/openbox/autostart"
```

Remove or comment out any earlier `tint2` line in the same file. The trailing
`&` is required: the panel runs in the foreground and Openbox would otherwise
block on it. If you use `XDG_CONFIG_HOME`, point `-c` at
`$XDG_CONFIG_HOME/tint2/tint2rc` instead.

### Mabox

Mabox starts the panel through `mb-tint2-session`. That session resolves
`tint2` from `PATH`, so a user install in `~/.local/bin` is enough: log out and
back in, then confirm with `command -v tint2`. Do not add a second tint2 line
to the Openbox autostart when the Mabox session already starts the panel.

### systemd user service (optional)

Use this only when neither Openbox autostart nor `mb-tint2-session` starts the
panel.

```bash
mkdir -p "$HOME/.config/systemd/user"
cat > "$HOME/.config/systemd/user/tint2.service" <<'EOF'
[Unit]
Description=tint2-rs panel
After=graphical-session.target

[Service]
Type=simple
ExecStart=%h/.local/bin/tint2 -c %h/.config/tint2/tint2rc
Restart=on-failure
RestartSec=2

[Install]
WantedBy=graphical-session.target
EOF
systemctl --user daemon-reload
systemctl --user enable --now tint2.service
```

For a `--system` install, use this full line instead:
`ExecStart=/usr/local/bin/tint2 -c %h/.config/tint2/tint2rc`
Follow the log with `journalctl --user -u tint2.service -b -f`. The unit
assumes the session reaches `graphical-session.target`; if your Openbox
session does not, use the autostart method instead.

## Replace the distro panel safely

The user installer keeps the packaged panel installed. `/usr/bin/tint2`
remains the rollback binary and the installer never touches it. The Arch
package recipe is different: it conflicts with and removes the distro `tint2`
package. Roll a package install back with the commands in
[Arch Linux / Mabox package recipe](#arch-linux--mabox-package-recipe).

Test the same configuration on a private Xephyr display before changing the
live session. Install `xorg-server-xephyr` on Arch or `xserver-xephyr` on
Debian/Ubuntu, and make sure `openbox` is available:

```bash
Xephyr :9 -screen 1280x800 -ac &
xephyr_pid=$!
DISPLAY=:9 openbox &
openbox_pid=$!
DISPLAY=:9 tint2 -c "$HOME/.config/tint2/tint2rc"
kill "$openbox_pid" "$xephyr_pid"
```

The panel runs in the foreground and logs to that terminal. Press Ctrl+C to
stop it; the `kill` line then closes the test window manager and display. Pick
another display number if `:9` is busy. `--system` users can substitute
`/usr/local/bin/tint2` if that directory is not in PATH.

To switch the live session, make sure `~/.local/bin` precedes `/usr/bin` in
the environment that starts the panel, then restart the panel (log out and
back in, or stop the old process and start the new one). Killing tint2
removes the panel until the replacement starts, so run the commands from a
terminal and be ready to start `/usr/bin/tint2` if the new panel fails:

```bash
pkill -TERM -x tint2
tint2 -c "$HOME/.config/tint2/tint2rc" &
```

## Uninstall / rollback

Remove the user install and refresh the shell's command cache:

```bash
rm -f "$HOME/.local/bin/tint2" "$HOME/.local/bin/tint2-send"
hash -r
```

For a `--system` install:

```bash
sudo rm -f /usr/local/bin/tint2 /usr/local/bin/tint2-send
hash -r
```

Then check which binary remains and confirm that the distro package is
intact:

```bash
command -v tint2
tint2 --version
pacman -Q tint2       # Arch / Mabox
dpkg -l tint2         # Debian / Ubuntu
rpm -q tint2          # Fedora
```

The C panel reports `tint2 version 17.0.2` without the `(tint2-rs 0.1.0)`
suffix. If no `tint2` remains, reinstall the distro package with
`sudo pacman -S tint2`, `sudo apt install --reinstall tint2` or
`sudo dnf reinstall tint2`. Starting `/usr/bin/tint2` explicitly is the
immediate rollback for a running session.

## Troubleshooting installs

**The compiler cannot find an X11 or XCB header.** A development package is
missing, for example `libxcb1-dev` and the extension packages on Debian,
`libxcb` on Arch or `libxcb-devel` on Fedora. Install the full package list
above instead of adding single libraries one at a time.

**`pkg-config` cannot find a library.** The matching development package is
missing. Recheck the package list for your distribution; the error names the
library, for example `cairo`, `pangocairo`, `xcb`, `rsvg-2` or `Imlib2`.

**`pkg-config` itself is not installed.** Arch: `base-devel`; Debian:
`pkg-config`; Fedora: `pkgconf-pkg-config`.

**`rustc` is older than 1.97.1.** Check with `rustc --version`. Install
rustup with the commands above and make sure `~/.cargo/bin` precedes
`/usr/bin` in `PATH`; `rustup show` inside the clone must report 1.97.1.

**The build cannot find `-lImlib2`.** Install the Imlib2 development package:
`imlib2` on Arch, `libimlib2-dev` on Debian, `imlib2-devel` on Fedora. Keep
the default `imlib2` feature for C-compatible icon scaling; disabling it
falls back to a different resampler and pixels will not match.

**`tint2: command not found` or the wrong version appears after a user
install.** The install succeeded but `PATH` still resolves the distro package.
Run `command -v tint2`, then fix `PATH` as described under
[Verify the install](#verify-the-install). An Arch package install owns
`/usr/bin/tint2`; if it is missing there, check that the package is installed
instead of changing `PATH`.

**The installer refuses a path.** It never writes `/usr/bin`, `/bin` or
package-owned files. Use the default `~/.local/bin` install or `--system` for
`/usr/local/bin`; remove the package first only if you really intend to
replace it.

**`install-tint2-rs.sh` says the release binary is missing.** Build first
with `cargo build --workspace --release --locked`; the installer installs
existing files and never compiles.

**`cannot connect to X11`.** Start the panel from a session with a valid
`DISPLAY`, not from a bare TTY. `tint2 --test`, `--dump-config`,
`--dump-image-data`, `-h` and `-v` also run without X11.

For panel, tray, icon and compositor problems after a successful install, see
[troubleshooting](troubleshooting.md).

## Next steps

- [Quick start](quickstart.md) — first run, config path, reload signals.
- [Command line](cli.md) — options, hidden dumps, environment switches.
- [Troubleshooting](troubleshooting.md) — runtime problems.
