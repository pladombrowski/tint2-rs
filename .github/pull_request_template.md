# Pull request

## Summary

What does this change do, and why?

## Linked issue

Closes #

## Tests run

List the exact commands and their results:

- `cargo fmt --all --check`
- `cargo clippy --workspace --all-targets -- -D warnings`
- `cargo test --workspace --locked`
- `TINT2_TEST_DISPLAY=:99 cargo test --workspace --locked` (requires a running
  Xephyr lab; see `CONTRIBUTING.md`)
- `scripts/visual-matrix.sh` (if rendering changed)

## Documentation and changelog

- [ ] User-facing documentation under `docs/` is updated.
- [ ] `CHANGELOG.md` is updated for user-visible changes.

## X11 lab evidence

Describe the private Xephyr display used, the configuration and what you
observed. Attach screenshots or the visual matrix output when the panel
rendering changed. Never test on `:0`.

## Checklist

- [ ] The change is focused and the commits have clear messages.
- [ ] Tests cover the behavior change.
- [ ] New `unsafe` code has a `// SAFETY:` comment.
- [ ] New dependencies are justified in the summary.
- [ ] No secrets, tokens, credentials, private configuration or personal
      data are included.
- [ ] No generated artifacts (`target/`, lab output, logs, runtime state)
      are included.
- [ ] The contribution is licensed under GPL-2.0-only, with no CLA or DCO
      requirement, and does not include code or assets under an incompatible
      license.
