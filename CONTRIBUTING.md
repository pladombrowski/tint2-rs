# Contributing to tint2-rs

tint2-rs is a Rust rewrite of tint2 17.0.2 for X11. It aims to be a drop-in
replacement: same configuration, same binary names, same panel behavior on
Openbox and Mabox Linux. Contributions of all sizes are welcome.

You do not need to be a Rust expert to help. Useful contributions include:

- Bug reports with a minimal config and a reproduction.
- Theme and `tint2conf` compatibility reports.
- Packaging for distributions.
- Documentation fixes and translations of user-facing docs.
- Code, tests and reviews for the panel and its crates.
- Plugin design feedback in `docs/dev/plugin-system.md`.

## Code of conduct

Participation is covered by [CODE_OF_CONDUCT.md](CODE_OF_CONDUCT.md)
(Contributor Covenant 2.1). Report unacceptable behavior through the
repository's
[Security Advisories page](https://github.com/pladombrowski/tint2-rs/security/advisories/new)
with "conduct report" in the summary; only the maintainer can see it. Do not
open a public issue about it.

## Development setup

The supported toolchain is pinned in `rust-toolchain.toml` (Rust 1.97.1 with
`rustfmt` and `clippy`). Install it with `rustup` if your distribution Rust is
older.

System libraries are required: XCB, cairo, pango, imlib2, librsvg, Xinerama,
Xrandr, Xdamage and Xcomposite. The exact package names for Arch Linux, Debian,
Ubuntu and Fedora are in [installation](docs/user/install.md); build details
are in [building](docs/dev/building.md).

```bash
git clone https://github.com/pladombrowski/tint2-rs.git
cd tint2-rs
cargo build --workspace --locked
cargo test --workspace --locked
```

Unit tests do not need a display. X11-gated tests skip themselves when
`TINT2_TEST_DISPLAY` is unset, so a plain `cargo test` stays safe in a
headless shell or CI.

## X11 testing lab

Panel and rendering changes must be tested on a private Xephyr display, never
on the live `:0` session:

```bash
eval "$(scripts/xephyr-lab.sh --display 99 | tail -n 1)"
TINT2_TEST_DISPLAY=:99 cargo test --workspace --locked
scripts/stop-lab.sh --display 99
```

The lab prints an `export DISPLAY=:99` line; `eval` adopts it in the current
shell. Run these commands in a dedicated shell, and after
`scripts/stop-lab.sh --display 99` close that shell (or unset `DISPLAY`) so
later commands do not target the stopped lab display.

The lab starts Xephyr, Openbox and deterministic fixtures, and it refuses
`:0`, `:0.0`, `localhost:0` and similar live-display names. `:99` is the
default; use another private display only if `:99` is taken. See
[testing](docs/dev/testing.md) and
[troubleshooting](docs/user/troubleshooting.md#private-xephyr-display).

The C tint2 17.0.2 tree is the behavioral reference. Fetch it locally with
the steps in [upstream](docs/dev/upstream.md); it is not redistributed. For
visual changes, compare C and Rust with `scripts/visual-matrix.sh` and update
the record in [matrix results](docs/dev/matrix.md) only when a difference is
intentional and explained in [divergences](docs/dev/divergences.md).

## Coding standards

- Run `cargo fmt --all` and `cargo fmt --all --check`.
- Run `cargo clippy --workspace --all-targets --locked -- -D warnings`; the
  CI `clippy` job treats warnings as errors.
- Do not add `unsafe` without a `// SAFETY:` comment that states the
  invariants the caller must uphold. Prefer safe wrappers; keep `unsafe` at
  the C-library FFI boundary.
- Do not add a dependency without justification in the pull request: what it
  does, why the existing crates cannot, its license, maintenance state and
  effect on build time and binary size.
- C parity comes first. The C implementation is the specification for panel
  behavior, defaults, config parsing and X11 interaction. When C behavior is
  unsafe or is a clear bug, prefer the safe behavior and document the
  divergence in [divergences](docs/dev/divergences.md) and
  [compatibility](docs/user/compatibility.md).
- Keep the 186-key configuration surface compatible. Do not rename, remove or
  silently reinterpret a key; new optional keys need a compatibility note.
- Test behavior, not implementation details. Add an X11-gated test when the
  change needs a display.

## Commits and pull requests

- Keep each commit focused on one logical change and write an imperative
  subject line. Explain the reason in the body when it is not obvious.
- Keep pull requests reviewable. Large refactors need an issue and an agreed
  plan first.
- Add or update tests for behavior changes.
- Update the relevant files under `docs/` and `CHANGELOG.md` for user-visible
  changes.
- Do not include generated artifacts (`target/`, lab screenshots, logs,
  runtime state), editor files or personal configuration. Do not include
  secrets, tokens, private paths or internal notes.
- Fill in `.github/pull_request_template.md` and report the exact commands
  you ran with their results.

## Bug reports

Open a GitHub issue with the bug report template. Include:

- `tint2 --version`.
- Distribution and version, window manager and compositor.
- Monitor layout (`xrandr --listmonitors`).
- A minimal `tint2rc` with private data removed.
- Steps to reproduce, expected and actual behavior.
- Logs with the relevant `DEBUG_*` switches and `tint2 --test` output.

The [troubleshooting guide](docs/user/troubleshooting.md) explains the debug
switches and what to capture. Redact commands, paths and environment values
that you do not want public.

## Feature and plugin proposals

Open an issue before writing code for a new feature. Describe the use case,
the proposed behavior, alternatives and the compatibility impact.

Plugin proposals must follow
[plugin-system design](docs/dev/plugin-system.md). The plugin host and API are
design-only in 0.1.0; implement the documented protocol rather than inventing
an incompatible one.

## Security

Do not open a public issue, discussion or pull request for a vulnerability.
Use the private GitHub Security Advisory flow in [SECURITY.md](SECURITY.md).

## License

By contributing you agree that your contribution is licensed under
GPL-2.0-only, the same license as the project. There is no CLA and no DCO
sign-off. Do not submit code or assets that cannot be distributed under
GPL-2.0-only; note the origin of copied assets in the pull request.

