# Upstream reference

The behavioral specification for tint2-rs is C tint2 17.0.2. The C source tree
is kept outside the public repository and fetched only when a developer needs
to compare behavior, run a differential test or rebuild the reference binary.
This page covers why it is not vendored, how to fetch and build it, how the
Rust test suite finds it, and how to move to a future tag without losing the
compatibility record.

## Why the C tree is not vendored

- **Size and noise.** The upstream tree contains the panel, `tint2conf`, the
  theme editor, translations, themes, documentation and build files. Almost
  none of it is needed to build or test the Rust port, and a checked-in copy
  would dominate the repository.
- **License and attribution clarity.** The C tree is GPL-2.0-only and carries
  its own authorship and notices. Keeping it as an external, tag-pinned
  dependency makes the origin of every file unambiguous; copying it into the
  repository would require a deliberate NOTICE and publication-boundary update
  (see [License reminder](#license-reminder)).
- **One source of truth.** `17.0.2` is a tag, not a moving branch. The Rust
  code targets that tag; a developer who wants a different version changes the
  tag explicitly and records the result. A vendored snapshot silently drifts
  from both the tag and the port.
- **Clean public repository.** The public tree should build and test without a
  C compiler or the C panel. Differential tests are opt-in and skip when the
  reference is absent; the normal `cargo test` path never requires it.

The repository's `.gitignore` excludes `/tint2/`, so a local checkout cannot be
committed by accident.

## Fetching tint2 17.0.2

Clone the exact tag into the ignored `tint2/` directory:

```bash
git clone --depth 1 --branch 17.0.2 https://gitlab.com/o9000/tint2.git tint2
```

Or download the tag tarball and verify its SHA256 against the value published
with the release before unpacking it as `tint2/`. Do not track a branch or a
commit newer than the tag; the port and the divergence record are pinned to
17.0.2.

`git -C tint2 describe --tags --always` must report `17.0.2` (a shallow clone of
the tag may append a commit suffix). The version string is what the Rust tests
check, so a modified or re-tagged tree is not a valid reference.

## Building the C reference

The upstream CMake build needs a C compiler, `cmake`, `pkg-config` and the
development packages for X11, cairo, pango, glib, imlib2 and the X extensions.
On Arch/Mabox:

```bash
sudo pacman -S --needed base-devel cmake pkgconf libx11 libxcomposite \
  libxdamage libxinerama libxext libxrender libxrandr cairo pango glib2 \
  imlib2 librsvg libxml2 startup-notification
```

On Debian/Ubuntu:

```bash
sudo apt install build-essential cmake pkg-config libx11-dev \
  libxcomposite-dev libxdamage-dev libxinerama-dev libxext-dev \
  libxrender-dev libxrandr-dev libcairo2-dev libpango1.0-dev libglib2.0-dev \
  libimlib2-dev librsvg2-dev libxml2-dev libstartup-notification0-dev
```

Configure and build out of tree:

```bash
cmake -S tint2 -B tint2/build -DCMAKE_BUILD_TYPE=Release \
  -DENABLE_TINT2CONF=OFF
cmake --build tint2/build --parallel "$(nproc)"
# equivalent when the generator is Makefiles:
# make -C tint2/build -j"$(nproc)"
./tint2/build/tint2 --version
```

Expected output: `tint2 version 17.0.2`. The build also produces
`tint2/build/tint2-send`. `-DENABLE_TINT2CONF=OFF` skips the GTK editor, which
the differential tests never use; leave it on only if you are comparing
`tint2conf` itself. `-DENABLE_RSVG=OFF` and `-DENABLE_SN=OFF` are available
when the optional libraries are missing, but a reference built without them
does not exercise the same SVG and startup-notification paths.

The reference is a normal user binary; do not install it over the distro
`/usr/bin/tint2`. Keep it in the build tree and point the tests at it.

## Pointing the Rust tests at it

`crates/tint2-app/tests/cli_modes.rs` reads `TINT2_C_BINARY`:

```bash
TINT2_C_BINARY="$PWD/tint2/build/tint2" cargo test --workspace --locked
```

The variable is optional. When it is unset, the test looks at
`/usr/bin/tint2`; when that file is missing or reports a different version,
the C-dependent test skips with a message. The check is strict: the binary
must answer `--version` with exactly `tint2 version 17.0.2`. A Rust build
answers `tint2 version 17.0.2 (tint2-rs 0.1.0)`, so accidentally pointing
`TINT2_C_BINARY` at the Rust binary makes the differential test skip instead
of comparing a build with itself.

The lab scripts use their own options because they run whole comparison
matrices, not one test:

```bash
scripts/visual-diff.sh --binary-a /path/to/tint2 --binary-b target/release/tint2
scripts/visual-matrix.sh --c-binary /path/to/tint2
```

`visual-diff.sh` defaults binary A to `/usr/bin/tint2`; `visual-matrix.sh`
defaults `--c-binary` to `/usr/bin/tint2` and also requires
`/usr/bin/tint2-send`.

## Which tests use it

| Test or script | Reference | Behavior when absent |
|---|---|---|
| `cargo test -p tint2-app --test cli_modes` | `TINT2_C_BINARY`, else `/usr/bin/tint2` | C snapshot and differential cases skip |
| `scripts/visual-diff.sh` | `--binary-a`, default `/usr/bin/tint2` | The script requires an executable binary A |
| `scripts/visual-matrix.sh` | `--c-binary`, default `/usr/bin/tint2` | The script requires the C binary and `/usr/bin/tint2-send` |
| `crates/tint2-app/tests/lifecycle.rs` tray comparison | `/usr/bin/tint2` directly | The C tray comparison skips |
| `crates/tint2-send/tests/send.rs` comparison | `/usr/bin/tint2-send` directly | The comparison skips |
| Maintainer X11 smoke scripts | `/usr/bin/tint2` when present | Some cases skip; the scripts are not part of the public suite |

The unit, parser, layout, render and most integration tests never need C. The
core suite must stay green on a machine with no C tint2 installed. The
`tint2-send` comparison deliberately uses the distro helper, not
`TINT2_C_BINARY`, because the helper is a separate binary and the comparison
needs both versions at their normal paths.

## Updating the reference

Moving to a future tint2 tag is a compatibility change, not a routine
dependency bump:

1. Fetch and build the new tag into a separate directory; keep the 17.0.2
   tree until the comparison is finished.
2. Run the CLI differential tests, the visual diff and the full visual matrix
   against both references.
3. For every new difference, decide whether it is a C bug, an intentional
   safety divergence or a Rust regression. Record it in
   [divergences](divergences.md) with a test or a concrete reproduction.
4. Update the Rust code, the golden fixtures and the docs together. Never
   change a ported behavior "blindly" to match a new tag, and never delete a
   divergence entry without checking the test that locks it.
5. Update this page, the version references in [testing](testing.md) and the
   `TINT2_C_BINARY` instructions, then repeat the matrix and the soak.

A new tag needs a new release note even when the Rust code does not change:
the reference version is part of the compatibility claim.

## License reminder

C tint2 is GPL-2.0-only, and tint2-rs is GPL-2.0-only. The C tree is an
external reference, not a source of copy-paste material for the public
repository. Copying C files, themes, images or test fixtures into the public
tree changes the attribution and licensing surface: update `NOTICE.md`, review
the publication boundary and get legal review before doing it. Fetching the
tag for local comparison and reading it to understand behavior is the intended
workflow.
