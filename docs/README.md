# tint2-rs documentation

tint2-rs is a Rust rewrite of tint2 17.0.2. The `tint2` binary loads the
existing tint2 configuration and runs on the same X11/Openbox desktop.

Start with the [project README](../README.md) for the overview, install steps
and screenshots.

## Users

- [Install](user/install.md) — dependencies, build, install and rollback.
- [Quick start](user/quickstart.md) — first run, config path, signals and logs.
- [Configuration reference](user/configuration.md) — the complete config format.
- [Themes and icons](user/themes.md) — bundled themes, tint2conf and icon lookup.
- [Command line](user/cli.md) — `tint2`, `tint2-send`, signals and debug switches.
- [Migrating from tint2](user/migration.md) — replace the C panel safely.
- [Compatibility](user/compatibility.md) — supported features and known limits.
- [Troubleshooting](user/troubleshooting.md) — panel, tray, icons, compositor.
- [FAQ](user/faq.md) — common questions.

## Developers

- [Architecture](dev/architecture.md) — crates, data flow and event loop.
- [Building](dev/building.md) — toolchain, system libraries and feature flags.
- [Testing](dev/testing.md) — unit, integration, X11-gated and differential tests.
- [Visual matrix](dev/visual-matrix.md) — how C/Rust pixel comparison works.
- [Matrix results](dev/matrix.md) — the current 101-case record.
- [Divergences](dev/divergences.md) — every intentional difference from C tint2.
- [Plugin system](dev/plugin-system.md) — the proposed out-of-process widget API.
- [Roadmap](dev/roadmap.md) — compatibility, packaging, plugins and 1.0.
- [Performance](dev/performance.md) — idle CPU, RSS and soak methodology.
- [Upstream reference](dev/upstream.md) — fetching and using tint2 17.0.2 locally.
- [Releasing](dev/releasing.md) — versioning, CI, tags and artifacts.
- [Mabox integration](dev/mabox.md) — session scripts, `tint2-send` and packaging.

## Project

- [Contributing](../CONTRIBUTING.md)
- [Security policy](../SECURITY.md)
- [Changelog](../CHANGELOG.md)
- [License](../LICENSE) and [notices](../NOTICE.md)
