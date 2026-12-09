# Visual matrix

The visual matrix is the regression record for pixel and geometry parity with
C tint2 17.0.2. It runs both binaries against the same configuration on private
Xephyr displays, compares the rendered panel and the X11 area tree, and writes
one table row per case to [matrix](matrix.md). The current record has 101 data
rows: 95 `PASS`, 6 `DIVERGENCE` and 0 `FAIL`.

## What it compares

Two kinds of cases exist:

- **Snapshot cases** run each binary with `-s out.png` and `DEBUG_GEOMETRY=1`
  on an unmapped panel. The script compares the PNG dimensions, filters the
  C `area_dump_geometry` tree to its structural lines, diffs the C and Rust
  trees, and compares pixels. The filter drops the `Text:` and `Icon:` lines
  because C dumps those fields before its first measurement; the remaining
  rectangles, paddings and alignments must match exactly.
- **Live cases** use `scripts/visual-diff.sh` in a composite lab. The two
  binaries run sequentially with identical fixtures; normalized window
  geometry and EWMH properties are compared before the pixels. Live cases cover
  struts, layers, autohide, transparency, task geometry and desktop changes.
  An extra post-check can inspect the server state after the capture.

A test configuration is generated per case under the matrix directory, so the
case names in the table map to files that can be replayed by hand.

## Labs and determinism

The matrix starts three private Xephyr displays: `:N` without a compositor,
`:N+1` with picom, and `:N+2` with two Xinerama heads. The layouts are:

- snapshot/composite: 1280x800 single-head;
- monitors: 1280x800 + 1024x768 two-head Xinerama.

The lab sets an Openbox session, three deterministic `xmessage` fixtures, a
solid or tiled wallpaper, fixed window positions and a fixed desktop layout.
That removes most sources of noise, but the host still supplies fonts,
fontconfig and the cairo/pango/librsvg versions, which is why a small pixel
tolerance exists.

## Metrics and thresholds

Each snapshot row reports:

- **GEOMETRY** — `MATCH` when dimensions and the filtered tree are equal,
  `MISMATCH` otherwise. A mismatch is a failure even if the pixels look close.
- **AE ratio** — `compare -metric AE` counts the pixels that differ in any
  channel, and the script divides that count by the image pixel count. The
  result is the fraction of differing pixels, not a mean channel error. A
  value of `0.0000%` means the images are identical; `0.4722%` means 0.4722%
  of pixels differ.
- **RMSE** — ImageMagick's normalized root mean square error for the same pair,
  in the 0..1 range. It is reported for diagnosis and is not a separate gate.

The default threshold is `0.005` (0.5% of pixels). A case fails when its AE
ratio is above the threshold or the geometry differs. `--threshold` changes
the limit for one run, but a release must use the default unless a change is
explicitly reviewed.

Live rows report `PROPS` in the geometry column: normalized window properties
and geometry matched, and the post-capture checks passed. They still report the
AE ratio and RMSE of the panel pixels.

## Running the matrix

```bash
scripts/xephyr-lab.sh --display 99 --geometry 1280x800 --no-composite
scripts/visual-matrix.sh --display 100 --group all
scripts/stop-lab.sh --display 99
```

`visual-matrix.sh` starts its own labs on `:100`, `:101` and `:102`, so the
`:99` lab above is only needed when replaying a case with `visual-diff.sh`.
The script always stops the labs it started, including after a failure. It
requires an executable C reference at `/usr/bin/tint2` (or `--c-binary`) and a
Rust binary at `target/debug/tint2` (or `--rust-binary`); build first with
`cargo build --workspace`.

Both `visual-diff.sh` and `visual-matrix.sh` also require the distro
`tint2-send` at `/usr/bin/tint2-send`. That helper path is fixed: `--c-binary`
selects only the C panel, so keep `/usr/bin/tint2-send` installed even when the
C panel is built or stored elsewhere.

Useful options:

```bash
scripts/visual-matrix.sh --display 100 --group text --threshold 0.005
scripts/visual-matrix.sh --group all --c-binary /path/to/tint2
```

The run writes the table to `docs/dev/matrix.md` and exits non-zero only when
at least one row is `FAIL`.

## Groups

| Group | Cases |
|---|---|
| `snapshot` | themes, positions, sizes, backgrounds and the eight `quirk` cases rendered without a live window |
| `live` | struts, layers, autohide and transparency in a running panel |
| `text` | font sizes, bold, shadow, markup, ellipsis and emoji, on buttons, clock, execp and tasks |
| `icons` | PNG, SVG, XPM and missing icons, `_NET_WM_ICON`, and ASB extremes |
| `monitors` | two Xinerama heads with `panel_monitor` all/primary/name/index |
| `desktops` | desktop counts and names, multi-desktop taskbars and distribution |
| `all` | every group above |

`--group` restricts both the cases and the labs that are started, so a single
family can be reproduced without booting the two-head lab.

## Statuses

- **`PASS`** — geometry matched and the AE ratio is at or below the threshold.
  It also requires any live post-check to succeed.
- **`DIVERGENCE`** — an intentional, documented difference. The note names the
  behavior and the same difference has an entry in
  [divergences](divergences.md). A divergence is not a failure, but it must
  remain in the matrix so a later change can notice if it grows.
- **`FAIL`** — a failed snapshot, a geometry/dimension mismatch, an AE ratio
  above the threshold, a failed post-check or a broken comparison tool. A
  `FAIL` blocks a release.

The status is per case. A group with any `FAIL` makes the script exit non-zero
even when the other cases pass.

## Artifacts

Everything stays under `${TMPDIR:-/tmp}/tint2-rs-matrix`:

- `cases/` — generated `.tint2rc` files, one per case;
- `artifacts/` — snapshots (`*-c.png`, `*-r.png`), geometry trees, filtered
  trees, tree diffs and per-case logs;
- `diff/` — live `visual-diff.sh` records: `*-c.png`, `*-rust.png`,
  `*-diff.png`, `*-metrics.txt` and captured window properties.

The published table is `docs/dev/matrix.md`. It is generated, not hand-edited:
rerunning the matrix overwrites it from the cases that actually ran. Keep the
generated files out of the repository; they are temporary evidence.

## Adding a case

1. Pick the family and group, then add a deterministic config under the
   existing case helpers in `scripts/visual-matrix.sh`.
2. Add a snapshot case with `add_snapshot_case NAME FAMILY CONFIG` or a live
   case with `add_live_case NAME FAMILY CONFIG [--check FN]`. The name must be
   unique and stable; it is the row key and the artifact prefix.
3. Keep the fixture free of personal paths, host names, PIDs and clock values.
   If the case needs a desktop name or a window, use the existing `xclient` or
   the helper that sets `_NET_DESKTOP_NAMES`.
4. Run the narrow group first, then `--group all` before publishing.
5. If the case is an intentional difference, pass the reason as the fourth
   `add_snapshot_case` argument or with `--divergence REASON` for a live case,
   and add the matching entry to [divergences](divergences.md). Otherwise a
   failing case is a bug to fix, not a row to document.

## Policy

- **A new intentional difference needs both records.** Add the behavior to
  `divergences.md` and a matrix note where it is visible. A difference without
  a divergence entry is a regression.
- **A `FAIL` blocks a release.** Do not lower the threshold, remove a case or
  mark a row `DIVERGENCE` to make the run green. Fix the code or get an
  explicit decision that the C behavior was wrong.
- **Do not edit `matrix.md` by hand.** Fix the case or the comparison and
  regenerate. Manual edits disappear on the next run and hide the real result.
- **A divergence must stay bounded.** If a documented pixel difference grows
  from a few antialiased pixels to a visible region, investigate it even when
  the row remains under the global threshold.
- **The reference environment matters.** Record the C 17.0.2 binary, the Rust
  binary and the lab geometry when publishing a matrix. A result from a
  different font stack is evidence, not the canonical record.
