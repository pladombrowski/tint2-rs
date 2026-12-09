# Migrating from tint2

tint2-rs keeps the executable name `tint2`, the `-c` config option and the
panel window name `tint2`, so it can replace a running C tint2 without a
config conversion. Move in this order: inspect, build, test privately, install
beside the package, switch, then keep the packaged binary for rollback.

> **Warning:** Do not run two panels on the same monitor; both reserve struts
> and steal the tray selection. Stop one before starting the other.

## 1. Inventory the current panel

Run these in the session where the panel is visible:

```bash
command -v tint2
pacman -Q tint2      # Arch / Mabox
dpkg -l tint2        # Debian / Ubuntu
rpm -q tint2         # Fedora
pgrep -a tint2
tint2 --version
```

`command -v tint2` prints the binary that would start now, usually
`/usr/bin/tint2`. The package query confirms which package owns it. `pgrep -a`
shows the running command line, including the `-c FILE` argument, so it tells
you the exact config path the current panel uses. If the panel was started
without `-c`, the config is the default `$XDG_CONFIG_HOME/tint2/tint2rc`, or
the first `$XDG_CONFIG_DIRS/tint2/tint2rc`.

Copy the config aside before changing anything:

```bash
cp "$HOME/.config/tint2/tint2rc" "$HOME/.config/tint2/tint2rc.before-tint2-rs"
```

Adjust the source path if `pgrep -a tint2` showed a different file.

## 2. Build and verify the Rust binary

From the repository clone:

```bash
cargo build --workspace --release --locked
target/release/tint2 --version
target/release/tint2 --test
```

Expected output:

```text
tint2 version 17.0.2 (tint2-rs 0.1.0)
tint2: all 34 tests succeeded.
```

`--test` and `--test-verbose` run the embedded checks without opening X11, so
they also work over SSH or in a build script. A failure prints details with
`--test-verbose`; the exit status stays 0 by C contract, so read the output
rather than checking `$?`. If the build fails, fix the missing development
package listed in [installation](install.md#requirements) before continuing.

## 3. Test on a private display

Do not experiment on `:0`. Start the repository's Xephyr lab, which runs its
own X server, Openbox and fixtures on a private display:

```bash
eval "$(./scripts/xephyr-lab.sh --display 99 | tail -n 1)"
```

The command prints and exports `DISPLAY=:99`. Then run the candidate config,
wait for the panel, capture the screen and stop that panel job:

```bash
target/release/tint2 -c "$HOME/.config/tint2/tint2rc" 2> tint2-lab.log &
sleep 2
import -window root panel-lab.png
kill %1
```

`import` is part of ImageMagick, which the lab script already needs. Read
`tint2-lab.log` for config warnings and compare `panel-lab.png` with your
current panel. Stop the lab with:

```bash
./scripts/stop-lab.sh --display 99
```

The lab refuses `:0` and refuses a display number that already has a socket or
lock. The same isolation applies to the X11-gated tests: point
`TINT2_TEST_DISPLAY` at the lab display, never at the live session.

```bash
TINT2_TEST_DISPLAY=:99 cargo test -p tint2-app --test systray_render
```

The test harness fails when `TINT2_TEST_DISPLAY` names the live display
instead of falling back. The panel started above runs only on `:99`; your live
`:0` session is not touched until step 5.

## 4. Install beside the package

The default install goes to `~/.local/bin` and leaves `/usr/bin/tint2`
untouched:

```bash
scripts/install-tint2-rs.sh
```

The installer does not build; it installs the release binaries created in
step 2, refuses package-owned paths and `/usr/bin`, and runs the installed
`--version` and `--test` itself. It prints both installed paths and warns when
`command -v tint2` still resolves elsewhere.

`~/.local/bin` must come before `/usr/bin` in `PATH`. Mabox already orders it
that way; on a stock Arch or Debian session add it explicitly:

```bash
export PATH="$HOME/.local/bin:$PATH"
hash -r
command -v tint2
```

The result must be `$HOME/.local/bin/tint2`, not `/usr/bin/tint2`. Add the
`export` line to your shell startup file if the session does not set it. If
you prefer a system-wide location, `scripts/install-tint2-rs.sh --system`
installs to `/usr/local/bin` through sudo and still refuses overwriting the
package binary.

Keep the distro package installed. It is the rollback binary and it continues
to own `/usr/bin/tint2`.

## 5. Switch the live session

Open a terminal on the live desktop and confirm the new binary wins:

```bash
command -v tint2
tint2 --version
```

Then stop the C panel and start the Rust panel with the same config in the
foreground:

```bash
pkill -TERM -x tint2
tint2 -c "$HOME/.config/tint2/tint2rc" 2> tint2.log
```

Use the path from step 1 if it differs. Running in the foreground keeps the
log in that terminal and leaves Ctrl+C as an immediate stop; the desktop is
without a panel only while the new one starts.

Leave the panel running in the first terminal and run these checks in a second
terminal; or start the panel with `&` and use `tail -f tint2.log`.

Check the first log line, the window properties and the geometry:

```bash
head -1 tint2.log
xprop -name tint2 WM_CLASS WM_NAME _NET_WM_WINDOW_TYPE _NET_WM_PID
xwininfo -root -tree | grep '"tint2"'
```

Expected values are `WM_CLASS = "tint2", "Tint2"`, `WM_NAME = "tint2"`,
`_NET_WM_WINDOW_TYPE_DOCK` and a `_NET_WM_PID` property. The log must contain
`tint2: Loading config file:` followed by the path you passed. The `xwininfo`
tree lists every panel window, so one per configured monitor can be checked
for the expected position and thickness.

Finally check the live widgets: tasks appear, the clock ticks, the tray icons
show and clicking a task activates its window. `tint2-send show` and
`tint2-send hide` should also work. If the panel exits immediately, fix the
config from the error or roll back in step 7; do not start a second panel next
to a broken one.

Once the foreground run looks right, start it the way the session normally
does (log out and back in, or start it in the background and keep the log).

## 6. Mabox integration

Mabox starts the panel through `mb-tint2-session`, which resolves `tint2` from
`PATH` and passes its `-c FILE`. Do not edit the session script: with
`~/.local/bin` first in `PATH`, the next login starts tint2-rs on the same
config. Confirm after logging in:

```bash
command -v tint2
pgrep -a tint2
```

The second line must show `tint2 -c ...` with the expected file, not
`/usr/bin/tint2`. Starting with an explicit `-c` also matters for
`jgtint2-pipe`/`mb-jgtint2-pipe`: those menus discover the config file from
`pgrep -a tint2`, and a panel started with no arguments does not put a path in
that output.

The rest of the Mabox tooling keeps working because the panel window keeps the
name `tint2`:

```bash
killall -SIGUSR1 tint2      # reload the config
tint2-send show             # show all panels
tint2-send hide             # hide all panels
tint2-send refresh-execp NAME
```

`SIGUSR1` rebuilds the panel from the same config path without replacing the
process. `tint2-send` finds windows whose `WM_NAME` is exactly `tint2`, which
is also what `jgtint2-pipe` and the Openbox session scripts expect. If a Mabox
menu still shows the old panel or the wrong config, check `pgrep -a tint2`
before editing the menu: the panel was probably started with a different
command line.

## 7. Rollback

Stop the Rust panel and start the packaged binary explicitly:

```bash
pkill -TERM -x tint2
/usr/bin/tint2 -c "$HOME/.config/tint2/tint2rc" &
```

Use the absolute path even if `command -v tint2` still points at
`~/.local/bin`; the package binary never moved. `/usr/bin/tint2 --version`
prints `tint2 version 17.0.2` without the `(tint2-rs 0.1.0)` suffix and
confirms the rollback binary is the C build; then check the panel process and
window separately with `pgrep -a tint2` or
`xwininfo -root -tree | grep '"tint2"'`. Exiting the Rust panel releases its
windows, struts and tray selection, so the C panel can take over cleanly.

If you also want to remove the user install:

```bash
rm -f "$HOME/.local/bin/tint2" "$HOME/.local/bin/tint2-send"
hash -r
```

The distro package remains installed throughout. Reinstalling it is only
needed if it was removed separately; see
[uninstall and rollback](install.md#uninstall--rollback).

## 8. Known differences to expect

- **Rounded borders** can differ by a few antialiased edge pixels because C
  draws through cairo-xlib and tint2-rs through cairo-xcb. The path, radius and
  geometry are the same; only edge coverage differs.
- **Fallback icon theme order** is sorted by name in tint2-rs and
  file-system order in C. A missing icon can therefore resolve to a different
  fallback theme's file. Set `launcher_icon_theme` explicitly and
  `launcher_icon_theme_override = 1` to pin it when XSETTINGS supplies a theme.
- **Xephyr multi-head labs** expose Xinerama heads without RandR output names
  or a primary. That is a lab limitation, not the panel's monitor support;
  `panel_monitor = all`, numeric indices and fallbacks still behave as
  documented.
- **Startup notification** is a minimal direct freedesktop sender. It sets
  `DESKTOP_STARTUP_ID`, sends `new` and `remove`, and expires pending IDs after
  30 seconds; C's libsn also synchronizes the event time and sends `completed`.
- **`tint2conf` is not ported.** The distro GTK editor works on the text file
  and can edit a tint2-rs config; tint2-rs does not ship or launch it.

The [compatibility page](compatibility.md) has the full feature matrix, and
[divergences](../dev/divergences.md) records each intentional difference with
its limits. If a difference is not listed there, it is a bug worth reporting
with the bundle described in [troubleshooting](troubleshooting.md).
