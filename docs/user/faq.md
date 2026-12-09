# Frequently asked questions

Short answers to the questions that come up before and after replacing tint2
with tint2-rs. Detailed pages are linked from each answer.

## Is this a fork of tint2?

No. tint2-rs is an independent Rust rewrite of the tint2 17.0.2 panel. The C
tree is the behavioral specification, and the rewrite reproduces its config
format, command line, window names and X11 integration, but it is not a fork
of the C source and is not the upstream tint2 project. The bundled themes,
the default icon and the behavior derive from tint2 17.0.2; attribution and
the GPL-2.0-only terms are in [NOTICE](../../NOTICE.md) and
[LICENSE](../../LICENSE).

The [compatibility page](compatibility.md) lists what matches and what is
intentionally different.

## Does it read my existing tint2 config?

Yes. The parser accepts all **186** tint2 17.0.2 keys and reads the same
`tint2rc` text, including backgrounds, gradients, task states, executors and
legacy activation keys. Point it at the file you already use:

```bash
tint2 --dump-config -c "$HOME/.config/tint2/tint2rc"
tint2 -c "$HOME/.config/tint2/tint2rc"
```

`--dump-config` parses without opening X11 and reports unknown keys or invalid
values on standard error. A normal run logs
`tint2: Loading config file: <path>` as its first line. The full key reference
is [configuration](configuration.md); the usual first run is the
[quick start](quickstart.md).

## Can I keep the distro tint2 installed?

Yes, and you should. The installer writes `~/.local/bin` by default (or
`/usr/local/bin` with `--system`), refuses `/usr/bin` and package-owned paths,
and never removes or overwrites the distro package. `/usr/bin/tint2` remains
the rollback binary. See [installation](install.md) and the
[migration guide](migration.md#7-rollback).

## Will Mabox adopt it officially?

Not at this time. tint2-rs 0.1.0 is **not** Mabox's default panel, and this
project makes no promise of official adoption. What exists is a designed and
documented integration: `mb-tint2-session` starts `tint2` from `PATH`,
`jgtint2-pipe` reads the config path from `pgrep -a tint2`, `killall -SIGUSR1
tint2` reloads, and the panel window is still named `tint2` so `tint2-send`
and the session scripts keep working. Users can opt in by installing to
`~/.local/bin`; see [Mabox integration](migration.md#6-mabox-integration).

## Does tint2conf work?

The distro `tint2conf` GTK editor still reads and writes tint2 configuration
text, so it can edit a file that tint2-rs runs, and it signals the running
panel to reload when it saves. tint2-rs does not ship a `tint2conf` binary and
does not port the editor. Use the distro binary as a separate process. The
Rust `--dump-config` output is a debug serializer, not a replacement; see
[themes](themes.md#tint2conf).

## Is Wayland supported?

No. tint2-rs is an X11 client and needs an X11 display with an EWMH window
manager. `sway` and other Wayland compositors are not supported, even through
XWayland: the panel relies on X11 struts, XEmbed tray selection, XSETTINGS and
root-window wallpaper. See [requirements](install.md#requirements).

## How do I get plugins?

Plugins are a **design proposal**, not a 0.1.0 feature. A protocol draft is
planned for 0.3, with widget snapshots, actions and the SDK later. The
proposal is an out-of-process plugin protocol with a stable widget interface,
so a plugin process crash or a malformed protocol frame does not take down the
panel. Pango markup parsing remains in-panel and is allowlisted; plugin icon
decoding is planned to move to an isolated helper. `network` is advisory
outside the full sandbox; `filesystem` only gates icon reads. There is no
plugin ABI or loader in this release. The planned scope is summarized in the
[roadmap](../../README.md#roadmap) and the compatibility matrix.

## Why is RSS ~80 MB when C tint2 is lower?

The measured figure is about **80 MB RSS** in a large session: two monitors,
two panels, four executors and two taskbars, with idle CPU at **0.222% of one
core** over 30 minutes (maximum sample 0.77%). RSS counts the mapped system
cairo, pango, imlib2 and librsvg libraries, the Rust runtime, and the decoded
icons and surfaces the panel keeps in memory. C tint2 uses the same system
toolkits, so the difference is mostly the runtime and retained image state,
not a leak.

It is not a leak indicator. If you need a budget for your own session, run
`scripts/soak.sh` and measure; the methodology and soak limits are in the
[performance section](../../README.md#performance). A slow upward drift over
days is worth a bug report with the bundle described in
[troubleshooting](troubleshooting.md#reporting-a-bug).

## Why does a rounded border look slightly different?

C draws through cairo-xlib and tint2-rs through cairo-xcb. A rounded rectangle
with a border rasterizes the same path, but edge pixels can differ by the
backend's antialias and rounding. The measured case is 106 differing pixels on
a 400x40 panel with radius 20 and a 4 px border, maximum per-pixel delta 30;
a standalone C program rendering the same path through the two backends shows
the same difference. Geometry, radius, gradients and fill-only corners match.
The recorded measurement is in [divergences](../dev/divergences.md).

## Why did an icon change?

tint2-rs discovers fallback icon themes in sorted name order, while C uses
file-system `readdir` order. When the requested theme does not provide an
icon, both fall back, but they can choose different files from different
themes. Pin the choice with an explicit theme:

```ini
launcher_icon_theme = Adwaita
launcher_icon_theme_override = 1
```

An absolute `Icon=` path in the desktop entry also pins one file. The lookup
order, theme inheritance and the default icon are described in
[themes](themes.md#icons) and in
[compatibility](compatibility.md#filesystem-lookup).

## How do I report a bug?

Use the bug report issue template in the project's
[issue tracker](https://github.com/pladombrowski/tint2-rs/issues) and include
the diagnostic bundle: tint2-rs version, distribution, window manager and
compositor versions, monitor layout, the config file (redact private paths and
commands), the full stderr log from a foreground run, and the output of
`tint2 --test` (or `--test-verbose`). The exact commands are in
[troubleshooting](troubleshooting.md#reporting-a-bug). Do not paste secrets,
session tokens or private file contents.

## How do I build a package?

tint2-rs 0.1.0 is source-built: `cargo build --workspace --release --locked`
and `scripts/install-tint2-rs.sh`, as described in
[installation](install.md). Distribution packaging is future work. Tagged
releases publish `tint2`/`tint2-send` tarballs and `SHA256SUMS` as described in
[releasing](../dev/releasing.md); packaging notes are in
[Mabox integration](../dev/mabox.md). If you are packaging for a distro, keep
the binary names `tint2` and `tint2-send`, the
`GPL-2.0-only` license and the bundled theme provenance from `NOTICE.md`.

## Can I use it with i3, sway or another window manager?

Use an **X11 EWMH** window manager. Openbox is the reference environment and
Mabox sessions are supported directly. Other X11 EWMH window managers should
work for struts, taskbar and tray, but i3 and friends are not part of the
tested matrix and carry no guarantee. Sway is a Wayland compositor, so it is
not supported at all. Test your WM on a private display first and check the
tray, autohide and struts; see [migration](migration.md#3-test-on-a-private-display).

## What is the license?

**GPL-2.0-only**. The rewrite is distributed under the same license as tint2
17.0.2 because the behavior, configuration format, bundled themes and default
icon derive from that GPL project. The full text is in
[LICENSE](../../LICENSE); attribution and asset provenance are in
[NOTICE](../../NOTICE.md). There is no permissive dual license.

## Where are the screenshots from?

They are generated in the project's private Xephyr lab with synthetic
`xmessage` windows, a generated wallpaper and a fixed screen size. No personal
desktop, real window titles or user files appear in them. The lab and the
visual matrix also produce the comparison images; the README links the current
showcase. Reproducing the lab is described in [migration](migration.md#3-test-on-a-private-display).

