#!/usr/bin/env bash
# Stop exactly the processes recorded in a lab pidfile. A PID is only signalled
# when its comm, starttime (field 22 of /proc/<pid>/stat), and a role-specific
# cmdline token all match the pidfile. PIDs are never signalled by name, and
# process groups are only killed when the verified process is the group leader.
set -euo pipefail

readonly LAB_ROOT=${TMPDIR:-/tmp}/tint2-rs-lab
readonly SCRIPT_DIR=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
readonly x_cm_owner=$SCRIPT_DIR/x-cm-owner.py

usage() {
  cat <<'EOF'
usage: stop-lab.sh --display N [--keep-logs]

Stops only the identity-verified PIDs recorded in
${TMPDIR:-/tmp}/tint2-rs-lab/display-N.pid, removes the pidfile, and removes the
recorded lab directory unless --keep-logs is given. Safe to run twice.

Exit status: 0 clean stop (or no-op); 1 identity failure or uncertain
socket/lock cleanup, in which case the pidfile and lab directory are kept.
EOF
}

die() {
  echo "stop-lab: ERROR: $*" >&2
  exit 1
}

display=99
keep_logs=0
while (($#)); do
  case $1 in
    --display)
      (($# >= 2)) || die "--display needs a value"
      display=$2
      shift 2
      ;;
    --keep-logs)
      keep_logs=1
      shift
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
((display >= 1 && display <= 255)) || die "refusing to stop display :$display"

readonly pidfile=$LAB_ROOT/display-$display.pid
readonly x_socket=/tmp/.X11-unix/X$display
readonly x_lock=/tmp/.X$display-lock
readonly labdir_expected=$LAB_ROOT/lab-$display

for tool in awk tr cat rm grep timeout xdpyinfo python3; do
  command -v "$tool" >/dev/null 2>&1 || die "missing required tool: $tool"
done
[[ -x $x_cm_owner ]] || die "missing helper: $x_cm_owner"
python3 -c 'import Xlib' >/dev/null 2>&1 ||
  die "python-xlib is not installed (needed to query _NET_WM_CM_S<N>)"

pidfile_get() { # KEY
  local key=$1
  [[ -r $pidfile ]] || return 0
  awk -F= -v k="$key" '$1 == k { sub(/^[^=]*=/, ""); print; exit }' "$pidfile"
}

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

wait_gone() { # PID comm starttime token; identity changing means not ours
  local pid=$1 comm=$2 start=$3 token=$4
  local deadline=$((SECONDS + 5))
  while ((SECONDS < deadline)); do
    identity_ok "$pid" "$comm" "$start" "$token" || return 0
    sleep 0.1
  done
  return 1
}

# --- Display probing ------------------------------------------------------
# Return the probe exit status and keep stderr in PROBE_TEXT. A timed-out,
# missing, or auth-failed probe is never evidence that a socket is stale.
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

# 0 = nothing to remove, removed, or display belongs to another server;
# 1 = uncertain (timeout/missing tool/auth/live lock owner), nothing removed.
safe_remove_stale_socket() {
  local rc
  if [[ ! -e $x_socket && ! -e $x_lock ]]; then
    return 0
  fi
  rc=0
  probe_display || rc=$?
  case $rc in
    0)
      echo "stop-lab: display :$display is reachable; leaving socket and lock"
      return 0
      ;;
    1)
      if probe_is_auth_error; then
        echo "stop-lab: display probe failed with an authorization/access error; not removing socket" >&2
        return 1
      fi
      if lock_owner_alive; then
        echo "stop-lab: $x_lock is owned by live PID $(lock_owner_pid); not removing" >&2
        return 1
      fi
      rm -f "$x_socket" "$x_lock"
      echo "stop-lab: removed stale socket/lock for :$display"
      return 0
      ;;
    124)
      echo "stop-lab: display probe timed out; not removing socket/lock" >&2
      return 1
      ;;
    127)
      echo "stop-lab: xdpyinfo is missing; not removing socket/lock" >&2
      return 1
      ;;
    *)
      echo "stop-lab: display probe failed with rc=$rc; not removing socket/lock" >&2
      return 1
      ;;
  esac
}

print_manual_recovery() {
  cat <<EOF
stop-lab: refusing automatic socket/lock removal for :$display.
Manual recovery (only after confirming no X server is running on :$display):
  cat "$x_lock" 2>/dev/null; pgrep -a X
  rm -f "$x_socket" "$x_lock"
EOF
}

# --- Stop one role --------------------------------------------------------
stop_role() { # role
  local role=$1 i pid comm start token found=0 failed=0
  local indices=()
  for i in "${!p_roles[@]}"; do
    if [[ ${p_roles[$i]} == "$role" ]]; then
      indices+=("$i")
      found=1
    fi
  done
  if ((found == 0)); then
    echo "stop-lab: no $role PIDs recorded"
    return 0
  fi

  for i in "${indices[@]}"; do
    pid=${p_pids[$i]}
    comm=${p_comms[$i]}
    start=${p_starts[$i]}
    token=${p_tokens[$i]}
    if [[ ! -d /proc/$pid ]]; then
      echo "stop-lab: $role pid $pid is already gone"
      continue
    fi
    if identity_ok "$pid" "$comm" "$start" "$token"; then
      echo "stop-lab: TERM $role pid $pid"
      signal_term "$pid" "$comm" "$start" "$token" || true
    else
      echo "stop-lab: REFUSING $role pid $pid: comm/starttime/cmdline identity mismatch" >&2
      failed=1
    fi
  done

  for i in "${indices[@]}"; do
    pid=${p_pids[$i]}
    comm=${p_comms[$i]}
    start=${p_starts[$i]}
    token=${p_tokens[$i]}
    [[ -d /proc/$pid ]] || continue
    identity_ok "$pid" "$comm" "$start" "$token" || continue
    if ! wait_gone "$pid" "$comm" "$start" "$token"; then
      if identity_ok "$pid" "$comm" "$start" "$token"; then
        echo "stop-lab: KILL $role pid $pid"
        signal_kill "$pid" "$comm" "$start" "$token" || true
      fi
      if ! wait_gone "$pid" "$comm" "$start" "$token"; then
        echo "stop-lab: ERROR: $role pid $pid survived SIGKILL" >&2
        failed=1
      fi
    fi
  done
  return "$failed"
}

query_compositor() { # 0 owned, 1 unowned, other = helper timeout/error
  local rc=0
  timeout 1 "$x_cm_owner" ":$display" >/dev/null 2>&1 || rc=$?
  return "$rc"
}

if [[ ! -f $pidfile ]]; then
  echo "stop-lab: no lab pidfile for :$display ($pidfile)"
  manual_recovery=0
  if [[ -e $x_socket || -e $x_lock ]]; then
    if ! safe_remove_stale_socket; then
      print_manual_recovery
      manual_recovery=1
    fi
  fi
  if ((manual_recovery)); then
    echo "stop-lab: ERROR: socket/lock were retained; manual recovery required" >&2
    exit 1
  fi
  exit 0
fi

recorded_display=$(pidfile_get DISPLAY)
[[ $recorded_display == ":$display" ]] ||
  die "pidfile $pidfile records $recorded_display, not :$display"

p_roles=()
p_pids=()
p_comms=()
p_starts=()
p_tokens=()
while IFS='|' read -r tag role pid comm start token; do
  [[ $tag == PROC ]] || continue
  if [[ ! $role =~ ^(xephyr|openbox|picom|fixture)$ || ! $pid =~ ^[0-9]+$ ||
    ! $start =~ ^[0-9]+$ || -z $comm || -z $token ]]; then
    die "malformed PROC entry in $pidfile: $tag|$role|$pid|$comm|$start|$token"
  fi
  p_roles+=("$role")
  p_pids+=("$pid")
  p_comms+=("$comm")
  p_starts+=("$start")
  p_tokens+=("$token")
done <"$pidfile"
((${#p_pids[@]} > 0)) || die "no PROC entries in $pidfile"

echo "stop-lab: stopping lab :$display (pidfile $pidfile)"
overall=0

stop_role fixture || overall=1
stop_role picom || overall=1

compositor_rc=0
query_compositor || compositor_rc=$?
case $compositor_rc in
  0)
    echo "stop-lab: WARNING: a compositor still owns _NET_WM_CM_S0 after stopping recorded picom PIDs" >&2
    ;;
  1) ;;
  *)
    echo "stop-lab: WARNING: could not query _NET_WM_CM_S0 on :$display (helper rc=$compositor_rc); not treating it as unowned" >&2
    ;;
esac

stop_role openbox || overall=1
stop_role xephyr || overall=1

if ! safe_remove_stale_socket; then
  print_manual_recovery
  overall=1
fi

if ((overall != 0)); then
  echo "stop-lab: ERROR: one or more recorded PIDs could not be verified/stopped; keeping $pidfile" >&2
  exit 1
fi

labdir=$(pidfile_get LAB_DIR)
if ((keep_logs)); then
  echo "stop-lab: keeping lab logs in ${labdir:-unknown}"
elif [[ -n $labdir && $labdir == "$labdir_expected" ]]; then
  rm -rf -- "$labdir"
  echo "stop-lab: removed lab directory $labdir"
else
  echo "stop-lab: WARNING: LAB_DIR '${labdir:-}' is not $labdir_expected; not removing it" >&2
fi

rm -f "$pidfile" "$pidfile.tmp"
echo "stop-lab: lab :$display stopped; pidfile removed"


