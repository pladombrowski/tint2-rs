# Arch Linux / AUR package recipe

This directory is the source of the `tint2-rs` Arch package. The package
declares `provides=('tint2')` and conflicts with `tint2`, `tint2-git` and
`tint2-svn`. It deliberately does not set `replaces`: replacing the
distribution package during an upgrade needs distribution approval.

## Build and install from a checkout

Copy the recipe to a temporary directory or an AUR checkout, then run:

```bash
makepkg -si
```

The package installs `/usr/bin/tint2`, `/usr/bin/tint2-send`,
`/etc/xdg/tint2/tint2rc`, the bundled themes and default icon under
`/usr/share/tint2/`, the license at `/usr/share/licenses/tint2-rs/LICENSE` and
the documentation under `/usr/share/doc/tint2-rs/`. Configuration files under
`~/.config/tint2` are not owned by the package.

## tint2conf caveat

The Arch `tint2` package also owns `/usr/bin/tint2conf`, the GTK theme editor.
Because the packages conflict, installing `tint2-rs` removes it. The install
message repeats this caveat; keep the distro package cached or use `tint2conf`
before switching if you need the editor.

## Rollback

```bash
sudo pacman -R tint2-rs
sudo pacman -S tint2
```

The second command restores the C panel and `/usr/bin/tint2conf`; user
configuration is unchanged.

## AUR publication and release updates

Publish `PKGBUILD`, `.SRCINFO` and `tint2-rs.install` only after the local
build and the clean-Mabox VM matrix pass and the maintainer approves the
publication. From the repository root, update `pkgver`, then refresh the
source checksum and `.SRCINFO` and validate the recipe:

```bash
(cd packaging/aur && updpkgsums && makepkg --printsrcinfo > .SRCINFO)
scripts/check-aur.sh
```

This recipe is not an official Mabox Linux package or adoption claim.
