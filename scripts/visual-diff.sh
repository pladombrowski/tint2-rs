#!/usr/bin/env bash
# Compare two tint2 binaries inside an existing Xephyr lab.
#
# The lab must already be running (scripts/xephyr-lab.sh), because the harness
# never starts or stops X servers and never talks to the live display. Panels
# are started sequentially with the same fixtures, their normalized window
# properties must match exactly, then their pixels are compared.
set -euo pipefail

readonly SCRIPT_DIR=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
readonly REPO_ROOT=$(cd -- "$SCRIPT_DIR/.." && pwd)
readonly LAB_ROOT=${TMPDIR:-/tmp}/tint2-rs-lab
out_dir=
readonly TINT2_SEND=/usr/bin/tint2-send

usage() {
  cat <<'EOF'
usage: visual-diff.sh --config PATH --name NAME [--display N] [--same-binary]
                      [--binary-a PATH] [--binary-b PATH] [--threshold RATIO]
                      [--hide] [--out-dir DIR] [--expect-panels N]
                      [--task-geometry]

Runs binary A (default /usr/bin/tint2) and binary B (default
target/debug/tint2) in an already-running Xephyr lab, one after the other, with
identical fixtures. Window geometry/properties are compared first; only then
are the panel pixels compared. Artifacts go to --out-dir (default
${TMPDIR:-/tmp}/tint2-rs-diff/).

  --same-binary   run binary A twice and require AE=0 and RMSE=0
  --threshold     maximum AE/pixel ratio (default 0.005)
  --hide          send `tint2-send hide` before capturing (autohide strips)
  --out-dir       artifact/status directory (created if missing)
  --expect-panels fail unless both sides create exactly N tint2 windows
  --task-geometry capture and compare the lab fixtures'
                  _NET_WM_ICON_GEOMETRY (multi-monitor task filtering)

Exit status: 0 pass, 1 image/geometry mismatch, 2 usage or environment error.
EOF
}

die() {
  if [[ -n ${name:-} && -n ${mode:-} && -n ${OUT_DIR:-} && -d ${OUT_DIR:-} ]] &&
    (( ${status_written:-0} == 0 )); then
    printf 'name=%s mode=%s panels=NA AE=NA RMSE=NA AE_ratio=NA threshold=%s result=FAIL reason=environment_error\n' \
      "$name" "$mode" "${threshold:-0.005}" >"$OUT_DIR/$name-metrics.txt"
    status_written=1
  fi
  echo "visual-diff: ERROR: $*" >&2
  exit 2
}

config=
name=
display=99
same_binary=0
send_action=show
binary_a=/usr/bin/tint2
binary_b=
threshold=0.005
expect_panels=
task_geometry=0

while (($#)); do
  case $1 in
    --config)
      (($# >= 2)) || die "--config needs a value"
      config=$2
      shift 2
      ;;
    --name)
      (($# >= 2)) || die "--name needs a value"
      name=$2
      shift 2
      ;;
    --display)
      (($# >= 2)) || die "--display needs a value"
      display=$2
      shift 2
      ;;
    --same-binary)
      same_binary=1
      shift
      ;;
    --hide)
      send_action=hide
      shift
      ;;
    --out-dir)
      (($# >= 2)) || die "--out-dir needs a value"
      out_dir=$2
      shift 2
      ;;
    --expect-panels)
      (($# >= 2)) || die "--expect-panels needs a value"
      expect_panels=$2
      shift 2
      ;;
    --task-geometry)
      task_geometry=1
      shift
      ;;
    --binary-a)
      (($# >= 2)) || die "--binary-a needs a value"
      binary_a=$2
      shift 2
      ;;
    --binary-b)
      (($# >= 2)) || die "--binary-b needs a value"
      binary_b=$2
      shift 2
      ;;
    --threshold)
      (($# >= 2)) || die "--threshold needs a value"
      threshold=$2
      shift 2
      ;;
    -h | --help)
      usage
      exit 0
      ;;
    *)
      usage >&2
      die "unknown argument: $1"
      ;;
  esac
done

[[ -n $config ]] || die "--config is required"
[[ -n $name ]] || die "--name is required"
[[ $name =~ ^[A-Za-z0-9][A-Za-z0-9._-]*$ ]] ||
  die "name must match [A-Za-z0-9][A-Za-z0-9._-]*: $name"
[[ $display =~ ^[1-9][0-9]*$ ]] ||
  die "display must be a positive integer without leading zeros: $display"
display=$((10#$display))
((display >= 1 && display <= 255)) ||
  die "refusing display :$display (never :0, never out of range)"
[[ $threshold =~ ^[0-9]+([.][0-9]+)?$ ]] ||
  die "threshold must be a non-negative number: $threshold"
[[ -z $expect_panels || $expect_panels =~ ^[1-9][0-9]*$ ]] ||
  die "--expect-panels must be a positive integer: $expect_panels"
[[ -f $config ]] || die "config not found: $config"
config=$(readlink -f -- "$config")
[[ -n $out_dir ]] || out_dir=${TMPDIR:-/tmp}/tint2-rs-diff
mkdir -p "$out_dir" || die "could not create output directory: $out_dir"
OUT_DIR=$(readlink -f -- "$out_dir")

# Compute clock sensitivity once. Only clock-bearing configs need minute
# alignment, minute recording, and pair retries.
clock_sensitive=0
if grep -qE '^[[:space:]]*time[12]_format[[:space:]]*=' "$config"; then
  clock_sensitive=1
  if grep -qE '^[[:space:]]*time[12]_format[[:space:]]*=.*%S' "$config"; then
    echo "visual-diff: WARNING: clock format contains %S; pixel comparison may be flaky" >&2
  fi
fi

# --- Output and status ----------------------------------------------------
# Set up the artifact/status area before touching the lab so an environment
# failure cannot leave a previous run's PASS metrics in place.
mkdir -p "$OUT_DIR"
if ((same_binary)); then
  label_a=a
  label_b=b
  mode=same-binary
else
  label_a=c
  label_b=rust
  mode=dual-binary
fi
status_written=0

# Start from a clean artifact set for this name so stale panelN files from a
# previous, wider run can never be mistaken for this run's output.
rm -f "$OUT_DIR/$name"-*.png "$OUT_DIR/$name"-*.properties \
  "$OUT_DIR/$name"-*.diff "$OUT_DIR/$name"-metrics.txt

write_status_file() { # reason
  local reason=$1
  printf 'name=%s mode=%s panels=NA AE=NA RMSE=NA AE_ratio=NA threshold=%s result=FAIL reason=%s\n' \
    "$name" "$mode" "$threshold" "$reason" >"$OUT_DIR/$name-metrics.txt"
  status_written=1
}


# Every X command below must target the lab; the caller's DISPLAY may be :0.
export DISPLAY=":$display"

if ((same_binary)) && [[ -n $binary_b ]]; then
  die "--binary-b is not allowed together with --same-binary"
fi

resolve_binary() { # PATH-or-command -> absolute executable
  local path=$1
  if [[ $path != */* ]]; then
    path=$(command -v "$path" 2>/dev/null || true)
  fi
  [[ -n $path && -x $path ]] || return 1
  readlink -f -- "$path"
}

binary_a_arg=$binary_a
binary_a=$(resolve_binary "$binary_a") ||
  die "binary A is not executable: $binary_a_arg"
if ((same_binary)); then
  binary_b=$binary_a
else
  [[ -n $binary_b ]] || binary_b=$REPO_ROOT/target/debug/tint2
  binary_b=$(resolve_binary "$binary_b") ||
    die "binary B is not executable: build it or pass --binary-b"
fi

for tool in xdotool xprop xwininfo import compare identify awk sort sed grep \
  readlink setsid timeout xdpyinfo date wc tr head diff cp paste; do
  command -v "$tool" >/dev/null 2>&1 || die "missing required tool: $tool"
done
[[ -x $TINT2_SEND ]] || die "missing $TINT2_SEND"

# --- Process identity -----------------------------------------------------
proc_comm() { # PID
  cat "/proc/$1/comm" 2>/dev/null
}

proc_starttime() { # PID -> starttime (field 22)
  local pid=$1 stat rest
  [[ -r /proc/$pid/stat ]] || return 1
  stat=$(<"/proc/$pid/stat") || return 1
  rest=${stat##*) }
  # shellcheck disable=SC2086
  set -- $rest
  [[ ${20:-} =~ ^[0-9]+$ ]] || return 1
  printf '%s\n' "${20}"
}

proc_pgrp() { # PID -> process group id (field 5)
  local pid=$1 stat rest
  [[ -r /proc/$pid/stat ]] || return 1
  stat=$(<"/proc/$pid/stat") || return 1
  rest=${stat##*) }
  # shellcheck disable=SC2086
  set -- $rest
  [[ ${3:-} =~ ^[0-9]+$ ]] || return 1
  printf '%s\n' "${3}"
}

proc_cmdline() { # PID -> NUL-separated argv as spaces
  tr '\0' ' ' <"/proc/$1/cmdline" 2>/dev/null
}

identity_ok() { # PID comm starttime cmdline-token
  local pid=$1 comm=$2 start=$3 token=$4
  [[ -r /proc/$pid/stat ]] || return 1
  [[ $(proc_comm "$pid" 2>/dev/null || true) == "$comm" ]] || return 1
  [[ $(proc_starttime "$pid" 2>/dev/null || true) == "$start" ]] || return 1
  [[ $(proc_cmdline "$pid" 2>/dev/null || true) == *"$token"* ]] || return 1
}

# --- Require the lab ------------------------------------------------------
readonly pidfile=$LAB_ROOT/display-$display.pid
[[ -f $pidfile ]] ||
  die "no lab for :$display; start one with ./scripts/xephyr-lab.sh --display $display"

pidfile_get() { # KEY
  awk -F= -v k="$1" '$1 == k { sub(/^[^=]*=/, ""); print; exit }' "$pidfile"
}
pidfile_proc_entries() { # ROLE -> pid|comm|starttime|token, full identity
  awk -F'|' -v r="$1" '
    $1 == "PROC" && $2 == r {
      printf "%s|%s|%s|%s\n", $3, $4, $5, $6
    }' "$pidfile"
}
[[ $(pidfile_get DISPLAY) == ":$display" ]] ||
  die "pidfile $pidfile does not describe display :$display"

xephyr=
xephyr_ok=0
while IFS='|' read -r pid comm start token; do
  [[ -n $pid && -n $comm && -n $start && -n $token ]] || continue
  if identity_ok "$pid" "$comm" "$start" "$token"; then
    xephyr=$pid
    xephyr_ok=1
    break
  fi
done < <(pidfile_proc_entries xephyr)
((xephyr_ok)) ||
  die "lab Xephyr identity missing or mismatched in $pidfile"

openbox=
openbox_ok=0
while IFS='|' read -r pid comm start token; do
  [[ -n $pid && -n $comm && -n $start && -n $token ]] || continue
  if identity_ok "$pid" "$comm" "$start" "$token"; then
    openbox=$pid
    openbox_ok=1
    break
  fi
done < <(pidfile_proc_entries openbox)
((openbox_ok)) ||
  die "lab Openbox identity missing or mismatched in $pidfile"

timeout 1 xdpyinfo -display ":$display" >/dev/null 2>&1 ||
  die "display :$display is not reachable"

for fixture in fixture-alpha fixture-beta; do
  fixt_wid=$(timeout 1 xdotool search --name "^$fixture$" 2>/dev/null |
    head -n 1 || true)
  [[ -n $fixt_wid ]] || die "lab fixture $fixture is missing; restart the lab"
done
fixtures_alive=0
while IFS='|' read -r pid comm start token; do
  [[ -n $pid && -n $comm && -n $start && -n $token ]] || continue
  identity_ok "$pid" "$comm" "$start" "$token" &&
    fixtures_alive=$((fixtures_alive + 1))
done < <(pidfile_proc_entries fixture)
((fixtures_alive >= 2)) ||
  die "lab fixture process identities are missing/mismatched; restart the lab"

probe_window_count() { # exact count; 124/other = probe failure, not zero
  local out rc=0
  out=$(timeout 1 xdotool search --name '^tint2$' 2>/dev/null) || rc=$?
  if ((rc == 124)); then
    return 124
  fi
  if ((rc > 1)); then
    return "$rc"
  fi
  printf '%s\n' "$out" | sed '/^$/d' | wc -l
}

if ! existing_windows=$(probe_window_count); then
  die "could not probe tint2 windows on :$display (xdotool timeout/error)"
fi
if ((existing_windows != 0)); then
  die "a tint2 panel is already running on :$display; stop it before diffing"
fi

tmpdir=$(mktemp -d "$LAB_ROOT/diff-$name.XXXXXX")
active_panel_pid=
active_panel_comm=
active_panel_start=
active_panel_token=

cleanup() {
  local status=$?
  trap - EXIT INT TERM
  set +e
  if [[ -n $active_panel_pid ]] && declare -F stop_panel >/dev/null; then
    stop_panel "$active_panel_pid" "$active_panel_comm" \
      "$active_panel_start" "$active_panel_token"
  fi
  rm -rf "$tmpdir"
  exit "$status"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

# --- Helpers --------------------------------------------------------------
read_geom() { # WINDOW -> "W H X Y"
  local out
  out=$(timeout 1 xwininfo -id "$1" 2>/dev/null) || return 1
  printf '%s\n' "$out" | awk '
    /Absolute upper-left X:/ { x = $NF }
    /Absolute upper-left Y:/ { y = $NF }
    /^  Width:/  { w = $2 }
    /^  Height:/ { h = $2 }
    END {
      if (w == "" || h == "" || x == "" || y == "") exit 1
      print w, h, x, y
    }'
}

read_depth() { # WINDOW
  local out
  out=$(timeout 1 xwininfo -id "$1" 2>/dev/null) || return 1
  printf '%s\n' "$out" | awk '/^  Depth:/ { print $2; exit }'
}

search_windows() {
  timeout 1 xdotool search --name '^tint2$' 2>/dev/null | sort -n || true
}

ordered_windows() {
  local w geom ww hh x y rows=()
  for w in $(search_windows); do
    geom=$(read_geom "$w") || return 1
    read -r ww hh x y <<<"$geom"
    rows+=("$x $y $ww $hh $w")
  done
  ((${#rows[@]} > 0)) || return 1
  printf '%s\n' "${rows[@]}" | sort -n -k1,1 -k2,2 -k3,3 -k4,4 |
    awk '{ print $5 }'
}

prop_raw() { # WINDOW PROPERTY -> raw line, __PROBE_TIMEOUT__, or __PROBE_ERROR_rc__
  local out rc=0
  out=$(timeout 1 xprop -id "$1" "$2" 2>/dev/null) || rc=$?
  if ((rc == 124)); then
    printf '__PROBE_TIMEOUT__\n'
  elif ((rc != 0)); then
    printf '__PROBE_ERROR_%s__\n' "$rc"
  else
    printf '%s\n' "$out"
  fi
}

prop_atoms() { # WINDOW PROPERTY -> sorted atom set or none
  local raw value
  raw=$(prop_raw "$1" "$2")
  if [[ $raw == __PROBE_*__ ]]; then
    printf '%s\n' "$raw"
    return 0
  fi
  value=$(printf '%s\n' "$raw" | sed -n 's/^[^=]*= //p')
  value=$(printf '%s\n' "$value" | tr ',' '\n' |
    sed 's/^[[:space:]]*//; s/[[:space:]]*$//' | sed '/^$/d' | sort |
    paste -sd, - || true)
  [[ -n $value ]] || value=none
  printf '%s\n' "$value"
}

prop_cardinals() { # WINDOW PROPERTY -> ordered list or none
  local raw value
  raw=$(prop_raw "$1" "$2")
  if [[ $raw == __PROBE_*__ ]]; then
    printf '%s\n' "$raw"
    return 0
  fi
  value=$(printf '%s\n' "$raw" | sed -n 's/^[^=]*= //p')
  value=$(printf '%s\n' "$value" | tr ',' '\n' |
    sed 's/^[[:space:]]*//; s/[[:space:]]*$//' | sed '/^$/d' |
    paste -sd, - || true)
  [[ -n $value ]] || value=none
  printf '%s\n' "$value"
}

prop_string() { # WINDOW PROPERTY
  local raw value
  raw=$(prop_raw "$1" "$2")
  if [[ $raw == __PROBE_*__ ]]; then
    printf '%s\n' "$raw"
    return 0
  fi
  value=$(printf '%s\n' "$raw" | sed -n 's/^[^=]*= //p')
  [[ -n $value ]] || value=none
  printf '%s\n' "$value"
}

capture_props() { # WINDOW OUTFILE
  local w=$1 out=$2 geom ww hh x y depth
  geom=$(read_geom "$w") || return 1
  read -r ww hh x y <<<"$geom"
  depth=$(read_depth "$w") || return 1
  {
    printf 'WIDTH=%s\n' "$ww"
    printf 'HEIGHT=%s\n' "$hh"
    printf 'X=%s\n' "$x"
    printf 'Y=%s\n' "$y"
    printf 'DEPTH=%s\n' "$depth"
    printf 'WINDOW_TYPE=%s\n' "$(prop_atoms "$w" _NET_WM_WINDOW_TYPE)"
    printf 'WM_STATE=%s\n' "$(prop_atoms "$w" _NET_WM_STATE)"
    printf 'WM_CLASS=%s\n' "$(prop_string "$w" WM_CLASS)"
    printf 'WM_NAME=%s\n' "$(prop_string "$w" WM_NAME)"
    printf 'NET_WM_NAME=%s\n' "$(prop_string "$w" _NET_WM_NAME)"
    printf 'STRUT=%s\n' "$(prop_cardinals "$w" _NET_WM_STRUT)"
    printf 'STRUT_PARTIAL=%s\n' "$(prop_cardinals "$w" _NET_WM_STRUT_PARTIAL)"
  } >"$out"
  if grep -q '__PROBE_' "$out"; then
    echo "visual-diff: xprop probe failed/timed out for window $w" >&2
    return 1
  fi
}

start_detached() { # LOG PIDFILE COMMAND...
  local log=$1 pidf=$2
  shift 2
  rm -f "$pidf"
  setsid bash -c 'echo $$ >"$1"; shift; exec "$@"' _ "$pidf" "$@" \
    >"$log" 2>&1 </dev/null &
  local i
  for i in {1..200}; do
    if [[ -s $pidf ]]; then
      cat "$pidf"
      return 0
    fi
    sleep 0.01
  done
  echo "visual-diff: failed to spawn: $*" >&2
  tail -n 20 "$log" >&2 || true
  return 1
}

signal_term() { # PID comm starttime token
  local pid=$1 comm=$2 start=$3 token=$4
  identity_ok "$pid" "$comm" "$start" "$token" || return 1
  if [[ $(proc_pgrp "$pid" 2>/dev/null || true) == "$pid" ]]; then
    kill -TERM -- "-$pid" 2>/dev/null || kill -TERM "$pid" 2>/dev/null || true
  else
    kill -TERM "$pid" 2>/dev/null || true
  fi
}

signal_kill() { # PID comm starttime token
  local pid=$1 comm=$2 start=$3 token=$4
  identity_ok "$pid" "$comm" "$start" "$token" || return 1
  if [[ $(proc_pgrp "$pid" 2>/dev/null || true) == "$pid" ]]; then
    kill -KILL -- "-$pid" 2>/dev/null || kill -KILL "$pid" 2>/dev/null || true
  else
    kill -KILL "$pid" 2>/dev/null || true
  fi
}

stop_panel() { # PID comm starttime cmdline-token (must be this script's panel)
  local pid=$1 comm=$2 start=$3 token=$4 i wins
  [[ $pid =~ ^[0-9]+$ ]] || return 0
  if [[ ! -d /proc/$pid ]]; then
    if ! wins=$(probe_window_count); then
      echo "visual-diff: could not probe windows for stopped panel PID $pid" >&2
      return 1
    fi
    if ((wins == 0)); then
      return 0
    fi
    echo "visual-diff: panel PID $pid is gone but $wins tint2 window(s) remain" >&2
    return 1
  fi
  if ! identity_ok "$pid" "$comm" "$start" "$token"; then
    echo "visual-diff: REFUSING to signal panel PID $pid: comm/starttime/cmdline identity mismatch" >&2
    return 1
  fi
  echo "visual-diff: TERM panel pid $pid"
  signal_term "$pid" "$comm" "$start" "$token" || true
  for i in {1..50}; do
    identity_ok "$pid" "$comm" "$start" "$token" || break
    sleep 0.1
  done
  if identity_ok "$pid" "$comm" "$start" "$token"; then
    echo "visual-diff: KILL panel pid $pid" >&2
    signal_kill "$pid" "$comm" "$start" "$token" || true
    for i in {1..20}; do
      identity_ok "$pid" "$comm" "$start" "$token" || break
      sleep 0.1
    done
  fi
  for i in {1..20}; do
    if ! identity_ok "$pid" "$comm" "$start" "$token"; then
      if ! wins=$(probe_window_count); then
        sleep 0.1
        continue
      fi
      if ((wins == 0)); then
        return 0
      fi
    fi
    sleep 0.1
  done
  return 1
}

geometry_snapshot() {
  local w geom
  for w in $(search_windows); do
    geom=$(read_geom "$w") || return 1
    printf '%s %s\n' "$w" "$geom"
  done
}

wait_geometry_stable() { # PID -> 0 when two snapshots agree
  local pid=$1 deadline=$((SECONDS + 5)) a b stable=0
  while ((SECONDS < deadline)); do
    [[ -d /proc/$pid ]] || return 1
    a=$(geometry_snapshot) || return 1
    sleep 0.25
    b=$(geometry_snapshot) || return 1
    if [[ -n $a && $a == "$b" ]]; then
      stable=$((stable + 1))
      ((stable >= 2)) && return 0
    else
      stable=0
    fi
  done
  return 1
}

focus_fixture() {
  local w
  w=$(timeout 1 xdotool search --name '^fixture-alpha$' 2>/dev/null |
    head -n 1 || true)
  [[ -n $w ]] || return 1
  if ! timeout 1 xdotool windowactivate --sync "$w" >/dev/null 2>&1; then
    timeout 1 xdotool windowactivate "$w" >/dev/null 2>&1 || true
  fi
  sleep 0.1
}

minute_key() {
  date +%Y%m%d%H%M
}

# Capture `_NET_WM_ICON_GEOMETRY` for the three lab fixtures. The property is
# published by the panel that owns each task, so it proves per-monitor task
# filtering without extra debug dumps.
capture_task_geometry() { # DIR
  local dir=$1 name w raw
  for name in fixture-alpha fixture-beta fixture-gamma; do
    w=$(timeout 1 xdotool search --name "^$name$" 2>/dev/null |
      head -n 1 || true)
    if [[ -z $w ]]; then
      printf '%s missing-window\n' "$name" >"$dir/task-$name.geom"
      continue
    fi
    raw=$(timeout 1 xprop -id "$w" _NET_WM_ICON_GEOMETRY 2>/dev/null || true)
    printf '%s %s\n' "$name" "${raw:-<xprop-failed>}" >"$dir/task-$name.geom"
  done
}

# Align the wall clock so both runs render the same %H:%M in the panel clock.
# Require at least 20 s of headroom before the next minute boundary; run_side
# additionally re-checks the minute immediately before and after every capture
# and refuses to compare captures from different minutes. Configs without a
# clock skip every minute operation.
maybe_align_clock() {
  ((clock_sensitive)) || return 0
  local sec remaining wait_s
  sec=$(date +%S)
  sec=$((10#$sec))
  remaining=$((60 - sec))
  if ((remaining < 20)); then
    wait_s=$((remaining + 1))
    echo "visual-diff: waiting ${wait_s}s for a fresh clock minute (need 20s headroom)"
    sleep "$wait_s"
  fi
}

abort_clock_crossing() { # message
  echo "visual-diff: $1; refusing to compare captures from different minutes" >&2
  if ! stop_panel "$active_panel_pid" "$active_panel_comm" \
    "$active_panel_start" "$active_panel_token"; then
    return 1
  fi
  active_panel_pid=
  return 4
}

run_side() { # SIDE BINARY DIR EXPECTED-MINUTE
  local side=$1 bin=$2 dir=$3 expected_minute=${4:-}
  local pid w wins i deadline last stable try geom ww hh x y iw ih png
  local comm run_minute rc existing_windows remaining_windows
  mkdir -p "$dir"
  if ! existing_windows=$(probe_window_count); then
    echo "visual-diff: could not probe tint2 windows before $side" >&2
    return 1
  fi
  if ((existing_windows != 0)); then
    echo "visual-diff: a tint2 panel is still running before $side" >&2
    return 1
  fi
  focus_fixture ||
    echo "visual-diff: WARNING: could not activate fixture-alpha" >&2
  pid=$(start_detached "$tmpdir/$side-tint2.log" "$tmpdir/$side.pid" \
    "$bin" -c "$config") || return 1
  active_panel_pid=$pid
  active_panel_token=$config
  active_panel_start=$(proc_starttime "$pid" 2>/dev/null || true)
  if [[ -z $active_panel_start ]]; then
    echo "visual-diff: could not read starttime for $side PID $pid" >&2
    return 1
  fi
  # The spawn wrapper may still be between fork and exec for a few ms.
  for i in {1..20}; do
    comm=$(proc_comm "$pid" 2>/dev/null || true)
    [[ -n $comm && $comm != bash ]] && break
    sleep 0.05
  done
  active_panel_comm=${comm:-}
  printf '%s\n' "$pid" >"$dir/panel.pid"

  deadline=$((SECONDS + 10))
  last=
  stable=0
  wins=
  while ((SECONDS < deadline)); do
    if [[ ! -d /proc/$pid ]]; then
      echo "visual-diff: $side tint2 exited before creating a panel" >&2
      tail -n 30 "$tmpdir/$side-tint2.log" >&2 || true
      return 1
    fi
    wins=$(search_windows | tr '\n' ' ')
    if [[ -n $wins ]]; then
      if [[ $wins == "$last" ]]; then
        stable=$((stable + 1))
      else
        stable=0
        last=$wins
      fi
      ((stable >= 3)) && break
    fi
    sleep 0.1
  done
  if [[ -z $wins ]]; then
    echo "visual-diff: $side tint2 created no window named 'tint2'" >&2
    tail -n 30 "$tmpdir/$side-tint2.log" >&2 || true
    return 1
  fi
  comm=$(proc_comm "$pid" 2>/dev/null || true)
  if [[ -z $comm ]]; then
    echo "visual-diff: $side PID $pid disappeared after mapping" >&2
    return 1
  fi
  active_panel_comm=$comm

  if ! DISPLAY=":$display" "$TINT2_SEND" "$send_action" >"$tmpdir/$side-send.log" 2>&1; then
    echo "visual-diff: $TINT2_SEND $send_action failed for $side" >&2
    cat "$tmpdir/$side-send.log" >&2 || true
    return 1
  fi
  if ! wait_geometry_stable "$pid"; then
    echo "visual-diff: $side panel geometry did not stabilise" >&2
    return 1
  fi

  if ((clock_sensitive)); then
    run_minute=$(minute_key)
    if [[ -n $expected_minute && $run_minute != "$expected_minute" ]]; then
      rc=0
      abort_clock_crossing "clock minute crossed before $side capture" || rc=$?
      return "$rc"
    fi
  fi

  wins=()
  mapfile -t wins < <(ordered_windows)
  if ((${#wins[@]} == 0)); then
    echo "visual-diff: could not order $side panel windows" >&2
    return 1
  fi
  for i in "${!wins[@]}"; do
    w=${wins[$i]}
    if ! timeout 1 xwininfo -id "$w" | grep -q 'Map State: IsViewable'; then
      echo "visual-diff: $side panel $i is not viewable" >&2
      return 1
    fi
    capture_props "$w" "$dir/panel$i.props" || return 1
    if ((clock_sensitive)); then
      if [[ $(minute_key) != "$run_minute" ]]; then
        rc=0
        abort_clock_crossing "clock minute crossed before $side panel $i capture" || rc=$?
        return "$rc"
      fi
    fi
    png=$dir/panel$i.png
    rm -f "$png"
    for try in 1 2 3; do
      if timeout 5 import -window "$w" "$png" >/dev/null \
        2>"$tmpdir/import-$side-$i.log"; then
        break
      fi
      sleep 0.1
    done
    if [[ ! -s $png ]]; then
      echo "visual-diff: import failed for $side panel $i" >&2
      cat "$tmpdir/import-$side-$i.log" >&2 || true
      return 1
    fi
    if ((clock_sensitive)); then
      if [[ $(minute_key) != "$run_minute" ]]; then
        rc=0
        abort_clock_crossing "clock minute crossed during $side panel $i capture" || rc=$?
        return "$rc"
      fi
    fi
    read -r iw ih < <(identify -format '%w %h\n' "$png") || return 1
    geom=$(read_geom "$w") || return 1
    read -r ww hh x y <<<"$geom"
    if [[ $iw != "$ww" || $ih != "$hh" ]]; then
      echo "visual-diff: capture is ${iw}x${ih}, expected ${ww}x${hh}" >&2
      return 1
    fi
  done
  if ((clock_sensitive)); then
    if [[ $(minute_key) != "$run_minute" ]]; then
      rc=0
      abort_clock_crossing "clock minute crossed after $side capture" || rc=$?
      return "$rc"
    fi
    printf '%s\n' "$run_minute" >"$dir/minute"
  fi
  printf '%s\n' "${#wins[@]}" >"$dir/count"

  if ((task_geometry)); then
    capture_task_geometry "$dir"
  fi

  stop_panel "$pid" "$active_panel_comm" "$active_panel_start" "$config" || {
    echo "visual-diff: could not stop $side tint2 cleanly" >&2
    return 1
  }
  active_panel_pid=
  sleep 0.1
  if ! remaining_windows=$(probe_window_count); then
    echo "visual-diff: could not verify panel removal after $side" >&2
    return 1
  fi
  if ((remaining_windows != 0)); then
    echo "visual-diff: tint2 windows remain after stopping $side" >&2
    return 1
  fi
}

# --- Run both binaries ----------------------------------------------------
attempt=0
while :; do
  maybe_align_clock
  rm -rf "$tmpdir/c" "$tmpdir/rust"

  rc=0
  run_side c "$binary_a" "$tmpdir/c" "" || rc=$?
  if ((rc == 4)); then
    if ((attempt >= 1)); then
      write_status_file clock_crossed
      die "clock minute crossed between captures after retry"
    fi
    attempt=1
    echo "visual-diff: retrying the pair after a clock-minute change"
    continue
  fi
  if ((rc != 0)); then
    write_status_file run_failed
    die "run A ($binary_a) failed"
  fi

  minute_a=
  if ((clock_sensitive)); then
    if ! minute_a=$(<"$tmpdir/c/minute"); then
      write_status_file artifacts_missing
      die "run A did not record its capture minute"
    fi
  fi
  rc=0
  run_side rust "$binary_b" "$tmpdir/rust" "${minute_a:-}" || rc=$?
  if ((rc == 4)); then
    if ((attempt >= 1)); then
      write_status_file clock_crossed
      die "clock minute crossed between captures after retry"
    fi
    attempt=1
    echo "visual-diff: retrying the pair after a clock-minute change"
    continue
  fi
  if ((rc != 0)); then
    write_status_file run_failed
    die "run B ($binary_b) failed"
  fi
  break
done

if ! count_a=$(cat "$tmpdir/c/count"); then
  write_status_file artifacts_missing
  die "run A did not record a panel count"
fi
if ! count_b=$(cat "$tmpdir/rust/count"); then
  write_status_file artifacts_missing
  die "run B did not record a panel count"
fi
if [[ $count_a != "$count_b" ]]; then
  write_status_file panel_count_mismatch
  echo "visual-diff: FAIL: panel count differs: A=$count_a B=$count_b" >&2
  exit 1
fi
if [[ -n $expect_panels && $count_a != "$expect_panels" ]]; then
  write_status_file unexpected_panel_count
  echo "visual-diff: FAIL: expected $expect_panels panel(s), got $count_a" >&2
  exit 1
fi

artifact_base() { # INDEX
  if [[ $count_a -eq 1 ]]; then
    printf '%s\n' "$name"
  else
    printf '%s-panel%s\n' "$name" "$1"
  fi
}

# Normalized window properties first: a pixel diff is meaningless if the
# panels are not in the same place, depth or EWMH state.
for ((i = 0; i < count_a; i++)); do
  base=$(artifact_base "$i")
  if ! diff -u "$tmpdir/c/panel$i.props" "$tmpdir/rust/panel$i.props" \
    >"$tmpdir/panel$i.props.diff"; then
    cp "$tmpdir/c/panel$i.props" "$OUT_DIR/$base-$label_a.properties"
    cp "$tmpdir/rust/panel$i.props" "$OUT_DIR/$base-$label_b.properties"
    cp "$tmpdir/panel$i.props.diff" "$OUT_DIR/$base-props.diff"
    write_status_file property_mismatch
    echo "visual-diff: FAIL: normalized properties differ for $base" >&2
    cat "$tmpdir/panel$i.props.diff" >&2
    exit 1
  fi
done

if ((task_geometry)); then
  for fixture in fixture-alpha fixture-beta fixture-gamma; do
    cp "$tmpdir/c/task-$fixture.geom" "$OUT_DIR/$name-$fixture-$label_a.task"
    cp "$tmpdir/rust/task-$fixture.geom" "$OUT_DIR/$name-$fixture-$label_b.task"
    if ! diff -u "$tmpdir/c/task-$fixture.geom" \
      "$tmpdir/rust/task-$fixture.geom" >"$tmpdir/task-$fixture.diff"; then
      cp "$tmpdir/task-$fixture.diff" "$OUT_DIR/$name-$fixture-task.diff"
      write_status_file task_geometry_mismatch
      echo "visual-diff: FAIL: task geometry differs for $fixture" >&2
      cat "$tmpdir/task-$fixture.diff" >&2
      exit 1
    fi
  done
fi

# --- Pixels ---------------------------------------------------------------
total_ae=0
total_pixels=0
max_rmse=0
exact_zero=1
panel_lines=()

for ((i = 0; i < count_a; i++)); do
  base=$(artifact_base "$i")
  png_a=$tmpdir/c/panel$i.png
  png_b=$tmpdir/rust/panel$i.png
  diff_png=$OUT_DIR/$base-diff.png
  cp "$png_a" "$OUT_DIR/$base-$label_a.png"
  cp "$png_b" "$OUT_DIR/$base-$label_b.png"
  cp "$tmpdir/c/panel$i.props" "$OUT_DIR/$base-$label_a.properties"
  cp "$tmpdir/rust/panel$i.props" "$OUT_DIR/$base-$label_b.properties"

  set +e
  ae_out=$(LC_ALL=C compare -metric AE "$png_a" "$png_b" "$diff_png" \
    2>&1 >/dev/null)
  ae_rc=$?
  set -e
  if ((ae_rc > 1)); then
    write_status_file image_compare_error
    die "compare AE failed for $base: $ae_out"
  fi
  ae_raw=${ae_out%% *}
  if [[ ! $ae_raw =~ ^[0-9]+([.][0-9]+)?([eE][+-]?[0-9]+)?$ ]]; then
    write_status_file image_compare_error
    die "unexpected AE output for $base: $ae_out"
  fi

  set +e
  rmse_out=$(LC_ALL=C compare -metric RMSE "$png_a" "$png_b" null: \
    2>&1 >/dev/null)
  rmse_rc=$?
  set -e
  if ((rmse_rc > 1)); then
    write_status_file image_compare_error
    die "compare RMSE failed for $base: $rmse_out"
  fi
  rmse_raw=${rmse_out%% *}
  if [[ ! $rmse_raw =~ ^[0-9]+([.][0-9]+)?([eE][+-]?[0-9]+)?$ ]]; then
    write_status_file image_compare_error
    die "unexpected RMSE output for $base: $rmse_out"
  fi

  if [[ $rmse_out =~ \(([0-9.eE+-]+)\) ]]; then
    rmse_norm=${BASH_REMATCH[1]}
  else
    rmse_norm=$(LC_ALL=C awk -v v="$rmse_raw" 'BEGIN { printf "%.9f", v / 65535 }')
  fi

  if ! read -r iw ih < <(identify -format '%w %h\n' "$png_a"); then
    write_status_file image_compare_error
    die "identify failed for $base"
  fi
  pixels=$((iw * ih))
  if ! ratio=$(LC_ALL=C awk -v ae="$ae_raw" -v px="$pixels" \
    'BEGIN { if (px == 0) exit 1; printf "%.9f", ae / px }'); then
    write_status_file image_compare_error
    die "could not compute AE ratio for $base"
  fi
  total_ae=$(LC_ALL=C awk -v a="$total_ae" -v b="$ae_raw" \
    'BEGIN { printf "%.10g", a + b }')
  total_pixels=$((total_pixels + pixels))
  max_rmse=$(LC_ALL=C awk -v a="$max_rmse" -v b="$rmse_norm" \
    'BEGIN { printf "%.9f", (b > a ? b : a) }')
  awk -v a="$ae_raw" -v r="$rmse_raw" \
    'BEGIN { exit !(a == 0 && r == 0) }' || exact_zero=0
  panel_lines+=("$base AE=$ae_raw RMSE=$rmse_raw ratio=$ratio")
done

total_ratio=$(LC_ALL=C awk -v ae="$total_ae" -v px="$total_pixels" \
  'BEGIN { printf "%.9f", ae / px }')

format_metric() { # VALUE -> "0" or a compact non-zero value
  LC_ALL=C awk -v v="$1" 'BEGIN {
    if (v == 0) print "0"
    else printf "%g\n", v
  }'
}

result=PASS
if ! LC_ALL=C awk -v r="$total_ratio" -v t="$threshold" \
  'BEGIN { exit !(r <= t) }'; then
  result=FAIL
fi
if ((same_binary)) && ((exact_zero == 0)); then
  result=FAIL
fi

printf 'name=%s mode=%s panels=%s AE=%s RMSE=%s AE_ratio=%s threshold=%s result=%s\n' \
  "$name" "$mode" "$count_a" "$(format_metric "$total_ae")" \
  "$(format_metric "$max_rmse")" "$total_ratio" "$threshold" "$result" \
  >"$OUT_DIR/$name-metrics.txt"

for line in "${panel_lines[@]}"; do
  echo "visual-diff: $line"
done
echo "visual-diff: $result AE=$total_ae AE_ratio=$total_ratio threshold=$threshold RMSE_max=$max_rmse"
echo "visual-diff: artifacts in $OUT_DIR ($name-*.png, $name-metrics.txt)"

if [[ $result != PASS ]]; then
  exit 1
fi
