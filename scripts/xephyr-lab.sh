#!/usr/bin/env bash
# Start a self-contained Xephyr lab for rendering tint2 in a deterministic
# environment. Never touches the caller's live display (:0); Xephyr runs as a
# client of it but every tool below talks to the lab display only.
set -euo pipefail

readonly LAB_ROOT=${TMPDIR:-/tmp}/tint2-rs-lab
readonly SCRIPT_DIR=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)

usage() {
  cat <<'EOF'
usage: xephyr-lab.sh [--display N] [--geometry WxH] [--heads 1|2]
                     [--geometry2 WxH] [--composite|--no-composite]
                     [--wallpaper solid|tile]

Starts Xephyr :N with a deterministic wallpaper, Openbox, xmessage fixtures and
optionally picom. With --heads 2 the X server exposes two Xinerama heads:
`-screen GEOMETRY -screen GEOMETRY2 +xinerama`; fixtures and the wallpaper use
the combined virtual screen. Writes ${TMPDIR:-/tmp}/tint2-rs-lab/display-N.pid
including HEADS and prints the lab display as an `export DISPLAY=:N` line:
  eval "$(./scripts/xephyr-lab.sh --display 99 | tail -n 1)"
Stop it with ./scripts/stop-lab.sh --display 99.
EOF
}

die() {
  echo "xephyr-lab: ERROR: $*" >&2
  exit 1
}

display=99
geometry=1280x800
geometry2=1024x768
heads=1
composite=1
wallpaper=solid

while (($#)); do
  case $1 in
    --display)
      (($# >= 2)) || die "--display needs a value"
      display=$2
      shift 2
      ;;
    --geometry)
      (($# >= 2)) || die "--geometry needs a value"
      geometry=$2
      shift 2
      ;;
    --geometry2)
      (($# >= 2)) || die "--geometry2 needs a value"
      geometry2=$2
      shift 2
      ;;
    --heads)
      (($# >= 2)) || die "--heads needs a value"
      heads=$2
      shift 2
      ;;
    --composite)
      composite=1
      shift
      ;;
    --no-composite)
      composite=0
      shift
      ;;
    --wallpaper)
      (($# >= 2)) || die "--wallpaper needs a value"
      wallpaper=$2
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

[[ $display =~ ^[1-9][0-9]*$ ]] ||
  die "display must be a positive integer without leading zeros: $display"
display=$((10#$display))
((display >= 1 && display <= 255)) ||
  die "display must be between 1 and 255 (refusing :0 and out-of-range numbers)"
[[ $geometry =~ ^[1-9][0-9]*x[1-9][0-9]*$ ]] ||
  die "geometry must be WxH with positive integers: $geometry"
[[ $geometry2 =~ ^[1-9][0-9]*x[1-9][0-9]*$ ]] ||
  die "geometry2 must be WxH with positive integers: $geometry2"
[[ $heads =~ ^[12]$ ]] || die "--heads must be 1 or 2: $heads"

# Xephyr places multiple -screen geometries side by side under Xinerama:
# the virtual screen is the sum of the widths and the tallest height.
if ((heads == 2)); then
  gw1=${geometry%x*}
  gh1=${geometry#*x}
  gw2=${geometry2%x*}
  gh2=${geometry2#*x}
  screen_geometry=$((gw1 + gw2))x$((gh1 > gh2 ? gh1 : gh2))
else
  screen_geometry=$geometry
fi
case $wallpaper in
  solid | tile) ;;
  *) die "wallpaper must be solid or tile: $wallpaper" ;;
esac

readonly labdir=$LAB_ROOT/lab-$display
readonly pidfile=$LAB_ROOT/display-$display.pid
readonly x_socket=/tmp/.X11-unix/X$display
readonly x_lock=/tmp/.X$display-lock

for tool in Xephyr openbox feh xmessage xdotool xprop xwininfo xdpyinfo \
  setsid python3 sort timeout tr grep tail head; do
  command -v "$tool" >/dev/null 2>&1 || die "missing required tool: $tool"
done
if ((composite)); then
  command -v picom >/dev/null 2>&1 ||
    die "picom is required for --composite (use --no-composite to skip it)"
fi
if command -v magick >/dev/null 2>&1; then
  readonly IM=(magick)
elif command -v convert >/dev/null 2>&1; then
  readonly IM=(convert)
else
  die "missing ImageMagick (magick or convert)"
fi
python3 -c 'import Xlib' >/dev/null 2>&1 ||
  die "python-xlib is not installed (needed to query _NET_WM_CM_S<N>)"
[[ -x "$SCRIPT_DIR/x-cm-owner.py" ]] ||
  die "missing helper: $SCRIPT_DIR/x-cm-owner.py"

# Refuse rather than stealing a display: :0 is the live desktop, and any
# existing socket/lock/reachable server means somebody else owns this number.
if [[ -e $x_socket || -e $x_lock ]]; then
  die "display :$display already has an X socket or lock ($x_socket / $x_lock)"
fi
if timeout 1 xdpyinfo -display ":$display" >/dev/null 2>&1; then
  die "display :$display is already in use"
fi
if [[ -e $pidfile ]]; then
  die "lab pidfile $pidfile already exists; run stop-lab.sh --display $display first"
fi

umask 077
mkdir -p "$LAB_ROOT" "$labdir/xdg"
chmod 700 "$LAB_ROOT" "$labdir"

# role|pid|comm|starttime|token for every process this script starts.
# Cleanup uses the same identity + group-leader guard as stop-lab.sh.
started=()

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

record_started() { # role PID expected-comm token
  local role=$1 pid=$2 expected=$3 token=$4 i comm start
  for i in {1..40}; do
    [[ -d /proc/$pid ]] || return 1
    comm=$(proc_comm "$pid" 2>/dev/null || true)
    [[ -n $comm && $comm == "$expected" ]] && break
    sleep 0.05
  done
  start=$(proc_starttime "$pid") || return 1
  comm=$(proc_comm "$pid" 2>/dev/null || true)
  [[ -n $comm ]] || return 1
  started+=("$role|$pid|$comm|$start|$token")
  [[ $comm == "$expected" ]]
}

# --- Display probing ------------------------------------------------------
# Return the probe exit status and keep stderr in PROBE_TEXT. Callers must
# treat 124 (timeout) and auth/access errors as "not conclusive", never as
# proof that a socket is stale.
probe_display() {
  local out rc
  rc=0
  out=$(timeout 1 xdpyinfo -display ":$display" 2>&1 >/dev/null) || rc=$?
  PROBE_TEXT=$out
  return "$rc"
}

probe_is_auth_error() {
  printf '%s\n' "${PROBE_TEXT:-}" |
    grep -qiE 'authoriz|authentication|access control|no protocol specified|cookie'
}

lock_owner_pid() {
  [[ -f $x_lock ]] || return 1
  local pid
  pid=$(tr -cd '0-9' <"$x_lock" 2>/dev/null || true)
  [[ -n $pid ]] || return 1
  printf '%s\n' "$pid"
}

lock_owner_alive() {
  local pid
  pid=$(lock_owner_pid) || return 1
  [[ -d /proc/$pid ]]
}

remove_socket_if_dead() { # PID of Xephyr that must be gone
  local pid=$1 rc
  [[ -d /proc/$pid ]] && return 0
  rc=0
  probe_display || rc=$?
  ((rc == 1)) || return 0
  probe_is_auth_error && return 0
  lock_owner_alive && return 0
  rm -f "$x_socket"
  if [[ -f $x_lock ]]; then
    rm -f "$x_lock"
  fi
}

write_provisional_pidfile() { # only still-verified survivors
  local tmp=$pidfile.tmp i role pid comm start token
  {
    echo "DISPLAY=:$display"
    echo "LAB_DIR=$labdir"
    echo "GEOMETRY=$geometry"
    echo "GEOMETRY2=$geometry2"
    echo "HEADS=$heads"
    echo "SCREEN=$screen_geometry"
    echo "COMPOSITE=$composite"
    echo "WALLPAPER=$wallpaper"
    for ((i = 0; i < ${#started[@]}; i++)); do
      IFS='|' read -r role pid comm start token <<<"${started[$i]}"
      identity_ok "$pid" "$comm" "$start" "$token" || continue
      printf 'PROC|%s|%s|%s|%s|%s\n' "$role" "$pid" "$comm" "$start" "$token"
    done
  } >"$tmp"
  chmod 600 "$tmp"
  mv -f "$tmp" "$pidfile"
}

cleanup_failure() {
  local status=$?
  trap - EXIT INT TERM
  set +e
  local i line role pid comm start token survivors=0 xephyr_pid=
  for ((i = ${#started[@]} - 1; i >= 0; i--)); do
    IFS='|' read -r role pid comm start token <<<"${started[$i]}"
    identity_ok "$pid" "$comm" "$start" "$token" &&
      signal_term "$pid" "$comm" "$start" "$token"
  done
  sleep 0.3
  for line in "${started[@]}"; do
    IFS='|' read -r role pid comm start token <<<"$line"
    identity_ok "$pid" "$comm" "$start" "$token" &&
      signal_kill "$pid" "$comm" "$start" "$token"
  done
  sleep 0.2
  for line in "${started[@]}"; do
    IFS='|' read -r role pid comm start token <<<"$line"
    [[ $role == xephyr ]] && xephyr_pid=$pid
    identity_ok "$pid" "$comm" "$start" "$token" && survivors=1
  done
  if ((survivors)); then
    write_provisional_pidfile
    echo "xephyr-lab: setup failed; surviving PIDs are in $pidfile (logs: $labdir)" >&2
  else
    remove_socket_if_dead "${xephyr_pid:-0}"
    rm -f "$pidfile" "$pidfile.tmp"
    echo "xephyr-lab: setup failed; logs are in $labdir" >&2
  fi
  rm -f "$labdir/.spawn.pid"
  exit "$status"
}
trap cleanup_failure EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

# Start a long-lived process in its own session. The inner shell writes its own
# PID before exec, so the PID is correct even when setsid forks internally.
spawn() { # log pidfile command...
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
  echo "xephyr-lab: ERROR: failed to spawn: $*" >&2
  [[ -f $log ]] && tail -n 20 "$log" >&2
  return 1
}

# PIDs of processes with an exact comm and a cmdline containing a unique needle.
find_pids() { # comm needle
  local comm=$1 needle=$2 d pid
  for d in /proc/[0-9]*; do
    pid=${d#/proc/}
    [[ -r $d/comm && -r $d/cmdline ]] || continue
    [[ $(<"$d/comm") == "$comm" ]] || continue
    tr '\0' ' ' <"$d/cmdline" 2>/dev/null | grep -Fq -- "$needle" || continue
    printf '%s\n' "$pid"
  done | sort -n
}

wait_for() { # timeout-seconds description command...
  local timeout=$1 what=$2
  shift 2
  local deadline=$((SECONDS + timeout))
  while ((SECONDS < deadline)); do
    "$@" >/dev/null 2>&1 && return 0
    sleep 0.1
  done
  echo "xephyr-lab: timed out waiting for $what" >&2
  return 1
}

# 0 = owned, 1 = unowned (retry), 2/other = helper/environment error (fatal).
# 124 is a timeout and is retried like "unowned" within the deadline.
wait_for_compositor_owner() {
  local deadline=$((SECONDS + 5)) rc
  while ((SECONDS < deadline)); do
    rc=0
    timeout 1 "$SCRIPT_DIR/x-cm-owner.py" ":$display" >/dev/null 2>&1 || rc=$?
    case $rc in
      0) return 0 ;;
      1 | 124) ;;
      2)
        echo "xephyr-lab: x-cm-owner helper failed (rc=2) on :$display" >&2
        return 2
        ;;
      *)
        echo "xephyr-lab: x-cm-owner helper failed unexpectedly (rc=$rc) on :$display" >&2
        return 2
        ;;
    esac
    sleep 0.1
  done
  return 1
}

# --- Xephyr ---------------------------------------------------------------
# Xephyr itself is the only process that talks to the host display.
host_display=${DISPLAY:-:0}
xephyr_args=(Xephyr ":$display")
if ((heads == 2)); then
  xephyr_args+=(-screen "$geometry" -screen "$geometry2" +xinerama)
else
  xephyr_args+=(-screen "$geometry")
fi
xephyr_args+=(-ac -noreset -dpi 96)
xephyr=$(DISPLAY=$host_display spawn "$labdir/xephyr.log" "$labdir/.spawn.pid" \
  "${xephyr_args[@]}") ||
  die "could not launch Xephyr"
record_started xephyr "$xephyr" Xephyr ":$display" ||
  die "could not record Xephyr identity"

if ! wait_for 5 "Xephyr on :$display" timeout 1 xdpyinfo -display ":$display"; then
  tail -n 30 "$labdir/xephyr.log" >&2 || true
  die "Xephyr did not become reachable on :$display"
fi
[[ -d /proc/$xephyr ]] || die "Xephyr exited immediately; see $labdir/xephyr.log"

# From here on every tool, intentionally, talks to the lab display.
export DISPLAY=":$display"
actual_screen=$(timeout 1 xdpyinfo | awk '/dimensions:/ { print $2 }')
[[ $actual_screen == "$screen_geometry" ]] ||
  die "Xephyr screen is ${actual_screen:-unknown}, expected $screen_geometry"

# --- Wallpaper ------------------------------------------------------------
case $wallpaper in
  solid)
    "${IM[@]}" -size "$screen_geometry" "xc:#2f4f4f" "$labdir/wallpaper.png" \
      >"$labdir/wallpaper.log" 2>&1
    feh_args=(--no-fehbg --bg-fill)
    ;;
  tile)
    "${IM[@]}" -size 64x64 "xc:#2f4f4f" -fill '#3f5f5f' \
      -draw 'rectangle 0,0 31,31' -draw 'rectangle 32,32 63,63' \
      "$labdir/wallpaper.png" >"$labdir/wallpaper.log" 2>&1
    feh_args=(--no-fehbg --bg-tile)
    ;;
esac
feh "${feh_args[@]}" "$labdir/wallpaper.png" >>"$labdir/wallpaper.log" 2>&1 ||
  die "feh failed to set the wallpaper (see $labdir/wallpaper.log)"
if ! wait_for 2 "_XROOTPMAP_ID" bash -c \
  'timeout 1 xprop -root _XROOTPMAP_ID 2>/dev/null | grep -q PIXMAP'; then
  die "feh did not set _XROOTPMAP_ID on :$display"
fi

# --- Openbox --------------------------------------------------------------
# Isolated XDG_CONFIG_HOME: the user's openbox rc.xml (margins, theme, binds)
# must not influence lab geometry.
openbox=$(XDG_CONFIG_HOME="$labdir/xdg" \
  spawn "$labdir/openbox.log" "$labdir/.spawn.pid" openbox --sm-disable) ||
  die "could not launch Openbox"
record_started openbox "$openbox" openbox "--sm-disable" ||
  die "could not record Openbox identity"
if ! wait_for 5 "Openbox to manage the root window" bash -c \
  'timeout 1 xprop -root _NET_SUPPORTING_WM_CHECK 2>/dev/null | grep -q "window id"'; then
  tail -n 30 "$labdir/openbox.log" >&2 || true
  die "Openbox did not start on :$display"
fi

# --- Compositor (optional) ------------------------------------------------
picom_pids=()
if ((composite)); then
  cat >"$labdir/picom.conf" <<'EOF'
backend = "xrender";
shadow = false;
fading = false;
active-opacity = 1.0;
inactive-opacity = 1.0;
frame-opacity = 1.0;
detect-client-opacity = false;
vsync = false;
unredir-if-possible = false;
EOF
  picom_launcher=$(spawn "$labdir/picom.log" "$labdir/.spawn.pid" \
    picom --config "$labdir/picom.conf") || die "could not launch picom"
  record_started picom "$picom_launcher" picom "$labdir/picom.conf" ||
    die "could not record picom identity"
  owner_rc=0
  wait_for_compositor_owner || owner_rc=$?
  if ((owner_rc == 2)); then
    tail -n 30 "$labdir/picom.log" >&2 || true
    die "could not query the compositor selection on :$display"
  fi
  if ((owner_rc != 0)); then
    tail -n 30 "$labdir/picom.log" >&2 || true
    die "picom did not acquire the compositor selection"
  fi
  # picom re-execs itself into a second session; record every process whose
  # command line carries this lab's unique picom config path.
  sleep 0.3
  mapfile -t picom_pids < <(find_pids picom "$labdir/picom.conf")
  found_launcher=0
  for pid in "${picom_pids[@]}"; do
    if [[ $pid == "$picom_launcher" ]]; then
      found_launcher=1
      continue
    fi
    record_started picom "$pid" picom "$labdir/picom.conf" ||
      die "could not record picom identity for PID $pid"
  done
  if ((found_launcher == 0)) && [[ -d /proc/$picom_launcher ]]; then
    picom_pids+=("$picom_launcher")
  fi
  ((${#picom_pids[@]} > 0)) || die "picom owns the selection but no PID was recorded"
  for pid in "${picom_pids[@]}"; do
    [[ $(proc_comm "$pid" 2>/dev/null || true) == picom ]] ||
      die "recorded picom PID $pid no longer has comm picom"
    proc_starttime "$pid" >/dev/null ||
      die "could not read picom starttime for PID $pid"
  done
else
  owner_rc=0
  timeout 1 "$SCRIPT_DIR/x-cm-owner.py" ":$display" >/dev/null 2>&1 ||
    owner_rc=$?
  case $owner_rc in
    0) die "a compositor already owns _NET_WM_CM_S0 on :$display" ;;
    1) ;;
    2)
      die "could not query the compositor selection on :$display (helper rc=2)"
      ;;
    *)
      die "could not query the compositor selection on :$display (helper rc=$owner_rc)"
      ;;
  esac
fi

# --- Fixtures -------------------------------------------------------------
gw=${screen_geometry%x*}
gh=${screen_geometry#*x}
alpha_x=40
alpha_y=60
beta_x=$((gw > 420 ? gw - 400 : 40))
beta_y=$((gh > 320 ? 60 : alpha_y + 160))
gamma_x=$(((gw - 320) / 2))
gamma_y=$((gh / 2))
((gamma_x < 40)) && gamma_x=40
((gamma_y < 40)) && gamma_y=40

start_fixture() { # name geometry text
  local name=$1 geom=$2 text=$3 pid wid i
  pid=$(spawn "$labdir/$name.log" "$labdir/.spawn.pid" \
    xmessage -name "$name" -title "$name" -geometry "$geom" "$text") ||
    return 1
  for i in {1..50}; do
    wid=$(timeout 1 xdotool search --name "^$name$" 2>/dev/null |
      head -n 1 || true)
    [[ -n $wid ]] && break
    if [[ ! -d /proc/$pid ]]; then
      echo "xephyr-lab: xmessage $name exited" >&2
      return 1
    fi
    sleep 0.1
  done
  [[ -n ${wid:-} ]] || {
    echo "xephyr-lab: fixture window $name did not appear" >&2
    return 1
  }
  timeout 1 xwininfo -id "$wid" | grep -q 'Map State: IsViewable' || {
    echo "xephyr-lab: fixture window $name is not viewable" >&2
    return 1
  }
  printf '%s\n' "$pid"
}

fixture_alpha=$(start_fixture fixture-alpha "320x120+$alpha_x+$alpha_y" \
  "fixture alpha body") || die "could not start fixture-alpha"
record_started fixture "$fixture_alpha" xmessage "fixture-alpha" ||
  die "could not record fixture-alpha identity"
fixture_beta=$(start_fixture fixture-beta "320x120+$beta_x+$beta_y" \
  "fixture beta body") || die "could not start fixture-beta"
record_started fixture "$fixture_beta" xmessage "fixture-beta" ||
  die "could not record fixture-beta identity"
fixture_gamma=$(start_fixture fixture-gamma "320x120+$gamma_x+$gamma_y" \
  "fixture gamma body") || die "could not start fixture-gamma"
record_started fixture "$fixture_gamma" xmessage "fixture-gamma" ||
  die "could not record fixture-gamma identity"

gamma_win=$(timeout 1 xdotool search --name '^fixture-gamma$' 2>/dev/null |
  head -n 1 || true)
[[ -n $gamma_win ]] || die "fixture-gamma window disappeared"
if ! timeout 1 xdotool windowminimize "$gamma_win" >/dev/null 2>&1; then
  die "could not iconify fixture-gamma"
fi
if ! wait_for 3 "fixture-gamma to be iconified" bash -c \
  "timeout 1 xprop -id $gamma_win _NET_WM_STATE 2>/dev/null | grep -q HIDDEN"; then
  die "fixture-gamma did not enter the iconified state"
fi

# --- Pidfile --------------------------------------------------------------
emit_proc() { # role pid expected-comm token
  local role=$1 pid=$2 expected=$3 token=$4 comm start
  comm=$(proc_comm "$pid") || die "cannot read comm for $role PID $pid"
  [[ $comm == "$expected" ]] ||
    die "$role PID $pid has comm '$comm', expected '$expected'"
  start=$(proc_starttime "$pid") ||
    die "cannot read starttime for $role PID $pid"
  printf 'PROC|%s|%s|%s|%s|%s\n' "$role" "$pid" "$comm" "$start" "$token"
}

pidfile_tmp=$pidfile.tmp
{
  echo "DISPLAY=:$display"
  echo "LAB_DIR=$labdir"
  echo "GEOMETRY=$geometry"
  echo "GEOMETRY2=$geometry2"
  echo "HEADS=$heads"
  echo "SCREEN=$screen_geometry"
  echo "COMPOSITE=$composite"
  echo "WALLPAPER=$wallpaper"
  emit_proc xephyr "$xephyr" Xephyr ":$display"
  emit_proc openbox "$openbox" openbox "--sm-disable"
  for pid in "${picom_pids[@]}"; do
    emit_proc picom "$pid" picom "$labdir/picom.conf"
  done
  emit_proc fixture "$fixture_alpha" xmessage "fixture-alpha"
  emit_proc fixture "$fixture_beta" xmessage "fixture-beta"
  emit_proc fixture "$fixture_gamma" xmessage "fixture-gamma"
} >"$pidfile_tmp"
chmod 600 "$pidfile_tmp"
mv -f "$pidfile_tmp" "$pidfile"

trap - EXIT INT TERM
echo "xephyr-lab: lab ready on display :$display (pidfile $pidfile)"
echo "xephyr-lab: Xephyr=$xephyr Openbox=$openbox picom=${picom_pids[*]:-none}"
echo "xephyr-lab: fixtures=$fixture_alpha,$fixture_beta,$fixture_gamma wallpaper=$wallpaper composite=$composite"
echo "export DISPLAY=:$display"
