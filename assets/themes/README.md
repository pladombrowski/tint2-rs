# Bundled tint2 themes

These 12 theme files are copied unchanged from tint2 17.0.2
(`themes/` in <https://gitlab.com/o9000/tint2>, tag `17.0.2`).

Copyright belongs to the tint2 contributors. They are distributed under the
GNU General Public License version 2 only (GPL-2.0-only), the same license as
this project. See the repository `LICENSE` and `NOTICE.md`.

The Rust binary embeds these themes. `cargo test` parses and round-trips every
`*.tint2rc` in this directory, and `tint2 --test` checks the embedded copies.
Do not edit these files to change the default panel look; add a new theme
instead.
