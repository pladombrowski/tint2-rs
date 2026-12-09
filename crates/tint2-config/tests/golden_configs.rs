//! Golden configs: legacy activation, the nordic fixture and bundled themes.

use tint2_config::{Config, parse_str};

#[test]
fn legacy_config_gets_taskbar_and_clock() {
    let mut config = Config::default_tint2();
    parse_str(&mut config, "time1_format = %H:%M\nsystray_padding = 0\n").unwrap();
    config.finalize(1920, 1080);
    assert!(config.panel.items.starts_with('T'));
    assert!(config.panel.items.contains('C'));
    assert!(config.panel.items.contains('S'));
}

#[test]
fn parses_nordic_without_unknown_keys() {
    let text = include_str!("../../../tests/fixtures/nordic.tint2rc");
    let mut config = Config::default_tint2();
    let report = parse_str(&mut config, text).unwrap();
    assert!(report.unknown_keys.is_empty(), "{:?}", report.warnings);
    config.finalize(3440, 1440);
    assert_eq!(config.buttons.len(), 8);
    assert_eq!(config.execps.len(), 4);
    assert_eq!(config.separators.len(), 2);
    assert_eq!(config.panel.items, "PPPPPF:EET:FEPSBECPP");
    assert_eq!(config.execps[3].name, "mb-status");
    assert_eq!(config.execps[3].interval, 60);
    assert_eq!(config.task.maximum_width, 300);
    assert_eq!(config.task.maximum_height, 32);
    assert_eq!(
        config.task.background,
        [1, 3, 1, 3],
        "bare task_background_id = 1 sets normal; task_normal_background_id is silently ignored; active=3, iconified=1, urgent inherits active"
    );
    assert_eq!(
        (config.panel.width, config.panel.height),
        (95, 80),
        "panel_size tokens stay raw after finalize"
    );
    assert_eq!(
        config.panel.resolve_size(3440, 1440, 1.0),
        (3268, 80),
        "95% of (3440 - 0) by 80"
    );
}

#[test]
fn every_bundled_theme_parses() {
    let themes = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../../assets/themes");
    let mut checked = 0;
    for entry in std::fs::read_dir(&themes).expect("read assets/themes") {
        let path = entry.expect("theme dir entry").path();
        let is_theme = path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| name.ends_with("tint2rc"));
        if !is_theme {
            continue;
        }
        let text = std::fs::read_to_string(&path).expect("read theme");
        let mut config = Config::default_tint2();
        let report = parse_str(&mut config, &text).unwrap();
        assert!(
            report.unknown_keys.is_empty(),
            "{}: {:?}",
            path.display(),
            report.warnings
        );
        config.finalize(1920, 1080);
        checked += 1;
    }
    assert_eq!(
        checked, 12,
        "expected all 12 bundled themes, parsed {checked}"
    );
}
