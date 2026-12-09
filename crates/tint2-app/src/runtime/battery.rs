//! Battery support, ported from `tint2/src/battery/battery.c` and
//! `battery/linux.c`.
//!
//! [`BatteryReader`] scans `sys/class/power_supply` under a configurable
//! prefix, sums every battery and reports the AC (mains) state. [`BatteryMachine`]
//! is the pure low/full/AC command and warning-blink state machine;
//! [`BatteryRuntime`] combines both with the C text formatting, and
//! [`BatterySchedule`] holds the 30 s poll / 10 ms + 1 s blink deadlines for the
//! app event loop.

use std::fmt::Write as _;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::time::{Duration, Instant};

use tint2_config::BatteryConfig;
use tint2_core::log::DEBUG_BLINK;
use tint2_core::tint2_log;
use tint2_ui::BatteryView;

use crate::exec::Executor;

/// C `ChargeState`.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ChargeState {
    #[default]
    Unknown,
    Charging,
    Discharging,
    Full,
}

impl ChargeState {
    /// C `chargestate2str`.
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Charging => "Charging",
            Self::Discharging => "Discharging",
            Self::Full => "Full",
            Self::Unknown => "Unknown",
        }
    }
}

/// C `BatteryTime` (`int16_t`/`int8_t` widened to avoid casts).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BatteryTime {
    pub hours: i32,
    pub minutes: i32,
    pub seconds: i32,
}

/// C `BatteryState` plus the `found` flag of `battery_found`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct BatteryState {
    /// At least one usable battery entry exists.
    pub found: bool,
    pub percentage: i32,
    pub time: BatteryTime,
    pub state: ChargeState,
    pub ac_connected: bool,
}

/// C `init_battery`'s first and repeat timer delay.
pub const BATTERY_POLL_INTERVAL: Duration = Duration::from_secs(30);
/// C `change_timer(&battery_blink_timer, true, 10, 1000, ...)`.
pub const BATTERY_BLINK_FIRST: Duration = Duration::from_millis(10);
/// C blink timer period.
pub const BATTERY_BLINK_PERIOD: Duration = Duration::from_secs(1);

/// One initialized `power_supply` battery and its last sample.
#[derive(Clone, Debug)]
struct BatteryEntry {
    name: String,
    path_present: PathBuf,
    path_status: PathBuf,
    path_level_now: PathBuf,
    path_level_full: PathBuf,
    path_rate: PathBuf,
    unit: char,
    present: bool,
    status: ChargeState,
    level_now: i64,
    level_full: i64,
    rate_now: i64,
    timestamp: Instant,
    /// At least one `present`+level sample was read; the first ENODEV rate
    /// read must not estimate from a synthetic zero baseline.
    has_sample: bool,
}

/// One `power_supply` mains adapter.
#[derive(Clone, Debug)]
struct MainsEntry {
    name: String,
    path_online: PathBuf,
    online: bool,
}

/// C `battery_sys_prefix` + `/sys/class/power_supply`.
pub fn power_supply_dir(prefix: &Path) -> PathBuf {
    if prefix.as_os_str().is_empty() {
        PathBuf::from("/sys/class/power_supply")
    } else {
        prefix.join("sys/class/power_supply")
    }
}

/// C `is_file_non_empty`: reads at most 1024 bytes and accepts any non-empty
/// result (C's `fread(buffer, 1, sizeof(buffer), f)`).
fn is_file_non_empty(path: &Path) -> bool {
    use std::io::Read as _;

    let Ok(file) = fs::File::open(path) else {
        return false;
    };
    let mut buffer = [0u8; 1024];
    file.take(1024)
        .read(&mut buffer)
        .is_ok_and(|count| count > 0)
}

/// C `atoi`: leading whitespace and sign, then digits until the first
/// non-digit.
fn c_atoi(data: &str) -> i64 {
    let data = data.trim_start();
    let (sign, digits) = match data.as_bytes().first() {
        Some(b'-') => (-1i64, &data[1..]),
        Some(b'+') => (1i64, &data[1..]),
        _ => (1i64, data),
    };
    let value = digits
        .bytes()
        .take_while(u8::is_ascii_digit)
        .fold(0i64, |value, digit| {
            value
                .saturating_mul(10)
                .saturating_add(i64::from(digit - b'0'))
        });
    sign.saturating_mul(value)
}

fn read_file(path: &Path) -> Option<String> {
    fs::read_to_string(path).ok()
}

impl BatteryReader {
    fn add_battery(&mut self, name: String, base: &Path) {
        let path_present = base.join("present");
        if !is_file_non_empty(&path_present) {
            tint2_log!("battery: read failed for {}", path_present.display());
            return;
        }

        // C prefers the energy pair and falls back to the charge pair only
        // when either energy file is missing or empty.
        let energy_now = base.join("energy_now");
        let energy_full = base.join("energy_full");
        let (path_level_now, path_level_full, path_rate, unit) =
            if is_file_non_empty(&energy_now) && is_file_non_empty(&energy_full) {
                (energy_now, energy_full, base.join("power_now"), 'W')
            } else {
                let charge_now = base.join("charge_now");
                let charge_full = base.join("charge_full");
                if !is_file_non_empty(&charge_now) || !is_file_non_empty(&charge_full) {
                    tint2_log!("battery: read failed for {}", charge_now.display());
                    return;
                }
                (charge_now, charge_full, base.join("current_now"), 'A')
            };

        let path_status = base.join("status");
        if !is_file_non_empty(&path_status) {
            tint2_log!("battery: read failed for {}", path_status.display());
            return;
        }

        self.batteries.push(BatteryEntry {
            name,
            path_present,
            path_status,
            path_level_now,
            path_level_full,
            path_rate,
            unit,
            present: false,
            status: ChargeState::Unknown,
            level_now: 0,
            level_full: 0,
            rate_now: 0,
            timestamp: Instant::now(),
            has_sample: false,
        });
    }

    fn add_mains(&mut self, name: String, base: &Path) {
        let path_online = base.join("online");
        if !is_file_non_empty(&path_online) {
            tint2_log!("battery: read failed for {}", path_online.display());
            return;
        }
        self.mains.push(MainsEntry {
            name,
            path_online,
            online: false,
        });
    }
}

/// Reads and caches the configured `power_supply` entries.
#[derive(Clone, Debug)]
pub struct BatteryReader {
    prefix: PathBuf,
    batteries: Vec<BatteryEntry>,
    mains: Vec<MainsEntry>,
}

impl BatteryReader {
    /// Scans the prefix once; a missing directory yields an empty reader.
    pub fn new(prefix: impl Into<PathBuf>) -> Self {
        let mut reader = Self {
            prefix: prefix.into(),
            batteries: Vec::new(),
            mains: Vec::new(),
        };
        reader.scan();
        reader
    }

    /// C `battery_os_init`/`battery_os_free`: drops the cached entries and
    /// scans the directory again after a hardware change.
    pub fn rescan(&mut self) {
        self.batteries.clear();
        self.mains.clear();
        self.scan();
    }

    fn scan(&mut self) {
        let Ok(directory) = fs::read_dir(power_supply_dir(&self.prefix)) else {
            return;
        };
        // C's g_dir_read_name order is filesystem-dependent; keep the same
        // order so tooltips match the C panel for the same sysfs tree.
        for entry in directory.flatten() {
            let name = entry.file_name().to_string_lossy().into_owned();
            let base = entry.path();
            match read_file(&base.join("type")).as_deref() {
                Some("Battery\n") => self.add_battery(name, &base),
                Some("Mains\n") => self.add_mains(name, &base),
                _ => {}
            }
        }
    }

    /// Reads every battery/mains and builds the summed C state.
    ///
    /// This is deliberately infallible. C's Linux `update_linux_battery`
    /// returns early on a status/level read failure, leaving that battery's
    /// later fields at their reset defaults; the port instead skips the failed
    /// file and continues reading the remaining fields (an intentional,
    /// user-visible-only-in-malformed-sysfs divergence). `battery_os_update`
    /// always returns 0 on Linux. A battery/mains directory that disappeared
    /// is pruned so a removed last battery clears `found` without waiting for
    /// an external rescan.
    pub fn read(&mut self) -> BatteryState {
        self.batteries
            .retain(|battery| battery.path_present.parent().is_some_and(Path::exists));
        self.mains
            .retain(|mains| mains.path_online.parent().is_some_and(Path::exists));

        let mut total_now = 0i64;
        let mut total_full = 0i64;
        let mut total_rate = 0i64;
        let mut charging = false;
        let mut discharging = false;
        let mut full = false;

        for battery in &mut self.batteries {
            update_battery(battery);
            total_now = total_now.saturating_add(battery.level_now);
            total_full = total_full.saturating_add(battery.level_full);
            total_rate = total_rate.saturating_add(battery.rate_now);
            charging |= battery.status == ChargeState::Charging;
            discharging |= battery.status == ChargeState::Discharging;
            full |= battery.status == ChargeState::Full;
        }

        let mut ac_connected = false;
        for mains in &mut self.mains {
            mains.online = read_file(&mains.path_online).is_some_and(|data| c_atoi(&data) == 1);
            ac_connected |= mains.online;
        }

        if self.batteries.is_empty() {
            return BatteryState {
                ac_connected,
                ..BatteryState::default()
            };
        }

        let mut state = BatteryState {
            found: true,
            ac_connected,
            ..BatteryState::default()
        };
        if charging && !discharging {
            state.state = ChargeState::Charging;
        } else if !charging && discharging {
            state.state = ChargeState::Discharging;
        } else if !charging && !discharging && full {
            state.state = ChargeState::Full;
        }

        // i128 keeps `3600 * level` and the level delta from overflowing on
        // hostile/synthetic sysfs values; the final seconds are clamped to the
        // i64 range that `time_from_seconds` can represent.
        let mut seconds = 0i128;
        if total_rate > 0 {
            if state.state == ChargeState::Charging {
                seconds = 3600i128 * (i128::from(total_full) - i128::from(total_now))
                    / i128::from(total_rate);
            } else if state.state == ChargeState::Discharging {
                seconds = 3600i128 * i128::from(total_now) / i128::from(total_rate);
            }
            seconds = seconds.max(0);
        }
        state.time = time_from_seconds(seconds.min(i128::from(i64::MAX)) as i64);
        state.percentage = level_to_percent(total_now, total_full);

        if state.state == ChargeState::Unknown {
            if ac_connected {
                if total_rate == 0 && state.percentage >= 90 {
                    state.state = ChargeState::Full;
                } else {
                    state.state = ChargeState::Charging;
                }
            } else {
                state.state = ChargeState::Discharging;
            }
        }

        state
    }

    /// C `battery_os_tooltip` for Linux (plain text).
    pub fn tooltip(&self) -> String {
        let mut tooltip = String::new();
        for battery in &self.batteries {
            if !tooltip.is_empty() {
                tooltip.push('\n');
            }
            let _ = writeln!(tooltip, "{}", battery.name);
            if !battery.present {
                tooltip.push_str("\tnot connected");
                continue;
            }
            let rate = rate_human_readable(battery);
            let level = level_human_readable(battery);
            let state = if battery.status == ChargeState::Unknown {
                "energy"
            } else {
                battery.status.as_str()
            };
            let percentage = level_to_percent(battery.level_now, battery.level_full);
            let _ = write!(
                tooltip,
                "\t{state}: {level} ({percentage} %)\n\trate: {rate}"
            );
        }
        for mains in &self.mains {
            if !tooltip.is_empty() {
                tooltip.push('\n');
            }
            let _ = writeln!(tooltip, "{}", mains.name);
            tooltip.push_str(if mains.online {
                "\tConnected"
            } else {
                "\tDisconnected"
            });
        }
        tooltip
    }
}

/// C `estimate_rate_usage` for a `power_now`/`current_now` read that failed
/// with `ENODEV`.
///
/// The level delta is computed in `i128`, so `i64::MIN`/`i64::MAX` fixtures
/// cannot overflow the subtraction or the `µWh * 3600 * 1_000_000` product;
/// the result saturates at `i64::MAX`.
fn estimate_rate_usage(level_now: i64, old_level: i64, now: Instant, old: Instant) -> i64 {
    let diff_level = (i128::from(level_now) - i128::from(old_level)).unsigned_abs() as i128;
    let diff_time = now.saturating_duration_since(old).as_micros() as i128;
    let rate = diff_level.saturating_mul(3600).saturating_mul(1_000_000) / diff_time.max(1);
    rate.min(i128::from(i64::MAX)) as i64
}

/// One ENODEV rate sample: skip the estimate on the first successful sample,
/// otherwise estimate and reuse the previous rate/timestamp when the level
/// moved slower than the sampling period and the state is not Full.
///
/// Returns `(rate, timestamp)`.
fn estimate_rate_sample(
    has_sample: bool,
    level_now: i64,
    old_level: i64,
    status: ChargeState,
    old_rate: i64,
    now: Instant,
    old_timestamp: Instant,
) -> (i64, Instant) {
    if !has_sample {
        return (0, now);
    }
    let rate = estimate_rate_usage(level_now, old_level, now, old_timestamp);
    if rate == 0 && status != ChargeState::Full {
        (old_rate, old_timestamp)
    } else {
        (rate, now)
    }
}

/// C `update_linux_battery`: resets, then reads present/status/level/rate.
fn update_battery(battery: &mut BatteryEntry) {
    let old_timestamp = battery.timestamp;
    let old_level = battery.level_now;
    let old_rate = battery.rate_now;

    battery.present = false;
    battery.status = ChargeState::Unknown;
    battery.level_now = 0;
    battery.level_full = 0;
    battery.rate_now = 0;
    battery.timestamp = Instant::now();

    let Some(data) = read_file(&battery.path_present) else {
        return;
    };
    battery.present = c_atoi(&data) == 1;
    if !battery.present {
        return;
    }

    if let Some(data) = read_file(&battery.path_status) {
        battery.status = match data.as_str() {
            "Charging\n" => ChargeState::Charging,
            "Discharging\n" => ChargeState::Discharging,
            "Full\n" => ChargeState::Full,
            _ => ChargeState::Unknown,
        };
    }
    if let Some(data) = read_file(&battery.path_level_now) {
        battery.level_now = c_atoi(&data);
    }
    if let Some(data) = read_file(&battery.path_level_full) {
        battery.level_full = c_atoi(&data);
    }

    let first_sample = !battery.has_sample;
    match fs::read_to_string(&battery.path_rate) {
        Ok(data) => battery.rate_now = c_atoi(&data),
        Err(error) if error.raw_os_error() == Some(libc::ENODEV) => {
            // Some hardware cannot report the current rate. Skip the estimate
            // on the first sample (there is no previous level baseline), then
            // estimate from the level delta; when the level updates slower
            // than the sampling period, keep the previous rate/timestamp.
            (battery.rate_now, battery.timestamp) = estimate_rate_sample(
                !first_sample,
                battery.level_now,
                old_level,
                battery.status,
                old_rate,
                battery.timestamp,
                old_timestamp,
            );
        }
        // Missing (or other read errors) leave the rate at zero like C's
        // failed `g_file_get_contents` path.
        Err(_) => {}
    }
    battery.has_sample = true;
}

/// C `level_to_percent`, with the plan's `full == 0` guard.
fn level_to_percent(level_now: i64, level_full: i64) -> i32 {
    if level_full <= 0 {
        return 0;
    }
    let level = level_now.min(level_full);
    let percentage = 0.5 + (level as f64 * 100.0) / level_full as f64;
    percentage.clamp(0.0, 100.0) as i32
}

/// C `battery_state_set_time`.
fn time_from_seconds(seconds: i64) -> BatteryTime {
    let hours = seconds / 3600;
    let seconds = seconds - 3600 * hours;
    let minutes = seconds / 60;
    let seconds = seconds - 60 * minutes;
    BatteryTime {
        hours: hours.clamp(0, i64::from(i32::MAX)) as i32,
        minutes: minutes.clamp(0, i64::from(i32::MAX)) as i32,
        seconds: seconds.clamp(0, i64::from(i32::MAX)) as i32,
    }
}

/// C `level_human_readable`.
fn level_human_readable(battery: &BatteryEntry) -> String {
    let now = battery.level_now;
    let full = battery.level_full;
    if full >= 1_000_000 {
        format!(
            "{}.{} / {}.{} {}h",
            now / 1_000_000,
            (now % 1_000_000) / 100_000,
            full / 1_000_000,
            (full % 1_000_000) / 100_000,
            battery.unit
        )
    } else if full >= 1_000 {
        format!(
            "{}.{} / {}.{} m{}h",
            now / 1_000,
            (now % 1_000) / 100,
            full / 1_000,
            (full % 1_000) / 100,
            battery.unit
        )
    } else {
        format!("{now} / {full} µ{}h", battery.unit)
    }
}

/// C `rate_human_readable`.
fn rate_human_readable(battery: &BatteryEntry) -> String {
    let rate = battery.rate_now;
    if rate >= 1_000_000 {
        format!(
            "{}.{} {}",
            rate / 1_000_000,
            (rate % 1_000_000) / 100_000,
            battery.unit
        )
    } else if rate >= 1_000 {
        format!(
            "{}.{} m{}",
            rate / 1_000,
            (rate % 1_000) / 100,
            battery.unit
        )
    } else if rate > 0 {
        format!("{rate} µ{}", battery.unit)
    } else {
        format!("0 {}", battery.unit)
    }
}

/// Reads one battery state from a fixture/root prefix.
///
/// Infallible by design: per-file errors reset that entry and continue, like
/// C's Linux `battery_os_update` ignoring `update_linux_battery`'s failure.
/// Sums and rate/time arithmetic saturate on hostile sysfs values.
pub fn read_battery_state(prefix: &Path) -> BatteryState {
    BatteryReader::new(prefix).read()
}

/// C `battery_update_text`, with C's 256-byte destination limit.
///
/// Supported specifiers: `%s` state, `%m` minutes, `%h` hours, `%t` time
/// (`%02d:%02d` only when hours and minutes are positive, or `"Full"`), `%p`
/// percentage with `%`, `%P` percentage, `%%` literal `%`. A trailing `%` is a
/// literal `%`; any other `%x` logs and emits `x` (without the percent sign).
pub fn format_battery(format: &str, state: &BatteryState) -> String {
    const LIMIT: usize = 255;
    let mut output = String::new();
    let mut chars = format.chars();
    while let Some(character) = chars.next() {
        if character != '%' {
            push_limited(&mut output, character, LIMIT);
            continue;
        }
        match chars.next() {
            Some('s') => push_str_limited(&mut output, state.state.as_str(), LIMIT),
            Some('m') => {
                push_str_limited(&mut output, &format!("{:02}", state.time.minutes), LIMIT)
            }
            Some('h') => push_str_limited(&mut output, &format!("{:02}", state.time.hours), LIMIT),
            Some('p') => {
                push_str_limited(&mut output, &format!("{}%", state.percentage), LIMIT);
            }
            Some('P') => push_str_limited(&mut output, &state.percentage.to_string(), LIMIT),
            Some('t') => {
                if state.state == ChargeState::Full {
                    push_str_limited(&mut output, "Full", LIMIT);
                } else if state.time.hours > 0 && state.time.minutes > 0 {
                    push_str_limited(
                        &mut output,
                        &format!("{:02}:{:02}", state.time.hours, state.time.minutes),
                        LIMIT,
                    );
                }
            }
            Some('%') | None => push_limited(&mut output, '%', LIMIT),
            Some(other) => {
                tint2_log!("Battery: unrecognised format specifier '%{other}'.");
                push_limited(&mut output, other, LIMIT);
            }
        }
    }
    output
}

fn push_limited(output: &mut String, character: char, limit: usize) {
    if output.len() + character.len_utf8() <= limit {
        output.push(character);
    }
}

fn push_str_limited(output: &mut String, value: &str, limit: usize) {
    let remaining = limit.saturating_sub(output.len());
    if value.len() <= remaining {
        output.push_str(value);
        return;
    }
    let mut end = remaining;
    while end > 0 && !value.is_char_boundary(end) {
        end -= 1;
    }
    output.push_str(&value[..end]);
}

/// One update's requested commands and blink timer changes.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct BatteryEvents {
    pub low: bool,
    pub full: bool,
    pub ac_connected: bool,
    pub ac_disconnected: bool,
    pub blink_started: bool,
    pub blink_stopped: bool,
}

/// C `update_battery_tick`'s command/blink state, without I/O.
#[derive(Clone, Debug, Default)]
pub struct BatteryMachine {
    pub state: BatteryState,
    low_sent: bool,
    full_sent: bool,
    warn: bool,
    warn_red: bool,
}

impl BatteryMachine {
    /// Applies one sysfs update and reports the commands/timers it requested.
    pub fn apply(&mut self, new: BatteryState, low_status: i8) -> BatteryEvents {
        let old_ac_connected = if self.state.found {
            self.state.ac_connected
        } else {
            // C re-reads the state through `init_battery()` when no battery
            // was found and adopts its AC value before comparing, so the
            // first update never fires a spurious AC command.
            new.ac_connected
        };
        self.state = new;

        let mut events = BatteryEvents::default();
        if old_ac_connected != self.state.ac_connected {
            if self.state.ac_connected {
                events.ac_connected = true;
            } else {
                events.ac_disconnected = true;
            }
        }

        let low = i32::from(low_status);
        if self.state.percentage < low
            && self.state.state == ChargeState::Discharging
            && !self.low_sent
        {
            events.low = true;
            self.low_sent = true;
        }
        if self.state.percentage > low && self.state.state == ChargeState::Charging && self.low_sent
        {
            self.low_sent = false;
        }

        if (self.state.percentage >= 100 || self.state.state == ChargeState::Full)
            && !self.full_sent
        {
            events.full = true;
            self.full_sent = true;
        }
        if self.state.percentage < 100 && self.state.state != ChargeState::Full && self.full_sent {
            self.full_sent = false;
        }

        let should_warn = (self.state.percentage < low
            && self.state.state == ChargeState::Discharging)
            || DEBUG_BLINK.load(Ordering::Relaxed);
        if !self.warn {
            if should_warn {
                self.warn = true;
                self.warn_red = false;
                events.blink_started = true;
            }
        } else if self.state.percentage > low || self.state.state != ChargeState::Discharging {
            // C checks the stop condition against the low threshold, not
            // `should_warn`, so DEBUG_BLINK is stopped by the same test.
            self.warn = false;
            self.warn_red = false;
            events.blink_stopped = true;
        }

        events
    }

    /// C `blink_battery`: toggles the red overlay on each timer tick.
    pub fn blink_tick(&mut self) {
        self.warn_red = if self.warn { !self.warn_red } else { false };
    }

    pub fn warn(&self) -> bool {
        self.warn
    }

    pub fn warn_red(&self) -> bool {
        self.warn_red
    }

    /// C `update_battery_tick`'s show/hide test.
    pub fn visible(&self, percentage_hide: i32) -> bool {
        self.state.found && self.state.percentage < percentage_hide
    }
}

/// Sysfs reader plus C command/blink state and formatted lines.
#[derive(Clone, Debug)]
pub struct BatteryRuntime {
    reader: BatteryReader,
    machine: BatteryMachine,
    format1: Option<String>,
    format2: Option<String>,
    tooltip_enabled: bool,
    line1: String,
    line2: String,
    tooltip: String,
}

impl BatteryRuntime {
    /// Creates the runtime and performs the initial read, so `found`, the
    /// formatted lines and the tooltip are valid before the first poll.
    ///
    /// The machine's `low_sent`/`full_sent` flags stay false: the first
    /// [`Self::poll`] still emits C's startup low/full command when the state
    /// already qualifies, while AC commands are suppressed by the C startup
    /// comparison against the freshly read state.
    pub fn new(prefix: impl Into<PathBuf>, config: &BatteryConfig) -> Self {
        let mut reader = BatteryReader::new(prefix);
        let state = reader.read();
        let machine = BatteryMachine {
            state,
            ..BatteryMachine::default()
        };
        let mut runtime = Self {
            reader,
            machine,
            format1: config.bat1_format.clone(),
            format2: config.bat2_format.clone(),
            tooltip_enabled: config.tooltip,
            line1: String::new(),
            line2: String::new(),
            tooltip: String::new(),
        };
        runtime.refresh_text();
        runtime
    }

    /// Reads sysfs and advances the command/blink state machine.
    pub fn poll(&mut self, low_status: i8) -> BatteryEvents {
        if !self.machine.state.found {
            // C `init_battery()` rescans while no battery has been found.
            self.reader.rescan();
        }
        let state = self.reader.read();
        let events = self.machine.apply(state, low_status);
        self.refresh_text();
        events
    }

    /// Forces a sysfs rescan, C `reinit_battery`, and applies the result.
    ///
    /// Task 37 calls this after a `power_supply` add/remove uevent. The
    /// command-sent and blink flags live on [`BatteryMachine`] and are kept
    /// across the rescan; removing the last battery makes the next state
    /// `found=false`, which hides the panel area and stops the blink.
    pub fn rescan(&mut self, low_status: i8) -> BatteryEvents {
        self.reader.rescan();
        let state = self.reader.read();
        let events = self.machine.apply(state, low_status);
        self.refresh_text();
        events
    }

    /// C `blink_battery`; the caller schedules redraws and re-arms the timer.
    pub fn blink_tick(&mut self) {
        self.machine.blink_tick();
    }

    pub fn state(&self) -> &BatteryState {
        &self.machine.state
    }

    pub fn line1(&self) -> &str {
        &self.line1
    }

    pub fn line2(&self) -> &str {
        &self.line2
    }

    pub fn tooltip_text(&self) -> &str {
        &self.tooltip
    }

    /// Snapshot of everything a panel needs to draw this battery.
    pub fn view(&self, percentage_hide: i32) -> BatteryView {
        BatteryView {
            line1: self.line1.clone(),
            line2: self.line2.clone(),
            tooltip: self.tooltip.clone(),
            visible: self.machine.visible(percentage_hide),
            warn_red: self.machine.warn_red(),
        }
    }

    fn refresh_text(&mut self) {
        self.line1 = self
            .format1
            .as_deref()
            .map(|format| format_battery(format, &self.machine.state))
            .unwrap_or_default();
        self.line2 = self
            .format2
            .as_deref()
            .map(|format| format_battery(format, &self.machine.state))
            .unwrap_or_default();
        self.tooltip = if self.tooltip_enabled {
            self.reader.tooltip()
        } else {
            String::new()
        };
    }
}

/// Poll/blink deadlines for the app event loop.
#[derive(Clone, Copy, Debug)]
pub struct BatterySchedule {
    pub next_poll: Instant,
    pub next_blink: Option<Instant>,
}

impl BatterySchedule {
    pub fn new(now: Instant) -> Self {
        Self {
            next_poll: now + BATTERY_POLL_INTERVAL,
            next_blink: None,
        }
    }

    /// Re-arms the 30 s poll and starts/stops the blink timer as C does.
    pub fn after_poll(&mut self, now: Instant, events: &BatteryEvents) {
        self.next_poll = now + BATTERY_POLL_INTERVAL;
        if events.blink_started {
            self.next_blink = Some(now + BATTERY_BLINK_FIRST);
        }
        if events.blink_stopped {
            self.next_blink = None;
        }
    }

    pub fn after_blink(&mut self, now: Instant) {
        self.next_blink = Some(now + BATTERY_BLINK_PERIOD);
    }

    pub fn poll_due(&self, now: Instant) -> bool {
        now >= self.next_poll
    }

    pub fn blink_due(&self, now: Instant) -> bool {
        self.next_blink.is_some_and(|deadline| now >= deadline)
    }

    /// Milliseconds until the next poll or blink, bounded for `poll(2)`.
    pub fn timeout_ms(&self, now: Instant) -> u16 {
        let deadline = self
            .next_blink
            .map_or(self.next_poll, |blink| self.next_poll.min(blink));
        let millis = deadline.saturating_duration_since(now).as_millis();
        millis.clamp(1, u128::from(u16::MAX)) as u16
    }
}

/// Selects the commands C runs for one update, in C order:
/// AC connected, AC disconnected, low, full. Empty/unset commands are skipped.
pub(crate) fn battery_commands<'a>(
    config: &'a BatteryConfig,
    events: &BatteryEvents,
) -> Vec<&'a String> {
    let mut commands = Vec::new();
    let mut push = |event: bool, command: Option<&'a String>| {
        if event && let Some(command) = command.filter(|command| !command.is_empty()) {
            commands.push(command);
        }
    };
    push(events.ac_connected, config.ac_connected_cmd.as_ref());
    push(events.ac_disconnected, config.ac_disconnected_cmd.as_ref());
    push(events.low, config.low_cmd.as_ref());
    push(events.full, config.full_cmd.as_ref());
    commands
}

/// Runs the low/full/AC commands requested by one battery update, in C order.
///
/// C uses `tint_exec_no_sn`: plain `sh -c`, no terminal, no startup
/// notification and no `TINT2_BUTTON_*` area context.
pub fn run_battery_commands(
    executor: &mut Executor,
    config: &BatteryConfig,
    events: &BatteryEvents,
) {
    for command in battery_commands(config, events) {
        if let Err(error) = executor.spawn(command, None, None, None, false, false, None) {
            tint2_log!("battery: failed to execute {command:?}: {error}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn config_with_commands() -> BatteryConfig {
        BatteryConfig {
            ac_connected_cmd: Some("ac-connected".to_owned()),
            ac_disconnected_cmd: Some("ac-disconnected".to_owned()),
            low_cmd: Some("low".to_owned()),
            full_cmd: Some("full".to_owned()),
            ..BatteryConfig::default()
        }
    }

    #[test]
    fn command_selection_keeps_c_order_and_skips_empty() {
        let mut config = config_with_commands();
        config.ac_connected_cmd = Some(String::new());
        let events = BatteryEvents {
            ac_connected: true,
            ac_disconnected: true,
            low: true,
            full: true,
            ..BatteryEvents::default()
        };
        assert_eq!(
            battery_commands(&config, &events),
            vec![
                config.ac_disconnected_cmd.as_ref().unwrap(),
                config.low_cmd.as_ref().unwrap(),
                config.full_cmd.as_ref().unwrap(),
            ]
        );

        let none = BatteryEvents::default();
        assert!(battery_commands(&config, &none).is_empty());
    }

    #[test]
    fn first_enodev_sample_skips_estimation_and_later_samples_retain() {
        let now = Instant::now();
        let old = now - Duration::from_secs(1);
        assert_eq!(
            estimate_rate_sample(false, 5_000_000, 0, ChargeState::Discharging, 0, now, old,),
            (0, now)
        );

        // A one-second, 5,000,000 µWh delta is 18,000,000,000 µW.
        assert_eq!(
            estimate_rate_sample(true, 5_000_000, 0, ChargeState::Discharging, 0, now, old,).0,
            18_000_000_000
        );

        // No level delta: keep the previous rate and timestamp.
        assert_eq!(
            estimate_rate_sample(
                true,
                5_000_000,
                5_000_000,
                ChargeState::Discharging,
                1234,
                now,
                old,
            ),
            (1234, old)
        );
        // Full keeps zero instead of the previous rate.
        assert_eq!(
            estimate_rate_sample(
                true,
                5_000_000,
                5_000_000,
                ChargeState::Full,
                1234,
                now,
                old,
            ),
            (0, now)
        );
    }

    #[test]
    fn extreme_level_delta_saturates_without_panicking() {
        let now = Instant::now();
        let old = now - Duration::from_secs(1);
        let rate = estimate_rate_usage(i64::MAX, i64::MIN, now, old);
        assert_eq!(rate, i64::MAX);
    }
}
