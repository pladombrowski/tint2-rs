#!/usr/bin/env bash
# Validate the local AUR recipe without building or installing it.
set -euo pipefail

fail() {
  echo "check-aur: FAIL: $*" >&2
  exit 1
}
ok() {
  echo "check-aur: ok: $*"
}

root=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")/.." && pwd) ||
  fail "cannot locate repository root"
aur=$root/packaging/aur
pkgbuild=$aur/PKGBUILD
install_script=$aur/tint2-rs.install
srcinfo=$aur/.SRCINFO

for file in "$pkgbuild" "$install_script" "$srcinfo" "$aur/README.md"; do
  [[ -f $file ]] || fail "missing $file"
done
bash -n "$pkgbuild" || fail "PKGBUILD has syntax errors"
bash -n "$install_script" || fail "install script has syntax errors"
ok "PKGBUILD and install script syntax"

grep -Eq "^provides=\(['\"]tint2['\"]\)" "$pkgbuild" ||
  fail "PKGBUILD must declare provides=('tint2')"
for conflict in tint2 tint2-git tint2-svn; do
  grep -Eq "^conflicts=\(.*['\"]${conflict}['\"].*\)" "$pkgbuild" ||
    fail "PKGBUILD conflicts must include $conflict"
done
if grep -Eq '^[[:space:]]*replaces\+?=' "$pkgbuild"; then
  fail "replaces=() requires distribution approval; keep it unset"
fi
ok "provides, conflicts and no replaces"

version=$(sed -n 's/^version = "\([^"]*\)"/\1/p' "$root/Cargo.toml" | head -n 1)
pkgver=$(sed -n 's/^pkgver=\([^[:space:]]*\)/\1/p' "$pkgbuild" | head -n 1)
[[ -n $version && $pkgver == "$version" ]] ||
  fail "pkgver '$pkgver' does not match workspace version '$version'"
grep -Fq 'archive/refs/tags/v$pkgver.tar.gz' "$pkgbuild" ||
  fail 'source must use the v$pkgver tag archive'
ok "pkgver $pkgver matches the workspace version and tag URL"

check_srcinfo_fallback() {
  local expected
  expected=$(
    # shellcheck disable=SC1090
    source "$pkgbuild" || exit 1
    printf 'pkgbase = %s\n' "$pkgname"
    printf '\t%s\n' \
      "pkgver = $pkgver" \
      "pkgrel = $pkgrel" \
      "pkgdesc = $pkgdesc" \
      "url = $url"
    if [[ -n ${install:-} ]]; then
      printf '\t%s\n' "install = $install"
    fi
    for value in "${arch[@]}"; do
      printf '\tarch = %s\n' "$value"
    done
    for value in "${license[@]}"; do
      printf '\tlicense = %s\n' "$value"
    done
    for value in "${depends[@]}"; do
      printf '\tdepends = %s\n' "$value"
    done
    for value in "${makedepends[@]}"; do
      printf '\tmakedepends = %s\n' "$value"
    done
    for value in "${provides[@]}"; do
      printf '\tprovides = %s\n' "$value"
    done
    for value in "${conflicts[@]}"; do
      printf '\tconflicts = %s\n' "$value"
    done
    for value in "${backup[@]}"; do
      printf '\tbackup = %s\n' "$value"
    done
    for value in "${source[@]}"; do
      printf '\tsource = %s\n' "$value"
    done
    for value in "${sha256sums[@]}"; do
      printf '\tsha256sums = %s\n' "$value"
    done
  ) || fail "failed to source PKGBUILD for .SRCINFO fallback check"
  local line
  while IFS= read -r line; do
    grep -Fqx -- "$line" "$srcinfo" ||
      fail ".SRCINFO missing metadata line: ${line//$'\t'/<TAB>}"
  done <<< "$expected"
}

if command -v makepkg >/dev/null 2>&1; then
  generated=$(cd "$aur" && makepkg --printsrcinfo) ||
    fail "makepkg --printsrcinfo failed"
  diff -u "$srcinfo" <(printf '%s\n' "$generated") ||
    fail ".SRCINFO is stale; run makepkg --printsrcinfo > .SRCINFO"
  ok ".SRCINFO matches PKGBUILD"
else
  check_srcinfo_fallback
  ok ".SRCINFO metadata matches PKGBUILD (fallback without makepkg)"
fi
