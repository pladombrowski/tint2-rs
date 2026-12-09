#!/usr/bin/env bash
# Soak monitor for a running tint2-rs panel.
#
# Read-only by default: it samples /proc, the panel window list and the panel
# log, then writes a CSV and a final PASS/FAIL summary. It never restarts,
# signals or reconfigures the panel unless `--exercise` is passed, and then it
# only asks tint2-send to refresh executors.
#
# The default window is 24 h at one sample per minute. A shorter
# window (for example `--duration 2700 --warmup 300 --interval 30`) is an
# explicitly reduced acceptance run; the summary records the window it used.
set -Eeuo pipefail

readonly SCRIPT_DIR=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
readonly OUTPUT_DIR=${TMPDIR:-/tmp}/tint2-rs
readonly DEFAULT_LOG=$OUTPUT_DIR/tint2-rs.log

usage() {
  cat <<'EOF'
usage: soak.sh [options]

Samples one live tint2 process and fails on:
  - RSS growth above 10% after the warmup window,
  - five consecutive idle CPU samples above 1% of one core,
  - a PID change, a dead process, a PID starttime change or a hidden panel
    window count change,
  - new panic/X Error markers in the panel log.

Options:
  --pid PID             panel PID (default: the single pgrep -x tint2 match)
  --duration SECONDS    total soak window (default: 86400 = 24 h)
  --interval SECONDS    sample period (default: 60)
  --warmup SECONDS      RSS baseline delay (default: 3600; must not exceed duration)
  --csv PATH            CSV output (default: ${TMPDIR:-/tmp}/tint2-rs/tint2-soak.csv)
  --log PATH            panel log to scan (default: ${TMPDIR:-/tmp}/tint2-rs/tint2-rs.log)
  --exercise            call tint2-send refresh-execp every hour
  --display DISPLAY     X display for the window check (default: $DISPLAY)
  -h, --help            show this help

Exit 0 only when the whole window was sampled without a failure. The CSV is
written every sample; the summary goes to stdout and the CSV's .summary file.
EOF
}

die() {
  echo "soak: ERROR: $*" >&2
  exit 2
}

pid=
duration=86400
interval=60
warmup=3600
csv=$OUTPUT_DIR/tint2-soak.csv
log=$DEFAULT_LOG
exercise=0
display=${DISPLAY:-}

while (($#)); do
  case $1 in
    --pid)
      (($# >= 2)) || die "--pid needs a value"
      pid=$2
      shift 2
      ;;
    --duration)
      (($# >= 2)) || die "--duration needs a value"
      duration=$2
      shift 2
      ;;
    --interval)
      (($# >= 2)) || die "--interval needs a value"
      interval=$2
      shift 2
      ;;
    --warmup)
      (($# >= 2)) || die "--warmup needs a value"
      warmup=$2
      shift 2
      ;;
    --csv)
      (($# >= 2)) || die "--csv needs a value"
      csv=$2
      shift 2
      ;;
    --log)
      (($# >= 2)) || die "--log needs a value"
      log=$2
      shift 2
      ;;
    --exercise)
      exercise=1
      shift
      ;;
    --display)
      (($# >= 2)) || die "--display needs a value"
      display=$2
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

for value in duration interval warmup; do
  [[ ${!value} =~ ^[0-9]+$ ]] || die "--$value must be a non-negative integer"
  ((${!value} > 0)) || die "--$value must be greater than zero"
done
((warmup <= duration)) || die "--warmup must not exceed --duration"
for tool in awk cat date grep mkdir pgrep readlink sed sleep sort tail timeout xdotool; do
  command -v "$tool" >/dev/null 2>&1 || die "missing required tool: $tool"
done
if ((exercise)); then
  command -v tint2-send >/dev/null 2>&1 || die "--exercise needs tint2-send in PATH"
fi
[[ -n $display ]] || die "DISPLAY is not set and --display was not given"

if [[ -z $pid ]]; then
  mapfile -t pids < <(pgrep -x tint2 2>/dev/null || true)
  case ${#pids[@]} in
    0) die "no tint2 process is running" ;;
    1) pid=${pids[0]} ;;
    *)
      # One process per config is normal. Pick the process with the most panel
      # windows; require a unique winner so a multi-config session is never
      # sampled by accident.
      best=0
      bpid=
      for candidate in "${pids[@]}"; do
        count=$(DISPLAY=$display timeout 2 xdotool search --pid "$candidate" --name '^tint2$' 2>/dev/null | wc -l)
        if ((count > best)); then
          best=$count
          bpid=$candidate
        elif ((count == best)); then
          bpid=
        fi
      done
      [[ -n $bpid ]] || die "several tint2 processes match; pass --pid"
      pid=$bpid
      ;;
  esac
fi
[[ $pid =~ ^[1-9][0-9]*$ ]] || die "invalid PID: $pid"
[[ -d /proc/$pid ]] || die "PID $pid is not running"
[[ $(cat "/proc/$pid/comm" 2>/dev/null || true) == tint2 ]] ||
  die "PID $pid is not a tint2 process (comm=$(cat "/proc/$pid/comm" 2>/dev/null || echo '?'))"

starttime_of() { # PID -> starttime field 22
  local stat rest
  [[ -r /proc/$1/stat ]] || return 1
  stat=$(<"/proc/$1/stat") || return 1
  rest=${stat##*) }
  # shellcheck disable=SC2086
  set -- $rest
  printf '%s\n' "${20}"
}

status_of() { # PID -> RSS kB|fields: VmRSS, VmHWM, Threads
  awk '
    /^VmRSS:/ { rss = $2 }
    /^VmHWM:/ { hwm = $2 }
    /^Threads:/ { threads = $2 }
    END {
      if (rss == "" || hwm == "" || threads == "") exit 1
      print rss, hwm, threads
    }' "/proc/$1/status" 2>/dev/null
}

cpu_ticks_of() { # PID -> utime+stime
  local stat rest
  stat=$(<"/proc/$1/stat") || return 1
  rest=${stat##*) }
  # shellcheck disable=SC2086
  set -- $rest
  printf '%s\n' "$(( ${12} + ${13} ))"
}

panel_count() {
  DISPLAY=$display timeout 2 xdotool search --name '^tint2$' 2>/dev/null | wc -l
}

log_size() {
  [[ -f $log ]] && stat -c %s "$log" 2>/dev/null || echo 0
}

log_marker_count() { # PATH -> panic/X Error matches
  local path=$1
  [[ -f $path ]] || {
    echo 0
    return 0
  }
  grep -aEc 'panic|X Error' "$path" 2>/dev/null || true
}

mkdir -p "$(dirname -- "$csv")"
: >"$csv"
printf 'timestamp,pid,elapsed_s,rss_kb,rss_hwm_kb,threads,cpu_ticks,cpu_pct,panels,log_bytes\n' >>"$csv"

starttime=$(starttime_of "$pid") || die "cannot read starttime for PID $pid"
initial_panels=$(panel_count)
((initial_panels > 0)) || die "PID $pid has no viewable tint2 panel window on $display"
initial_log_size=$(log_size)
initial_markers=$(log_marker_count "$log")
baseline_rss=
last_ticks=$(cpu_ticks_of "$pid")
last_at=$(date +%s)
started=$last_at
next_exercise=$((started + 3600))
high_cpu_streak=0
failure=
final_note=

sample() { # FILLS last_*; returns 1 on a fatal process/window condition
  local now rss hwm threads ticks panels elapsed pct
  if [[ ! -d /proc/$pid ]]; then
    failure="PID $pid disappeared"
    return 1
  fi
  [[ $(starttime_of "$pid" 2>/dev/null || true) == "$starttime" ]] || {
    failure="PID $pid was reused or restarted (starttime changed)"
    return 1
  }
  status=$(status_of "$pid") || {
    failure="cannot read /proc/$pid/status"
    return 1
  }
  read -r rss hwm threads <<<"$status"
  ticks=$(cpu_ticks_of "$pid") || {
    failure="cannot read CPU ticks for PID $pid"
    return 1
  }
  panels=$(panel_count)
  now=$(date +%s)
  elapsed=$((now - started))
  if ((panels != initial_panels)); then
    failure="panel window count changed from $initial_panels to $panels"
    return 1
  fi
  if ((ticks < last_ticks)); then
    failure="CPU tick counter went backwards"
    return 1
  fi
  # CPU percent of one core over this sample period. CLK_TCK is 100 on Linux,
  # but read it instead of assuming.
  pct=$(awk -v dticks="$((ticks - last_ticks))" -v dt="$((now - last_at))" -v hz="$(getconf CLK_TCK)" \
    'BEGIN { if (dt <= 0) print "0.00"; else printf "%.2f", 100.0 * dticks / hz / dt }')
  last_ticks=$ticks
  last_at=$now
  last_rss=$rss
  last_hwm=$hwm
  last_threads=$threads
  last_ticks_value=$ticks
  last_panels=$panels
  last_pct=$pct
  printf '%s,%s,%s,%s,%s,%s,%s,%s,%s,%s\n' \
    "$(date -Is)" "$pid" "$elapsed" "$rss" "$hwm" "$threads" "$ticks" "$pct" \
    "$panels" "$(log_size)" >>"$csv"

  if [[ -z $baseline_rss ]] && ((elapsed >= warmup)); then
    baseline_rss=$rss
    final_note="baseline RSS ${baseline_rss} kB at ${elapsed}s"
  fi
  if [[ -n $baseline_rss ]]; then
    if ((rss > baseline_rss + baseline_rss / 10)); then
      failure="RSS grew from ${baseline_rss} kB to ${rss} kB (>10%) at ${elapsed}s"
      return 1
    fi
  fi
  if awk -v pct="$pct" 'BEGIN { exit !(pct > 1.0) }'; then
    high_cpu_streak=$((high_cpu_streak + 1))
    if ((high_cpu_streak >= 5)); then
      failure="idle CPU stayed above 1% for 5 samples (last ${pct}%) at ${elapsed}s"
      return 1
    fi
  else
    high_cpu_streak=0
  fi
  markers=$(log_marker_count "$log")
  if ((markers > initial_markers)); then
    failure="panel log gained panic/X Error lines (${initial_markers} -> ${markers})"
    return 1
  fi
  if ((exercise)) && ((now >= next_exercise)); then
    tint2-send refresh-execp >>"$csv.exercise" 2>&1 || {
      failure="tint2-send refresh-execp failed"
      return 1
    }
    echo "$(date -Is) refresh-execp" >>"$csv.exercise"
    next_exercise=$((now + 3600))
  fi
  return 0
}

summary() { # STATUS REASON
  local status=$1 reason=${2:-}
  {
    echo "soak: $status"
    echo "  pid: $pid (starttime $starttime)"
    echo "  window: ${duration}s, interval ${interval}s, warmup ${warmup}s"
    echo "  samples: $samples"
    echo "  last RSS: ${last_rss:-?} kB (peak ${last_hwm:-?} kB, threads ${last_threads:-?})"
    echo "  last idle CPU: ${last_pct:-?}% (ticks ${last_ticks_value:-?})"
    echo "  panels: $initial_panels"
    echo "  csv: $csv"
    [[ -n $final_note ]] && echo "  note: $final_note"
    [[ -n $reason ]] && echo "  failure: $reason"
    return 0
  } | tee "$csv.summary"
  return 0
}

on_signal() {
  failure="interrupted before the window completed"
  summary FAIL "$failure"
  exit 1
}
trap on_signal INT TERM HUP

samples=0
echo "soak: sampling PID $pid for ${duration}s every ${interval}s (warmup ${warmup}s, display $display)"
while :; do
  sample || break
  samples=$((samples + 1))
  now=$(date +%s)
  elapsed=$((now - started))
  ((elapsed >= duration)) && break
  remaining=$((duration - elapsed))
  ((remaining < interval)) && next_sleep=$remaining || next_sleep=$interval
  sleep "$next_sleep"
done

if [[ -n $failure ]]; then
  summary FAIL "$failure"
  exit 1
fi
if ((samples < 2)); then
  summary FAIL "only $samples sample(s) were collected"
  exit 1
fi
summary PASS
