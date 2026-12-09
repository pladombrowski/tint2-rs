# Roadmap

tint2-rs is developed against exit criteria, not dates. A milestone is done
when its tests, documentation and release artifact exist and are linked from
this page; the order can change when a packaging or compatibility problem
needs attention first. Version numbers describe compatibility promises, not
marketing stages.

## 0.1 — Compatibility and public launch

The current release: a from-scratch Rust implementation of tint2 17.0.2 for
X11, with the existing config format, the `tint2` and `tint2-send` binary
names and the public documentation set.

Scope:

- All panel items, config keys, EWMH integration, tray protocols, XDND,
  XSETTINGS, startup notification, thumbnails and signals described in the
  user documentation.
- The seven-crate workspace, the X11 test lab, the C-vs-Rust visual matrix and
  the soak tool.
- Public repository hygiene: license, notices, contributing, security policy,
  CI, release workflow and the documentation index.

Exit criteria:

- `cargo build --workspace --release --locked` and
  `cargo test --workspace --locked` pass on Rust 1.97.1.
- `tint2 --test` reports all 34 embedded checks as successful.
- The visual matrix records 101 cases with 0 `FAIL`; every `DIVERGENCE` row is
  explained in [divergences](divergences.md).
- The docs link check passes and no public page contains a private path,
  private plan reference or personal identifier; the historical task labels in
  [divergences](divergences.md) carry the documented traceability note.
- A tag-triggered release publishes a source tarball and `SHA256SUMS`, and the
  built binary reports `tint2 version 17.0.2 (tint2-rs 0.1.0)`.

Evidence: the [test matrix](matrix.md), [visual matrix](visual-matrix.md),
[testing](testing.md) and [divergences](divergences.md) pages, the CI run for
the release tag, and the release artifact with its checksum file.

## 0.2 — Adoption

Make tint2-rs boring to install and easy to remove on the distributions that
ship tint2 today, with a package path and a documented source-build fallback.

Scope:

- An AUR package and an Arch/Mabox package recipe with `provides`,
  `conflicts` and a documented rollback.
- A Debian/Ubuntu and a Fedora/RPM packaging guide, including the exact file
  list and the `tint2conf` split.
- Mabox integration tests on a VM, following [mabox](mabox.md).
- Install/uninstall polish: prefix handling, `--system`, no package-owned
  paths, clean `PATH` precedence and a complete uninstall.
- A crash-reporting guide: logs, debug switches, backtrace build flags and the
  information a bug report must include.
- A 24-hour soak run, in CI where a display is available and manually
  otherwise, using [performance](performance.md) as the budget.

Exit criteria:

- The AUR package installs with `makepkg -si` (or an AUR helper) and provides
  a working panel; removing it and reinstalling the distro `tint2` package
  restores the C panel without touching configuration files. If a repository
  package is published later, `pacman -S tint2-rs` is the equivalent command.
- The Debian/RPM guide produces a package whose file list is exactly
  `/usr/bin/tint2`, `/usr/bin/tint2-send`, the theme and icon data, the
  license/notice files and the documentation.
- The full Mabox VM matrix in [mabox](mabox.md) passes on a clean install and
  after an upgrade.
- A 24-hour soak finishes `PASS` with no RSS growth over 10%, no five
  consecutive CPU samples over 1%, no panic or X Error line, and no PID or
  panel-window loss.
- The uninstaller leaves no file outside the documented prefix and no
  running process.

Evidence: package artifacts, the VM test report, the soak CSV and summary, and
the install/uninstall transcript in the release notes.

## 0.3 — Plugin protocol

Ship the first out-of-process plugin host: the transport, the `X` panel item,
the protocol draft and one reference plugin. The design is in
[plugin-system](plugin-system.md); 0.1.0 and 0.2 ship no plugin host, and 0.3
ships no SDK.

Scope:

- Newline-delimited JSON-RPC 2.0 over a socketpair, one process per
  `(plugin, panel)` pair, process-group/cgroup containment, handshake and
  request timeouts, the restart/backoff state machine and the inbound
  frame/byte budget with error-flood handling.
- `plugin.toml` manifest parsing, XDG discovery, ownership checks and the
  configuration object keys.
- A text-only widget snapshot, panel layout integration and a reference
  `tint2-plugin-clock` written as a small standalone binary.
- Protocol tests for every method implemented in 0.3 (`initialize`, `render`,
  `on_click`, `shutdown`, `tick`, `theme_changed`, `config_changed`),
  malformed frames, oversized frames, timeouts and crash loops. `on_event`,
  `task_event`, icons, progress and actions are 0.4.

Exit criteria:

- A plugin can be added to a panel with `plugin = new` and `X` in
  `panel_items`, survive a kill, restart with the documented backoff and stop
  after a crash loop.
- Invalid JSON, an oversized frame, an unknown method, a stale generation and
  a rate-limited render each produce the documented error or restart without
  taking down the panel.
- The reference plugin passes an X11 integration test in the Xephyr lab.
- The protocol is marked draft in the docs; no stable API or SDK promise is
  made.

Evidence: protocol unit/integration tests, the reference plugin and its demo
config, and the updated [plugin-system](plugin-system.md) page.

## 0.4 — Plugin widgets and tooling

Turn the text-only protocol into the full widget surface and publish the SDK
draft: icons, progress, actions, theme integration, the icon-transfer decision
and reference examples.

Scope:

- Icon and progress snapshots, all five mouse actions, the `exec` and `panel`
  action kinds, and host-enforced capability checks: `exec`, `tasks`, icon
  `filesystem`, and action-only `x11`/`session_bus`/`wayland`. `network` stays
  advisory outside the full sandbox.
- Headless `exec` actions with an explicit no-GUI environment, host `open-uri`
  for GUI launch, host `notify`, and no raw X11/DBus/Wayland action sockets.
  Actions inherit the instance sandbox and never the panel environment or
  `TINT2_*`.
- Markup allowlisting and the per-instance icon decode budget (file/pixel/CPU
  caps, bounded cache, plugin-root/approved roots, single-fd `fstat` open,
  out-of-process decode requirement).
- Theme and config notifications, `on_event`/`task_event`, icon-theme changes
  and font/foreground updates for plugin widgets.
- The icon-transfer decision from the open questions in
  [plugin-system](plugin-system.md): absolute path, inline PNG bytes or both.
- The `tint2-plugin-sdk` draft with typed messages and a `run()` loop, plus
  the `clock-plugin` and `status-plugin` examples and the `fd-audit` test
  plugin.
- Reload-class, generation-reset, fd-inheritance, action-sandbox, stale-action,
  resource-limit, inbound-burst, icon-budget, markup, bind-canonicalization,
  data-quota, action-stress, isolation-conflict and decoder-helper tests: hot
  reload vs restart, initialize resetting generation to 0, only fds 0–3
  visible, the headless action env, stale clicks after revocation, fork/memory
  bombs, the 100,000-request burst, icon caps, `<img>`/huge-size markup
  rejection, `share -> $HOME` and `plugin-data/<name> -> $HOME` symlink
  rejection, the 32 MiB/1000-inode fill, 100 action starts, conflicting or
  unknown isolation values, and the decoder helper's no-network/no-plugin-root
  isolation. `plugin_sandbox = 1` fails closed without bwrap/cgroup and keeps
  `~/plugin` from reading `~/.ssh`.
- An optional WASM/WASI experiment with a written go/no-go decision; it is
  not required for the milestone.

Exit criteria:

- A plugin can render an icon, a progress bar and every action kind, and a
  theme change updates it without restarting the panel.
- A malformed snapshot, an icon outside the approved roots/budget, an icon
  without the `filesystem` capability, a disallowed markup tag, or an `exec`
  action without `exec` is rejected atomically and logged.
- The icon-transfer decision is documented with limits and test evidence, and
  plugin icon decode has a per-instance budget.
- Both SDK examples build against the draft crate, and the reload,
  generation, fd-audit, inbound-burst, icon-budget, markup and sandbox tests
  pass. A headless `exec` action works with no display and cannot reach X11,
  Wayland, DBus, the network or `$HOME`; an `open-uri` action opens a GUI app
  through the host.
- A stale-widget test revokes a capability, restarts the instance and
  confirms the old coordinates execute nothing.
- The optional WASM experiment ends with a documented decision, even if the
  decision is "do not pursue".

Evidence: widget/action integration tests, the SDK draft and its examples, the
updated schema and [plugin-system](plugin-system.md), and the WASM decision
note in the release notes.

## 0.5 — SDK stabilization and desktop polish

Stabilize the plugin SDK and close the gaps that keep tint2-rs from feeling
finished on a multi-monitor, localized desktop: an editor story, multi-monitor
behavior, accessibility and translations.

Scope:

- SDK stabilization: freeze the draft Rust API, make the `clock-plugin` and
  `status-plugin` examples build against the release candidate, and verify the
  reload, generation, fd-audit, action-sandbox, resource-limit and stale-action
  suites.
- Evaluate a `tint2conf` alternative: keep the distro GTK editor, build a
  small native editor, or drop the editor path with a documented workflow.
- Multi-monitor UX: panel placement, per-monitor scale, `panel_monitor = all`,
  mixed-DPI behavior and the strut/autohide interaction.
- Accessibility: font scaling independent of DPI, high-contrast theme
  support, keyboard focus visibility for panel items and a documented
  screen-reader limitation (the panel is an X11 dock, not an AT-SPI
  application).
- Translations: extract user-facing strings, add a gettext catalog and ship
  at least one non-English translation built in CI.

Exit criteria:

- Both SDK examples build against the release-candidate crate, and the sandbox
  suite passes with `bwrap` + cgroup v2. `plugin_sandbox = 1` fails closed
  without `bwrap` or cgroup limits, a `setsid` helper is contained, and the
  fork/memory-bomb tests keep the panel responsive.
- The editor decision is written down with a recommendation and a migration
  path for existing `tint2conf` users.
- The multi-monitor test matrix covers one, two and mixed-DPI heads and
  passes in the Xephyr lab plus one real desktop.
- A user can set a larger panel font without changing DPI, and the
  high-contrast theme meets the documented contrast target for text and
  icons.
- The translation catalog builds, one locale is rendered in a screenshot
  test, and missing strings fall back to English.

Evidence: the release-candidate SDK and example build logs, the sandbox suite
results, the editor decision record, the expanded multi-monitor matrix, an
accessibility checklist with screenshots, and the translation catalog in the
release artifact.

## 1.0 — Stable

Freeze the plugin API and make the compatibility and packaging promises that a
distribution needs before adopting a panel as a default.

Scope:

- Freeze plugin API v1 and the widget schema; publish the deprecation policy
  and the compatibility matrix.
- Packager support: stable file lists, `provides`/`conflicts`/`replaces`
  guidance, upgrade and rollback notes, and release artifacts with checksums.
- Long-term compatibility: a documented policy for config keys, CLI output,
  `tint2-send` and the panel window name.
- A Mabox default proposal, prepared only after a full release cycle of
  real-world use.

Exit criteria:

- API v1 is frozen and the 1.0 compatibility suite passes; two independent
  plugins declare `api = "1"` and pass it.
- The deprecation policy in [plugin-system](plugin-system.md) is published
  and has been applied to at least one deprecation.
- At least two distributions ship a tint2-rs package with the documented file
  list, or the packaging guide is verified against their build systems.
- A release candidate passes a 24-hour soak and the full visual matrix.
- The Mabox proposal is public, includes the compatibility report and the
  rollback procedure, and has been reviewed by Mabox maintainers. Submission
  is not adoption.

Evidence: the frozen schema, the compatibility suite results, the package
artifacts and file lists, the 24-hour soak, the visual matrix, and the public
Mabox issue/proposal with maintainer review.

Post-release note: 1.1's exit criterion is that the frozen v1 schema and the
1.0 plugins pass the compatibility suite unchanged. That check runs after 1.0
and does not gate the 1.0 release.

## Explicitly out of scope

- **Wayland compositor protocols.** tint2-rs is an X11 client and depends on
  EWMH, struts, XEmbed, XSETTINGS and root-window wallpaper. XWayland does not
  provide those semantics reliably. A Wayland panel would be a separate
  project, not a port of this one.
- **Windows and macOS.** The panel is built on XCB, cairo-xcb, Xft/XSETTINGS
  and X11 window management. There is no planned port to a non-X11 desktop.
- **A full IDE or a general application framework.** The plugin API is a
  widget protocol, not a UI toolkit. There is no in-tree code editor,
  debugger UI or general-purpose widget library.
- **An in-process plugin ABI.** No `cdylib` loading, no Rust `dyn Trait`
  registry and no shared allocator. The process boundary is a design
  constraint, not a temporary limitation.

## How Mabox adoption happens

Mabox is an Arch-based Openbox distribution whose session scripts already
expect a tint2-compatible panel. Adoption is a packaging decision by the Mabox
maintainers, not a claim this project can make.

1. **Package in the Mabox repositories.** The package installs
   `/usr/bin/tint2` and `/usr/bin/tint2-send` from the tint2-rs build, plus
   themes, the default icon and the license/notice files. It declares
   `provides=("tint2")`, `conflicts=("tint2")` and, only if the distribution
   agrees, `replaces=("tint2")` so an upgrade replaces the C package cleanly.
   The user installer never writes `/usr/bin`; only a package does.
2. **Keep the session scripts unchanged.** `mb-tint2-session` starts
   `tint2 -c FILE` from `PATH`, `jgtint2-pipe` finds the config with
   `pgrep -a tint2`, `killall -SIGUSR1 tint2` reloads, and menus call
   `tint2-send`. The panel window remains named `tint2` with class
   `tint2`/`Tint2`, so no script needs a branch for tint2-rs.
3. **Publish a compatibility report.** The report includes the Mabox VM
   matrix from [mabox](mabox.md), the visual matrix result, the intentional
   divergences, the supported signals and the known limits. It is the
   evidence maintainers review.
4. **Document rollback.** Reinstall the distribution `tint2` package and
   remove the tint2-rs package; configuration files are unchanged. Keep the
   package cache and a copy of the config so a failed upgrade can be reversed
   without a network dependency.
5. **Wait a release cycle.** A Mabox default proposal is prepared only after
   tint2-rs has shipped a stable release, passed the VM matrix on the current
   Mabox image and collected bug reports from users who opted in. The
   maintainers decide; this project does not announce adoption on their
   behalf.

The detailed checklist, package fields and VM matrix are in
[mabox](mabox.md).
