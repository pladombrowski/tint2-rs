//! XSETTINGS protocol tests: the `_XSETTINGS_SETTINGS` parser and the
//! selection-owner manager client.
//!
//! The manager tests need the Xephyr lab and skip without it; the parser tests
//! are pure and always run. Never use display `:0`.

use std::sync::{Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use tint2_x11::xsettings::{SettingValue, XSettings, XSettingsClient, XSettingsColor};
use tint2_x11::{X11, XSettingsError, is_live_display};
use x11rb::CURRENT_TIME;
use x11rb::connection::Connection as _;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{
    ChangeWindowAttributesAux, ClientMessageEvent, ConnectionExt as _, CreateWindowAux, EventMask,
    Property, WindowClass,
};

const LSB: u8 = 0;
const MSB: u8 = 1;

fn push_u16(buffer: &mut Vec<u8>, value: u16, msb: bool) {
    let bytes = if msb {
        value.to_be_bytes()
    } else {
        value.to_le_bytes()
    };
    buffer.extend_from_slice(&bytes);
}

fn push_u32(buffer: &mut Vec<u8>, value: u32, msb: bool) {
    let bytes = if msb {
        value.to_be_bytes()
    } else {
        value.to_le_bytes()
    };
    buffer.extend_from_slice(&bytes);
}

/// Appends `bytes` and the zero padding the protocol requires to a 4-byte
/// boundary.
fn push_padded(buffer: &mut Vec<u8>, bytes: &[u8]) {
    buffer.extend_from_slice(bytes);
    while !buffer.len().is_multiple_of(4) {
        buffer.push(0);
    }
}

/// Builds a synthetic `_XSETTINGS_SETTINGS` buffer exactly as the protocol
/// lays it out: header, then type/pad/name-length/name/serial/value entries.
fn build(order: u8, serial: u32, entries: &[(&str, SettingValue)]) -> Vec<u8> {
    let msb = order == MSB;
    let mut buffer = Vec::new();
    buffer.push(order);
    buffer.extend_from_slice(&[0, 0, 0]);
    push_u32(&mut buffer, serial, msb);
    push_u32(&mut buffer, entries.len() as u32, msb);
    for (name, value) in entries {
        let entry_type = match value {
            SettingValue::Int(_) => 0,
            SettingValue::String(_) => 1,
            SettingValue::Color(_) => 2,
        };
        buffer.push(entry_type);
        buffer.push(0);
        push_u16(&mut buffer, name.len() as u16, msb);
        push_padded(&mut buffer, name.as_bytes());
        push_u32(&mut buffer, serial, msb);
        match value {
            SettingValue::Int(value) => push_u32(&mut buffer, *value as u32, msb),
            SettingValue::String(value) => {
                push_u32(&mut buffer, value.len() as u32, msb);
                push_padded(&mut buffer, value.as_bytes());
            }
            SettingValue::Color(color) => {
                for channel in [color.red, color.green, color.blue, color.alpha] {
                    push_u16(&mut buffer, channel, msb);
                }
            }
        }
    }
    buffer
}

fn test_settings(entries: &[(&str, SettingValue)]) -> Vec<u8> {
    build(LSB, 42, entries)
}

fn theme_and_font() -> Vec<u8> {
    test_settings(&[
        (
            "Net/IconThemeName",
            SettingValue::String("Adwaita".to_owned()),
        ),
        ("Gtk/FontName", SettingValue::String("Sans 12".to_owned())),
        ("Xft/Antialias", SettingValue::Int(1)),
    ])
}

#[test]
fn parses_string_and_int_settings() {
    let data = test_settings(&[
        (
            "Net/IconThemeName",
            SettingValue::String("Adwaita".to_owned()),
        ),
        ("Gtk/FontName", SettingValue::String("Sans 12".to_owned())),
        ("Xft/Antialias", SettingValue::Int(1)),
    ]);
    let settings = XSettings::parse(&data).unwrap();
    assert_eq!(settings.string("Net/IconThemeName"), Some("Adwaita"));
    assert_eq!(settings.string("Gtk/FontName"), Some("Sans 12"));
    assert_eq!(settings.int("Xft/Antialias"), Some(1));
    assert_eq!(settings.len(), 3);
}

#[test]
fn rejects_bad_byte_order_and_truncation() {
    assert!(XSettings::parse(&[0xff, 0, 0, 0]).is_err());
    let good = test_settings(&[("a", SettingValue::String("b".to_owned()))]);
    assert!(XSettings::parse(&good[..good.len() - 2]).is_err());
}

#[test]
fn every_truncated_prefix_of_a_valid_buffer_is_rejected() {
    let good = theme_and_font();
    for length in 0..good.len() {
        assert!(
            XSettings::parse(&good[..length]).is_err(),
            "prefix of {length} bytes parsed as a complete settings buffer"
        );
    }
}

#[test]
fn duplicate_names_keep_the_first_value() {
    let data = test_settings(&[
        (
            "Net/IconThemeName",
            SettingValue::String("Adwaita".to_owned()),
        ),
        (
            "Net/IconThemeName",
            SettingValue::String("Other".to_owned()),
        ),
    ]);
    let settings = XSettings::parse(&data).unwrap();
    assert_eq!(settings.string("Net/IconThemeName"), Some("Adwaita"));
}

#[test]
fn parses_msb_first_buffers() {
    let data = build(
        MSB,
        7,
        &[
            (
                "Net/IconThemeName",
                SettingValue::String("Adwaita".to_owned()),
            ),
            ("Xft/Antialias", SettingValue::Int(0)),
            (
                "Xft/DPI",
                SettingValue::Color(XSettingsColor {
                    red: 0x1122,
                    green: 0x3344,
                    blue: 0x5566,
                    alpha: 0x7788,
                }),
            ),
        ],
    );
    let settings = XSettings::parse(&data).unwrap();
    assert_eq!(settings.string("Net/IconThemeName"), Some("Adwaita"));
    assert_eq!(settings.int("Xft/Antialias"), Some(0));
    assert_eq!(
        settings.color("Xft/DPI"),
        Some(XSettingsColor {
            red: 0x1122,
            green: 0x3344,
            blue: 0x5566,
            alpha: 0x7788,
        })
    );
}

#[test]
fn parses_color_settings() {
    let color = XSettingsColor {
        red: 1,
        green: 2,
        blue: 3,
        alpha: 4,
    };
    let data = test_settings(&[("Net/Color", SettingValue::Color(color))]);
    let settings = XSettings::parse(&data).unwrap();
    assert_eq!(settings.color("Net/Color"), Some(color));
    assert_eq!(settings.int("Net/Color"), None, "the type must be checked");
}

#[test]
fn rejects_unknown_setting_types() {
    let mut data = test_settings(&[("a", SettingValue::Int(1))]);
    // Header (12 bytes) is followed by the first entry's type byte.
    data[12] = 7;
    assert!(matches!(
        XSettings::parse(&data),
        Err(XSettingsError::UnsupportedType(7))
    ));
}

#[test]
fn rejects_oversized_string_lengths() {
    let mut data = test_settings(&[("a", SettingValue::String("b".to_owned()))]);
    // Header (12) + type/pad/name length (4) + padded name (4) + serial (4).
    let value_length_offset = 24;
    data[value_length_offset..value_length_offset + 4]
        .copy_from_slice(&(1024 * 1024 + 1u32).to_le_bytes());
    assert!(XSettings::parse(&data).is_err());

    // A negative CARD32 length is the same as an oversized one.
    data[value_length_offset..value_length_offset + 4].copy_from_slice(&u32::MAX.to_le_bytes());
    assert!(XSettings::parse(&data).is_err());
}

#[test]
fn empty_settings_and_ignored_serial_are_valid() {
    let settings = XSettings::parse(&build(LSB, 0xdead_beef, &[])).unwrap();
    assert!(settings.is_empty());
    assert_eq!(settings.len(), 0);
    assert_eq!(settings.string("Net/IconThemeName"), None);

    let data = build(MSB, u32::MAX, &[]);
    assert!(XSettings::parse(&data).is_ok());
}

static MANAGER_TEST_LOCK: Mutex<()> = Mutex::new(());

fn manager_test_lock() -> MutexGuard<'static, ()> {
    MANAGER_TEST_LOCK
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
}

/// Connects to the Xephyr lab, never to the live display.
fn test_x11() -> Option<X11> {
    let explicit = std::env::var_os("TINT2_TEST_DISPLAY").is_some();
    let display = std::env::var("TINT2_TEST_DISPLAY")
        .ok()
        .or_else(|| std::env::var("DISPLAY").ok());
    let Some(display) = display.filter(|display| !display.is_empty()) else {
        eprintln!("skipping XSETTINGS manager test: no display configured");
        return None;
    };
    if is_live_display(&display) {
        eprintln!("skipping XSETTINGS manager test: refusing live display {display}");
        return None;
    }
    match X11::connect_to_display(&display) {
        Ok(x11) => Some(x11),
        Err(error) if explicit => {
            panic!("TINT2_TEST_DISPLAY={display} is set but the connection failed: {error}")
        }
        Err(error) => {
            eprintln!("skipping XSETTINGS manager test on {display}: {error}");
            None
        }
    }
}

fn create_manager_window(x11: &X11) -> u32 {
    let window = x11.conn.generate_id().expect("generate a manager window");
    x11.conn
        .create_window(
            0,
            window,
            x11.root,
            0,
            0,
            1,
            1,
            0,
            WindowClass::INPUT_OUTPUT,
            0,
            &CreateWindowAux::new(),
        )
        .expect("create the manager window");
    window
}

fn set_settings(x11: &X11, window: u32, data: &[u8]) {
    x11.set_property_bytes(
        window,
        x11.atoms.xsettings_settings,
        x11.atoms.xsettings_settings,
        data,
    )
    .expect("write _XSETTINGS_SETTINGS");
}

fn own_selection(x11: &X11, window: u32) {
    x11.conn
        .set_selection_owner(window, x11.atoms.xsettings_screen, CURRENT_TIME)
        .expect("set the XSETTINGS selection owner");
    x11.sync().expect("flush the selection change");
}

fn wait_for_property_notify(x11: &X11, window: u32) -> Option<Event> {
    wait_for_event(x11, |event| {
        matches!(
            event,
            Event::PropertyNotify(notify)
                if notify.window == window
                    && notify.atom == x11.atoms.xsettings_settings
        )
    })
}

fn wait_for_destroy_notify(x11: &X11, window: u32) -> Option<Event> {
    wait_for_event(
        x11,
        |event| matches!(event, Event::DestroyNotify(destroy) if destroy.window == window),
    )
}

fn wait_for_manager_message(x11: &X11) -> Option<Event> {
    wait_for_event(x11, |event| {
        matches!(
            event,
            Event::ClientMessage(message)
                if message.window == x11.root
                    && message.type_ == x11.atoms.manager
                    && message.data.as_data32()[1] == x11.atoms.xsettings_screen
        )
    })
}

fn wait_for_event(x11: &X11, predicate: impl Fn(&Event) -> bool) -> Option<Event> {
    let deadline = Instant::now() + Duration::from_secs(5);
    while Instant::now() < deadline {
        match x11.conn.poll_for_event().expect("poll X events") {
            Some(event) => {
                if predicate(&event) {
                    return Some(event);
                }
            }
            None => std::thread::sleep(Duration::from_millis(10)),
        }
    }
    None
}

/// Selects StructureNotify on the root, as the app's `watch_root` does before
/// it attaches the XSETTINGS client.
fn watch_root_structure_notify(x11: &X11) {
    x11.conn
        .change_window_attributes(
            x11.root,
            &ChangeWindowAttributesAux::new().event_mask(EventMask::STRUCTURE_NOTIFY),
        )
        .expect("select StructureNotify on the root");
    x11.sync().expect("flush the root selection");
}

/// Sends an ICCCM MANAGER message to the root: l[0] timestamp, l[1] selection
/// atom, l[2] new owner.
fn send_manager_message(x11: &X11, owner: u32) {
    let message = ClientMessageEvent::new(
        32,
        x11.root,
        x11.atoms.manager,
        [CURRENT_TIME, x11.atoms.xsettings_screen, owner, 0, 0],
    );
    x11.conn
        .send_event(false, x11.root, EventMask::STRUCTURE_NOTIFY, message)
        .expect("send the MANAGER client message");
    x11.sync().expect("flush the MANAGER message");
}

#[test]
fn manager_property_changes_report_theme_and_font() {
    let _guard = manager_test_lock();
    let Some(x11) = test_x11() else {
        return;
    };
    let previous = x11
        .selection_owner(x11.atoms.xsettings_screen)
        .expect("query the previous XSETTINGS owner");
    let window = create_manager_window(&x11);
    set_settings(&x11, window, &theme_and_font());
    own_selection(&x11, window);

    let mut client = XSettingsClient::attach(&x11);
    assert_eq!(client.owner(), Some(window));
    assert_eq!(
        client.settings().string("Net/IconThemeName"),
        Some("Adwaita")
    );

    let updated = test_settings(&[
        (
            "Net/IconThemeName",
            SettingValue::String("Adwaita-Dark".to_owned()),
        ),
        ("Gtk/FontName", SettingValue::String("Sans 14".to_owned())),
    ]);
    set_settings(&x11, window, &updated);
    x11.sync().expect("flush the property change");
    let event = wait_for_property_notify(&x11, window).expect("property notification");
    let change = client
        .handle_event(&x11, &event)
        .expect("theme and font change");
    assert_eq!(change.icon_theme.as_deref(), Some("Adwaita-Dark"));
    assert_eq!(change.font.as_deref(), Some("Sans 14"));

    // Writing the same values again is not a change.
    set_settings(&x11, window, &updated);
    x11.sync().expect("flush the duplicate property change");
    let event = wait_for_property_notify(&x11, window).expect("property notification");
    assert!(client.handle_event(&x11, &event).is_none());

    let _ = x11.conn.destroy_window(window);
    let _ = x11
        .conn
        .set_selection_owner(previous, x11.atoms.xsettings_screen, CURRENT_TIME);
    let _ = x11.flush();
}

#[test]
fn attach_keeps_owner_when_property_is_absent_then_recovers() {
    let _guard = manager_test_lock();
    let Some(x11) = test_x11() else {
        return;
    };
    let previous = x11
        .selection_owner(x11.atoms.xsettings_screen)
        .expect("query the previous XSETTINGS owner");
    let window = create_manager_window(&x11);
    own_selection(&x11, window);

    let mut client = XSettingsClient::attach(&x11);
    assert_eq!(client.owner(), Some(window), "keep the live manager");
    assert!(client.settings().is_empty());

    set_settings(&x11, window, &theme_and_font());
    x11.sync().expect("flush the property");
    let event = wait_for_property_notify(&x11, window).expect("property notification");
    let change = client
        .handle_event(&x11, &event)
        .expect("valid property after absence");
    assert_eq!(change.icon_theme.as_deref(), Some("Adwaita"));
    assert_eq!(
        client.settings().string("Net/IconThemeName"),
        Some("Adwaita")
    );

    let _ = x11.conn.destroy_window(window);
    let _ = x11
        .conn
        .set_selection_owner(previous, x11.atoms.xsettings_screen, CURRENT_TIME);
    let _ = x11.flush();
}

#[test]
fn attach_keeps_owner_when_property_is_malformed_then_recovers() {
    let _guard = manager_test_lock();
    let Some(x11) = test_x11() else {
        return;
    };
    let previous = x11
        .selection_owner(x11.atoms.xsettings_screen)
        .expect("query the previous XSETTINGS owner");
    let window = create_manager_window(&x11);
    set_settings(&x11, window, &[0xff, 0, 0, 0]);
    own_selection(&x11, window);

    let mut client = XSettingsClient::attach(&x11);
    assert_eq!(client.owner(), Some(window), "keep the malformed manager");
    assert!(client.settings().is_empty());

    set_settings(&x11, window, &theme_and_font());
    x11.sync().expect("flush the property");
    let event = wait_for_property_notify(&x11, window).expect("property notification");
    let change = client
        .handle_event(&x11, &event)
        .expect("valid property after malformed input");
    assert_eq!(change.icon_theme.as_deref(), Some("Adwaita"));
    assert_eq!(change.font.as_deref(), Some("Sans 12"));

    let _ = x11.conn.destroy_window(window);
    let _ = x11
        .conn
        .set_selection_owner(previous, x11.atoms.xsettings_screen, CURRENT_TIME);
    let _ = x11.flush();
}

#[test]
fn deleted_property_clears_settings_but_keeps_the_manager() {
    let _guard = manager_test_lock();
    let Some(x11) = test_x11() else {
        return;
    };
    let previous = x11
        .selection_owner(x11.atoms.xsettings_screen)
        .expect("query the previous XSETTINGS owner");
    let window = create_manager_window(&x11);
    set_settings(&x11, window, &theme_and_font());
    own_selection(&x11, window);
    let mut client = XSettingsClient::attach(&x11);
    assert_eq!(
        client.settings().string("Net/IconThemeName"),
        Some("Adwaita")
    );

    x11.delete_property(window, x11.atoms.xsettings_settings)
        .expect("delete _XSETTINGS_SETTINGS");
    x11.sync().expect("flush the delete");
    let event = wait_for_property_notify(&x11, window).expect("delete notification");
    match &event {
        Event::PropertyNotify(notify) => assert_eq!(notify.state, Property::DELETE),
        other => panic!("expected a PropertyNotify, got {other:?}"),
    }
    assert!(client.handle_event(&x11, &event).is_none());
    assert_eq!(client.owner(), Some(window));
    assert!(client.settings().is_empty());

    let _ = x11.conn.destroy_window(window);
    let _ = x11
        .conn
        .set_selection_owner(previous, x11.atoms.xsettings_screen, CURRENT_TIME);
    let _ = x11.flush();
}

#[test]
fn read_returns_none_without_owner_or_property() {
    let _guard = manager_test_lock();
    let Some(x11) = test_x11() else {
        return;
    };
    let previous = x11
        .selection_owner(x11.atoms.xsettings_screen)
        .expect("query the previous XSETTINGS owner");

    x11.conn
        .set_selection_owner(0u32, x11.atoms.xsettings_screen, CURRENT_TIME)
        .expect("clear the XSETTINGS selection");
    x11.sync().expect("flush the selection clear");
    assert!(
        XSettingsClient::read(&x11)
            .expect("read without an owner")
            .is_none()
    );

    let window = create_manager_window(&x11);
    own_selection(&x11, window);
    assert!(
        XSettingsClient::read(&x11)
            .expect("read a manager without a property")
            .is_none()
    );

    set_settings(&x11, window, &theme_and_font());
    x11.sync().expect("flush the property");
    let settings = XSettingsClient::read(&x11)
        .expect("read a valid property")
        .expect("a manager with settings");
    assert_eq!(settings.string("Net/IconThemeName"), Some("Adwaita"));

    let _ = x11.conn.destroy_window(window);
    let _ = x11
        .conn
        .set_selection_owner(previous, x11.atoms.xsettings_screen, CURRENT_TIME);
    let _ = x11.flush();
}

#[test]
fn owner_race_rescan_uses_the_new_selection_owner() {
    let _guard = manager_test_lock();
    let Some(x11) = test_x11() else {
        return;
    };
    let previous = x11
        .selection_owner(x11.atoms.xsettings_screen)
        .expect("query the previous XSETTINGS owner");
    let first = create_manager_window(&x11);
    set_settings(
        &x11,
        first,
        &test_settings(&[(
            "Net/IconThemeName",
            SettingValue::String("First".to_owned()),
        )]),
    );
    own_selection(&x11, first);
    let mut client = XSettingsClient::attach(&x11);
    assert_eq!(client.owner(), Some(first));

    // The new manager takes the selection while the old window still exists.
    let second = create_manager_window(&x11);
    set_settings(
        &x11,
        second,
        &test_settings(&[(
            "Net/IconThemeName",
            SettingValue::String("Second".to_owned()),
        )]),
    );
    own_selection(&x11, second);

    // Destroying the stale manager forces a rescan, which must watch and read
    // the new owner instead of keeping the dead window.
    x11.conn
        .destroy_window(first)
        .expect("destroy the old manager");
    x11.sync().expect("flush the destroy");
    let event = wait_for_destroy_notify(&x11, first).expect("destroy notification");
    let change = client
        .handle_event(&x11, &event)
        .expect("owner race change");
    assert_eq!(client.owner(), Some(second));
    assert_eq!(change.icon_theme.as_deref(), Some("Second"));
    assert_eq!(
        client.settings().string("Net/IconThemeName"),
        Some("Second")
    );

    let _ = x11.conn.destroy_window(second);
    let _ = x11
        .conn
        .set_selection_owner(previous, x11.atoms.xsettings_screen, CURRENT_TIME);
    let _ = x11.flush();
}

#[test]
fn oversized_property_is_rejected_and_then_recovers() {
    let _guard = manager_test_lock();
    let Some(x11) = test_x11() else {
        return;
    };
    let previous = x11
        .selection_owner(x11.atoms.xsettings_screen)
        .expect("query the previous XSETTINGS owner");
    let window = create_manager_window(&x11);
    let oversized = vec![0x55; 2 * 1024 * 1024 + 1];
    x11.set_property_bytes(
        window,
        x11.atoms.xsettings_settings,
        x11.atoms.xsettings_settings,
        &oversized,
    )
    .expect("write an oversized _XSETTINGS_SETTINGS");
    own_selection(&x11, window);

    match XSettingsClient::read(&x11) {
        Err(XSettingsError::PropertyTooLarge(limit)) => {
            assert_eq!(limit, 2 * 1024 * 1024);
        }
        other => panic!("expected the 2 MiB property cap, got {other:?}"),
    }
    let mut client = XSettingsClient::attach(&x11);
    assert_eq!(client.owner(), Some(window));
    assert!(client.settings().is_empty());

    set_settings(&x11, window, &theme_and_font());
    x11.sync().expect("flush the small property");
    let event = wait_for_property_notify(&x11, window).expect("property notification");
    let change = client
        .handle_event(&x11, &event)
        .expect("valid property after oversize");
    assert_eq!(change.icon_theme.as_deref(), Some("Adwaita"));

    let _ = x11.conn.destroy_window(window);
    let _ = x11
        .conn
        .set_selection_owner(previous, x11.atoms.xsettings_screen, CURRENT_TIME);
    let _ = x11.flush();
}

#[test]
fn manager_restart_is_detected_from_the_real_manager_message() {
    let _guard = manager_test_lock();
    let Some(x11) = test_x11() else {
        return;
    };
    let previous = x11
        .selection_owner(x11.atoms.xsettings_screen)
        .expect("query the previous XSETTINGS owner");
    watch_root_structure_notify(&x11);

    let first = create_manager_window(&x11);
    set_settings(
        &x11,
        first,
        &test_settings(&[(
            "Net/IconThemeName",
            SettingValue::String("First".to_owned()),
        )]),
    );
    own_selection(&x11, first);
    let mut client = XSettingsClient::attach(&x11);
    assert_eq!(client.owner(), Some(first));

    // The first manager dies: its window is destroyed and the selection is
    // cleared. The StructureNotify watch on the owner reports it.
    x11.conn
        .destroy_window(first)
        .expect("destroy the first manager");
    x11.sync().expect("flush the destroy");
    let event = wait_for_destroy_notify(&x11, first).expect("destroy notification");
    assert!(client.handle_event(&x11, &event).is_none());
    assert_eq!(client.owner(), None);
    assert!(client.settings().is_empty());

    // A second manager starts and announces itself with the ICCCM layout:
    // l[1] is the selection atom and l[2] the new owner, not l[0].
    let second = create_manager_window(&x11);
    set_settings(
        &x11,
        second,
        &test_settings(&[
            (
                "Net/IconThemeName",
                SettingValue::String("Second".to_owned()),
            ),
            ("Gtk/FontName", SettingValue::String("Sans 16".to_owned())),
        ]),
    );
    own_selection(&x11, second);
    send_manager_message(&x11, second);

    let event = wait_for_manager_message(&x11).expect("MANAGER client message");
    let change = client
        .handle_event(&x11, &event)
        .expect("manager restart change");
    assert_eq!(client.owner(), Some(second));
    assert_eq!(change.icon_theme.as_deref(), Some("Second"));
    assert_eq!(change.font.as_deref(), Some("Sans 16"));
    assert_eq!(
        client.settings().string("Net/IconThemeName"),
        Some("Second")
    );

    let _ = x11.conn.destroy_window(second);
    let _ = x11
        .conn
        .set_selection_owner(previous, x11.atoms.xsettings_screen, CURRENT_TIME);
    let _ = x11.flush();
}
