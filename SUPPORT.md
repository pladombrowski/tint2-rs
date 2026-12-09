# Support

tint2-rs is maintained by volunteers. Support is best effort, without a
response-time or resolution guarantee.

## Start with the documentation

Most questions are answered in the documentation:

- [Documentation index](docs/README.md)
- [Installation](docs/user/install.md)
- [Quick start](docs/user/quickstart.md)
- [Configuration reference](docs/user/configuration.md)
- [Command line and debug switches](docs/user/cli.md)
- [Compatibility](docs/user/compatibility.md)
- [Troubleshooting](docs/user/troubleshooting.md)
- [FAQ](docs/user/faq.md)

Check the README and the troubleshooting guide before opening an issue; include
what you already tried.

## Bugs and feature requests

Use [GitHub Issues](https://github.com/pladombrowski/tint2-rs/issues) with the
bug report or feature request template. Search existing issues first.

## Questions and general discussion

If GitHub Discussions is enabled on the repository, use it for usage questions
and general discussion. Otherwise, use the
[feature request form](https://github.com/pladombrowski/tint2-rs/issues/new?template=feature_request.yml)
and mark it as a question.

## Security and conduct reports

Never report a vulnerability in a public issue, discussion or pull request.
Follow [SECURITY.md](SECURITY.md) and use the private GitHub Security Advisory
flow.

For a Code of Conduct report, use the same
[Security Advisories page](https://github.com/pladombrowski/tint2-rs/security/advisories/new)
with "conduct report" in the summary; only the maintainer can see it.

## Diagnostic bundle

For panel problems, include:

- `tint2 --version` and whether the binary is a release, distribution package
  or local build.
- Distribution, window manager and compositor versions.
- Monitor layout from `xrandr --listmonitors`.
- Your `tint2rc`, or a minimal version that reproduces the problem, with
  private commands, paths and tokens removed.
- Steps to reproduce, expected behavior and actual behavior.
- A debug log and the `tint2 --test` output:

  ```bash
  tint2 --test
  DEBUG_ICONS=1 DEBUG_GEOMETRY=1 \
    tint2 -c "$HOME/.config/tint2/tint2rc" 2> tint2-debug.log
  ```

The [troubleshooting guide](docs/user/troubleshooting.md) explains each
`DEBUG_*` switch and the private Xephyr display used for testing. Attach long
logs as files instead of pasting them in full.

## Private support

There is no private support channel and no guaranteed response. Public issues
and discussions keep answers searchable for everyone. The only private support
exception is a security or conduct report, which goes through
[SECURITY.md](SECURITY.md) and the route above.
