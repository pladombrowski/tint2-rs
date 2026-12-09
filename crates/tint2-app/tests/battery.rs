//! Battery sysfs reading, C formatting, command/blink state and hide tests.

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use tempfile::TempDir;
use tint2_app::exec::Executor;
use tint2_app::runtime::battery::{
    BATTERY_BLINK_FIRST, BATTERY_BLINK_PERIOD, BATTERY_POLL_INTERVAL, BatteryEvents,
    BatteryMachine, BatteryReader, BatteryRuntime, BatterySchedule, BatteryState, BatteryTime,
    ChargeState, format_battery, read_battery_state, run_battery_commands,
};
use tint2_config::BatteryConfig;

const FIXTURE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../tests/fixtures/battery-sys"
);

fn fixture_path() -> PathBuf {
    PathBuf::from(FIXTURE)
}

fn write(path: &Path, value: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, value).unwrap();
}

/// Creates a temporary `<root>/sys/class/power_supply/<name>/...` tree.
fn sys_tree(entries: &[(&str, &[(&str, &str)])]) -> TempDir {
    let root = tempfile::tempdir().unwrap();
    let supply = root.path().join("sys/class/power_supply");
    for (name, files) in entries {
        for (file, value) in *files {
            write(&supply.join(name).join(file), value);
        }
    }
    root
}

fn battery_state(percentage: i32, state: ChargeState) -> BatteryState {
    BatteryState {
        found: true,
        percentage,
        state,
        ..BatteryState::default()
    }
}

#[test]
fn sums_batteries_and_computes_percentage() {
    let state = read_battery_state(&fixture_path());
    assert!(state.found);
    assert_eq!(state.percentage, 50);
    assert_eq!(state.state, ChargeState::Discharging);
    assert!(!state.ac_connected);
    assert_eq!(
        state.time,
        BatteryTime {
            hours: 0,
            minutes: 30,
            seconds: 0,
        }
    );
}

#[test]
fn formats_percent_and_time_like_c() {
    let state = BatteryState {
        percentage: 42,
        time: BatteryTime {
            hours: 2,
            minutes: 5,
            seconds: 0,
        },
        state: ChargeState::Discharging,
        ..Default::default()
    };
    assert_eq!(format_battery("%p", &state), "42%");
    assert_eq!(format_battery("%P", &state), "42");
    assert_eq!(format_battery("%t", &state), "02:05");
    assert_eq!(format_battery("%s", &state), "Discharging");
    assert_eq!(format_battery("%h:%m", &state), "02:05");
    assert_eq!(format_battery("%%", &state), "%");
    assert_eq!(format_battery("100%%", &state), "100%");
    // C's trailing `%` is a literal percent sign.
    assert_eq!(format_battery("x%", &state), "x%");
    // Unknown specifiers drop the percent sign.
    assert_eq!(format_battery("%q", &state), "q");
    assert_eq!(format_battery("%H", &state), "H");
}

#[test]
fn time_is_empty_without_positive_hours_and_minutes() {
    let state = BatteryState {
        time: BatteryTime {
            hours: 0,
            minutes: 30,
            ..Default::default()
        },
        ..Default::default()
    };
    assert_eq!(format_battery("%t", &state), "");
    // `%h`/`%m` still print zero-padded values.
    assert_eq!(format_battery("%h:%m", &state), "00:30");
    let zero = BatteryState::default();
    assert_eq!(format_battery("%t", &zero), "");
}

#[test]
fn charging_uses_remaining_capacity_and_full_names_time() {
    let root = sys_tree(&[
        (
            "BAT0",
            &[
                ("type", "Battery\n"),
                ("present", "1\n"),
                ("status", "Charging\n"),
                ("energy_now", "5000000\n"),
                ("energy_full", "10000000\n"),
                ("power_now", "10000000\n"),
            ],
        ),
        ("AC", &[("type", "Mains\n"), ("online", "1\n")]),
    ]);
    let state = read_battery_state(root.path());
    assert_eq!(state.state, ChargeState::Charging);
    assert!(state.ac_connected);
    assert_eq!(format_battery("%s", &state), "Charging");
    assert_eq!(
        state.time,
        BatteryTime {
            hours: 0,
            minutes: 30,
            seconds: 0,
        }
    );

    let mut full = state;
    full.state = ChargeState::Full;
    assert_eq!(format_battery("%t", &full), "Full");
    assert_eq!(format_battery("%s", &full), "Full");
    assert_eq!(format_battery("%s", &BatteryState::default()), "Unknown");
}

#[test]
fn unknown_status_uses_ac_and_rate_fallbacks() {
    let discharging = sys_tree(&[(
        "BAT0",
        &[
            ("type", "Battery\n"),
            ("present", "1\n"),
            ("status", "Unknown\n"),
            ("energy_now", "5000000\n"),
            ("energy_full", "10000000\n"),
            ("power_now", "0\n"),
        ],
    )]);
    let state = read_battery_state(discharging.path());
    assert_eq!(state.state, ChargeState::Discharging);

    let charging = sys_tree(&[
        (
            "BAT0",
            &[
                ("type", "Battery\n"),
                ("present", "1\n"),
                ("status", "Unknown\n"),
                ("energy_now", "5000000\n"),
                ("energy_full", "10000000\n"),
                ("power_now", "0\n"),
            ],
        ),
        ("AC", &[("type", "Mains\n"), ("online", "1\n")]),
    ]);
    let state = read_battery_state(charging.path());
    assert_eq!(state.state, ChargeState::Charging);

    let full = sys_tree(&[
        (
            "BAT0",
            &[
                ("type", "Battery\n"),
                ("present", "1\n"),
                ("status", "Unknown\n"),
                ("energy_now", "9500000\n"),
                ("energy_full", "10000000\n"),
            ],
        ),
        ("AC", &[("type", "Mains\n"), ("online", "1\n")]),
    ]);
    let state = read_battery_state(full.path());
    assert_eq!(state.percentage, 95);
    assert_eq!(state.state, ChargeState::Full);
}

#[test]
fn multiple_batteries_sum_levels_and_rates() {
    let root = sys_tree(&[
        (
            "BAT0",
            &[
                ("type", "Battery\n"),
                ("present", "1\n"),
                ("status", "Discharging\n"),
                ("energy_now", "5000000\n"),
                ("energy_full", "10000000\n"),
                ("power_now", "5000000\n"),
            ],
        ),
        (
            "BAT1",
            &[
                ("type", "Battery\n"),
                ("present", "1\n"),
                ("status", "Discharging\n"),
                ("energy_now", "0\n"),
                ("energy_full", "5000000\n"),
                ("power_now", "5000000\n"),
            ],
        ),
    ]);
    let state = read_battery_state(root.path());
    assert!(state.found);
    // 5,000,000 / 15,000,000 = 33.33..%, C rounds to 33.
    assert_eq!(state.percentage, 33);
    // 3600 * 5,000,000 / 10,000,000 = 1800 s.
    assert_eq!(state.time.minutes, 30);
}

#[test]
fn ac_online_and_offline_are_read_from_mains() {
    let online = sys_tree(&[("AC", &[("type", "Mains\n"), ("online", "1\n")])]);
    let state = read_battery_state(online.path());
    assert!(!state.found);
    assert!(state.ac_connected);
    assert_eq!(state.state, ChargeState::Unknown);

    let offline = sys_tree(&[("AC", &[("type", "Mains\n"), ("online", "0\n")])]);
    assert!(!read_battery_state(offline.path()).ac_connected);
}

#[test]
fn missing_power_now_leaves_time_empty() {
    let root = sys_tree(&[(
        "BAT0",
        &[
            ("type", "Battery\n"),
            ("present", "1\n"),
            ("status", "Discharging\n"),
            ("energy_now", "5000000\n"),
            ("energy_full", "10000000\n"),
        ],
    )]);
    let state = read_battery_state(root.path());
    assert_eq!(
        state.time,
        BatteryTime {
            hours: 0,
            minutes: 0,
            seconds: 0,
        }
    );
    assert_eq!(format_battery("%t", &state), "");
}

#[test]
fn charge_fallback_and_missing_battery_directory() {
    let root = sys_tree(&[(
        "BAT0",
        &[
            ("type", "Battery\n"),
            ("present", "1\n"),
            ("status", "Discharging\n"),
            ("charge_now", "2500000\n"),
            ("charge_full", "5000000\n"),
            ("current_now", "2500000\n"),
        ],
    )]);
    let state = read_battery_state(root.path());
    assert_eq!(state.percentage, 50);
    assert_eq!(state.time.hours, 1);
    assert_eq!(state.time.minutes, 0);

    let missing = tempfile::tempdir().unwrap();
    let state = read_battery_state(missing.path());
    assert!(!state.found);
    assert_eq!(state.percentage, 0);
    assert_eq!(state.state, ChargeState::Unknown);
    assert!(!state.ac_connected);
}

#[test]
fn low_command_fires_once_and_rearms_only_while_charging() {
    let mut machine = BatteryMachine::default();
    let low = 20i8;

    let events = machine.apply(battery_state(15, ChargeState::Discharging), low);
    assert!(events.low);
    let events = machine.apply(battery_state(15, ChargeState::Discharging), low);
    assert!(!events.low);

    // Equal to the threshold neither fires nor re-arms.
    machine.apply(battery_state(20, ChargeState::Discharging), low);
    let events = machine.apply(battery_state(15, ChargeState::Discharging), low);
    assert!(!events.low);

    // Re-arm only when above the threshold *and* charging.
    let events = machine.apply(battery_state(25, ChargeState::Charging), low);
    assert!(!events.low);
    let events = machine.apply(battery_state(15, ChargeState::Discharging), low);
    assert!(events.low);
}

#[test]
fn full_command_fires_once_and_rearms() {
    let mut machine = BatteryMachine::default();
    let events = machine.apply(battery_state(100, ChargeState::Discharging), 0);
    assert!(events.full);
    let events = machine.apply(battery_state(100, ChargeState::Discharging), 0);
    assert!(!events.full);
    let events = machine.apply(battery_state(99, ChargeState::Discharging), 0);
    assert!(!events.full);
    let events = machine.apply(battery_state(50, ChargeState::Full), 0);
    assert!(events.full);
}

#[test]
fn ac_commands_fire_on_changes_but_not_at_startup() {
    let mut machine = BatteryMachine::default();
    let mut charging = battery_state(50, ChargeState::Charging);
    charging.ac_connected = true;

    let events = machine.apply(charging.clone(), 0);
    assert!(!events.ac_connected);
    assert!(!events.ac_disconnected);

    let mut discharging = charging.clone();
    discharging.ac_connected = false;
    let events = machine.apply(discharging.clone(), 0);
    assert!(events.ac_disconnected);
    let events = machine.apply(discharging, 0);
    assert!(!events.ac_disconnected);

    let events = machine.apply(charging, 0);
    assert!(events.ac_connected);
}

#[test]
fn blink_starts_ticks_and_stops_like_c() {
    let mut machine = BatteryMachine::default();
    let low = 20i8;
    let events = machine.apply(battery_state(15, ChargeState::Discharging), low);
    assert!(events.blink_started);
    assert!(machine.warn());
    assert!(!machine.warn_red());

    machine.blink_tick();
    assert!(machine.warn_red());
    machine.blink_tick();
    assert!(!machine.warn_red());

    // C stops only above the threshold (`>`), so equality keeps blinking.
    let events = machine.apply(battery_state(20, ChargeState::Discharging), low);
    assert!(!events.blink_stopped);
    assert!(machine.warn());

    let events = machine.apply(battery_state(21, ChargeState::Discharging), low);
    assert!(events.blink_stopped);
    assert!(!machine.warn());
    assert!(!machine.warn_red());

    machine.blink_tick();
    assert!(!machine.warn_red());
}

#[test]
fn battery_hide_uses_percentage_and_found() {
    let mut machine = BatteryMachine::default();
    machine.apply(battery_state(50, ChargeState::Discharging), 0);
    assert!(machine.visible(98));
    assert!(!machine.visible(50));
    assert!(machine.visible(101));

    let mut missing = BatteryMachine::default();
    missing.apply(BatteryState::default(), 0);
    assert!(!missing.visible(101));
}

#[test]
fn runtime_formats_lines_and_hides_with_config() {
    let config = BatteryConfig {
        bat1_format: Some("%p".to_owned()),
        bat2_format: Some("%h:%m".to_owned()),
        low_status: 60,
        ..BatteryConfig::default()
    };
    let mut runtime = BatteryRuntime::new(fixture_path(), &config);
    let events = runtime.poll(config.low_status);
    assert!(events.low);
    assert!(events.blink_started);
    assert_eq!(runtime.line1(), "50%");
    assert_eq!(runtime.line2(), "00:30");
    assert_eq!(runtime.state().state, ChargeState::Discharging);

    let view = runtime.view(98);
    assert!(view.visible);
    assert!(!view.warn_red);
    assert!(!view.tooltip.is_empty());
    assert!(view.tooltip.contains("BAT0"));
    assert!(view.tooltip.contains("50 %"));
    assert!(view.tooltip.contains("5.0 / 10.0 Wh"));
    assert!(view.tooltip.contains("10.0 W"));
    assert!(view.tooltip.contains("AC"));
    assert!(view.tooltip.contains("Disconnected"));

    // `battery_hide = 50` hides a 50 % battery (C uses `>=`).
    assert!(!runtime.view(50).visible);
}

#[test]
fn runtime_tooltip_can_be_disabled() {
    let config = BatteryConfig {
        bat1_format: Some("%p".to_owned()),
        tooltip: false,
        ..BatteryConfig::default()
    };
    let mut runtime = BatteryRuntime::new(fixture_path(), &config);
    runtime.poll(0);
    assert!(runtime.tooltip_text().is_empty());
    assert_eq!(runtime.line2(), "");
}

#[test]
fn schedule_arms_poll_and_blink_at_c_intervals() {
    let now = Instant::now();
    let mut schedule = BatterySchedule::new(now);
    assert_eq!(schedule.timeout_ms(now), 30_000);
    assert!(!schedule.poll_due(now));
    assert!(schedule.poll_due(now + BATTERY_POLL_INTERVAL));

    let events = BatteryEvents {
        blink_started: true,
        ..BatteryEvents::default()
    };
    schedule.after_poll(now, &events);
    assert_eq!(schedule.next_blink, Some(now + BATTERY_BLINK_FIRST));
    assert!(!schedule.blink_due(now));
    assert!(schedule.blink_due(now + BATTERY_BLINK_FIRST));
    assert_eq!(
        schedule.timeout_ms(now),
        u16::try_from(BATTERY_BLINK_FIRST.as_millis()).unwrap()
    );

    schedule.after_blink(now + BATTERY_BLINK_FIRST);
    assert_eq!(
        schedule.next_blink,
        Some(now + BATTERY_BLINK_FIRST + BATTERY_BLINK_PERIOD)
    );

    let stop = BatteryEvents {
        blink_stopped: true,
        ..BatteryEvents::default()
    };
    schedule.after_poll(now, &stop);
    assert_eq!(schedule.next_blink, None);
    assert_eq!(schedule.timeout_ms(now), 30_000);
}

#[test]
fn reader_keeps_previous_rate_available_to_tooltip() {
    let mut reader = BatteryReader::new(fixture_path());
    reader.read();
    let tooltip = reader.tooltip();
    assert!(tooltip.contains("BAT0"));
    assert!(tooltip.contains("Discharging: 5.0 / 10.0 Wh (50 %)\n\trate: 10.0 W"));
    assert!(tooltip.contains("AC\n\tDisconnected"));
}

#[test]
fn huge_values_saturate_without_panicking() {
    let root = tempfile::tempdir().unwrap();
    let battery = root.path().join("sys/class/power_supply/BAT0");
    write(&battery.join("type"), "Battery\n");
    write(&battery.join("present"), "1\n");
    write(&battery.join("status"), "Charging\n");
    write(&battery.join("energy_now"), "0\n");
    write(&battery.join("energy_full"), &i64::MAX.to_string());
    write(&battery.join("power_now"), "1\n");
    let state = read_battery_state(root.path());
    assert!(state.found);
    assert_eq!(state.percentage, 0);
    assert_eq!(state.state, ChargeState::Charging);
    // The seconds value exceeds i64::MAX and is clamped; hours then saturates
    // at the i32 in-memory C-compatible field width.
    assert_eq!(state.time.hours, i32::MAX);
    assert!((0..60).contains(&state.time.minutes));
    assert!((0..60).contains(&state.time.seconds));

    let root = tempfile::tempdir().unwrap();
    for name in ["BAT0", "BAT1"] {
        let battery = root.path().join("sys/class/power_supply").join(name);
        write(&battery.join("type"), "Battery\n");
        write(&battery.join("present"), "1\n");
        write(&battery.join("status"), "Discharging\n");
        write(&battery.join("energy_now"), &i64::MAX.to_string());
        write(&battery.join("energy_full"), &i64::MAX.to_string());
        write(&battery.join("power_now"), &i64::MAX.to_string());
    }
    let state = read_battery_state(root.path());
    assert!(state.found);
    assert_eq!(state.percentage, 100);
    assert_eq!(state.state, ChargeState::Discharging);
    // Saturated totals still give one hour: 3600 * MAX / MAX.
    assert_eq!(state.time.hours, 1);
    assert_eq!(state.time.minutes, 0);
}

#[test]
fn zero_full_is_zero_percentage_without_panicking() {
    let root = sys_tree(&[(
        "BAT0",
        &[
            ("type", "Battery\n"),
            ("present", "1\n"),
            ("status", "Discharging\n"),
            ("energy_now", "5000000\n"),
            ("energy_full", "0\n"),
            ("power_now", "10000000\n"),
        ],
    )]);
    let state = read_battery_state(root.path());
    assert_eq!(state.percentage, 0);
    assert_eq!(state.state, ChargeState::Discharging);
    assert_eq!(state.time.minutes, 30);
}

#[test]
fn malformed_values_reset_the_battery_and_continue() {
    let root = sys_tree(&[(
        "BAT0",
        &[
            ("type", "Battery\n"),
            ("present", "1\n"),
            ("status", "garbage\n"),
            ("energy_now", "not-a-number\n"),
            ("energy_full", "0\n"),
            ("power_now", "also-bad\n"),
        ],
    )]);
    let state = read_battery_state(root.path());
    assert!(state.found);
    assert_eq!(state.percentage, 0);
    assert_eq!(state.state, ChargeState::Discharging);

    // A directory where a regular rate file is expected makes the rate read
    // fail; C resets the rate and keeps going.
    let root = sys_tree(&[(
        "BAT0",
        &[
            ("type", "Battery\n"),
            ("present", "1\n"),
            ("status", "Discharging\n"),
            ("energy_now", "5000000\n"),
            ("energy_full", "10000000\n"),
        ],
    )]);
    let battery = root.path().join("sys/class/power_supply/BAT0");
    fs::create_dir(battery.join("power_now")).unwrap();
    let state = read_battery_state(root.path());
    assert!(state.found);
    assert_eq!(state.percentage, 50);
    assert_eq!(state.time.minutes, 0);
}

#[test]
fn eacces_status_file_is_skipped_when_permissions_are_enforced() {
    use std::os::unix::fs::PermissionsExt;

    let root = sys_tree(&[(
        "BAT0",
        &[
            ("type", "Battery\n"),
            ("present", "1\n"),
            ("status", "Discharging\n"),
            ("energy_now", "5000000\n"),
            ("energy_full", "10000000\n"),
        ],
    )]);
    let status = root.path().join("sys/class/power_supply/BAT0/status");
    fs::set_permissions(&status, fs::Permissions::from_mode(0o000)).unwrap();
    let readable = fs::read_to_string(&status).is_ok();
    let state = read_battery_state(root.path());
    if readable {
        // Running as root: the fixture is still readable, so the check is
        // conditional and the battery remains valid.
        assert!(state.found);
    } else {
        assert!(!state.found);
        assert_eq!(state.state, ChargeState::Unknown);
    }
}

#[test]
fn one_unreadable_battery_does_not_hide_the_others() {
    let root = sys_tree(&[
        (
            "BAT0",
            &[
                ("type", "Battery\n"),
                ("present", "1\n"),
                ("status", "Discharging\n"),
                ("energy_now", "5000000\n"),
                ("energy_full", "10000000\n"),
                ("power_now", "1000000\n"),
            ],
        ),
        (
            "BAT1",
            &[
                ("type", "Battery\n"),
                ("present", "1\n"),
                ("energy_now", "2500000\n"),
                ("energy_full", "5000000\n"),
            ],
        ),
    ]);
    let state = read_battery_state(root.path());
    assert!(state.found);
    assert_eq!(state.percentage, 50);
    assert_eq!(state.state, ChargeState::Discharging);
}

#[test]
fn full_rearms_after_dropping_below_hundred() {
    let mut machine = BatteryMachine::default();
    assert!(
        machine
            .apply(battery_state(100, ChargeState::Discharging), 0)
            .full
    );
    assert!(
        !machine
            .apply(battery_state(99, ChargeState::Discharging), 0)
            .full
    );
    assert!(
        machine
            .apply(battery_state(100, ChargeState::Discharging), 0)
            .full
    );
}

#[test]
fn no_battery_update_emits_no_events() {
    let mut machine = BatteryMachine::default();
    let events = machine.apply(BatteryState::default(), 0);
    assert_eq!(events, BatteryEvents::default());
    assert!(!machine.visible(101));
}

#[test]
fn overdue_blink_and_far_deadline_clamp_poll_timeout() {
    let now = Instant::now();
    let mut schedule = BatterySchedule::new(now);
    schedule.next_blink = Some(now - Duration::from_secs(5));
    assert!(schedule.blink_due(now));
    assert_eq!(schedule.timeout_ms(now), 1);

    schedule.next_poll = now + Duration::from_secs(1_000_000);
    schedule.next_blink = Some(now + Duration::from_secs(1_000_000));
    assert_eq!(schedule.timeout_ms(now), u16::MAX);

    let later = now + Duration::from_secs(10);
    schedule.after_blink(later);
    assert_eq!(schedule.next_blink, Some(later + BATTERY_BLINK_PERIOD));
}

#[test]
fn format_truncates_at_the_byte_limit_on_utf8_boundaries() {
    let state = BatteryState::default();
    let utf8 = "é".repeat(300);
    let output = format_battery(&utf8, &state);
    assert!(output.len() <= 255);
    assert_eq!(
        output.len(),
        254,
        "127 two-byte characters fit in 255 bytes"
    );
    assert_eq!(output.chars().count(), 127);
    assert!(output.chars().all(|character| character == 'é'));

    let ascii = "a".repeat(300);
    assert_eq!(format_battery(&ascii, &state).len(), 255);
}

#[test]
fn forced_rescan_adds_removes_and_preserves_command_flags() {
    let config = BatteryConfig {
        bat1_format: Some("%p".to_owned()),
        bat2_format: Some("%h:%m".to_owned()),
        low_status: 60,
        ..BatteryConfig::default()
    };
    let root = tempfile::tempdir().unwrap();
    let battery = root.path().join("sys/class/power_supply/BAT0");
    let write_battery = || {
        write(&battery.join("type"), "Battery\n");
        write(&battery.join("present"), "1\n");
        write(&battery.join("status"), "Discharging\n");
        write(&battery.join("energy_now"), "5000000\n");
        write(&battery.join("energy_full"), "10000000\n");
        write(&battery.join("power_now"), "10000000\n");
    };
    write_battery();

    let mut runtime = BatteryRuntime::new(root.path(), &config);
    assert!(runtime.state().found, "new() performs the initial read");
    assert_eq!(runtime.line1(), "50%");
    assert!(!runtime.tooltip_text().is_empty());

    let events = runtime.poll(config.low_status);
    assert!(events.low, "startup low command like C");
    assert!(events.blink_started);
    let events = runtime.poll(config.low_status);
    assert!(!events.low, "low command flag is preserved across polls");

    let events = runtime.rescan(config.low_status);
    assert!(!events.low, "forced rescan keeps the low command flag");
    assert!(!events.blink_started);
    assert!(runtime.state().found);

    fs::remove_dir_all(&battery).unwrap();
    let events = runtime.poll(config.low_status);
    assert!(!runtime.state().found, "poll prunes a removed last battery");
    assert!(!runtime.view(101).visible);
    assert!(events.blink_stopped);

    write_battery();
    let events = runtime.poll(config.low_status);
    assert!(runtime.state().found, "poll rescans after an empty result");
    assert!(
        !events.low,
        "the low command flag survives removal and re-add"
    );
    assert!(runtime.view(101).visible);

    fs::remove_dir_all(&battery).unwrap();
    runtime.rescan(config.low_status);
    assert!(!runtime.state().found);
}

#[test]
fn run_battery_commands_failure_is_logged_not_panicking() {
    let config = BatteryConfig {
        low_cmd: Some("bad\0command".to_owned()),
        ..BatteryConfig::default()
    };
    let events = BatteryEvents {
        low: true,
        ..BatteryEvents::default()
    };
    let mut executor = Executor::new("");
    run_battery_commands(&mut executor, &config, &events);
}
