# Releasing

This page is the release procedure for tint2-rs: version numbers, the tag
policy and protection, the checks to run before tagging, the GitHub Actions
Release workflow, artifact verification and rollback. It is written for the
maintainer and for anyone reviewing a release.

## Versioning

tint2-rs follows [Semantic Versioning](https://semver.org/spec/v2.0.0.html).
The workspace version in the root `Cargo.toml` is the tint2-rs version; the
release tag adds a `v`, so version `0.1.0` is tag `v0.1.0`.

The 0.x series is compatibility-focused. A patch release fixes bugs,
documentation and packaging without changing behavior; a minor release may add
features or intentional divergences. The 186-key tint2 configuration surface
stays compatible across the 0.x series: keys are not renamed, removed or
silently reinterpreted. Intentional behavioral differences are recorded in
[divergences](divergences.md).

Every panel binary reports two versions:

```text
$ target/release/tint2 --version
tint2 version 17.0.2 (tint2-rs 0.1.0)
```

The first number is the frozen tint2 compatibility version (`TINT2_VERSION`
in `crates/tint2-app/src/args.rs`); the second is the workspace version. A
tint2-rs release never changes the compatibility version on its own.

## Tag format and protection

Releases use annotated tags in the form `vX.Y.Z`, matching the workspace
version exactly.

- Create the tag only on a commit on `origin/main`, after the required CI
  jobs (`fmt`, `clippy`, `test`, `docs`) are green on that exact commit.
- Treat the tag as immutable by policy: never move it, delete it, recreate it
  or reuse it for a different commit. This is a repository policy and release
  gate, not a property the workflow can enforce on its own. Configure a `v*`
  tag protection rule or ruleset that blocks tag updates and deletion.
- The Release workflow checks through the GitHub API that the tag object is
  annotated. A lightweight tag fails the gate.
- A failed release or a bad build is fixed in a new commit and published as a
  new patch version. The broken tag stays in history.
- A push to `main` never publishes a release. Only a `v*` tag starts the
  Release workflow.

> **Repository setup.** The tag protection rule is not created by the release
> workflow. Add a `v*` tag protection rule or ruleset in the repository
> settings, or with the equivalent GitHub API call, before the first release.
> The release gate separately rejects a version mismatch, a commit outside
> `origin/main`, or a commit without a successful CI run.

## Pre-release checklist

Run every command from a clean checkout of the commit that will be tagged. All
of them must pass before the tag is created:

```bash
cargo fmt --all -- --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --all-targets --locked
cargo test --workspace --doc --locked
RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --locked
python3 scripts/check-docs.py
cargo build --workspace --release --locked
target/release/tint2 --test
target/release/tint2 --version
```

Expected results:

- `cargo fmt` and `cargo clippy` report no changes and no warnings.
- The workspace test commands pass. The X11-gated tests skip themselves when
  `TINT2_TEST_DISPLAY` is unset; this is expected outside a lab.
- Rustdoc builds with no warnings, including broken intra-doc links.
- The docs checker reports all public Markdown files as ok and exits 0.
- `tint2 --test` reports all 34 embedded checks as successful.
- `tint2 --version` prints
  `tint2 version 17.0.2 (tint2-rs X.Y.Z)` for the version being released.

Also complete these release-specific checks:

- Run the optional X11 lab suite and visual matrix from
  [testing](testing.md) and [visual matrix](visual-matrix.md) when the change
  touches X11, rendering, geometry or the panel runtime.
- Update `CHANGELOG.md`: move the entries out of `[Unreleased]` into a
  `[X.Y.Z] - YYYY-MM-DD` section. No `[Unreleased]` leftovers may remain.
- Set the workspace version in the root `Cargo.toml`, then run
  `cargo update --workspace` so `Cargo.lock` records the new member versions.
- Confirm the `v*` tag protection rule or ruleset is active and blocks tag
  updates and deletion.
- Confirm that the tree contains no generated artifacts, private paths,
  secrets or local configuration.

Run the checklist commands again after the changelog and version edits. The
tag must point at the exact tree that was tested.

## Release procedure

Start from `main` with a clean working tree:

```bash
git switch main
git fetch origin
git status --short
git rev-parse HEAD
git rev-parse origin/main
```

`git status --short` must print nothing, and both revisions must match. Commit
the changelog and version changes, push `main` and wait for CI:

```bash
git add Cargo.toml Cargo.lock CHANGELOG.md
git commit -m "Release X.Y.Z"
git push origin main
commit=$(git rev-parse HEAD)
gh run list --workflow ci.yml --branch main --commit "$commit" \
  --json conclusion --jq 'any(.[]; .conclusion == "success")'
gh run watch "$(gh run list --workflow ci.yml --branch main --commit "$commit" \
  --limit 1 --json databaseId --jq '.[0].databaseId')"
```

The conclusion query must print `true` before tagging. Do not continue while a
required job is red. When CI is green on `main`, confirm that the local HEAD is
still the commit that CI tested, then create and push the annotated tag:

```bash
git fetch origin
git rev-parse HEAD
git rev-parse origin/main
git tag -a vX.Y.Z -m "tint2-rs X.Y.Z"
git push origin vX.Y.Z
```

The tag push starts `.github/workflows/release.yml`. The workflow rejects a
lightweight tag, a tag whose version differs from the workspace version, a
commit that is not on `origin/main`, or a commit without a successful CI run.
It checks out the tag, installs Rust 1.97.1 and the X11/rendering development
packages, builds with `cargo build --workspace --release --locked`, verifies
the binaries, and packages a tarball named
`tint2-rs-vX.Y.Z-x86_64-linux.tar.gz`. The tarball contains:

- `tint2`
- `tint2-send`
- `README.md`, `INSTALL.md`, `CONTRIBUTING.md`, `CODE_OF_CONDUCT.md`,
  `SECURITY.md`, `SUPPORT.md`, `LICENSE`, `NOTICE.md`, `CHANGELOG.md`
- `docs/` — the public documentation tree, so README and INSTALL links work
  offline
- `assets/branding/` — the logo and social preview used by the README

The workflow also generates `SHA256SUMS` for the tarball. The tarball and
`SHA256SUMS` are attached to the GitHub Release with generated release notes.
Wait for the workflow and inspect the release:

```bash
gh run list --workflow release.yml --limit 3
gh run watch "$(gh run list --workflow release.yml --limit 1 --json databaseId --jq '.[0].databaseId')"
gh release view vX.Y.Z
```

## Artifact verification

Verify the published assets from a fresh directory, not from the build tree:

```bash
mkdir -p "${TMPDIR:-/tmp}/tint2-rs-release"
cd "${TMPDIR:-/tmp}/tint2-rs-release"
gh release download vX.Y.Z --repo pladombrowski/tint2-rs
sha256sum -c SHA256SUMS
tar -tzf tint2-rs-vX.Y.Z-x86_64-linux.tar.gz
tar -xzf tint2-rs-vX.Y.Z-x86_64-linux.tar.gz
./tint2-rs-vX.Y.Z-x86_64-linux/tint2 --version
./tint2-rs-vX.Y.Z-x86_64-linux/tint2 --test
```

The checksum must report `OK`. The tarball must contain `tint2`, `tint2-send`,
the root public docs (`README.md`, `INSTALL.md`, `CONTRIBUTING.md`,
`CODE_OF_CONDUCT.md`, `SECURITY.md`, `SUPPORT.md`, `LICENSE`, `NOTICE.md` and
`CHANGELOG.md`), the public `docs/` tree and `assets/branding/`. The downloaded
binary must print `tint2 version 17.0.2 (tint2-rs X.Y.Z)` and `--test` must
report all 34 checks as successful.

## Failure modes

- **Transient workflow or upload failure.** If the build itself is good and
  only the runner, network or asset upload failed, rerun the failed jobs or
  the Release workflow on the same tag. The tag stays unchanged by policy.
- **Bad code or bad build.** Fix the code in a new commit on `main`, wait for
  CI, update the changelog and version, and publish a new patch tag. Never
  move, delete or reuse the old tag.
- **Checksum mismatch or failed verification.** Do not install the download.
  Remove it, download the tarball and `SHA256SUMS` again, verify them again,
  and investigate the release asset and the workflow log. If the published
  asset is wrong, roll back to the previous known-good release and report the
  failure; publish the correction as a new patch release.

## Post-release

- Test the downloaded tarball on a clean machine or a clean container with
  only the documented runtime packages installed. Start the panel, reload the
  configuration and check a session restart.
- Record the runner label used for the build (`ubuntu-24.04`) in the release
  notes when reporting the build environment or pixel results.
- Update distro packaging that tracks tint2-rs, for example the AUR package
  described in [Mabox integration](mabox.md), and point it at the new tarball
  and checksum.
- Announce the release in the release notes or discussions, linking the
  tarball and the changelog section.
- Keep the previous release tarball and `SHA256SUMS` available as the
  rollback pair until the new release has survived a full session and a clean
  install.

## Rollback

If a published release is broken, roll back first and fix forward second.

1. Download the previous known-good tarball and its `SHA256SUMS`; verify the
   checksum with `sha256sum -c SHA256SUMS`.
2. Stop the running panel with `pkill -TERM -x tint2`.
3. Replace `tint2` and `tint2-send` with the binaries from the previous
   tarball in the directory the session uses (`~/.local/bin` for the user
   installer, `/usr/local/bin` with `sudo` for `--system`), or start the
   distribution `/usr/bin/tint2` as the immediate fallback described in
   [installation](../user/install.md).
4. Restart the panel and confirm `tint2 --version` reports the restored
   versions.

Do not delete, move or force-update the bad tag. Publish the fix as a new
patch release with its own tag, following this page again.

## Do not

- Do not tag from a dirty tree or from a commit that CI has not tested.
- Do not tag while any required CI job is red.
- Do not publish a local build, a debug build or an untested binary as a
  release.
- Do not expect a push to `main` to publish anything; only a `v*` tag starts
  the Release workflow.
- Do not create release assets by hand; the tag-triggered workflow is the
  only packaging path.
- Do not move, delete, recreate or reuse a tag.
- Do not skip the checksum and tarball verification after publishing.
