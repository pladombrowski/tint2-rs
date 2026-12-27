# Changelog

All notable changes to tint2-rs are documented here. The format loosely follows
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), with project-specific
compatibility and limitation categories, and the project uses
[Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [Unreleased]

### Added
- Arch/AUR package recipe under `packaging/aur/` with `provides=('tint2')`,
  `conflicts=('tint2')`, package rollback instructions and the `tint2conf`
  caveat.
- `scripts/check-aur.sh` packaging validation in CI and
  `scripts/mabox-vm-matrix.sh` evidence collector for the Mabox matrix.

### Fixed
- Stabilized the X11 snapshot geometry tests against asynchronous Openbox
  configure processing; the scheduled X11 lab workflow now runs the suite with
  `--test-threads=1`.

## [0.1.0] - 2026-12-08

### Added
- Initial public release: a Rust rewrite of tint2 17.0.2.
- 186 tint2 configuration keys and all panel item types.
- Taskbar, launcher, systray (XEmbed and snixembed), clock, battery, executor,
  buttons, separators and freespace.
- Multi-monitor, multi-desktop, struts, autohide, real/fake transparency.
- Tooltips, thumbnails, XDND, urgency, XSETTINGS and startup notification.
- `tint2-send` compatibility helper.
- Xephyr lab, C-vs-Rust visual matrix and soak tooling.
- Public documentation, plugin-system design, GitHub Actions CI and a
  tag-triggered release workflow.

### Compatibility
- Binary names, config format, CLI and panel window name match tint2 17.0.2.
- Intentional differences are documented in `docs/dev/divergences.md`.

### Known limitations
- X11 only; Wayland is not supported.
- `tint2conf` is not ported; the distro GTK editor remains usable.
- The plugin API is a design proposal, not implemented in 0.1.0.
