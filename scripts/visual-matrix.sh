#!/usr/bin/env bash
# Deterministic C-vs-Rust visual matrix for tint2-rs.
#
# Starts its own Xephyr labs (never :0), generates the matrix configs under
# ${TMPDIR:-/tmp}/tint2-rs-matrix, and records every case in
# docs/dev/matrix.md. Snapshot cases compare unmapped `-s` renders and
# geometry trees. Live cases use scripts/visual-diff.sh for window properties,
# struts, layers and autohide. A case fails on a geometry mismatch or when the
# pixel AE ratio exceeds the threshold.
set -euo pipefail
export LC_ALL=C

readonly SCRIPT_DIR=$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)
readonly REPO_ROOT=$(cd -- "$SCRIPT_DIR/.." && pwd)
readonly OUT_ROOT=${TMPDIR:-/tmp}/tint2-rs-matrix
readonly MATRIX_MD=$REPO_ROOT/docs/dev/matrix.md
readonly DIFF_DIR=$OUT_ROOT/diff

usage() {
  cat <<'EOF'
usage: visual-matrix.sh [--display N] [--group GROUP] [--threshold RATIO]
                        [--c-binary PATH] [--rust-binary PATH]

Starts private Xephyr labs (:N no-composite, :N+1 composite, :N+2 two-head),
runs the selected matrix groups, stops the labs and writes docs/dev/matrix.md.
Flat files go to ${TMPDIR:-/tmp}/tint2-rs-matrix/cases/ and
${TMPDIR:-/tmp}/tint2-rs-matrix/artifacts/. Labs are started only for the
selected groups.

  --group all        every group below
  --group snapshot   themes/positions/sizes/backgrounds only
  --group live       struts/layers/autohide/transparency only
  --group text       fonts, markup, ellipsis, emoji, shadows (static + tasks)
  --group icons      PNG/SVG/XPM/missing, _NET_WM_ICON, ASB extremes
  --group monitors   two Xinerama heads: panel_monitor all/primary/name/index
  --group desktops   desktop counts/names and multi-desktop taskbars
  --threshold        maximum AE/pixel ratio (default 0.005)

Rows are PASS, DIVERGENCE or FAIL. A DIVERGENCE has a documented reason;
only FAIL makes the run exit nonzero.
EOF
}

die() {
  echo "visual-matrix: ERROR: $*" >&2
  exit 2
}

display=94
group=all
threshold=0.005
c_binary=/usr/bin/tint2
rust_binary=$REPO_ROOT/target/debug/tint2

while (($#)); do
  case $1 in
    --display) (($# >= 2)) || die "--display needs a value"; display=$2; shift 2 ;;
    --group) (($# >= 2)) || die "--group needs a value"; group=$2; shift 2 ;;
    --threshold) (($# >= 2)) || die "--threshold needs a value"; threshold=$2; shift 2 ;;
    --c-binary) (($# >= 2)) || die "--c-binary needs a value"; c_binary=$2; shift 2 ;;
    --rust-binary) (($# >= 2)) || die "--rust-binary needs a value"; rust_binary=$2; shift 2 ;;
    -h | --help) usage; exit 0 ;;
    *) usage >&2; die "unknown argument: $1" ;;
  esac
done

[[ $display =~ ^[1-9][0-9]*$ ]] || die "display must be a positive integer"
display=$((10#$display))
((display >= 1 && display + 2 <= 255)) || die "display range must stay below 255"
case $group in
  all | snapshot | live | text | icons | monitors | desktops) ;;
  *) die "group must be all, snapshot, live, text, icons, monitors or desktops" ;;
esac
[[ $threshold =~ ^[0-9]+([.][0-9]+)?$ ]] || die "invalid threshold"
[[ -x $c_binary ]] || die "C binary not executable: $c_binary"
[[ -x $rust_binary ]] || die "Rust binary not executable: $rust_binary (cargo build first)"
for tool in compare identify awk sed grep readlink timeout xdotool xprop xwininfo xdpyinfo; do
  command -v "$tool" >/dev/null 2>&1 || die "missing tool: $tool"
done
[[ -x $REPO_ROOT/scripts/xephyr-lab.sh && -x $REPO_ROOT/scripts/stop-lab.sh ]] ||
  die "lab scripts missing"
[[ -x /usr/bin/tint2-send ]] || die "missing /usr/bin/tint2-send"
if [[ $group == text || $group == icons ]]; then
  [[ -x $REPO_ROOT/target/debug/xclient ]] ||
    die "missing target/debug/xclient (cargo build first)"
fi
if [[ $group == desktops || $group == all ]]; then
  command -v wmctrl >/dev/null 2>&1 || die "missing tool: wmctrl"
  command -v python3 >/dev/null 2>&1 || die "missing tool: python3"
  python3 -c 'import Xlib' >/dev/null 2>&1 ||
    die "python-xlib is required for the desktop-name cases"
fi
((display + 2 <= 255)) || die "display range must stay below 255"

case_dir=$OUT_ROOT/cases
artifact_dir=$OUT_ROOT/artifacts
mkdir -p "$case_dir" "$artifact_dir" "$DIFF_DIR"
rm -f "$artifact_dir"/*.png "$artifact_dir"/*.txt 2>/dev/null || true
rm -f "$artifact_dir"/xclient-*.log "$artifact_dir"/xclient-*.pid 2>/dev/null || true

snapshot_display=$display
composite_display=$((display + 1))
monitor_display=$((display + 2))
snapshot_lab=
composite_lab=
monitor_lab=

cleanup() {
  local status=$?
  trap - EXIT INT TERM
  set +e
  [[ -n ${snapshot_lab:-} ]] && "$REPO_ROOT/scripts/stop-lab.sh" --display "$snapshot_display" >/dev/null 2>&1
  [[ -n ${composite_lab:-} ]] && "$REPO_ROOT/scripts/stop-lab.sh" --display "$composite_display" >/dev/null 2>&1
  [[ -n ${monitor_lab:-} ]] && "$REPO_ROOT/scripts/stop-lab.sh" --display "$monitor_display" >/dev/null 2>&1
  for pidfile in "$artifact_dir"/xclient-*.pid; do
    [[ -f $pidfile ]] || continue
    pid=$(cat "$pidfile" 2>/dev/null || true)
    [[ $pid =~ ^[0-9]+$ ]] && kill "$pid" 2>/dev/null || true
    rm -f "$pidfile"
  done
  exit "$status"
}
trap cleanup EXIT INT TERM

start_lab() { # display composite
  local d=$1 composite=$2 mode=--no-composite
  ((composite)) && mode=--composite
  "$REPO_ROOT/scripts/xephyr-lab.sh" --display "$d" --geometry 1280x800 "$mode" \
    >"$artifact_dir/lab-$d.log" 2>&1 || die "could not start lab :$d"
  echo "$d"
}

start_monitor_lab() {
  "$REPO_ROOT/scripts/xephyr-lab.sh" --display "$monitor_display" --heads 2 \
    --geometry 1280x800 --geometry2 1024x768 --no-composite \
    >"$artifact_dir/lab-$monitor_display.log" 2>&1 ||
    die "could not start two-head lab :$monitor_display"
  echo "$monitor_display"
}

ensure_snapshot_lab() {
  [[ -n $snapshot_lab ]] || snapshot_lab=$(start_lab "$snapshot_display" 0)
}
ensure_composite_lab() {
  [[ -n $composite_lab ]] || composite_lab=$(start_lab "$composite_display" 1)
}
ensure_monitor_lab() {
  [[ -n $monitor_lab ]] || monitor_lab=$(start_monitor_lab)
}

row_file=$artifact_dir/rows.tsv
: >"$row_file"
mkdir -p "${MATRIX_MD%/*}"
printf '# tint2-rs visual matrix\n\n' >"$MATRIX_MD"
printf 'Generated by `scripts/visual-matrix.sh`; C 17.0.2 vs Rust `%s`.\n\n' \
  "$(basename "$rust_binary")" >>"$MATRIX_MD"
printf 'Threshold: AE ratio <= %s. Geometry compares the C area tree (task Text/Icon fields excluded because C dumps them before its first measurement).\n\n' "$threshold" >>"$MATRIX_MD"
printf 'Labs: snapshot/composite 1280x800 single-head; monitors 1280x800+1024x768 two-head Xinerama.\n\n' >>"$MATRIX_MD"
printf '| Case | Family | Mode | Geometry | AE ratio | RMSE | Status | Note |\n' >>"$MATRIX_MD"
printf '|---|---|---|---:|---:|---:|---|---|\n' >>"$MATRIX_MD"

write_config() { # case base [extra...]
  local name=$1 base=$2
  shift 2
  local path=$case_dir/$name.tint2rc
  cp "$REPO_ROOT/tests/fixtures/configs/$base.tint2rc" "$path"
  printf '\n' >>"$path"
  for line in "$@"; do printf '%b\n' "$line" >>"$path"; done
  printf '%s\n' "$path"
}

snapshot_geom() { # binary mode config out
  local binary=$1 mode=$2 config=$3 out=$4
  if [[ $mode == c ]]; then
    DEBUG_GEOMETRY=1 DISPLAY=":$snapshot_display" "$binary" -s "$artifact_dir/${out}.png" -c "$config" \
      >/dev/null 2>"$artifact_dir/${out}.geom" || return 1
  else
    DEBUG_GEOMETRY=1 DISPLAY=":$snapshot_display" "$binary" -s "$artifact_dir/${out}.png" -c "$config" \
      >/dev/null 2>"$artifact_dir/${out}.geom" || return 1
  fi
  # Keep only the area tree; C has startup noise before Panel 0.
  sed -n '/^tint2: \(Panel\|  \|    \)/p' "$artifact_dir/${out}.geom" >"$artifact_dir/${out}.tree"
}

filter_tree() { # tree -> structural lines (excludes task text/icon timing)
  grep -vE \
    -e '^tint2: +Text: x = .*w = [0-9]+, h = [0-9]+, align = .*text = ' \
    -e '^tint2: +Icon: x = .*w = h = [0-9]+$' \
    "$1" || true
}

compare_tree() { # c tree r tree
  filter_tree "$1" >"$artifact_dir/c.struct"
  filter_tree "$2" >"$artifact_dir/r.struct"
  diff -u "$artifact_dir/c.struct" "$artifact_dir/r.struct" >"$artifact_dir/tree.diff" || true
}

image_dims() { identify -format '%w %h' "$1"; }

ae_ratio() { # c.png r.png
  local c=$1 r=$2 ae raw pixels
  raw=$(LC_ALL=C compare -metric AE "$c" "$r" null: 2>&1 || true)
  ae=$(printf '%s\n' "$raw" | awk '{print $1}')
  if ! awk -v a="$ae" 'BEGIN { exit !(a ~ /^[0-9]+([.][0-9]+)?([eE][+-]?[0-9]+)?$/) }'; then
    # A broken compare must never look like a clean image.
    echo "1"
    return 0
  fi
  read -r w h <<<"$(image_dims "$c")"
  pixels=$((w * h))
  awk -v ae="$ae" -v px="$pixels" 'BEGIN { if (px <= 0) print "1"; else printf "%.8f", ae/px }'
}

rmse_ratio() { # c.png r.png
  local raw
  raw=$(LC_ALL=C compare -metric RMSE "$1" "$2" null: 2>&1 || true)
  printf '%s' "$raw" | sed -n 's/.*(\([0-9.]*\)).*/\1/p'
}

add_snapshot_case() { # name family config [divergence-reason]
  [[ $group == live ]] && return 0
  local name=$1 family=$2 config=$3
  local reason=${4:-}
  local c_png=$artifact_dir/$name-c.png r_png=$artifact_dir/$name-r.png
  snapshot_geom "$c_binary" c "$config" "$name-c" || {
    printf '| %s | %s | snapshot | NA | NA | NA | FAIL | C snapshot failed |\n' "$name" "$family" >>"$MATRIX_MD"
    return 0
  }
  snapshot_geom "$rust_binary" r "$config" "$name-r" || {
    printf '| %s | %s | snapshot | NA | NA | NA | FAIL | Rust snapshot failed |\n' "$name" "$family" >>"$MATRIX_MD"
    return 0
  }
  c_png=$artifact_dir/$name-c.png
  r_png=$artifact_dir/$name-r.png
  local cdim rdim ratio rmse geom=MATCH status=PASS note=
  cdim=$(image_dims "$c_png")
  rdim=$(image_dims "$r_png")
  if [[ $cdim != "$rdim" ]]; then
    geom=MISMATCH
    note="dimensions $cdim vs $rdim"
  else
    compare_tree "$artifact_dir/$name-c.tree" "$artifact_dir/$name-r.tree"
    if [[ -s $artifact_dir/tree.diff ]]; then
      geom=MISMATCH
      note="geometry tree differs"
    fi
  fi
  ratio=$(ae_ratio "$c_png" "$r_png")
  rmse=$(rmse_ratio "$c_png" "$r_png")
  if [[ -n $reason ]]; then
    status=DIVERGENCE
    note="$reason"
  elif [[ $geom == MISMATCH ]]; then
    status=FAIL
    note=${note:-"geometry mismatch"}
  elif [[ $status == PASS ]] && ! awk -v a="$ratio" -v t="$threshold" 'BEGIN { exit !(a <= t) }'; then
    status=FAIL
    note="AE above threshold"
  fi
  printf '| %s | %s | snapshot | %s | %.4f%% | %s | %s | %s |\n' \
    "$name" "$family" "$geom" "$(awk -v r="$ratio" 'BEGIN{print r*100}')" "${rmse:-NA}" "$status" "$note" >>"$MATRIX_MD"
}

add_live_case() { # name family config [--live-display N] [--check FN] [--divergence REASON] [visual-diff args...]
  [[ $group == snapshot ]] && return 0
  local name=$1 family=$2 config=$3
  shift 3
  local diff_display=$composite_display live_check= divergence= args=()
  while (($#)); do
    case $1 in
      --live-display) (($# >= 2)) || die "--live-display needs a value"; diff_display=$2; shift 2 ;;
      --check) (($# >= 2)) || die "--check needs a function"; live_check=$2; shift 2 ;;
      --divergence) (($# >= 2)) || die "--divergence needs a reason"; divergence=$2; shift 2 ;;
      *) args+=("$1"); shift ;;
    esac
  done
  local diff_name=matrix-$name
  if ! "$REPO_ROOT/scripts/visual-diff.sh" --display "$diff_display" \
    --config "$config" --name "$diff_name" --threshold "$threshold" \
    --out-dir "$DIFF_DIR" "${args[@]}" \
    >"$artifact_dir/$name-diff.log" 2>&1; then
    printf '| %s | %s | live | NA | NA | NA | FAIL | visual-diff failed; see %s-diff.log |\n' \
      "$name" "$family" "$name" >>"$MATRIX_MD"
    return 0
  fi
  local metrics=$DIFF_DIR/$diff_name-metrics.txt
  [[ -s $metrics ]] || die "visual-diff wrote no metrics for $name; see $artifact_dir/$name-diff.log"
  local ratio rmse result status note=properties/pixels
  ratio=$(sed -n 's/.*AE_ratio=\([^ ]*\).*/\1/p' "$metrics" | head -n1)
  rmse=$(sed -n 's/.*RMSE=\([^ ]*\).*/\1/p' "$metrics" | head -n1)
  result=$(sed -n 's/.*result=\([^ ]*\).*/\1/p' "$metrics" | head -n1)
  status=$result
  if [[ -n $live_check ]]; then
    if ! "$live_check" "$diff_name" "$name"; then
      status=FAIL
      note="post-check failed"
    fi
  fi
  if [[ -n $divergence && $status != FAIL ]]; then
    status=DIVERGENCE
    note=$divergence
  fi
  printf '| %s | %s | live | PROPS | %s | %s | %s | %s |\n' \
    "$name" "$family" "$(awk -v r="$ratio" 'BEGIN{printf "%.4f%%", r*100}')" "$rmse" "$status" "$note" >>"$MATRIX_MD"
}

base=panel-buttons

# --- Matrix helpers -------------------------------------------------------
write_new_config() { # name [line...]
  local name=$1
  shift
  local path=$case_dir/$name.tint2rc
  : >"$path"
  for line in "$@"; do printf '%b\n' "$line" >>"$path"; done
  printf '%s\n' "$path"
}

# Starts the fixture xclient used by the text/icon live cases and stores its
# window id in XCLIENT_WINDOW. The title is the task text under test.
spawn_xclient() { # display label title [extra args...]
  local display=$1 label=$2 title=$3
  shift 3
  local log=$artifact_dir/xclient-$label.log
  local pidfile=$artifact_dir/xclient-$label.pid
  rm -f "$pidfile" "$log"
  XCLIENT_WINDOW=
  DISPLAY=":$display" "$REPO_ROOT/target/debug/xclient" --title "$title" \
    --class "matrix-$label" --geometry "200x120+120+120" "$@" \
    >"$log" 2>&1 &
  local pid=$!
  printf '%s\n' "$pid" >"$pidfile"
  local i
  for ((i = 0; i < 100; i++)); do
    if [[ -s $log ]]; then
      XCLIENT_WINDOW=$(head -n 1 "$log" || true)
      [[ $XCLIENT_WINDOW =~ ^[0-9]+$ ]] && return 0
    fi
    [[ -d /proc/$pid ]] || break
    sleep 0.02
  done
  die "xclient $label did not publish a window id (see $log)"
}

stop_xclient() { # label
  local label=$1
  local pidfile=$artifact_dir/xclient-$label.pid pid
  [[ -f $pidfile ]] || return 0
  pid=$(cat "$pidfile" 2>/dev/null || true)
  if [[ $pid =~ ^[0-9]+$ ]]; then
    kill "$pid" 2>/dev/null || true
    for ((i = 0; i < 50; i++)); do
      [[ -d /proc/$pid ]] || break
      sleep 0.02
    done
    kill -KILL "$pid" 2>/dev/null || true
  fi
  rm -f "$pidfile"
}

# Root desktop state is shared by both sides of a case, so set it once before
# the C/Rust runs. `names` is '|'-separated; an empty field is an empty name.
set_desktops() { # display count names
  local display=$1 count=$2 names=$3 current=
  DISPLAY=":$display" wmctrl -n "$count" || die "wmctrl -n $count failed on :$display"
  for ((i = 0; i < 100; i++)); do
    current=$(DISPLAY=":$display" xprop -root _NET_NUMBER_OF_DESKTOPS 2>/dev/null |
      sed -n 's/.*= //p' | tr -cd '0-9' || true)
    [[ $current == "$count" ]] && break
    sleep 0.05
  done
  [[ $current == "$count" ]] ||
    die "desktop count on :$display is '${current:-unknown}', expected $count"
  python3 - ":$display" "$names" <<'PY' || die "could not set desktop names on :$display"
import sys
import time
from Xlib import display

conn = display.Display(sys.argv[1])
root = conn.screen().root
names = sys.argv[2].split("|")
data = b"".join(name.encode() + b"\0" for name in names)
prop = conn.intern_atom("_NET_DESKTOP_NAMES")
utf8 = conn.intern_atom("UTF8_STRING")
root.change_property(prop, utf8, 8, data)
conn.sync()
for _ in range(100):
    value = root.get_full_property(prop, utf8)
    if value is not None and bytes(value.value) == data:
        break
    time.sleep(0.02)
else:
    raise SystemExit("desktop names did not stick")
PY
  sleep 0.1
  DISPLAY=":$display" wmctrl -s 0 >/dev/null 2>&1 || true
}

restore_desktops() { # display
  set_desktops "$1" 4 "desktop 1|desktop 2|desktop 3|desktop 4"
}

# Snapshot the lab desktop list for the desktop cases.
snapshot_desktops() { # case count names base [extra...]
  local name=$1 count=$2 names=$3 base=$4
  shift 4
  set_desktops "$snapshot_display" "$count" "$names"
  local cfg
  cfg=$(write_config "$name" "$base" "$@")
  add_snapshot_case "$name" desktops "$cfg"
}

# --- Matrix post-checks ---------------------------------------------------
prop_value() { # file key
  sed -n "s/^$2=//p" "$1" 2>/dev/null | head -n1
}

task_geometry_values() { # file -> 4 numbers or empty
  sed -n 's/.*= //p' "$1" 2>/dev/null | tr ',' ' ' | awk 'NF == 4 { print $1, $2, $3, $4 }'
}

check_monitor_all() { # diff-name case-name
  local name=$1
  local dir=$DIFF_DIR
  local p0=$dir/$name-panel0-c.properties p1=$dir/$name-panel1-c.properties
  [[ -s $p0 && -s $p1 ]] || { echo "monitor: missing panel props for $name" >&2; return 1; }
  local x0=$(prop_value "$p0" X) x1=$(prop_value "$p1" X)
  local w0=$(prop_value "$p0" WIDTH) w1=$(prop_value "$p1" WIDTH)
  local y0=$(prop_value "$p0" Y) y1=$(prop_value "$p1" Y)
  [[ $x0 == 0 && $x1 == 1280 && $w0 == 1280 && $w1 == 1024 && $y0 == 0 && $y1 == 0 ]] ||
    { echo "monitor: panels at x/w $x0/$w0 and $x1/$w1, expected 0/1280 and 1280/1024" >&2; return 1; }
  check_absolute_strut "$p0" 0 1280
  check_absolute_strut "$p1" 1280 1024
  local a=$(task_geometry_values "$dir/$name-fixture-alpha-c.task")
  local b=$(task_geometry_values "$dir/$name-fixture-beta-c.task")
  local g=$(task_geometry_values "$dir/$name-fixture-gamma-c.task")
  local ax=${a%% *} bx=${b%% *} gx=${g%% *}
  [[ -n $ax && -n $bx && -n $gx ]] ||
    { echo "monitor: task geometry missing (alpha='$a' beta='$b' gamma='$g')" >&2; return 1; }
  ((ax < 1280 && gx < 1280 && bx >= 1280)) ||
    { echo "monitor: task filtering wrong: alpha=$ax gamma=$gx beta=$bx" >&2; return 1; }
}

check_monitor_one() { # diff-name case-name expected-x expected-width
  local name=$1 x=$3 w=$4
  local p=$DIFF_DIR/$name-panel0-c.properties
  [[ -s $p ]] || p=$DIFF_DIR/$name-c.properties
  [[ -s $p ]] || { echo "monitor: missing panel props for $name" >&2; return 1; }
  local px=$(prop_value "$p" X) pw=$(prop_value "$p" WIDTH) py=$(prop_value "$p" Y)
  [[ $px == "$x" && $pw == "$w" && $py == 0 ]] ||
    { echo "monitor: panel at x/w $px/$pw y=$py, expected $x/$w y=0" >&2; return 1; }
  check_absolute_strut "$p" "$x" "$w"
}

check_monitor_head0() { check_monitor_one "$1" "$2" 0 1280; }
check_monitor_head1() { check_monitor_one "$1" "$2" 1280 1024; }

check_absolute_strut() { # props monitor-x monitor-width
  local file=$1 mx=$2 mw=$3
  local strut partial top tstart tend
  strut=$(prop_value "$file" STRUT)
  partial=$(prop_value "$file" STRUT_PARTIAL)
  top=$(printf '%s\n' "$strut" | awk -F, '{ print $3 }' | tr -d ' ')
  [[ $top == 40 ]] || { echo "strut: TOP=$top, expected 40 ($strut)" >&2; return 1; }
  tstart=$(printf '%s\n' "$partial" | awk -F, '{ print $9 }' | tr -d ' ')
  tend=$(printf '%s\n' "$partial" | awk -F, '{ print $10 }' | tr -d ' ')
  [[ $tstart == "$mx" && $tend == $((mx + mw - 1)) ]] ||
    { echo "strut: TOP range $tstart..$tend, expected $mx..$((mx + mw - 1)) ($partial)" >&2; return 1; }
}


run_snapshot_group() {
ensure_snapshot_lab

# Positions: fixed panel, all nine C positions plus floating center.
for spec in \
  'top-center|top center horizontal' \
  'top-left|top left horizontal' \
  'top-right|top right horizontal' \
  'bottom-center|bottom center horizontal' \
  'bottom-left|bottom left horizontal' \
  'bottom-right|bottom right horizontal' \
  'center-left|center left horizontal' \
  'center-right|center right horizontal' \
  'center-float|center center horizontal' \
  'left-center-vertical|left center vertical' \
  'right-center-vertical|right center vertical'; do
  name=${spec%%|*}; pos=${spec#*|}
  cfg=$(write_config "pos-$name" "$base" "panel_size = 600 40" "panel_position = $pos")
  add_snapshot_case "pos-$name" positions "$cfg"
done

# Sizes and margins.
cfg=$(write_config size-100 panel-buttons 'panel_size = 100% 40'); add_snapshot_case size-100 sizes "$cfg"
cfg=$(write_config size-95 panel-buttons 'panel_size = 95% 40'); add_snapshot_case size-95 sizes "$cfg"
cfg=$(write_config size-fixed panel-buttons 'panel_size = 600 40'); add_snapshot_case size-fixed sizes "$cfg"
cfg=$(write_config size-shrink panel-buttons 'panel_size = 0 40' 'panel_shrink = 1'); add_snapshot_case size-shrink sizes "$cfg"
cfg=$(write_config size-margins panel-buttons 'panel_size = 600 40' 'panel_margin = 12 8'); add_snapshot_case size-margins sizes "$cfg"

# Backgrounds: generate a minimal config so appending does not create an
# unreferenced second background (C crashes on that malformed input).
write_bg_config() { # name rounded border sides color gradient direction
  local name=$1 rounded=$2 border=$3 sides=$4 color=$5 gradient=$6 direction=$7
  local path=$case_dir/bg-$name.tint2rc
  {
    if [[ -n $gradient ]]; then
      printf 'gradient = %s\nstart_color = %s\nend_color = #101010 100\n\n' "$direction" "$color"
    fi
    printf 'rounded = %s\nborder_width = %s\nborder_sides = %s\n' "$rounded" "$border" "$sides"
    printf 'background_color = %s\nborder_color = #ff8800 100\n' "$color"
    [[ -n $gradient ]] && printf 'gradient_id = 1\n'
    printf 'panel_items = P\npanel_size = 600 40\npanel_position = top center horizontal\n'
    printf 'panel_background_id = 1\nbutton = new\nbutton_text = one\n'
    printf 'button_font = Sans 10\nbutton_font_color = #ffffff 100\nbutton_background_id = 0\n'
    printf 'button_padding = 8 0\n'
  } >"$path"
  printf '%s\n' "$path"
}

for spec in \
  'solid|0|0|TBLR|#202634 100||' \
  'alpha|0|0|TBLR|#202634 60||' \
  'rounded0|0|0|TBLR|#202634 100||' \
  'rounded5|5|0|TBLR|#202634 100||' \
  'rounded20|20|0|TBLR|#202634 100||' \
  'border-left|0|4|L|#202634 100||' \
  'border-right|0|4|R|#202634 100||' \
  'gradient-vertical|0|0|TBLR|#202634 100|1|vertical' \
  'gradient-horizontal|0|0|TBLR|#202634 100|1|horizontal'; do
  IFS='|' read -r name rounded border sides color gradient direction <<<"$spec"
  cfg=$(write_bg_config "$name" "$rounded" "$border" "$sides" "$color" "$gradient" "$direction")
  add_snapshot_case "bg-$name" backgrounds "$cfg"
done

# Quirk cases: vertical transposition/padding, radial gradients with a
# color stop, panel radius clamp, and the documented negative-fill-radius
# divergence.
cfg=$(write_config quirk-vertical-percent panel-buttons \
  'panel_size = 95% 60' 'panel_position = left center vertical')
add_snapshot_case quirk-vertical-percent quirk "$cfg"
cfg=$(write_config quirk-vertical-padding panel-buttons \
  'panel_size = 95% 60' 'panel_position = left center vertical' 'panel_padding = 9 3 4')
add_snapshot_case quirk-vertical-padding quirk "$cfg"
# C treats an explicit zero thickness token (panel_size = 95% 0) as 100%
# fractional height, transposing to a full-width panel. This port deliberately
# maps token 1 to the long dimension and token 2 to thickness, so a zero
# thickness means the 140 px default. Documented divergence, not a layout bug.
cfg=$(write_config quirk-vertical-zero-thickness panel-buttons \
  'panel_size = 95% 0' 'panel_position = left center vertical')
add_snapshot_case quirk-vertical-zero-thickness quirk "$cfg" \
  'vertical size mapping: C treats an explicit 0 thickness as 100% fractional height'
cfg=$(write_new_config quirk-vertical-single-token \
  'rounded = 0' 'background_color = #202634 100' \
  'panel_items = P' 'panel_size = 95' 'panel_position = left center vertical' \
  'panel_background_id = 1' 'button = new' 'button_text = one' \
  'button_font = Sans 10' 'button_font_color = #ffffff 100' \
  'button_background_id = 0' 'button_padding = 8 2')
add_snapshot_case quirk-vertical-single-token quirk "$cfg" \
  'vertical size mapping: C treats an absent thickness token as 100% fractional height'
cfg=$(write_config quirk-vertical-zero-tokens panel-buttons \
  'panel_size = 0 0' 'panel_position = left center vertical')
add_snapshot_case quirk-vertical-zero-tokens quirk "$cfg" \
  'vertical size mapping: zero tokens default to 100% long by 140 thick'

cfg=$(write_bg_config quirk-gradient-radial 0 0 TBLR '#202634 100' 1 radial)
printf 'color_stop = #4ad6a0 100 50\n' >>"$cfg"
add_snapshot_case quirk-gradient-radial quirk "$cfg"

# Radius 20 with a 4 px border: the fill path radius is 20 - 4/1.571 and the
# panel radius is clamped to half the thickness. cairo-xlib (C) and cairo-xcb
# (Rust) antialias the curved border edge slightly differently; the path and
# geometry are identical.
cfg=$(write_bg_config quirk-radius-border 20 4 TBLR '#202634 100' '' '')
add_snapshot_case quirk-radius-border quirk "$cfg" \
  'cairo-xlib/cairo-xcb corner antialias differs; fill/border path and geometry match'

# C's unclamped negative fill radius bleeds the fill under a translucent
# border; Rust clamps the fill radius at 0 (documented safe divergence).
cfg=$(write_new_config quirk-negative-fill-radius \
  'rounded = 0' 'border_width = 4' 'border_sides = TBLR' \
  'background_color = #202634 100' 'border_color = #ff8800 60' \
  'panel_items = P' 'panel_size = 600 40' 'panel_position = top center horizontal' \
  'panel_background_id = 1' 'button = new' 'button_text = one' \
  'button_font = Sans 10' 'button_font_color = #ffffff 100' \
  'button_background_id = 0' 'button_padding = 8 0')
add_snapshot_case quirk-negative-fill-radius quirk "$cfg" \
  'Rust clamps negative fill radius at 0; C bleeds fill under translucent borders'

# Bundled themes.
for theme in "$REPO_ROOT"/assets/themes/*.tint2rc; do
  name=theme-$(basename "$theme" .tint2rc)
  add_snapshot_case "$name" themes "$theme"
done
# The default theme file has no .tint2rc extension.
add_snapshot_case theme-default themes "$REPO_ROOT/assets/themes/tint2rc"
}

run_live_group() {
ensure_composite_lab

# Live cases: struts, layers, autohide and composited/fake transparency.
for policy in none minimum follow_size; do
  cfg=$(write_config "live-strut-$policy" panel-buttons "panel_position = bottom center horizontal" "strut_policy = $policy")
  add_live_case "live-strut-$policy" struts "$cfg"
done
for layer in normal top bottom; do
  cfg=$(write_config "live-layer-$layer" panel-buttons "panel_position = bottom center horizontal" "panel_layer = $layer")
  add_live_case "live-layer-$layer" layers "$cfg"
done
for mode in hidden shown; do
  extra=('autohide = 1' 'autohide_height = 5' 'autohide_hide_timeout = 0' 'autohide_show_timeout = 0')
  diff_args=()
  if [[ $mode == shown ]]; then
    extra=('autohide = 1' 'autohide_height = 5' 'autohide_hide_timeout = 5' 'autohide_show_timeout = 0')
  else
    diff_args=(--hide)
  fi
  cfg=$(write_config "live-autohide-$mode" panel-buttons "${extra[@]}")
  add_live_case "live-autohide-$mode" autohide "$cfg" "${diff_args[@]}"
done
for theme in horizontal-dark-transparent vertical-dark-transparent; do
  add_live_case "live-transparency-$theme" transparency "$REPO_ROOT/assets/themes/$theme.tint2rc"
done
}

run_icons_group() {
ensure_snapshot_lab
ensure_composite_lab

# Static button icons: PNG, SVG, XPM and a missing path. The button reserves
# its icon box from the same config, so this covers loading and layout.
for spec in \
  "png|$REPO_ROOT/tests/fixtures/icons/icon.png" \
  "svg|$REPO_ROOT/tests/fixtures/icons/layered.svg" \
  "xpm|$REPO_ROOT/tests/fixtures/icons/icon.xpm" \
  "missing|$artifact_dir/does-not-exist.png"; do
  IFS='|' read -r label path <<<"$spec"
  name=icons-button-$label
  cfg=$(write_new_config "$name" \
    'rounded = 0' 'background_color = #202634 100' \
    'panel_items = P' 'panel_size = 240 64' 'panel_position = top left horizontal' \
    'panel_background_id = 1' 'panel_padding = 6 4 6' \
    'button = new' 'button_text = icon' "button_icon = $path" \
    'button_max_icon_size = 32' 'button_font = Sans 10' \
    'button_font_color = #ffffff 100' 'button_background_id = 0' \
    'button_padding = 8 4')
  if [[ $label == missing ]]; then
    add_snapshot_case "$name" icons "$cfg" \
      'fallback icon theme order differs (C readdir order vs Rust sorted); C picks Numix, Rust AdwaitaLegacy'
  else
    add_snapshot_case "$name" icons "$cfg"
  fi
done

# Live task icon from a multi-size _NET_WM_ICON (16/32/48 supplied by
# xclient), plus ASB extremes. Priority is _NET_WM_ICON over WM_HINTS/theme.
live_icon_config() { # name asb
  write_config "$1" taskbar-single \
    'panel_size = 900 48' 'task_icon = 1' 'task_text = 1' \
    'task_maximum_size = 220 0' 'task_icon_asb = '"$2"
}
spawn_xclient "$composite_display" icons-task-multisize 'Icon task' --icon
cfg=$(live_icon_config icons-task-multisize '100 0 0')
add_live_case icons-task-multisize icons "$cfg"
stop_xclient icons-task-multisize

for spec in 'alpha0|0 0 0' 'desat|100 -100 100' 'bright|100 100 -100'; do
  IFS='|' read -r label asb <<<"$spec"
  name=icons-asb-$label
  spawn_xclient "$composite_display" "$name" "ASB $label" --icon
  cfg=$(live_icon_config "$name" "$asb")
  add_live_case "$name" icons "$cfg"
  stop_xclient "$name"
done
}

run_text_group() {
ensure_snapshot_lab
ensure_composite_lab

local text='Hamburgefonstiv 0123'

# Static button text: Sans 8/10/16, bold and shadow. One button per case keeps
# C's single-font measurement path unambiguous.
for spec in 'font8|Sans 8|0' 'font10|Sans 10|0' 'font16|Sans 16|0' \
  'bold|Sans Bold 12|0' 'shadow|Sans 10|1'; do
  IFS='|' read -r label font shadow <<<"$spec"
  name=text-button-$label
  cfg=$(write_new_config "$name" \
    'rounded = 0' 'background_color = #202634 100' \
    'panel_items = P' 'panel_size = 520 64' 'panel_position = top left horizontal' \
    'panel_background_id = 1' 'panel_padding = 6 4 6' \
    "font_shadow = $shadow" \
    'button = new' "button_text = $text" "button_font = $font" \
    'button_font_color = #ffffff 100' 'button_background_id = 0' 'button_padding = 10 4')
  add_snapshot_case "$name" text "$cfg"
done

# Static clock text with the same sizes. time1_format has no strftime tokens,
# so both binaries render the literal string without clock alignment.
for spec in 'font8|Sans 8|0' 'font10|Sans 10|0' 'font16|Sans 16|0' \
  'bold|Sans Bold 12|0' 'shadow|Sans 10|1'; do
  IFS='|' read -r label font shadow <<<"$spec"
  name=text-clock-$label
  cfg=$(write_new_config "$name" \
    'rounded = 0' 'background_color = #202634 100' \
    'panel_items = C' 'panel_size = 520 64' 'panel_position = top left horizontal' \
    'panel_background_id = 1' 'panel_padding = 6 4 6' \
    "font_shadow = $shadow" \
    'time1_format = QUARTZ 12:34' "time1_font = $font" \
    'clock_font_color = #ffffff 100' 'clock_padding = 10 4')
  add_snapshot_case "$name" text "$cfg"
done

# Executor markup + shadow. C only draws the shadow for markup executors.
cfg=$(write_new_config text-execp-markup \
  'rounded = 0' 'background_color = #202634 100' \
  'panel_items = E' 'panel_size = 520 64' 'panel_position = top left horizontal' \
  'panel_background_id = 1' 'panel_padding = 6 4 6' 'font_shadow = 1' \
  'execp = new' \
  "execp_command = echo plain '<b>bold</b>' '<span foreground=\"#ff0000\">red</span>'" \
  'execp_interval = 0' 'execp_markup = 1' 'execp_font = Sans 10' \
  'execp_font_color = #ffffff 100' 'execp_padding = 10 4' 'execp_background_id = 0')
add_snapshot_case text-execp-markup text "$cfg"

# Live task text: the task buttons come from real EWMH clients, not static
# widgets, and visual-diff compares the whole panel raster.
live_task_config() { # name font shadow panel-height
  write_config "$1" taskbar-single \
    'panel_size = 900 '"$4" 'task_font = '"$2" "font_shadow = $3" \
    'task_maximum_size = 220 0'
}
for spec in \
  'font8|Sans 8|0|44|Aa 8' \
  'font10|Sans 10|0|48|Aa 10' \
  'font16|Sans 16|0|64|Aa 16' \
  'bold|Sans Bold 12|0|48|Bold task title' \
  'shadow|Sans 10|1|48|Shadow task title'; do
  IFS='|' read -r label font shadow height title <<<"$spec"
  name=text-task-$label
  spawn_xclient "$composite_display" "$name" "$title"
  cfg=$(live_task_config "$name" "$font" "$shadow" "$height")
  add_live_case "$name" text "$cfg"
  stop_xclient "$name"
done

# Long-title ellipsis and emoji fallback.
spawn_xclient "$composite_display" text-task-long \
  'A very long task title with many words that must be ellipsized inside its button'
cfg=$(live_task_config text-task-long 'Sans 10' 0 48)
add_live_case text-task-long text "$cfg"
stop_xclient text-task-long

spawn_xclient "$composite_display" text-task-emoji 'emoji 😀 🚀 ☃ café Ω'
cfg=$(live_task_config text-task-emoji 'Sans 12' 0 56)
add_live_case text-task-emoji text "$cfg"
stop_xclient text-task-emoji
}

run_monitors_group() {
ensure_monitor_lab
local cfg

# panel_monitor = all: one panel per Xinerama head, per-monitor 100% width.
cfg=$(write_config mm-all taskbar-single \
  'panel_monitor = all' 'panel_size = 100% 40' 'panel_position = top left horizontal')
add_live_case mm-all monitors "$cfg" --live-display "$monitor_display" \
  --expect-panels 2 --task-geometry --check check_monitor_all

# primary: Xephyr heads have no RandR primary, so C resolves to index 0.
cfg=$(write_config mm-primary taskbar-single \
  'panel_monitor = primary' 'panel_size = 100% 40' 'panel_position = top left horizontal')
add_live_case mm-primary monitors "$cfg" --live-display "$monitor_display" \
  --expect-panels 1 --task-geometry \
  --check check_monitor_head0

# Named monitor: Xephyr's Xinerama fallback has no RandR names, so C and Rust
# both fall back to "all". This is the documented Xephyr limitation, not a
# Rust divergence.
cfg=$(write_config mm-name taskbar-single \
  'panel_monitor = XephyrHead' 'panel_size = 100% 40' 'panel_position = top left horizontal')
add_live_case mm-name monitors "$cfg" --live-display "$monitor_display" \
  --expect-panels 2 --task-geometry --check check_monitor_all

# Numeric indices are 1-based in the config and map to head 0/head 1.
cfg=$(write_config mm-index-1 taskbar-single \
  'panel_monitor = 1' 'panel_size = 100% 40' 'panel_position = top left horizontal')
add_live_case mm-index-1 monitors "$cfg" --live-display "$monitor_display" \
  --expect-panels 1 --task-geometry \
  --check check_monitor_head0

cfg=$(write_config mm-index-2 taskbar-single \
  'panel_monitor = 2' 'panel_size = 100% 40' 'panel_position = top left horizontal')
add_live_case mm-index-2 monitors "$cfg" --live-display "$monitor_display" \
  --expect-panels 1 --task-geometry \
  --check check_monitor_head1

# Out-of-range index: C warns and falls back to the first monitor.
cfg=$(write_config mm-index-oob taskbar-single \
  'panel_monitor = 5' 'panel_size = 100% 40' 'panel_position = top left horizontal')
add_live_case mm-index-oob monitors "$cfg" --live-display "$monitor_display" \
  --expect-panels 1 --task-geometry \
  --check check_monitor_head0
}

run_desktops_group() {
ensure_snapshot_lab
ensure_composite_lab

# Snapshot cases exercise taskbar_name width and multi-desktop distribution
# without depending on a running panel's event loop.
snapshot_desktops desktop-1 1 'One' taskbar-multi
snapshot_desktops desktop-2 2 'Alpha|Beta With A Very Long Name' taskbar-multi
snapshot_desktops desktop-4 4 'W1|W2|W3|W4' taskbar-multi
snapshot_desktops desktop-long-names 4 \
  'Workspace Alpha|Workspace Beta With A Very Long Name|Workspace Gamma|Workspace Delta' \
  taskbar-multi
snapshot_desktops desktop-empty-names 4 '|||' taskbar-multi
snapshot_desktops desktop-single 4 'W1|W2|W3|W4' taskbar-single
snapshot_desktops desktop-distribute 4 'W1|W2|W3|W4' taskbar-distribute
snapshot_desktops desktop-scale 4 'W1|W2|W3|W4' taskbar-scale
snapshot_desktops desktop-scale-padding 4 'W1|W2|W3|W4' taskbar-scale-padding
snapshot_desktops desktop-name-padding 4 'W1|W2|W3|W4' taskbar-distribute \
  'taskbar_name_padding = 11 2'
snapshot_desktops desktop-freespace-taskbar 4 'W1|W2|W3|W4' taskbar-multi \
  'panel_items = TF'

# Task text width is derived from the first visible task; mixed icon+text
# distribution is easier to see with a real _NET_WM_ICON client.
spawn_xclient "$snapshot_display" desktop-task-text-first 'Desktop icon task' --icon
cfg=$(write_config desktop-task-text-first taskbar-distribute \
  'panel_size = 900 48' 'panel_position = top left horizontal' \
  'task_icon = 1' 'task_text = 1' 'task_icon_asb = 100 0 0' \
  'task_maximum_size = 220 0')
add_snapshot_case desktop-task-text-first desktops "$cfg"
stop_xclient desktop-task-text-first

# Live multi-desktop taskbars: set the root desktop list before each pair.
set_desktops "$composite_display" 2 'Alpha|Beta With A Very Long Name'
cfg=$(write_config live-desktop-2 taskbar-multi 'panel_size = 900 40' \
  'panel_position = top left horizontal')
add_live_case live-desktop-2 desktops "$cfg"

set_desktops "$composite_display" 4 'W1|W2|W3|W4'
cfg=$(write_config live-desktop-4-distribute taskbar-distribute \
  'panel_size = 900 40' 'panel_position = top left horizontal')
add_live_case live-desktop-4-distribute desktops "$cfg"

restore_desktops "$snapshot_display"
restore_desktops "$composite_display"
}


case $group in
  all)
    run_snapshot_group
    run_live_group
    run_text_group
    run_icons_group
    run_monitors_group
    run_desktops_group
    ;;
  snapshot) run_snapshot_group ;;
  live) run_live_group ;;
  text) run_text_group ;;
  icons) run_icons_group ;;
  monitors) run_monitors_group ;;
  desktops) run_desktops_group ;;
esac

printf '\nArtifacts: `${TMPDIR:-/tmp}/tint2-rs-matrix` (generated configs in `cases/`, snapshots and trees in `artifacts/`, live visual-diff records in `diff/`).\n' >>"$MATRIX_MD"

if grep -q '| FAIL |' "$MATRIX_MD"; then
  echo "visual-matrix: FAIL — see $MATRIX_MD" >&2
  exit 1
fi
echo "visual-matrix: PASS — wrote $MATRIX_MD"
