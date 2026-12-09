//! Launcher grid, image and command tests.

use std::fs;
use std::path::Path;

use cairo::{Context, Format, ImageSurface};
use tint2_config::{Asb, Config, LauncherConfig, MouseState};
use tint2_render::{IconImage, IconTheme, TextMetrics};
use tint2_ui::area::{Area, AreaTree, SizeMode};
use tint2_ui::kind::AreaKind;
use tint2_ui::launcher_icon_at;
use tint2_ui::layout::{BorderWidths, LayoutCtx};
use tint2_ui::panel::{assemble_panel_area, layout_panel_with_launcher, panel_placement};
use tint2_ui::{LauncherGeometry, LauncherIcon, LauncherSpec, LauncherWidget};
use tint2_x11::Monitor;

const FIXTURE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../tests/fixtures/configs/launcher.tint2rc"
);
const FIXTURE_ICON: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../tests/fixtures/icons/icon.png"
);

fn fixture_config() -> Config {
    let (mut config, _) = tint2_config::parse_file(Path::new(FIXTURE)).expect("fixture parses");
    config.finalize(800, 600);
    config
}

fn spec(config_path: &str, on_screen: bool) -> LauncherSpec {
    LauncherSpec {
        config_path: config_path.to_owned(),
        source_path: std::path::PathBuf::from(config_path),
        cmd: "touch /tmp/launcher %f".to_owned(),
        cwd: None,
        start_in_terminal: false,
        startup_notification: true,
        icon_name: "application-x-executable".to_owned(),
        tooltip: "Fixture (Test)".to_owned(),
        on_screen,
    }
}

struct Built {
    tree: AreaTree,
    panel: usize,
    launcher: LauncherWidget,
    config: Config,
}

fn build(config: Config, specs: &[LauncherSpec]) -> Built {
    let monitor = Monitor::new(0, 0, 800, 600, true);
    let placement = panel_placement(&config, &monitor, 0);
    let (mut tree, panel, mut objects) = assemble_panel_area(&config, &placement, 1);
    let launcher_id = objects.launcher.expect("L creates a launcher area");
    tree[launcher_id].on_screen = !specs.is_empty();
    tree[launcher_id].on_change_layout = true;

    let mut icons = Vec::with_capacity(specs.len());
    for (index, spec) in specs.iter().enumerate() {
        let mut area = Area::new(format!("LauncherIcon {}", index + 1));
        area.kind = AreaKind::LauncherIcon { index };
        area.size_mode = SizeMode::Fixed;
        area.background = config.launcher.icon_background;
        area.on_screen = spec.on_screen;
        area.on_change_layout = true;
        let id = tree.add_child(launcher_id, area);
        icons.push(LauncherIcon::new(id, spec));
    }
    let mut launcher = LauncherWidget::new(launcher_id, &config.launcher, 1.0, icons);

    let metrics = TextMetrics::new();
    layout_panel_with_launcher(
        &mut tree,
        panel,
        &config,
        1.0,
        &metrics,
        &mut objects,
        None,
        &[],
        None,
        Some(&launcher),
    );
    if let Some(icon) = launcher.icons.first() {
        launcher.icon_size = tree[icon.area_id].width;
    }
    Built {
        tree,
        panel,
        launcher,
        config,
    }
}

fn geometry(built: &Built, index: usize) -> (i32, i32, i32, i32) {
    let area = &built.tree[built.launcher.icons[index].area_id];
    (area.x, area.y, area.width, area.height)
}

#[test]
fn horizontal_grid_matches_c_table_layout() {
    let config = fixture_config();
    let built = build(
        config,
        &[spec("one.desktop", true), spec("two.desktop", true)],
    );
    let launcher_area = &built.tree[built.launcher.area_id];

    assert_eq!(built.launcher.visible_count(), 2);
    assert_eq!(built.launcher.icon_size, 40);
    assert_eq!(
        (
            launcher_area.x,
            launcher_area.y,
            launcher_area.width,
            launcher_area.height
        ),
        (0, 0, 84, 48)
    );
    assert_eq!(geometry(&built, 0), (0, 4, 40, 40));
    assert_eq!(geometry(&built, 1), (44, 4, 40, 40));
}

#[test]
fn vertical_grid_matches_c_table_layout() {
    let mut config = fixture_config();
    config.panel.horizontal = false;
    config.panel.width = 200;
    config.panel.height = 120;
    config.panel.fractional_width = false;
    config.panel.fractional_height = false;
    let built = build(
        config,
        &[
            spec("one.desktop", true),
            spec("two.desktop", true),
            spec("three.desktop", true),
        ],
    );
    let launcher_area = &built.tree[built.launcher.area_id];

    assert_eq!(
        (
            launcher_area.x,
            launcher_area.y,
            launcher_area.width,
            launcher_area.height
        ),
        (0, 0, 120, 84)
    );
    assert_eq!(geometry(&built, 0), (18, 0, 40, 40));
    assert_eq!(geometry(&built, 1), (62, 0, 40, 40));
    assert_eq!(geometry(&built, 2), (18, 44, 40, 40));
}

#[test]
fn launcher_icon_size_caps_the_square_icons() {
    let mut config = fixture_config();
    config.launcher.icon_size = 20;
    let built = build(
        config,
        &[spec("one.desktop", true), spec("two.desktop", true)],
    );
    let launcher_area = &built.tree[built.launcher.area_id];

    assert_eq!(built.launcher.icon_size, 20);
    assert_eq!(
        (launcher_area.width, launcher_area.height),
        (20, 48),
        "two capped icons fit vertically in one column"
    );
    assert_eq!(geometry(&built, 0), (0, 2, 20, 20));
    assert_eq!(geometry(&built, 1), (0, 26, 20, 20));
}

#[test]
fn hidden_icons_do_not_occupy_grid_space() {
    let config = fixture_config();
    let built = build(
        config,
        &[
            spec("broken.desktop", false),
            spec("one.desktop", true),
            spec("two.desktop", true),
        ],
    );
    let launcher_area = &built.tree[built.launcher.area_id];

    assert_eq!(built.launcher.visible_count(), 2);
    assert_eq!(launcher_area.width, 84);
    let hidden = &built.tree[built.launcher.icons[0].area_id];
    assert!(!hidden.on_screen);
    assert_eq!(geometry(&built, 1), (0, 4, 40, 40));
    assert_eq!(geometry(&built, 2), (44, 4, 40, 40));
}

#[test]
fn all_failed_icons_keep_the_launcher_container_visible() {
    let config = fixture_config();
    let built = build(
        config,
        &[spec("one.desktop", false), spec("two.desktop", false)],
    );
    let area = &built.tree[built.launcher.area_id];

    assert_eq!(built.launcher.visible_count(), 0);
    assert!(!built.launcher.has_visible_icons());
    assert!(built.launcher.has_configured_icons());
    assert!(
        area.on_screen,
        "C keeps the launcher container on-screen when entries exist"
    );
    let geometry = built.launcher.geometry(
        area,
        1.0,
        true,
        LayoutCtx::with_backgrounds(true, &built.config.backgrounds).border_widths(area),
    );
    assert_eq!(geometry.size, 0, "no icon occupies the main axis");
}

#[test]
fn missing_icon_falls_back_to_white_square_without_asb() {
    let config = LauncherConfig {
        icon_size: 20,
        icon_asb: Asb::new(50, 0, -40),
        ..LauncherConfig::default()
    };
    let mut icon = LauncherIcon::new(0, &spec("one.desktop", true));
    icon.icon_name = "definitely-not-an-installed-icon".to_owned();
    icon.reload_images(
        None,
        &config,
        20,
        false,
        Asb::new(100, 0, 0),
        Asb::new(100, 0, 0),
    );

    let image = icon.image.as_ref().expect("white square fallback");
    assert_eq!((image.width, image.height), (20, 20));
    assert_eq!(
        image.pixel(0, 0),
        (255, 255, 255, 255),
        "launcher_icon_asb must not dim the fallback square"
    );
    assert_eq!(image.pixel(19, 19), (255, 255, 255, 255));
}

#[test]
fn absolute_icon_paths_load_without_a_theme() {
    let config = LauncherConfig::default();
    let mut icon = LauncherIcon::new(0, &spec("one.desktop", true));
    icon.icon_name = FIXTURE_ICON.to_owned();
    icon.reload_images(
        None,
        &config,
        16,
        false,
        Asb::new(100, 0, 0),
        Asb::new(100, 0, 0),
    );

    assert_eq!(icon.icon_path.as_deref(), Some(Path::new(FIXTURE_ICON)));
    let image = icon.image.as_ref().expect("fixture icon loads");
    assert_eq!((image.width, image.height), (16, 16));
}

#[test]
fn missing_theme_icon_uses_the_default_icon_from_the_theme() {
    let dir = tempfile::tempdir().unwrap();
    let theme_dir = dir.path().join("icons").join("hicolor");
    fs::create_dir_all(theme_dir.join("48x48/apps")).unwrap();
    fs::write(
        theme_dir.join("index.theme"),
        "[Icon Theme]\nName=Hicolor\nDirectories=48x48/apps\n\n\
         [48x48/apps]\nSize=48\nType=Fixed\n",
    )
    .unwrap();
    fs::write(
        theme_dir.join("48x48/apps/application-x-executable.png"),
        fs::read(FIXTURE_ICON).unwrap(),
    )
    .unwrap();
    let theme = IconTheme::load("hicolor", dir.path(), 96).expect("test theme loads");

    let config = LauncherConfig::default();
    let mut icon = LauncherIcon::new(0, &spec("one.desktop", true));
    icon.icon_name = "not-in-the-theme".to_owned();
    icon.reload_images(
        Some(&theme),
        &config,
        16,
        false,
        Asb::new(100, 0, 0),
        Asb::new(100, 0, 0),
    );

    let path = icon.icon_path.as_ref().expect("default icon path");
    assert!(
        path.ends_with("48x48/apps/application-x-executable.png"),
        "unexpected fallback path {path:?}"
    );
}

#[test]
fn icon_asb_and_mouse_variants_follow_c() {
    let config = LauncherConfig {
        icon_asb: Asb::new(50, 0, 0),
        ..LauncherConfig::default()
    };
    let base = IconImage {
        width: 1,
        height: 1,
        pixels: vec![255, 255, 255, 255],
    };
    let mut icon = LauncherIcon::new(0, &spec("one.desktop", true));
    icon.install_base_image(
        base,
        &config,
        true,
        Asb::new(50, 0, 0),
        Asb::new(100, 20, -50),
    );

    let normal = icon.image.as_ref().unwrap();
    assert_eq!(normal.pixel(0, 0), (255, 255, 255, 127));
    let hover = icon
        .image_hover
        .as_ref()
        .expect("mouse_effects creates hover");
    assert_eq!(hover.pixel(0, 0), (255, 255, 255, 63));
    let pressed = icon
        .image_pressed
        .as_ref()
        .expect("mouse_effects creates pressed");
    assert_eq!(pressed.pixel(0, 0).3, 127);
    assert!(pressed.pixel(0, 0).0 < normal.pixel(0, 0).0);

    icon.mouse_state = tint2_config::MouseState::Over;
    assert_eq!(
        icon.current_image(true).unwrap().pixel(0, 0),
        (255, 255, 255, 63)
    );
    icon.mouse_state = tint2_config::MouseState::Down;
    assert_eq!(
        icon.current_image(true).unwrap().pixel(0, 0),
        pressed.pixel(0, 0)
    );

    let mut no_effects = LauncherIcon::new(0, &spec("one.desktop", true));
    no_effects.install_base_image(
        IconImage {
            width: 1,
            height: 1,
            pixels: vec![255, 255, 255, 255],
        },
        &config,
        false,
        Asb::new(50, 0, 0),
        Asb::new(100, 20, -50),
    );
    assert!(no_effects.image_hover.is_none());
    assert!(no_effects.image_pressed.is_none());
}

#[test]
fn click_command_removes_file_placeholders() {
    let mut icon_spec = spec("one.desktop", true);
    icon_spec.cmd = "run %f \"%F\" %U end".to_owned();
    let icon = LauncherIcon::new(0, &icon_spec);
    assert_eq!(icon.click_command(), "run  \"\" %U end");
}

#[test]
fn tooltip_uses_the_parsed_desktop_text_only_when_enabled() {
    let mut icon_spec = spec("one.desktop", true);
    icon_spec.tooltip = "Fixture One (Test App)".to_owned();
    let icon = LauncherIcon::new(0, &icon_spec);

    let enabled = LauncherConfig {
        tooltip: true,
        ..LauncherConfig::default()
    };
    assert_eq!(icon.tooltip_text(&enabled), Some("Fixture One (Test App)"));

    let disabled = LauncherConfig {
        tooltip: false,
        ..LauncherConfig::default()
    };
    assert_eq!(icon.tooltip_text(&disabled), None);
}

#[test]
fn launcher_tooltip_config_can_disable_the_provider_text() {
    let mut config = fixture_config();
    config.launcher.tooltip = false;
    let built = build(config, &[spec("one.desktop", true)]);
    let icon = &built.launcher.icons[0];
    assert_eq!(
        icon.tooltip_text(&built.config.launcher),
        None,
        "launcher_tooltip=0 must expose no tooltip to Task 23"
    );
}

#[test]
fn theme_reload_hides_and_clears_failed_icons_without_changing_count() {
    let config = fixture_config();
    let mut built = build(
        config,
        &[spec("one.desktop", true), spec("two.desktop", true)],
    );
    let mut replacement = spec("two.desktop", true);
    replacement.cmd = "replacement".to_owned();
    replacement.tooltip = "Replacement".to_owned();

    built
        .launcher
        .apply_reload_specs(&[None, Some(replacement.clone())]);
    assert_eq!(built.launcher.icons.len(), 2);
    assert!(!built.launcher.icons[0].on_screen);
    assert!(
        built.launcher.icons[0].cmd.is_empty(),
        "theme reload rebuilds failed entries without a stale command"
    );
    assert!(built.launcher.icons[0].image.is_none());
    assert_eq!(
        built.launcher.icons[0].icon_name,
        tint2_render::DEFAULT_ICON
    );
    assert!(built.launcher.icons[1].on_screen);
    assert_eq!(built.launcher.icons[1].cmd, "replacement");

    built.launcher.apply_reload_specs(&[
        Some(replacement.clone()),
        Some(replacement.clone()),
        Some(replacement),
    ]);
    assert_eq!(
        built.launcher.icons.len(),
        2,
        "theme reload never adds or removes icon areas"
    );
}

#[test]
fn mouse_state_transitions_only_touch_the_target_icon() {
    let config = fixture_config();
    let mut built = build(
        config,
        &[spec("one.desktop", true), spec("two.desktop", true)],
    );
    assert!(built.launcher.set_mouse_state(Some(0), MouseState::Over));
    assert_eq!(built.launcher.icons[0].mouse_state, MouseState::Over);
    assert_eq!(built.launcher.icons[1].mouse_state, MouseState::Normal);
    assert!(!built.launcher.set_mouse_state(Some(0), MouseState::Over));

    assert!(built.launcher.set_mouse_state(Some(1), MouseState::Down));
    assert_eq!(built.launcher.icons[0].mouse_state, MouseState::Normal);
    assert_eq!(built.launcher.icons[1].mouse_state, MouseState::Down);
    assert!(built.launcher.set_mouse_state(None, MouseState::Normal));
    assert_eq!(built.launcher.icons[0].mouse_state, MouseState::Normal);
    assert_eq!(built.launcher.icons[1].mouse_state, MouseState::Normal);
}

#[test]
fn zero_specs_leave_the_launcher_container_hidden() {
    let config = fixture_config();
    let built = build(config, &[]);
    assert!(!built.launcher.has_configured_icons());
    assert_eq!(built.launcher.visible_count(), 0);
    assert!(!built.tree[built.launcher.area_id].on_screen);
}

#[test]
fn hidden_icons_skip_image_decoding() {
    let config = LauncherConfig::default();
    let mut icon = LauncherIcon::new(0, &spec("one.desktop", false));
    icon.reload_images(
        None,
        &config,
        20,
        false,
        Asb::new(100, 0, 0),
        Asb::new(100, 0, 0),
    );
    assert!(icon.image.is_none());
    assert!(icon.image_hover.is_none());
    assert!(icon.image_pressed.is_none());
    assert!(icon.icon_path.is_none());
}

#[test]
fn fractional_scale_compounds_c_expressions_before_truncation() {
    let mut area = Area::new("launcher");
    area.width = 100;
    area.height = 47;
    area.padding_y = 3;
    area.padding_xlr = 2;
    area.padding_x = 3;
    area.on_screen = true;
    let mut tree = AreaTree::default();
    let launcher = tree.add(area);
    let mut icons = Vec::new();
    let mut ids = Vec::new();
    for index in 0..5 {
        let id = tree.add_child(
            launcher,
            Area {
                kind: AreaKind::LauncherIcon { index },
                on_screen: true,
                ..Area::new(format!("icon{index}"))
            },
        );
        ids.push(id);
        icons.push(LauncherIcon::new(
            id,
            &spec(&format!("{index}.desktop"), true),
        ));
    }
    let widget = LauncherWidget::new(launcher, &LauncherConfig::default(), 1.0, icons);
    let borders = BorderWidths::default();
    let geometry = widget.geometry(&tree[launcher], 1.25, true, borders);
    assert_eq!(
        geometry,
        LauncherGeometry {
            icon_size: 39,
            icons_per_column: 1,
            icons_per_row: 5,
            margin: 0,
            size: 215,
        }
    );

    widget.apply_positions(&mut tree, 1.25, true, borders);
    let xs: Vec<i32> = ids.iter().map(|id| tree[*id].x).collect();
    assert_eq!(xs, vec![2, 44, 86, 128, 170]);
    for &id in &ids {
        assert_eq!(tree[id].y, 3);
        assert_eq!((tree[id].width, tree[id].height), (39, 39));
    }
}

#[test]
fn launcher_hit_test_prefers_icons_in_order() {
    let config = fixture_config();
    let built = build(
        config,
        &[spec("one.desktop", true), spec("two.desktop", true)],
    );
    let metrics = TextMetrics::new();
    let widgets = tint2_ui::WidgetCtx {
        scale: 1.0,
        panel_width: built.tree[built.panel].width,
        panel_height: built.tree[built.panel].height,
        panel_shrink: true,
        buttons: &built.config.buttons,
        separators: &built.config.separators,
        metrics: &metrics,
    };
    let ctx = LayoutCtx::with_widgets(true, &built.config.backgrounds, &widgets)
        .with_launcher(Some(&built.launcher));

    assert_eq!(
        launcher_icon_at(&built.tree, &built.launcher, &ctx, 20, 24),
        Some(0)
    );
    assert_eq!(
        launcher_icon_at(&built.tree, &built.launcher, &ctx, 64, 24),
        Some(1)
    );
    assert_eq!(
        launcher_icon_at(&built.tree, &built.launcher, &ctx, 100, 24),
        None
    );
}

#[test]
fn draw_paints_the_current_image_into_the_icon_area() {
    let config = LauncherConfig::default();
    let mut icon = LauncherIcon::new(0, &spec("one.desktop", true));
    icon.install_base_image(
        IconImage {
            width: 2,
            height: 2,
            pixels: [255, 0, 0, 255].repeat(4),
        },
        &config,
        false,
        Asb::new(100, 0, 0),
        Asb::new(100, 0, 0),
    );
    let mut surface = ImageSurface::create(Format::ARgb32, 2, 2).unwrap();
    let cr = Context::new(&surface).unwrap();
    icon.draw(&cr, false);
    drop(cr);
    surface.flush();
    let data = surface.data().unwrap();
    let pixel = u32::from_ne_bytes([data[0], data[1], data[2], data[3]]);
    assert_eq!(pixel & 0x00ff_ffff, 0x00ff_0000);
    assert_eq!(pixel >> 24, 0xff);
}
