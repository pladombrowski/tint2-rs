#!/usr/bin/env bash
# Collect Mabox Linux compatibility evidence from a logged-in Openbox session.
# It runs reversible panel interactions only and stores logs plus summary.md
# under --output. Run after a clean login, then log out/in and run again into
# a second directory for the logout/login evidence.
set -euo pipefail
export LC_ALL=C

usage() {
  cat <<'EOF'
usage: mabox-vm-matrix.sh --output DIR [--tint2conf-config FILE]

DIR must be absent or an empty directory; the script refuses to overwrite
existing evidence or write logs into a non-empty directory.

Checks package metadata, binary paths/version/self-test, process and window
identity, jgtint2-pipe config discovery, tint2-send hide/show, SIGUSR1 and
SIGUSR2 PID stability, and optional tint2conf-saved config parsing. An
initially hidden autohide panel may be left shown after the hide/show check.

Writes command logs and summary.md into DIR; exits nonzero on any failed check.
EOF
}

die() {
  echo "mabox-vm-matrix: ERROR: $*" >&2
  exit 2
}

output=
tint2conf_config=
while (($#)); do
  case $1 in
    --output)
      (($# >= 2)) || die "--output needs a value"
      output=$2
      shift 2
      ;;
    --tint2conf-config)
      (($# >= 2)) || die "--tint2conf-config needs a value"
      tint2conf_config=$2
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
[[ -n $output ]] || {
  usage >&2
  die "--output is required"
}
mkdir -p -- "$output" || die "cannot create output directory: $output"
output=$(cd -- "$output" && pwd) || die "cannot resolve output directory: $output"
summary=$output/summary.md
if [[ -e $summary ]]; then
  die "refusing to overwrite existing evidence: $summary already exists"
fi
shopt -s nullglob dotglob
existing_entries=("$output"/*)
shopt -u nullglob dotglob
if ((${#existing_entries[@]} > 0)); then
  die "output directory is not empty; refusing to overwrite evidence: $output"
fi
[[ -n ${DISPLAY:-} ]] || die "DISPLAY is not set; run inside the Openbox session"
for tool in awk date grep mkdir mktemp pacman pgrep readlink rm sed sha256sum \
  sleep sort tail timeout xdotool xprop xwininfo; do
  command -v "$tool" >/dev/null 2>&1 || die "missing required tool: $tool"
done

probe_error_file=
panel_restore_needed=0
restore_panel() {
  if ((panel_restore_needed)); then
    panel_restore_needed=0
    local rc=0
    timeout 5 /usr/bin/tint2-send show >>"$output/interactions.log" 2>&1 || rc=$?
    if ((rc != 0)); then
      printf 'mabox-vm-matrix: cleanup tint2-send show failed (exit %d)\n' "$rc" \
        >>"$output/interactions.log" 2>&1 || true
    fi
  fi
  return 0
}
cleanup_script() {
  restore_panel
  if [[ -n ${probe_error_file:-} ]]; then
    rm -f -- "$probe_error_file" 2>/dev/null || true
    probe_error_file=
  fi
  return 0
}
probe_error_file=$(mktemp "${TMPDIR:-/tmp}/mabox-vm-probe.XXXXXX") ||
  die "could not create temporary probe file"
trap 'cleanup_script' EXIT
trap 'cleanup_script; exit 130' INT
trap 'cleanup_script; exit 143' TERM

escape_cell() {
  local value=$1
  value=${value//$'\r'/ }
  value=${value//$'\n'/ }
  value=${value//|/\\|}
  printf '%s' "$value"
}

: >"$summary" || die "cannot write summary: $summary"
{
  printf '# Mabox Linux compatibility report\n\n'
  printf 'Date (UTC): %s\n' "$(date -u +%Y-%m-%dT%H:%M:%SZ)"
  printf 'Display: `%s`\n' "$(escape_cell "${DISPLAY:-}")"
  printf 'Session: Openbox on Mabox Linux\n\n'
  printf '| Check | Result | Evidence |\n|---|---|---|\n'
} >>"$summary" || die "cannot write summary header: $summary"
failures=0
ok() {
  printf '| %s | PASS | %s |\n' "$(escape_cell "$1")" "$(escape_cell "$2")" \
    >>"$summary"
  printf 'mabox-vm-matrix: ok: %s\n' "$1"
}
fail() {
  printf '| %s | FAIL | %s |\n' "$(escape_cell "$1")" "$(escape_cell "$2")" \
    >>"$summary"
  printf 'mabox-vm-matrix: FAIL: %s (%s)\n' "$1" "$2" >&2
  failures=$((failures + 1))
}
note() {
  printf '| %s | INFO | %s |\n' "$(escape_cell "$1")" "$(escape_cell "$2")" \
    >>"$summary"
}

field_has_package() { # FIELD TOKEN FILE
  awk -v field="$1" -v token="$2" '
    $0 ~ "^" field "[[:space:]]*:" {
      line = $0
      sub(/^[^:]*:[[:space:]]*/, "", line)
      count = split(line, items, /[[:space:]]+/)
      for (i = 1; i <= count; i++) {
        if (items[i] == token || index(items[i], token "=") == 1) {
          found = 1
        }
      }
    }
    END { exit(found ? 0 : 1) }
  ' "$3"
}

pacman -Q tint2-rs >"$output/package.log" 2>&1 || true
pacman -Qi tint2-rs >>"$output/package.log" 2>&1 || true
if grep -q '^Name.*: tint2-rs$' "$output/package.log" &&
  field_has_package "Provides" tint2 "$output/package.log" &&
  field_has_package "Conflicts With" tint2 "$output/package.log" &&
  ! pacman -Q tint2 >/dev/null 2>&1; then
  ok "Package metadata" '`package.log`: provides and conflicts with tint2'
else
  fail "Package metadata" '`package.log`'
fi

tint2_path=$(command -v tint2 || true)
send_path=$(command -v tint2-send || true)
if [[ $tint2_path == /usr/bin/tint2 && $send_path == /usr/bin/tint2-send ]]; then
  ok "Binary paths" '`tint2` and `tint2-send` resolve to `/usr/bin`'
else
  fail "Binary paths" "tint2=$tint2_path tint2-send=$send_path"
fi

version=$(/usr/bin/tint2 --version 2>&1 || true)
printf '%s\n' "$version" >"$output/version.log"
if [[ $version == 'tint2 version 17.0.2 (tint2-rs '* ]]; then
  ok "tint2 --version" '`version.log`'
else
  fail "tint2 --version" '`version.log`'
fi

selftest=$(/usr/bin/tint2 --test 2>&1 || true)
printf '%s\n' "$selftest" >"$output/selftest.log"
if grep -q 'tint2: all 34 tests succeeded\.' <<<"$selftest"; then
  ok "tint2 --test" 'all 34 embedded checks succeeded'
else
  fail "tint2 --test" '`selftest.log`'
fi

set +e
send_usage=$(/usr/bin/tint2-send 2>&1)
send_status=$?
set -e
printf '%s\n' "$send_usage" >"$output/tint2-send-usage.log"
if ((send_status == 1)) &&
  grep -q '^Usage: tint2-send \[show|hide|refresh-execp\]$' <<<"$send_usage"; then
  ok "tint2-send usage" 'usage line and exit status 1'
else
  fail "tint2-send usage" '`tint2-send-usage.log`'
fi

processes=$(pgrep -a -x tint2 || true)
printf '%s\n' "$processes" >"$output/processes.log"
process_lines=()
while IFS= read -r line; do
  [[ -n $line ]] || continue
  process_lines+=("$line")
done <<<"$processes"
pids=()
configs=()
process_ok=1
for line in "${process_lines[@]}"; do
  pid=${line%% *}
  rest=${line#* }
  if [[ $rest =~ ^tint2[[:space:]]+-c[[:space:]]+(.+)$ ]]; then
    cfg=${BASH_REMATCH[1]}
    configs+=("$cfg")
    pids+=("$pid")
    exe=$(readlink -f "/proc/$pid/exe" 2>/dev/null || true)
    [[ $exe == /usr/bin/tint2 && -r $cfg ]] || process_ok=0
  else
    process_ok=0
  fi
done
if ((process_ok == 1 && ${#pids[@]} == 1)); then
  ok "Session process" "PID ${pids[0]} is /usr/bin/tint2 -c ${configs[0]}"
else
  fail "Session process" 'expected one process invoked as `tint2 -c FILE`; see `processes.log`'
fi
cfg=${configs[0]:-}

proc_starttime() { # PID -> starttime (field 22 of /proc/PID/stat)
  local pid=$1 stat rest fields
  [[ -r /proc/$pid/stat ]] || return 1
  stat=$(<"/proc/$pid/stat") || return 1
  rest=${stat##*) }
  read -r -a fields <<<"$rest"
  [[ ${fields[19]:-} =~ ^[0-9]+$ ]] || return 1
  printf '%s\n' "${fields[19]}"
}

pid_identity_ok() { # PID EXE STARTTIME
  local pid=$1 exe=$2 start=$3 current_exe current_start
  [[ -n $start && $start =~ ^[0-9]+$ ]] || return 1
  kill -0 "$pid" 2>/dev/null || return 1
  current_exe=$(readlink -f "/proc/$pid/exe" 2>/dev/null || true)
  [[ $current_exe == "$exe" ]] || return 1
  current_start=$(proc_starttime "$pid" 2>/dev/null || true)
  [[ $current_start == "$start" ]] || return 1
  return 0
}

probe_windows() { # fills global windows array; returns 2 on probe error
  windows=()
  window_probe_error=
  local rc=0 output err line
  : >"$probe_error_file" 2>/dev/null || {
    window_probe_error="could not prepare probe stderr file"
    return 2
  }
  output=$(timeout 2 xdotool search --name '^tint2$' 2>"$probe_error_file") || rc=$?
  err=$(<"$probe_error_file") || true
  if ((rc == 124)); then
    window_probe_error="xdotool search timed out after 2s"
    return 2
  fi
  if ((rc != 0)); then
    if ((rc == 1)) && [[ -z $output && -z $err ]]; then
      return 0
    fi
    window_probe_error="xdotool search failed (exit $rc): ${err:-$output}"
    return 2
  fi
  if [[ -n $err ]]; then
    window_probe_error="xdotool search reported an error: $err"
    return 2
  fi
  while IFS= read -r line; do
    [[ -z ${line//[[:space:]]/} ]] && continue
    if [[ ! $line =~ ^[0-9]+$ ]]; then
      window_probe_error="xdotool search returned a non-numeric window id: $line"
      return 2
    fi
    windows+=("$line")
  done <<<"$output"
  if ((${#windows[@]} > 1)); then
    mapfile -t windows < <(printf '%s\n' "${windows[@]}" | sort -n)
  fi
  return 0
}

window_height_value=
window_height_error=
window_height() { # WINDOW_ID -> 0 sets window_height_value; 1 on probe failure
  local id=$1 out rc=0 height
  window_height_value=
  window_height_error=
  out=$(timeout 2 xwininfo -id "$id" 2>/dev/null) || rc=$?
  if ((rc == 124)); then
    window_height_error="xwininfo timed out after 2s"
    return 1
  elif ((rc != 0)); then
    window_height_error="xwininfo failed (exit $rc)"
    return 1
  fi
  if ! height=$(awk '/^[[:space:]]*Height:/ { print $2; exit }' <<<"$out" 2>/dev/null); then
    window_height_error="xwininfo output parse failed"
    return 1
  fi
  if [[ ! $height =~ ^[0-9]+$ ]]; then
    window_height_error="xwininfo returned non-numeric Height: ${height:-<empty>}"
    return 1
  fi
  window_height_value=$height
  return 0
}

capture_height() { # VAR WINDOW_ID -> 0 sets VAR; 1 sets height_probe_error
  local target=$1 id=$2
  height_probe_error=
  if ! window_height "$id"; then
    height_probe_error=${window_height_error:-window height probe failed}
    return 1
  fi
  if [[ ! $window_height_value =~ ^[0-9]+$ ]]; then
    height_probe_error="non-numeric height: '${window_height_value}'"
    return 1
  fi
  printf -v "$target" '%s' "$window_height_value"
  return 0
}

autohide_state_ok() { # BEFORE HIDDEN SHOWN
  local before=$1 hidden=$2 shown=$3
  [[ $before =~ ^[0-9]+$ && $hidden =~ ^[0-9]+$ && $shown =~ ^[0-9]+$ ]] ||
    return 1
  ((10#$hidden < 10#$shown)) || return 1
  ((10#$shown == 10#$before || 10#$before == 10#$hidden))
}

windows=()
window_probe_error=
window_probe_ok=0
if probe_windows; then
  window_probe_ok=1
  printf 'windows: %s\n' "${windows[*]}" >"$output/window.log"
  if ((${#windows[@]} == 1)); then
    window=${windows[0]}
    xprop_status=0
    timeout 2 xprop -id "$window" WM_NAME WM_CLASS _NET_WM_WINDOW_TYPE _NET_WM_PID \
      >>"$output/window.log" 2>&1 || xprop_status=$?
    xwininfo_status=0
    timeout 2 xwininfo -id "$window" >>"$output/window.log" 2>&1 || xwininfo_status=$?
    if ((xprop_status == 0 && xwininfo_status == 0)) &&
      grep -q 'WM_NAME.*= "tint2"' "$output/window.log" &&
      grep -q 'WM_CLASS.*"tint2", "Tint2"' "$output/window.log" &&
      grep -q '_NET_WM_WINDOW_TYPE_DOCK' "$output/window.log" &&
      grep -q '_NET_WM_PID.*= ' "$output/window.log"; then
      ok "Panel window identity" 'one `tint2` window, class `tint2`/`Tint2`, dock type'
    else
      detail=
      if ((xprop_status == 124)); then
        detail="xprop timed out"
      elif ((xprop_status != 0)); then
        detail="xprop failed (exit $xprop_status)"
      elif ((xwininfo_status == 124)); then
        detail="xwininfo timed out"
      elif ((xwininfo_status != 0)); then
        detail="xwininfo failed (exit $xwininfo_status)"
      else
        detail="window properties do not match"
      fi
      fail "Panel window identity" "\`window.log\` ($detail)"
    fi
  else
    fail "Panel window identity" "expected one window named tint2, found ${#windows[@]}"
  fi
else
  printf 'window_probe_error: %s\n' "$window_probe_error" >"$output/window.log" || true
  fail "Panel window identity" "window probe failed: $window_probe_error"
fi

file_has_active_autostart() {
  local file=$1
  [[ -f $file && -r $file ]] || return 1
  awk '!/^[[:space:]]*#/ && /mb-tint2-session/ { found = 1 }
    END { exit(found ? 0 : 1) }' "$file"
}
if file_has_active_autostart "${HOME:-}/.config/openbox/autostart" ||
  file_has_active_autostart /etc/xdg/openbox/autostart; then
  ok "Openbox autostart" '`mb-tint2-session` is in the session autostart'
else
  fail "Openbox autostart" 'no active `mb-tint2-session` entry found'
fi

if [[ -n $cfg ]] && command -v jgtint2-pipe >/dev/null 2>&1; then
  if timeout 30 jgtint2-pipe >"$output/jgtint2-pipe.log" 2>&1 &&
    grep -Fq "$cfg" "$output/jgtint2-pipe.log" &&
    grep -Fq 'tint2conf' "$output/jgtint2-pipe.log"; then
    ok "jgtint2-pipe menu" 'output contains the running config path and tint2conf action'
  else
    fail "jgtint2-pipe menu" '`jgtint2-pipe.log`'
  fi
else
  fail "jgtint2-pipe menu" 'missing jgtint2-pipe or running config path'
fi

poll_panel_state() { # MODE (usr1|usr2) -> sets signal_poll_ok/error
  local mode=$1 i probe_rc current
  signal_poll_ok=0
  signal_poll_error=
  for i in {1..20}; do
    if ! pid_identity_ok "$panel_pid" /usr/bin/tint2 "$panel_starttime"; then
      signal_poll_error="process $panel_pid is not alive /usr/bin/tint2 with unchanged start time"
      sleep 0.2 || true
      continue
    fi
    probe_rc=0
    probe_windows || probe_rc=$?
    if ((probe_rc != 0)); then
      signal_poll_error="window probe failed: $window_probe_error"
      sleep 0.2 || true
      continue
    fi
    if ((${#windows[@]} != 1)); then
      signal_poll_error="expected 1 tint2 window, found ${#windows[@]}"
      sleep 0.2 || true
      continue
    fi
    if [[ $mode == usr1 ]]; then
      current=
      if ! current=$(sha256sum "$cfg" 2>/dev/null | awk '{print $1}') ||
        [[ ! $current =~ ^[0-9a-fA-F]{64}$ ]]; then
        signal_poll_error="could not hash $cfg after reload"
        sleep 0.2 || true
        continue
      fi
      if [[ $current != "$config_hash" ]]; then
        signal_poll_error="config hash changed after reload"
        sleep 0.2 || true
        continue
      fi
    fi
    signal_poll_ok=1
    signal_poll_error=
    return 0
  done
  return 1
}

log_signal_state() { # TAG
  local tag=$1 exe current_start alive probe_rc
  exe=$(readlink -f "/proc/$panel_pid/exe" 2>/dev/null || true)
  current_start=$(proc_starttime "$panel_pid" 2>/dev/null || true)
  alive=no
  if kill -0 "$panel_pid" 2>/dev/null; then
    alive=yes
  fi
  {
    printf '\n=== %s ===\n' "$tag"
    printf 'timestamp_utc: %s\n' "$(date -u +%Y-%m-%dT%H:%M:%SZ)"
    printf 'expected_pid: %s\n' "$panel_pid"
    printf 'pid_alive: %s\n' "$alive"
    printf 'expected_exe: /usr/bin/tint2\n'
    printf 'actual_exe: %s\n' "${exe:-<unavailable>}"
    printf 'expected_starttime: %s\n' "${panel_starttime:-<unrecorded>}"
    printf 'actual_starttime: %s\n' "${current_start:-<unavailable>}"
    printf 'pgrep -a -x tint2:\n'
    pgrep -a -x tint2 2>&1 || true
    probe_rc=0
    probe_windows || probe_rc=$?
    if ((probe_rc == 0)); then
      printf 'windows (%d): %s\n' "${#windows[@]}" "${windows[*]:-}"
    else
      printf 'window_probe_error: %s\n' "$window_probe_error"
    fi
  } >>"$output/signal.log" 2>&1 || true
  return 0
}

if ((process_ok == 1)) &&
  ((${#pids[@]} == 1)) &&
  ((window_probe_ok == 1)) &&
  ((${#windows[@]} == 1)) &&
  [[ -n ${cfg:-} && -f ${cfg:-} && -r ${cfg:-} ]]; then
  panel_pid=${pids[0]}
  window=${windows[0]}
  panel_starttime=$(proc_starttime "$panel_pid" 2>/dev/null || true)

  before=
  before_ok=0
  if capture_height before "$window"; then before_ok=1; fi
  before_probe_error=${height_probe_error:-}

  panel_restore_needed=1
  hide_status=0
  timeout 5 /usr/bin/tint2-send hide >>"$output/interactions.log" 2>&1 || hide_status=$?
  sleep 0.8
  hidden=
  hidden_ok=0
  if capture_height hidden "$window"; then hidden_ok=1; fi
  hidden_probe_error=${height_probe_error:-}

  show_status=0
  timeout 5 /usr/bin/tint2-send show >>"$output/interactions.log" 2>&1 || show_status=$?
  if ((show_status == 0)); then
    panel_restore_needed=0
  fi
  sleep 0.8
  shown=
  shown_ok=0
  if capture_height shown "$window"; then shown_ok=1; fi
  shown_probe_error=${height_probe_error:-}

  autohide_status=0
  autohide=$(sed -n 's/^[[:space:]]*autohide[[:space:]]*=[[:space:]]*\([0-9][0-9]*\).*/\1/p' \
    "$cfg" 2>/dev/null | tail -n 1) || autohide_status=$?
  if ((autohide_status != 0)); then
    fail "Panel show/hide" "could not read autohide from config (sed exit $autohide_status)"
  elif ((hide_status != 0 || show_status != 0)); then
    fail "Panel show/hide" "tint2-send hide exit $hide_status, show exit $show_status"
  elif [[ ${autohide:-0} == 1 ]]; then
    # Accept both normal startup states: initially shown (shown == before) and
    # initially hidden by autohide (before == hidden with hidden < shown).
    if ((before_ok && hidden_ok && shown_ok)) &&
      autohide_state_ok "$before" "$hidden" "$shown"; then
      ok "Panel show/hide" "height $before -> $hidden -> $shown"
    else
      fail "Panel show/hide" "height checks failed: before=$before hidden=$hidden shown=$shown (expected hidden < shown and either shown == before or before == hidden); probes: before=$before_probe_error hidden=$hidden_probe_error shown=$shown_probe_error"
    fi
  else
    if ((before_ok && hidden_ok && shown_ok)); then
      note "Panel show/hide" "autohide=${autohide:-0}; commands accepted; height $before -> $hidden -> $shown"
    else
      note "Panel show/hide" "autohide=${autohide:-0}; commands accepted; height probes failed: before=$before_probe_error hidden=$hidden_probe_error shown=$shown_probe_error"
    fi
  fi

  config_hash_ok=0
  config_hash=
  if config_hash=$(sha256sum "$cfg" 2>/dev/null | awk '{print $1}') &&
    [[ $config_hash =~ ^[0-9a-fA-F]{64}$ ]]; then
    config_hash_ok=1
  fi

  if ((config_hash_ok == 0)); then
    log_signal_state "SIGUSR1 reload skipped (config hash failed)"
    fail "SIGUSR1 reload" 'could not hash config; `signal.log`'
  elif ! pid_identity_ok "$panel_pid" /usr/bin/tint2 "$panel_starttime"; then
    log_signal_state "SIGUSR1 reload skipped (process identity changed)"
    fail "SIGUSR1 reload" 'process identity check failed; `signal.log`'
  else
    kill_status=0
    kill -USR1 "$panel_pid" 2>/dev/null || kill_status=$?
    if ((kill_status != 0)); then
      log_signal_state "after SIGUSR1 kill failed"
      fail "SIGUSR1 reload" "kill -USR1 failed (exit $kill_status); \`signal.log\`"
    else
      signal_poll_ok=0
      signal_poll_error=
      poll_panel_state usr1 || true
      log_signal_state "after SIGUSR1 reload"
      if ((signal_poll_ok)); then
        ok "SIGUSR1 reload" "same PID $panel_pid, config hash unchanged, one panel window"
      else
        fail "SIGUSR1 reload" "reload state check failed: ${signal_poll_error:-unknown}; \`signal.log\`"
      fi
    fi
  fi

  if ! pid_identity_ok "$panel_pid" /usr/bin/tint2 "$panel_starttime"; then
    log_signal_state "SIGUSR2 re-exec skipped (process identity changed)"
    fail "SIGUSR2 re-exec" 'process identity check failed; `signal.log`'
  else
    kill_status=0
    kill -USR2 "$panel_pid" 2>/dev/null || kill_status=$?
    if ((kill_status != 0)); then
      log_signal_state "after SIGUSR2 kill failed"
      fail "SIGUSR2 re-exec" "kill -USR2 failed (exit $kill_status); \`signal.log\`"
    else
      signal_poll_ok=0
      signal_poll_error=
      poll_panel_state usr2 || true
      log_signal_state "after SIGUSR2 re-exec"
      if ((signal_poll_ok)); then
        ok "SIGUSR2 re-exec" "same PID $panel_pid, one panel window"
      else
        fail "SIGUSR2 re-exec" "re-exec state check failed: ${signal_poll_error:-unknown}; \`signal.log\`"
      fi
    fi
  fi
else
  fail "Panel interactions" "requires one verified tint2 process, one window and readable config (process_ok=$process_ok pids=${#pids[@]} windows=${#windows[@]} window_probe_ok=$window_probe_ok cfg=${cfg:-none})"
fi

if command -v tint2conf >/dev/null 2>&1; then
  note "tint2conf binary" "present at $(command -v tint2conf); open/save checked in the VM procedure"
else
  note "tint2conf binary" 'not installed; the package conflict and caveat are documented'
fi

if [[ -n $tint2conf_config ]]; then
  if [[ -f $tint2conf_config && -r $tint2conf_config ]]; then
    before_hash_ok=0
    before_hash=
    if before_hash=$(sha256sum "$tint2conf_config" 2>/dev/null | awk '{print $1}') &&
      [[ $before_hash =~ ^[0-9a-fA-F]{64}$ ]]; then
      before_hash_ok=1
    fi
    if ((before_hash_ok == 0)); then
      printf 'mabox-vm-matrix: initial sha256sum failed for %s\n' "$tint2conf_config" \
        >"$output/tint2conf-stderr.log" 2>/dev/null || true
      fail "tint2conf config parse" '`tint2conf-stderr.log`'
    else
      dump_status=0
      /usr/bin/tint2 --dump-config -c "$tint2conf_config" \
        >"$output/tint2conf-dump.log" 2>"$output/tint2conf-stderr.log" || dump_status=$?
      after_hash_ok=0
      after_hash=
      if after_hash=$(sha256sum "$tint2conf_config" 2>/dev/null | awk '{print $1}') &&
        [[ $after_hash =~ ^[0-9a-fA-F]{64}$ ]]; then
        after_hash_ok=1
      fi
      if ((dump_status == 0 && after_hash_ok == 1)) &&
        [[ $after_hash == "$before_hash" ]] &&
        ! grep -Eiq 'warning|unknown option' "$output/tint2conf-stderr.log"; then
        ok "tint2conf config parse" 'config parsed without warnings and file unchanged'
      else
        fail "tint2conf config parse" '`tint2conf-stderr.log`'
      fi
    fi
  else
    fail "tint2conf config parse" "unreadable $tint2conf_config"
  fi
else
  note "tint2conf config parse" 'no --tint2conf-config supplied; pass a saved config on the VM'
fi

printf '\nResult: %d failed check(s).\n' "$failures" >>"$summary"
if ((failures > 0)); then
  echo "mabox-vm-matrix: $failures check(s) failed; summary: $summary" >&2
  exit 1
fi
echo "mabox-vm-matrix: all checks passed; summary: $summary"
