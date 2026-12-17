# Mabox integration

Mabox Linux is an Arch-based Openbox distribution that starts a tint2 panel
from its session scripts and exposes tint2 actions in its menus. tint2-rs keeps
the binary names, window identity, config path, signals and helper commands
those scripts rely on, so a user can opt in by putting the Rust binary first in
`PATH`.

> **Status: no official adoption.** tint2-rs 0.1.0 is not Mabox's default
> panel, and this project does not claim that Mabox endorses or ships it. This
> page records the integration points, the compatibility checklist, the
> packaging proposal and the VM tests needed before a default proposal is
> worth reviewing. The decision belongs to the Mabox maintainers.

## What Mabox expects

The Mabox session and menu tooling makes these assumptions:

- **`mb-tint2-session` starts the panel.** It resolves `tint2` from `PATH` and
  runs `tint2 -c FILE`, where `FILE` is the session's tint2 config. It does
  not use an absolute `/usr/bin/tint2` path.
- **`jgtint2-pipe` discovers the config.** The menu pipe reads the running
  command line with `pgrep -a tint2` and extracts the `-c FILE` argument. A
  panel started without `-c` leaves the menu with no path to edit.
- **`killall -SIGUSR1 tint2` reloads.** The session's "reload panel" action
  sends `SIGUSR1` to every process named `tint2`.
- **`tint2-send` is used by menus.** Menu entries call `tint2-send show`,
  `tint2-send hide` and `tint2-send refresh-execp NAME`.
- **The panel window is named `tint2`.** Scripts and `tint2-send` find the
  panel by its exact window name, not by process id. The class is `tint2` /
  `Tint2`, matching C tint2.

tint2-rs preserves all five: the binary target and process name are `tint2`,
the helper is `tint2-send`, the window name is `tint2`, the class is
`tint2`/`Tint2`, and `SIGUSR1` rebuilds the panel in place without changing
the PID.

## Compatibility checklist

| Integration point | What Mabox does | tint2-rs behavior | Status |
|---|---|---|---|
| Binary names | `tint2`, `tint2-send` from `PATH` | Same target names and argv | Yes |
| Panel window name | Finds `WM_NAME` exactly `tint2` | Sets `WM_NAME` to `tint2` | Yes |
| Panel class | Reads `WM_CLASS` | Sets `tint2` / `Tint2` | Yes |
| Config path | Starts `tint2 -c FILE` | Accepts `-c FILE`; default XDG search when omitted | Yes |
| Reload | `killall -SIGUSR1 tint2` | Rebuilds the session with the same PID | Yes |
| Exit | `SIGTERM`/`SIGINT`/`SIGHUP` | Clean exit, releases struts and tray | Yes |
| Re-exec | `SIGUSR2` | Re-executes the original argv with the same PID | Yes |
| Show/hide | `tint2-send show` / `hide` | Same EWMH messages, all panels | Yes |
| Executor refresh | `tint2-send refresh-execp NAME` | Same validation and message | Yes |
| `tint2conf` | Distro GTK editor edits the file and signals reload | Config format and reload are compatible; tint2-rs does not ship an editor | Yes, as a separate distro tool |
| Startup notification | Launches children with `DESKTOP_STARTUP_ID` | Minimal `new`/`remove` sender; no libsn event-time sync or `completed` | Partial, documented |
| System tray | XEmbed tray with optional `snixembed` | XEmbed and `snixembed` supported | Yes |
| Autostart | Openbox autostart or `mb-tint2-session` | Same foreground process; do not start two panels | Yes |

The startup-notification difference is intentional: tint2-rs sends
`_NET_STARTUP_INFO_BEGIN`/`_NET_STARTUP_INFO`, sets `DESKTOP_STARTUP_ID` and
removes the pending id on window map, child exit or a 30-second timeout. C's
libsn additionally synchronizes the event time and sends `completed`; the
visible difference is a shorter spinner in some launchers. The full record is
in [divergences](divergences.md).

Do not set `panel_window_name` to anything other than the default `tint2`.
Mabox menus and `tint2-send` search for the exact window name; renaming the
panel is supported by tint2-rs but breaks the Mabox integration until the
scripts are changed to match.

The `tint2conf` row needs care when packaging. On many distributions the
`tint2` package owns both the panel and `tint2conf`; a tint2-rs package that
conflicts with `tint2` can remove the editor. The package must either depend on
a split `tint2conf` package where one exists, ship the C editor as a
subpackage, or document that users must install the distro `tint2` package for
the editor. Do not silently remove `tint2conf` as a side effect.

## Packaging proposal

The package is named `tint2-rs` and installs the Rust panel under the
compatibility names. It must be a real package, not the user installer:

```bash
pkgname=tint2-rs
provides=('tint2')
conflicts=('tint2')
# Only with distribution approval:
# replaces=('tint2')
```

The maintained recipe lives in `packaging/aur/`. It sets
`provides=('tint2')`, conflicts with `tint2`, `tint2-git` and `tint2-svn`,
leaves `replaces` unset, and prints the `tint2conf` removal and rollback in
its install message. `scripts/check-aur.sh` validates the recipe and
`packaging/aur/README.md` describes publication and release updates. The
clean-VM matrix must pass before the package is published or proposed to the
Mabox maintainers; this page remains a non-adoption status page until then.

Rules:

- **`provides=("tint2")`** tells the package manager that a tint2-compatible
  panel is present. Versioned provides are not required for the session
  scripts, which only look at the command name.
- **`conflicts=("tint2")`** prevents two packages from owning
  `/usr/bin/tint2` and `/usr/bin/tint2-send` and prevents two panels from
  racing for struts and the tray selection.
- **`replaces=("tint2")`** is only for a distribution-approved migration where
  `pacman -Syu` should remove the C package in the same transaction. It is not
  a compatibility claim and must not be added unilaterally.
- Install `/usr/bin/tint2` and `/usr/bin/tint2-send` from the release build,
  plus the themes, default icon, license, notice and documentation. Do not
  install into `~/.local/bin` from a package.
- The user installer `scripts/install-tint2-rs.sh` writes `~/.local/bin` (or
  `/usr/local/bin` with `--system`) and refuses package-owned paths. A package
  and the user installer must never own the same file.
- Removing the C package removes the rollback binary. Keep the pacman cache or
  a copy of the C package until the new panel has survived a full session and
  logout/login cycle.
- If `replaces` is not approved, document that the user must remove `tint2`
  explicitly before installing `tint2-rs`, and that the two cannot coexist.

## Test matrix on a Mabox VM

Run the matrix on a clean Mabox VM with the distribution image and the package
under test. Keep the VM snapshot before the upgrade so rollback is testable.

| Case | Steps | Expected evidence |
|---|---|---|
| Clean login | Log in to Openbox; run `command -v tint2`, `pgrep -a tint2`, `xwininfo -root -tree \| grep '"tint2"'` | `/usr/bin/tint2`; one process with the expected `-c FILE`; one window named `tint2` |
| Autostart | Log out and back in with no manual command | Exactly one panel; no duplicate process or second strut; session log has no tint2 error |
| Panel show/hide | `tint2-send hide`, then `tint2-send show` | All panels hide and return; windows and struts are recreated |
| Menu pipe | Open the Mabox tint2 menu entry; run `jgtint2-pipe` if available | The menu opens the config path reported by `pgrep -a tint2`; no "no config" error |
| Reload | Edit a visible option; `killall -SIGUSR1 tint2` | Same PID, config re-read, panel geometry updates |
| Executor refresh | `tint2-send refresh-execp NAME` on a configured executor | Command runs; output updates; exit status 0 |
| Logout/login | Log out, log in, repeat clean login | One panel, same config path, no orphan processes |
| Upgrade | Replace the C package with `tint2-rs` in one transaction or in the documented order | Panel starts, `pacman -Q tint2-rs` is installed, `tint2 --version` reports the Rust build |
| Rollback | Remove `tint2-rs`, reinstall `tint2` | `/usr/bin/tint2` is the C build, panel starts, config files are unchanged |

Attach the VM image name, the package versions, the panel config and the
`--test` output to the compatibility report. A case that only passes with a
manual workaround is a documentation item, not a pass.

## Adoption steps

1. **Publish an AUR package.** The AUR package is the lowest-risk distribution
   channel: it can carry `provides`/`conflicts`, a documented rollback and the
   `tint2conf` caveat without changing a default.
2. **Open a Mabox repository proposal.** Link the package, the VM matrix, the
   visual matrix, the intentional divergences and the rollback procedure.
3. **File the evidence issue.** Include the exact Mabox image, session script
   versions, config, package versions, `--test` output and the VM results.
   Screenshots help, but the window name, process command line and `tint2-send`
   results are the reviewable evidence.
4. **Wait for maintainer review.** Answer questions about `tint2conf`,
   startup notification and the package conflict. Do not ask for default
   status before the package has been available for a release cycle.
5. **Default only after a release cycle.** A default requires a stable
   tint2-rs release, a clean VM matrix on the current Mabox image, a public
   compatibility report and maintainer approval. The project does not
   announce adoption on Mabox's behalf.

## Rollback

Package rollback:

```bash
# Stop the Rust panel; one panel per monitor.
pkill -TERM -x tint2

# Remove the Rust package and reinstall the C package.
sudo pacman -R tint2-rs
sudo pacman -S tint2

# Verify the rollback binary and start the session panel.
/usr/bin/tint2 --version          # tint2 version 17.0.2
mb-tint2-session &
```

If the package used `replaces` and the C package is no longer in the cache,
reinstall it from the distribution repository or the saved package file.
Configuration files are not owned by tint2-rs and are never rewritten by the
package or the user installer, so `~/.config/tint2/tint2rc` and any
`-c FILE` path remain valid.

User-install rollback, when the distro `tint2` package was kept:

```bash
pkill -TERM -x tint2
rm -f "$HOME/.local/bin/tint2" "$HOME/.local/bin/tint2-send"
hash -r
/usr/bin/tint2 -c "$HOME/.config/tint2/tint2rc" &
```

Confirm `command -v tint2` now resolves to `/usr/bin/tint2` and that
`pgrep -a tint2` shows the expected `-c FILE`. The C binary has no
`(tint2-rs 0.1.0)` suffix in `--version`, which distinguishes it from a
leftover Rust binary.

The integration checklist and the VM matrix are the acceptance evidence for a
Mabox package. The full record of intentional differences is in
[divergences](divergences.md), and the packaging milestones are in
[roadmap](roadmap.md).
