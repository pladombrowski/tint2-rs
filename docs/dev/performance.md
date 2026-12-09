# Performance

Performance is measured, not promised. These are the acceptance numbers for
tint2-rs 0.1.0 on a real X11 desktop, the method used to collect them, the
comparison with the C reference in the lab, and the rules a future release must
meet before it can claim the same result.

## Measurement method

`scripts/soak.sh` samples one running panel without restarting it:

- CPU time from `/proc/<pid>/stat` (`utime + stime`, clock ticks), converted
  to a percentage of one core with the sample interval. 100% is one full
  core, not one full machine.
- `VmRSS` and `VmHWM` from `/proc/<pid>/status`, in kB.
- Thread count from `/proc/<pid>/status`, and the process start time so a PID
  reuse is detected.
- Panel window count with `xdotool search --name '^tint2$'` on the selected
  display. The process is identified separately by `/proc`; when several
  `tint2` processes exist, `soak.sh` selects the one with the most matching
  panel windows or requires `--pid`.
- New `panic` or `X Error` matches in the panel log; those two strings are
  the complete marker set.

The run samples every 30 seconds after a 5-minute warmup and lasts 1800
seconds, which yields 61 samples. The RSS baseline is the value at the end of
the warmup; growth after that is the leak signal. The run fails when:

- RSS grows more than 10% over the baseline,
- five consecutive samples exceed 1% CPU,
- the process exits, changes PID or start time, or loses a panel window,
- a panic or X Error marker appears.

The CSV is written every sample and the final `PASS`/`FAIL` summary is stored
next to it. The tool is read-only unless `--exercise` is passed, which only
asks `tint2-send` to refresh executors.

## Environment

| Item | Value |
|---|---|
| Session | X11, Openbox, picom compositor |
| Monitors | 3440×1440 and 1920×1080 |
| Panels | Two, one per monitor |
| Panel items | Two taskbars and four executors, plus clock and battery items in the nordic configuration |
| Output | CPU cairo on XCB; the exact GPU is not part of the result |
| Build | Release, Rust 1.97.1, system cairo/pango/fontconfig |
| Version | tint2-rs 0.1.0 |
| Workload | Idle desktop; no full-screen video, game or compile |

The two monitors run at their native DPI (about 109 and 81), and the panel
scale is derived from that DPI. The exact GPU and driver are deliberately not
recorded: the renderer is CPU cairo, and a different GPU only changes how the
finished pixmap reaches the screen. Fonts, icon themes and the cairo/pango
versions still affect text rasterization and memory, so comparisons must use
the same machine.

## Results

| Metric | Result |
|---|---|
| Duration | 1800 s (30 min) after 300 s warmup |
| Samples | 61 at 30 s |
| Idle CPU mean | 0.222% of one core |
| Idle CPU max | 0.77% |
| RSS, steady state | ~80 MB (80,180 → 80,728 kB) |
| RSS growth after warmup | 548 kB (0.68%) |
| VmHWM | 112 MB (112,040 kB) |
| Threads | 2 |
| Panic / X Error lines | 0 |
| PID / panel-window loss | none |
| Result | **PASS** |

The mean is dominated by idle timer wakeups, the clock repaint and two
taskbars. The 0.77% maximum is a single sample, not a sustained load. RSS is
stable across the run; the 548 kB difference is allocator and cairo cache
noise, not a monotonic leak. `VmHWM` is higher than steady RSS because it
includes the startup peak while the themes, icons and fonts are loaded.

## C comparison on the 1280x800 Xephyr lab

The differential lab runs one panel in a 1280×800 Xephyr display with
Openbox, the same configuration and the same fixtures for both binaries:

| Binary | Idle CPU | RSS |
|---|---|---|
| C tint2 17.0.2 | 0.117% | 34 MB |
| tint2-rs 0.1.0 | 0.150% | 38.5 MB |

The Rust panel uses 0.033 percentage points more CPU and 4.5 MB more RSS in
this lab. The difference is the Rust runtime and the system cairo/pango stack:
both binaries link the same cairo, pango, fontconfig and icon libraries, and
the text metrics and glyph rasterization are the same. The extra memory is
mostly the Rust binary, its allocator arenas and the extra bookkeeping for
config and area trees; the extra CPU is the cost of the same cairo work from a
newer runtime. Neither difference grows over the run.

The lab numbers are lower than the live numbers because the lab has one panel,
one monitor, no compositor and no executors running real commands. Compare C
with Rust in the same lab, and compare tint2-rs releases on the same live
desktop; do not compare the lab row with the live table.

## How to reproduce

Build and start the release binary, then sample it:

```bash
cargo build --workspace --release --locked
target/release/tint2 -c "$HOME/.config/tint2/tint2rc" &
scripts/soak.sh --pid "$(pgrep -x tint2)" --duration 1800 --interval 30 --warmup 300
```

`--warmup` must not exceed `--duration`; the acceptance run used 300 seconds.
Without `--warmup`, the tool's default is 3600 seconds and a 1800-second run
is rejected. For the default 24-hour acceptance window, run:

```bash
scripts/soak.sh --pid "$(pgrep -x tint2)"
```

Add `--exercise` to refresh executors every hour and exercise the child
process path. The default CSV and log paths are under
`${TMPDIR:-/tmp}/tint2-rs/`; pass `--csv` and `--log` to keep the evidence
with the release. Run the soak on the session under test, not in the Xephyr
lab, and stop any other tint2 instance first.

## Regression rules

A release fails the performance gate when any of these is true:

- RSS grows more than 10% after the warmup baseline.
- Five consecutive samples exceed 1% idle CPU.
- The log contains a new `panic` or `X Error` line.
- The process exits, changes PID or start time, or the panel window count
  drops.
- The mean or maximum CPU is materially above the previous release on the
  same machine and config, even if it is below 1%.

The first four are enforced by `scripts/soak.sh`. The last is a review rule:
attach the previous and current CSV to the release note and explain any
increase above 10% of the previous mean. A regression that only appears with a
compositor, a monitor layout or a battery present is still a regression; the
soak must be repeated in that configuration.

## Limitations

- **Short acceptance window.** 1800 seconds proves stability over half an
  hour, not a 24-hour leak. The 24-hour run is a 0.2 milestone and remains a
  release gate for 1.0.
- **No battery hardware.** The nordic config has a `B` item, so the uevent
  socket is opened, but no `power_supply` event exercises the battery path on
  this machine.
- **One compositor.** picom is the only compositor in the live result. Other
  compositors, or no compositor, change the transparency path and must be
  measured separately.
- **One machine and one driver.** The CPU percentage depends on the CPU,
  governor and frequency scaling; the RSS depends on fonts, icon themes and
  the cairo/pango versions. Absolute values are not portable.
- **Idle workload only.** The run does not measure a full taskbar, a drag
  storm, rapid desktop switching or a large icon theme. Those paths have
  functional tests but not a published CPU budget.
- **Sampling granularity.** A 30-second mean can hide short spikes; the
  maximum is one sample, not a distribution.
- **`VmHWM` is a high-water mark.** It includes startup and never decreases,
  so it is a memory ceiling, not a steady-state measurement.
