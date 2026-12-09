# Notices and attribution

tint2-rs is an independent Rust rewrite of tint2 17.0.2. It is not the
upstream tint2 project.

## Upstream tint2

The behavior, configuration format, X11 integration and bundled visual assets
are derived from tint2 17.0.2:

- Source: <https://gitlab.com/o9000/tint2>
- Copyright: the tint2 contributors, including Pål Staurland, Thierry
  Lorthiois and later contributors.
- License: GNU General Public License version 2 only (GPL-2.0-only).

The full GPL-2.0 text is in `LICENSE`. The C reference tree is not
redistributed in this repository; `docs/dev/upstream.md` explains how to fetch
it for differential testing.

## Bundled assets

- `assets/themes/` (the default `tint2rc` plus every `*.tint2rc`) and
  `assets/default_icon.png` are copied from tint2 17.0.2 and are
  GPL-2.0-only. See `assets/themes/README.md`.
- `assets/branding/*`, `docs/assets/*.png` and the repository text are
  copyright Pedro Dombrowski and contributors, GPL-2.0-only, unless a file
  says otherwise.

## Rust dependencies

The Rust dependency versions are pinned in `Cargo.lock`; their licenses are
reported by `cargo metadata` or `cargo deny`. The project does not vendor
third-party source code outside the tint2 assets listed above.
