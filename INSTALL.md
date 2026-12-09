# Installing a tint2-rs release tarball

Tagged releases publish a prebuilt x86_64 Linux tarball on the
[GitHub Releases page](https://github.com/pladombrowski/tint2-rs/releases):
`tint2-rs-vX.Y.Z-x86_64-linux.tar.gz` and its `SHA256SUMS`. This page covers
the tarball. Building from source is described in
[building](docs/dev/building.md); the full install and rollback procedure is in
[installation](docs/user/install.md).

The tarball also contains the public documentation under `docs/`, the branding
assets, and the community files, so the README links work offline. Open
`docs/README.md` for the full documentation index.

## Requirements

- x86_64 Linux with glibc 2.39 or newer (the Ubuntu 24.04 build baseline).
- The X11, cairo, pango, librsvg and Imlib2 runtime libraries listed below.
- An X11 session with an EWMH window manager such as Openbox.

`git`, `cargo`, the Rust toolchain and the `-dev`/`-devel` packages are not
needed at runtime.

## Verify and extract

Download the tarball and `SHA256SUMS` into the same directory, then verify the
checksum before extracting:

```bash
sha256sum -c SHA256SUMS
tar -xzf tint2-rs-vX.Y.Z-x86_64-linux.tar.gz
cd tint2-rs-vX.Y.Z-x86_64-linux
```

A checksum failure means the download is corrupt or incomplete. Do not install
it; download both files again and verify before continuing.

## Install the binaries

Install for the current user, which is the recommended path and keeps the
distribution `tint2` package available for rollback:

```bash
mkdir -p "$HOME/.local/bin"
install -m755 tint2 tint2-send "$HOME/.local/bin/"
export PATH="$HOME/.local/bin:$PATH"
hash -r
```

Add the `export PATH` line to your shell profile to keep it across sessions.
For a system-wide install instead:

```bash
sudo install -m755 tint2 tint2-send /usr/local/bin/
```

Do not overwrite files owned by a distribution package under `/usr/bin`. When
both binaries are installed, make sure the directory you installed to comes
before `/usr/bin` in `PATH`.

## Verify

```bash
tint2 --version
tint2 --test
```

`--version` must print `tint2 version 17.0.2 (tint2-rs X.Y.Z)` for the release
you installed. `--test` runs the 34 embedded checks and does not need a
display; every check must succeed.

## Runtime packages

Install the runtime libraries with the package manager; the names below omit
the development packages needed only to build from source.

| Distribution | Runtime packages |
|---|---|
| Arch Linux / Mabox | `libxcb xcb-util cairo pango librsvg imlib2 libxrender libxinerama libxrandr libxdamage libxcomposite` |
| Debian / Ubuntu | `libx11-6 libxcb1 libxcb-composite0 libxcb-damage0 libxcb-randr0 libxcb-xinerama0 libxcb-shape0 libxcb-render0 libxcb-shm0 libxcb-util1 libcairo2 libpango-1.0-0 libpangocairo-1.0-0 librsvg2-2 libimlib2 libxrender1 libxinerama1 libxrandr2 libxdamage1 libxcomposite1` |
| Fedora | `libxcb xcb-util cairo pango librsvg2 imlib2 libXrender libXinerama libXrandr libXdamage libXcomposite` |

Ubuntu 24.04 and newer, and Debian 13 and newer, name the Imlib2 runtime
package `libimlib2t64`; older Debian and Ubuntu releases use `libimlib2`.
Install the name your distribution provides.

Fonts are runtime data. A minimal system without a usable sans font starts the
panel but renders missing glyphs.

## Compatibility caveat

The tarball is built on Ubuntu 24.04 against glibc 2.39. It runs on systems
with glibc 2.39 or newer; older distributions such as Ubuntu 22.04 or
Debian 12 may fail with `GLIBC_2.39 not found`. Check the host with
`ldd --version`. On an older distribution, build from source with the
instructions in [building](docs/dev/building.md) rather than mixing system
libraries with the prebuilt binary.
