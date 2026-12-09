#!/usr/bin/env bash
# Install the release Rust tint2 binaries without touching package-owned files.
# The default prefix is ~/.local/bin (ahead of /usr/bin in the session PATH);
# --system installs to /usr/local/bin through sudo. This script never builds and
# never writes a password anywhere.
set -euo pipefail

readonly SCRIPT_DIR=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
readonly REPO_ROOT=$(cd -- "$SCRIPT_DIR/.." && pwd)
readonly SOURCE_DIR=$REPO_ROOT/target/release

usage() {
  cat <<'EOF'
usage: install-tint2-rs.sh [--system]

Installs target/release/tint2 and target/release/tint2-send:
  (default)  $HOME/.local/bin  (user-writable; precedes /usr/bin in PATH)
  --system   /usr/local/bin    (via sudo; the password is never read or stored)

Each binary is staged as <name>.new in the destination directory, chmod 0755,
then atomically renamed over the target. The installer refuses /usr/bin and
any package-owned target, runs the installed tint2 --test and --version, and
prints both installed paths with their sha256 sums.

Build the release binaries first:
  cargo build --workspace --release
EOF
}

die() {
  local message=$1
  local code=${2:-1}
  echo "install-tint2-rs: ERROR: $message" >&2
  exit "$code"
}

system=0
while (($#)); do
  case $1 in
    --system)
      system=1
      shift
      ;;
    -h | --help)
      usage
      exit 0
      ;;
    *)
      usage >&2
      die "unknown argument: $1" 2
      ;;
  esac
done

for tool in awk chmod cp cut grep head mkdir mv readlink rm sha256sum tail; do
  command -v "$tool" >/dev/null 2>&1 || die "missing required tool: $tool" 2
done

[[ -x $SOURCE_DIR/tint2 ]] ||
  die "missing $SOURCE_DIR/tint2; run cargo build --workspace --release first" 2
[[ -x $SOURCE_DIR/tint2-send ]] ||
  die "missing $SOURCE_DIR/tint2-send; run cargo build --workspace --release first" 2

source_version=$("$SOURCE_DIR/tint2" --version 2>&1) ||
  die "the release tint2 binary cannot report --version" 2
[[ $source_version == "tint2 version 17.0.2 (tint2-rs "* ]] ||
  die "the release tint2 reports '$source_version', expected tint2-rs 17.0.2" 2

if ((system)); then
  command -v sudo >/dev/null 2>&1 || die "sudo is required for --system" 2
  command -v install >/dev/null 2>&1 || die "install(1) is required for --system" 2
  prefix=/usr/local/bin
  sudo_cmd=(sudo)
else
  prefix=$HOME/.local/bin
  sudo_cmd=()
fi

staged_files=()
cleanup_staged() {
  local staged
  ((${#staged_files[@]})) || return 0
  for staged in "${staged_files[@]}"; do
    [[ -e $staged ]] || continue
    if ((${#sudo_cmd[@]})); then
      "${sudo_cmd[@]}" rm -f -- "$staged" || true
    else
      rm -f -- "$staged" || true
    fi
  done
}
trap cleanup_staged EXIT

# Returns the package that owns FILE, or nothing when the file does not exist,
# is unowned, or no supported package manager is available.
package_owner() { # FILE
  local file=$1
  if command -v pacman >/dev/null 2>&1; then
    pacman -Qoq -- "$file" 2>/dev/null || true
  elif command -v dpkg >/dev/null 2>&1; then
    dpkg -S "$file" 2>/dev/null | head -n 1 | cut -d: -f1 || true
  elif command -v rpm >/dev/null 2>&1; then
    rpm -qf --qf '%{NAME}\n' -- "$file" 2>/dev/null | head -n 1 || true
  fi
}

assert_installable() { # DEST
  local dest=$1 resolved candidate owner
  case $dest in
    /usr/bin/* | /bin/*) die "refusing to overwrite a packaged system path: $dest" 1 ;;
  esac
  resolved=$(readlink -f -- "$dest" 2>/dev/null || true)
  case $resolved in
    /usr/bin/* | /bin/*) die "refusing $dest: it resolves to $resolved" 1 ;;
  esac
  for candidate in "$dest" "$resolved"; do
    [[ -n $candidate && -e $candidate ]] || continue
    owner=$(package_owner "$candidate")
    [[ -z $owner ]] ||
      die "refusing to overwrite package-owned $candidate (package: $owner)" 1
  done
}

if ((${#sudo_cmd[@]})); then
  "${sudo_cmd[@]}" install -d -m 0755 -- "$prefix" ||
    die "could not create $prefix with sudo" 1
else
  mkdir -p -- "$prefix" || die "could not create $prefix" 1
fi

install_one() { # NAME
  local name=$1 src=$SOURCE_DIR/$1 dest=$prefix/$1 staged=$prefix/$1.new
  staged_files+=("$staged")
  assert_installable "$dest"
  if ((${#sudo_cmd[@]})); then
    "${sudo_cmd[@]}" rm -f -- "$staged" || die "could not clear $staged" 1
    "${sudo_cmd[@]}" cp -f -- "$src" "$staged" || die "could not stage $staged" 1
    "${sudo_cmd[@]}" chmod 0755 -- "$staged" || die "could not chmod $staged" 1
    "${sudo_cmd[@]}" mv -f -- "$staged" "$dest" || die "could not publish $dest" 1
  else
    rm -f -- "$staged" || die "could not clear $staged" 1
    cp -f -- "$src" "$staged" || die "could not stage $staged" 1
    chmod 0755 -- "$staged" || die "could not chmod $staged" 1
    mv -f -- "$staged" "$dest" || die "could not publish $dest" 1
  fi
  [[ -x $dest ]] || die "installed $dest is not executable" 1
}

install_one tint2
install_one tint2-send

installed_version=$("$prefix/tint2" --version 2>&1) ||
  die "installed tint2 cannot report --version" 1
[[ $installed_version == "tint2 version 17.0.2 (tint2-rs "* ]] ||
  die "installed tint2 reports '$installed_version', expected tint2-rs 17.0.2" 1

test_output=$("$prefix/tint2" --test 2>&1) ||
  die "installed tint2 --test failed to run" 1
if grep -q 'tests failed' <<<"$test_output"; then
  printf '%s\n' "$test_output" >&2
  die "installed tint2 --test reported failures" 1
fi
grep -qE 'Running [1-9][0-9]* tests' <<<"$test_output" ||
  die "installed tint2 --test ran no tests" 1

echo "install-tint2-rs: installed $installed_version into $prefix"
sha256sum -- "$prefix/tint2" "$prefix/tint2-send"
printf '%s\n' "$test_output" | tail -n 1

resolved_tint2=$(type -P tint2 || true)
if [[ -z $resolved_tint2 ]]; then
  echo "install-tint2-rs: WARNING: tint2 is not in PATH; add $prefix to PATH" >&2
elif [[ $(readlink -f -- "$resolved_tint2") != $(readlink -f -- "$prefix/tint2") ]]; then
  echo "install-tint2-rs: WARNING: command -v tint2 is $resolved_tint2, not $prefix/tint2;" >&2
  echo "install-tint2-rs: put $prefix before /usr/bin in the session PATH" >&2
fi

