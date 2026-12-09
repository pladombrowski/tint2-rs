#!/usr/bin/env bash
# Capture public README screenshots in a private Xephyr lab. Never touches :0.
set -Eeuo pipefail

readonly SCRIPT_DIR=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
readonly REPO_ROOT=$(cd -- "$SCRIPT_DIR/.." && pwd)
readonly LAB_DISPLAY=${TINT2_SHOT_DISPLAY:-:97}
readonly HOST_DISPLAY=${DISPLAY:-:0}
readonly OUT=$REPO_ROOT/docs/assets
readonly RAW=${TMPDIR:-/tmp}/tint2-rs-screenshots

die() {
  echo "capture-screenshots: $*" >&2
  exit 1
}

[[ $LAB_DISPLAY =~ ^:[1-9][0-9]*$ ]] ||
  die "TINT2_SHOT_DISPLAY must look like :97"

for tool in Xephyr openbox feh import identify xdotool xwininfo xprop ps \
  awk sed tail sleep; do
  command -v "$tool" >/dev/null 2>&1 || die "missing $tool"
done

# Match xephyr-lab.sh: ImageMagick 7 provides `magick`, ImageMagick 6 only
# `convert`. `identify` is required for dimensions in both cases.
if command -v magick >/dev/null 2>&1; then
  readonly IM=(magick)
elif command -v convert >/dev/null 2>&1; then
  readonly IM=(convert)
else
  die "missing ImageMagick (magick or convert)"
fi

mkdir -p "$OUT" "$RAW"

panel_pid=""
panel_comm=""
panel_start=""

stop_lab() {
  "$SCRIPT_DIR/stop-lab.sh" --display "${LAB_DISPLAY#:}"
}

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

panel_identity_ok() {
  local pid=${panel_pid:-}
  [[ -n $pid && -n ${panel_comm:-} && -n ${panel_start:-} ]] || return 1
  [[ -r /proc/$pid/stat ]] || return 1
  [[ $(proc_comm "$pid" 2>/dev/null || true) == "$panel_comm" ]] || return 1
  [[ $(proc_starttime "$pid" 2>/dev/null || true) == "$panel_start" ]] ||
    return 1
}

# Wait for the exec'd tint2 (the forked child may still carry bash's comm for
# a few milliseconds), then pin its comm and starttime for later signalling.
record_panel_identity() {
  local pid=${panel_pid:-} i comm
  [[ -n $pid ]] || return 1
  for i in {1..40}; do
    [[ -d /proc/$pid ]] || return 1
    comm=$(proc_comm "$pid" 2>/dev/null || true)
    if [[ $comm == tint2 ]]; then
      panel_comm=$comm
      panel_start=$(proc_starttime "$pid" 2>/dev/null || true)
      [[ -n $panel_start ]] && return 0
    fi
    sleep 0.05
  done
  return 1
}

# PID reuse guard: Xephyr's parent may be the live :0, but tint2 only runs on
# the private lab display. Never TERM/KILL a PID unless its `comm` and
# /proc/<pid>/stat starttime still match the process recorded at launch; a
# recycled PID could belong to an unrelated or live :0 process.
stop_panel() {
  local pid=${panel_pid:-} state="" i
  [[ -n $pid ]] || return 0
  if [[ ! -d /proc/$pid ]]; then
    wait "$pid" 2>/dev/null || true
    panel_pid=""
    panel_comm=""
    panel_start=""
    return 0
  fi
  if ! panel_identity_ok; then
    echo "capture-screenshots: tint2 PID $pid is not the recorded process; refusing to signal" >&2
    panel_pid=""
    panel_comm=""
    panel_start=""
    return 0
  fi
  kill "$pid" 2>/dev/null || true
  for i in {1..25}; do
    state=$(ps -o stat= -p "$pid" 2>/dev/null || true)
    [[ -z $state || $state == Z* ]] && break
    sleep 0.2
  done
  state=$(ps -o stat= -p "$pid" 2>/dev/null || true)
  if [[ -n $state && $state != Z* ]]; then
    if ! panel_identity_ok; then
      echo "capture-screenshots: tint2 PID $pid changed identity; refusing to SIGKILL" >&2
      panel_pid=""
      panel_comm=""
      panel_start=""
      return 0
    fi
    echo "capture-screenshots: tint2 PID $pid survived SIGTERM" >&2
    kill -KILL "$pid" 2>/dev/null || true
    wait "$pid" 2>/dev/null || true
    panel_pid=""
    panel_comm=""
    panel_start=""
    return 1
  fi
  wait "$pid" 2>/dev/null || true
  panel_pid=""
  panel_comm=""
  panel_start=""
}

cleanup() {
  local status=$?
  trap - EXIT INT TERM
  set +e
  if ! stop_panel; then
    status=1
  fi
  if ! stop_lab >/dev/null 2>&1; then
    echo "capture-screenshots: failed to stop lab $LAB_DISPLAY" >&2
    status=1
  fi
  exit "$status"
}
trap cleanup EXIT
trap 'exit 130' INT
trap 'exit 143' TERM

fixture_id() { # NAME
  local id
  if ! id=$(DISPLAY=$LAB_DISPLAY xdotool search --name "^$1$" 2>/dev/null |
    sed -n '1p'); then
    return 1
  fi
  [[ -n $id ]] || return 1
  printf '%s\n' "$id"
}

# The lab fixtures are named fixture-alpha/beta/gamma. Public screenshots must
# not ship those debug names, so rename them and fail loudly if a window is
# missing or the rename does not apply.
name_fixtures() {
  local from to id pair
  for pair in fixture-alpha:Shell fixture-beta:Files fixture-gamma:Docs; do
    from=${pair%%:*}
    to=${pair#*:}
    id=$(fixture_id "$from") || {
      echo "capture-screenshots: missing fixture window $from" >&2
      return 1
    }
    if ! DISPLAY=$LAB_DISPLAY xdotool set_window --name "$to" "$id" \
      >/dev/null 2>&1; then
      echo "capture-screenshots: failed to rename fixture $from" >&2
      return 1
    fi
  done
}

# Iconify every fixture and prove it through _NET_WM_STATE before the desktop
# shot. A failed minimize or a still-visible fixture is a capture failure.
minimize_fixtures() {
  local name id i state
  for name in Shell Files Docs; do
    id=$(fixture_id "$name") || {
      echo "capture-screenshots: missing renamed fixture $name" >&2
      return 1
    }
    state=$(DISPLAY=$LAB_DISPLAY xprop -id "$id" _NET_WM_STATE 2>/dev/null ||
      true)
    if [[ $state != *HIDDEN* ]]; then
      if ! DISPLAY=$LAB_DISPLAY xdotool windowminimize "$id" >/dev/null 2>&1; then
        echo "capture-screenshots: failed to minimize fixture $name" >&2
        return 1
      fi
    fi
  done
  for name in Shell Files Docs; do
    id=$(fixture_id "$name") || {
      echo "capture-screenshots: missing minimized fixture $name" >&2
      return 1
    }
    state=""
    for i in {1..30}; do
      state=$(DISPLAY=$LAB_DISPLAY xprop -id "$id" _NET_WM_STATE 2>/dev/null ||
        true)
      [[ $state == *HIDDEN* ]] && break
      sleep 0.1
    done
    if [[ $state != *HIDDEN* ]]; then
      echo "capture-screenshots: fixture $name did not become hidden" >&2
      return 1
    fi
  done
}

wait_for_panel() {
  local deadline=$((SECONDS + 10)) panel=""
  while ((SECONDS < deadline)); do
    if ! panel=$(DISPLAY=$LAB_DISPLAY xwininfo -root -tree 2>/dev/null |
      awk '/"tint2"/ && !found { print $1; found = 1 }'); then
      panel=""
    fi
    if [[ -n $panel ]]; then
      printf '%s\n' "$panel"
      return 0
    fi
    sleep 0.2
  done
  return 1
}

start_lab() {
  local output export_line
  output=$(DISPLAY=$HOST_DISPLAY "$SCRIPT_DIR/xephyr-lab.sh" \
    --display "${LAB_DISPLAY#:}" --geometry 1440x900 --composite) || {
    echo "capture-screenshots: xephyr-lab failed on $LAB_DISPLAY" >&2
    return 1
  }
  export_line=$(printf '%s\n' "$output" | tail -n 1)
  [[ $export_line == "export DISPLAY=$LAB_DISPLAY" ]] || {
    echo "capture-screenshots: xephyr-lab did not report $LAB_DISPLAY" >&2
    return 1
  }
  eval "$export_line"
}

capture() { # CONFIG OUTPUT NAME EXPECTED_SIZE
  local config=$1 output=$2 name=$3 expected=$4 panel size
  stop_lab >/dev/null 2>&1 || {
    echo "capture-screenshots: could not clear lab $LAB_DISPLAY" >&2
    return 1
  }
  start_lab || return 1
  name_fixtures || return 1
  DISPLAY=$LAB_DISPLAY "$REPO_ROOT/target/release/tint2" -c "$config" \
    >"$RAW/$name.log" 2>&1 &
  panel_pid=$!
  if ! record_panel_identity; then
    echo "capture-screenshots: tint2 exited before its identity was recorded" >&2
    cat "$RAW/$name.log" >&2
    return 1
  fi
  panel=$(wait_for_panel) || {
    echo "capture-screenshots: no tint2 window for $name after 10s" >&2
    cat "$RAW/$name.log" >&2
    return 1
  }
  {
    echo "panel: $panel"
    DISPLAY=$LAB_DISPLAY xwininfo -id "$panel"
  } >>"$RAW/$name.log"
  sleep 0.5
  DISPLAY=$LAB_DISPLAY import -window "$panel" "$output"
  size=$(identify -format '%wx%h' "$output")
  [[ $size == "$expected" ]] || {
    echo "capture-screenshots: $output is $size, expected $expected" >&2
    return 1
  }
  minimize_fixtures || return 1
  DISPLAY=$LAB_DISPLAY import -window root "$RAW/${name}-desktop.png"
  stop_panel || return 1
  stop_lab >/dev/null 2>&1 || {
    echo "capture-screenshots: failed to stop lab $LAB_DISPLAY" >&2
    return 1
  }
}

capture "$REPO_ROOT/assets/showcase/showcase.tint2rc" \
  "$OUT/screenshot-horizontal.png" horizontal 1440x44
capture "$REPO_ROOT/assets/showcase/vertical.tint2rc" \
  "$OUT/screenshot-vertical.png" vertical 72x900

# The README hero is a focused crop of the bottom of the synthetic lab desktop:
# the horizontal panel plus a short wallpaper strip. No app windows are shown.
"${IM[@]}" "$RAW/horizontal-desktop.png" -gravity South -crop 1440x300+0+0 \
  +repage "$OUT/screenshot-showcase.png"
size=$(identify -format '%wx%h' "$OUT/screenshot-showcase.png")
[[ $size == 1440x300 ]] ||
  die "screenshot-showcase.png is $size, expected 1440x300"
