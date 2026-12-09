//! Task 26 task-button rendering tests: C `draw_task`, the task layout part
//! of `init_taskbar_panel`/`resize_taskbar`, state colors and icon variants.
//!
//! These tests are X11-free; the pixel/active/iconified checks live in
//! `panel_runtime_x11.rs` and `scripts/smoke-tasks.sh`.

use std::path::Path;
use std::sync::Arc;

use tint2_config::{
    Background, BorderSides, Color, Config, MouseState, Position, TaskState, parse_file,
};
use tint2_render::{IconImage, TextMetrics};
use tint2_ui::area::{Area, AreaId, AreaTree};
use tint2_ui::layout::{LayoutCtx, find_area_under_mouse};
use tint2_ui::{
    PanelObjects, TaskInfo, TaskSpec, TaskbarState, VisibilityCtx, new_taskbar_state,
    panel_task_icon_size,
};
use tint2_x11::{IconRecord, best_icon};

const FIXTURE: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../tests/fixtures/configs/tasks.tint2rc"
);

fn fixture_config() -> Config {
    let (mut config, report) = parse_file(Path::new(FIXTURE)).expect("tasks fixture parses");
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    config.finalize(1280, 800);
    config
}

fn monitor() -> tint2_x11::Monitor {
    tint2_x11::Monitor::new(0, 0, 1280, 800, true)
}

fn icon(color: [u8; 4]) -> Arc<IconImage> {
    let mut pixels = Vec::with_capacity(4 * 4 * 4);
    for _ in 0..16 {
        pixels.extend_from_slice(&color);
    }
    Arc::new(IconImage {
        width: 4,
        height: 4,
        pixels,
    })
}

struct Harness {
    config: Config,
    tree: AreaTree,
    panel: AreaId,
    objects: PanelObjects,
    state: TaskbarState,
    metrics: TextMetrics,
}

impl Harness {
    fn new(config: Config, specs: &[TaskSpec]) -> Self {
        Self::with_orientation(config, specs, true, 1.0)
    }

    fn with_orientation(config: Config, specs: &[TaskSpec], horizontal: bool, scale: f64) -> Self {
        let placement = tint2_ui::panel_placement(&config, &monitor(), 0);
        let (mut tree, panel, mut objects) = tint2_ui::assemble_panel_area(&config, &placement, 1);
        let pairs: Vec<(AreaId, Option<AreaId>)> =
            objects.taskbars.iter().map(|&area| (area, None)).collect();
        let cross = if horizontal {
            placement.height
        } else {
            placement.width
        };
        let mut state = new_taskbar_state(
            &config,
            horizontal,
            scale,
            monitor().width,
            monitor().height,
            cross,
            0,
            1,
            &pairs,
            &["1".to_owned()],
        );
        state.sync_tasks(&mut tree, &config, &[specs.to_vec()]);
        state.update_visibility(&VisibilityCtx::test());
        state.apply_visibility(&mut tree);
        let metrics = TextMetrics::new();
        tint2_ui::layout_panel_with_taskbars(
            &mut tree,
            panel,
            &config,
            scale,
            &metrics,
            &mut objects,
            None,
            &[],
            None,
            None,
            Some(&state),
        );
        state.refresh_text_widths(&tree);
        state.refresh_views(&tree, &config, &metrics);
        Self {
            config,
            tree,
            panel,
            objects,
            state,
            metrics,
        }
    }

    fn views(&self) -> Vec<(&tint2_ui::TaskView, &tint2_ui::area::Area)> {
        self.state.taskbars[0]
            .tasks
            .iter()
            .filter_map(|id| {
                let area = *self.state.task_areas.get(id)?;
                self.state
                    .view_for_area(area)
                    .map(|view| (view, &self.tree[area]))
            })
            .collect()
    }

    fn area_for_title(&self, title: &str) -> AreaId {
        self.state.taskbars[0]
            .tasks
            .iter()
            .find_map(|id| {
                let info = self.state.tasks.get(id)?;
                if info.title == title {
                    self.state.task_areas.get(id).copied()
                } else {
                    None
                }
            })
            .expect("task area")
    }

    fn set_specs(&mut self, specs: &[TaskSpec]) {
        self.state
            .sync_tasks(&mut self.tree, &self.config, &[specs.to_vec()]);
        self.state.update_visibility(&VisibilityCtx::test());
        self.state.apply_visibility(&mut self.tree);
        self.relayout();
    }

    fn relayout(&mut self) {
        tint2_ui::layout_panel_with_taskbars(
            &mut self.tree,
            self.panel,
            &self.config,
            1.0,
            &self.metrics,
            &mut self.objects,
            None,
            &[],
            None,
            None,
            Some(&self.state),
        );
        self.state.refresh_text_widths(&self.tree);
        self.state
            .refresh_views(&self.tree, &self.config, &self.metrics);
    }
}

fn spec(window: u32, title: &str, state: TaskState) -> TaskSpec {
    TaskSpec {
        window,
        title: title.to_owned(),
        application: "app".to_owned(),
        desktop: 0,
        monitor: 0,
        state,
        urgent_tick: 0,
        rect: tint2_core::geometry::Rect::default(),
        last_activation: None,
        icon: None,
        icon_sizes: Vec::new(),
        mean_color: tint2_config::Color::TRANSPARENT,
    }
}

#[test]
fn fixture_finalize_inherits_task_styles() {
    let config = fixture_config();
    assert!(config.task.text && config.task.icon && config.task.centered);
    assert_eq!(config.task.background, [1, 2, 1, 2]);
    assert_eq!(
        config.task.icon_asb[TaskState::Normal as usize].brightness,
        0
    );
    assert_eq!(
        config.task.icon_asb[TaskState::Active as usize].brightness,
        10
    );
    assert_eq!(
        config.task.icon_asb[TaskState::Iconified as usize].brightness,
        0
    );
    assert_eq!(
        config.task.icon_asb[TaskState::Urgent as usize].brightness,
        10
    );
    assert_eq!(
        config.task.font_color[TaskState::Active as usize].rgb,
        tint2_config::Color::parse_rgb("#ffcc00").rgb
    );
    assert_eq!(
        config.task.font_color[TaskState::Iconified as usize].rgb,
        tint2_config::Color::parse_rgb("#888888").rgb
    );
    assert_eq!(
        config.task.font_color[TaskState::Urgent as usize].rgb,
        config.task.font_color[TaskState::Active as usize].rgb
    );
}

#[test]
fn icon_and_text_layout_matches_init_taskbar_panel() {
    let config = fixture_config();
    let mut first = spec(1, "Short", TaskState::Normal);
    first.icon = Some(icon([200, 30, 20, 255]));
    let h = Harness::new(config, &[first, spec(2, "Second", TaskState::Normal)]);

    // C replaces `task_maximum_size` height with the monitor height for
    // horizontal panels, so icon_size = min(300, 800, min(300, 42)) -
    // 2*4 - 0 = 34 (the normal task background has no border in the fixture).
    assert_eq!(h.state.task_icon_size, 34);
    assert_eq!(h.views()[0].0.text_layout_height, 34);
    assert_eq!(h.state.task_text_x, 6 + 34 + 6);
    assert_eq!(h.state.taskbars[0].text_width, 300 - 46 - 6);

    let (view, area) = h.views()[0];
    assert_eq!(area.width, 300);
    assert_eq!(view.icon_size, 34);
    assert_eq!(view.text_x, 46);
    assert!(view.text_width > 0 && view.text_width <= view.text_limit);
    assert_eq!(view.text_y, (area.height - view.text_height) / 2);
    // C centers the icon together with the measured text width.
    assert_eq!(
        view.icon_x,
        (area.width - view.text_width - view.icon_size) / 2
    );
    assert_eq!(view.icon_y, (area.height - view.icon_size) / 2);
    // The text starts after the icon, so the two never overlap.
    // Center alignment puts the glyphs at text_x + (limit - width)/2.
    assert!(view.text_x + (view.text_limit - view.text_width) / 2 >= view.icon_x + view.icon_size);
}

#[test]
fn no_icon_moves_text_to_the_left_padding() {
    let mut config = fixture_config();
    config.task.icon = false;
    let h = Harness::new(config, &[spec(1, "Short", TaskState::Normal)]);
    assert_eq!(h.state.task_icon_size, 0);
    assert_eq!(h.state.task_text_x, 6);
    let (view, area) = h.views()[0];
    assert!(!view.show_icon);
    assert_eq!(view.icon_size, 0);
    assert_eq!(view.text_x, 6);
    assert_eq!(view.text_y, (area.height - view.text_height) / 2);
}

#[test]
fn no_text_centers_the_icon_and_keeps_a_zero_text_box() {
    let mut config = fixture_config();
    config.task.text = false;
    let mut with_icon = spec(1, "Hidden title", TaskState::Normal);
    with_icon.icon = Some(icon([10, 20, 30, 255]));
    let h = Harness::new(config, &[with_icon]);
    let (view, area) = h.views()[0];
    assert!(!view.show_text);
    assert_eq!(view.text_width, 0);
    assert_eq!(view.text_height, 0);
    assert_eq!(view.icon_x, (area.width - view.icon_size) / 2);
}

#[test]
fn left_aligned_task_keeps_the_icon_at_the_normal_padding() {
    let mut config = fixture_config();
    config.task.centered = false;
    let mut with_icon = spec(1, "Left", TaskState::Normal);
    with_icon.icon = Some(icon([10, 20, 30, 255]));
    let h = Harness::new(config, &[with_icon]);
    let (view, _) = h.views()[0];
    assert!(!view.centered);
    assert_eq!(view.icon_x, 6);
    assert_eq!(view.text_x, 46);
}

#[test]
fn long_title_is_ellipsized_to_the_taskbar_text_width() {
    let config = fixture_config();
    let long = "A very long task title that cannot possibly fit in a 300 pixel \
                task button and must be ellipsized at the end";
    let h = Harness::new(config, &[spec(1, long, TaskState::Normal)]);
    let (view, area) = h.views()[0];
    assert!(view.text_width <= view.text_limit);
    assert_eq!(view.text_width, view.text_limit);
    assert!(view.text_height > 0);
    assert!(view.text_width < area.width);
    // Centered text plus icon stays inside the button.
    assert!(view.text_x + view.text_width <= area.width);
}

#[test]
fn state_backgrounds_and_fonts_follow_the_config() {
    let config = fixture_config();
    let h = Harness::new(
        config,
        &[
            spec(1, "Normal", TaskState::Normal),
            spec(2, "Active", TaskState::Active),
            spec(3, "Iconified", TaskState::Iconified),
            spec(4, "Urgent", TaskState::Urgent),
        ],
    );
    let states: Vec<_> = h
        .views()
        .into_iter()
        .map(|(view, area)| {
            (
                view.state,
                view.background_index(),
                area.background,
                view.current_font_color(),
            )
        })
        .collect();
    assert_eq!(states[0].1, 1);
    assert_eq!(states[1].1, 2);
    assert_eq!(states[2].1, 1);
    assert_eq!(states[3].1, 2);
    for (_, _, area_background, _) in &states {
        // apply_visibility copies the state background into the area.
        assert!(*area_background <= 2);
    }
    assert_eq!(
        states[0].3,
        tint2_config::Color::parse_spec("#ffffff", Some("100"))
    );
    assert_eq!(
        states[1].3,
        tint2_config::Color::parse_spec("#ffcc00", Some("100"))
    );
    assert_eq!(
        states[2].3,
        tint2_config::Color::parse_spec("#888888", Some("100"))
    );
    assert_eq!(states[3].3, states[1].3);
}

#[test]
fn icon_asb_variants_and_mean_color_tint_are_cached() {
    let mut config = fixture_config();
    config.panel.mouse_over_asb = tint2_config::Asb::new(100, 0, 20);
    config.panel.mouse_pressed_asb = tint2_config::Asb::new(100, 0, -30);
    config.task.icon_asb[TaskState::Active as usize] = tint2_config::Asb::new(100, 0, 10);
    let mut active = spec(1, "Active", TaskState::Active);
    active.icon = Some(icon([100, 100, 100, 255]));
    active.mean_color = Color {
        rgb: [100.0 / 255.0; 3],
        alpha: 1.0,
    };
    let mut h = Harness::new(config, &[active]);
    let area = h.area_for_title("Active");
    let base = h
        .state
        .view_for_area(area)
        .unwrap()
        .current_image()
        .unwrap()
        .pixel(0, 0);
    assert!(base.0 > 100, "active ASB must brighten the icon: {base:?}");
    assert_eq!(
        h.state.view_for_area(area).unwrap().current_content_color(),
        tint2_config::Color {
            rgb: [100.0 / 255.0; 3],
            alpha: 1.0,
        }
    );

    assert!(h.state.set_task_mouse(Some(area), false));
    let view = h.state.view_for_area(area).unwrap();
    assert_eq!(view.mouse_state, MouseState::Over);
    let hover = view.current_image().unwrap().pixel(0, 0);
    assert!(
        hover.0 > base.0,
        "hover ASB must brighten further: {base:?} -> {hover:?}"
    );
    assert!(view.current_content_color().rgb[0] > 100.0 / 255.0);

    assert!(h.state.set_task_mouse(Some(area), true));
    let view = h.state.view_for_area(area).unwrap();
    assert_eq!(view.mouse_state, MouseState::Down);
    let pressed = view.current_image().unwrap().pixel(0, 0);
    assert!(
        pressed.0 < base.0,
        "pressed ASB must darken: {base:?} -> {pressed:?}"
    );
    assert!(view.current_content_color().rgb[0] < 100.0 / 255.0);

    assert!(h.state.set_task_mouse(None, false));
    assert_eq!(
        h.state.view_for_area(area).unwrap().mouse_state,
        MouseState::Normal
    );
    h.relayout();
    // The view cache survives a relayout.
    assert!(h.state.view_for_area(area).is_some());
}

#[test]
fn missing_icon_uses_the_embedded_default_and_malformed_is_ignored() {
    let config = fixture_config();
    let h = Harness::new(config, &[spec(1, "No icon", TaskState::Normal)]);
    let area = h.area_for_title("No icon");
    let view = h.state.view_for_area(area).unwrap();
    assert_eq!((view.icon_source.width, view.icon_source.height), (48, 48));
    assert_eq!(view.icon_size, 34);
    assert_eq!(
        view.images[TaskState::Normal as usize]
            .as_ref()
            .map(|image| (image.width, image.height)),
        Some((34, 34))
    );

    // Malformed `_NET_WM_ICON` records are already rejected by the X11
    // reader; an empty size list therefore reaches the widget as no icon.
    let mut broken = spec(2, "Broken", TaskState::Normal);
    broken.icon_sizes = vec![(0, 0)];
    let h = Harness::new(fixture_config(), &[broken]);
    let view = h.state.view_for_area(h.area_for_title("Broken")).unwrap();
    assert_eq!(view.icon_source.width, 48);
}

#[test]
fn mouse_effects_off_keeps_the_normal_colors() {
    let mut config = fixture_config();
    config.panel.mouse_effects = false;
    let mut normal = spec(1, "Normal", TaskState::Normal);
    normal.icon = Some(icon([80, 80, 80, 255]));
    let mut h = Harness::new(config, &[normal]);
    let area = h.area_for_title("Normal");
    h.state.set_task_mouse(Some(area), true);
    let view = h.state.view_for_area(area).unwrap();
    assert_eq!(view.mouse_state, MouseState::Normal);
    assert!(view.images_hover[0].is_none());
    assert!(view.images_press[0].is_none());
}

#[test]
fn tooltip_and_app_metadata_are_kept_per_instance() {
    let config = fixture_config();
    let h = Harness::new(config, &[spec(1, "Visible title", TaskState::Normal)]);
    let (view, _) = h.views()[0];
    assert_eq!(view.title, "Visible title");
    assert_eq!(view.application, "app");
    assert_eq!(view.window, 1);
    let info = TaskInfo {
        title: "Visible title".to_owned(),
        ..TaskInfo::default()
    };
    assert_eq!(info.title, view.title);
}

fn vertical_config(scaled: bool) -> Config {
    let mut config = fixture_config();
    config.panel.items = "T".to_owned();
    config.panel.horizontal = false;
    config.panel.position = Position::TOP | Position::LEFT;
    // Vertical `panel_size` transposes: token 1 is the long dimension.
    config.panel.width = if scaled { 300 } else { 200 };
    config.panel.height = if scaled { 63 } else { 42 };
    config.panel.fractional_width = false;
    config.panel.fractional_height = false;
    config.panel.padding_xlr = 0;
    config.panel.padding_y = 0;
    config.panel.background = 1;
    config.taskbar.padding_xlr = 0;
    config.taskbar.padding_y = 0;
    config.taskbar.padding_x = 4;
    config.task.icon = false;
    config.task.maximum_height = 200;
    config.task.padding_y = 4;
    config.task.padding_xlr = 6;
    config.task.centered = true;
    // Dedicated normal task background with only top/bottom borders so the
    // text starts at padding_xlr and the height loses 2 px of border.
    let background = Background {
        fill: Color::parse_rgb("#101010"),
        border: Color::parse_rgb("#555555"),
        border_width: 1,
        border_mask: BorderSides::TOP | BorderSides::BOTTOM,
        ..Background::default()
    };
    let id = config.backgrounds.len();
    config.backgrounds.push(background);
    config.task.background = [id; TaskState::COUNT];
    config
}

#[test]
#[ignore = "environment-dependent font/Imlib2 metrics; run on the reference desktop"]
fn vertical_task_text_uses_the_task_area_height_not_the_thickness() {
    let long = "A very long vertical title that should wrap into many lines and \
                fill the task height completely";
    let h = Harness::with_orientation(
        vertical_config(false),
        &[spec(1, long, TaskState::Normal)],
        false,
        1.0,
    );
    let (view, area) = h.views()[0];
    assert_eq!((area.width, area.height), (42, 200));
    assert_eq!(view.text_x, 6);
    assert_eq!(view.text_layout_height, 190);
    assert_eq!(view.text_y, (area.height - view.text_height) / 2);
    // The long title wraps and fills the 190 px box.
    assert_eq!(view.text_height, 190);
    assert!(view.text_width <= view.text_limit);
    assert_eq!(view.text_limit, 30);
}

#[test]
fn vertical_task_text_scales_with_the_task_area() {
    let long = "A very long vertical title that should wrap into many lines and \
                fill the task height completely";
    let h = Harness::with_orientation(
        vertical_config(true),
        &[spec(1, long, TaskState::Normal)],
        false,
        1.5,
    );
    let (view, area) = h.views()[0];
    assert_eq!((area.width, area.height), (63, 300));
    assert_eq!(view.text_x, 9);
    assert_eq!(view.text_layout_height, 286);
    assert_eq!(view.text_y, (area.height - view.text_height) / 2);
    assert_eq!(view.text_limit, 45);
}

#[test]
fn non_centered_icon_uses_the_current_state_background_border() {
    let mut config = fixture_config();
    config.task.centered = false;
    let mut active = spec(1, "Active", TaskState::Active);
    active.icon = Some(icon([10, 20, 30, 255]));
    let h = Harness::new(config, &[active]);
    let (view, _) = h.views()[0];
    assert_eq!(view.state, TaskState::Active);
    assert!(!view.centered);
    // Active background id 2 has a 1 px left border; normal has none.
    assert_eq!(view.icon_x, 1 + 6);
}

#[test]
fn vertical_text_width_truncates_the_whole_expression_once() {
    let mut config = fixture_config();
    config.panel.horizontal = false;
    config.finalize(1280, 800);
    let mut state =
        TaskbarState::test_with_desktops(1, tint2_config::TaskbarMode::SingleDesktop, 0);
    state.horizontal = false;
    state.scale = 1.25;
    state.task_text_x = 15;
    state.task_text_posx = 15.0;
    state.task_border_right = 1;
    state.task_padding_xlr = 1;
    let mut tree = AreaTree::default();
    let mut taskbar = Area::new("Taskbar");
    taskbar.kind = tint2_ui::kind::AreaKind::Taskbar { desktop: 0 };
    taskbar.on_screen = true;
    taskbar.width = 105;
    taskbar.padding_y = 1;
    let id = tree.add(taskbar);
    state.taskbars[0].area = id;
    state.taskbars[0].on_screen = true;
    state.refresh_text_widths(&tree);
    // C: 105 - 2*1*1.25 - 15 - 1 - 1*1.25 = 85.25 -> 85. The old
    // per-term truncation produced 86.
    assert_eq!(state.taskbars[0].text_width, 85);
    let _ = config;
}

#[test]
fn horizontal_text_width_truncates_the_whole_expression_once() {
    let mut state =
        TaskbarState::test_with_desktops(1, tint2_config::TaskbarMode::SingleDesktop, 0);
    state.scale = 0.96;
    state.task_text_x = 1;
    state.task_text_posx = 1.0;
    state.task_border_right = 0;
    state.task_padding_xlr = 2;
    let mut tree = AreaTree::default();
    let mut taskbar = Area::new("Taskbar");
    taskbar.kind = tint2_ui::kind::AreaKind::Taskbar { desktop: 0 };
    taskbar.on_screen = true;
    taskbar.width = 300;
    let id = tree.add(taskbar);
    let mut task = Area::new("Task");
    task.kind = tint2_ui::kind::AreaKind::Task { handle: 1 };
    task.on_screen = true;
    task.width = 200;
    tree.add_child(id, task);
    state.taskbars[0].area = id;
    state.taskbars[0].on_screen = true;
    state.refresh_text_widths(&tree);
    // 200 - 1 - 0 - 2*0.96 = 197.08 -> 197. Per-term truncation gave 198.
    assert_eq!(state.taskbars[0].text_width, 197);

    // The no-task fallback subtracts the same fields from maximum_width.
    tree[id].children.clear();
    state.task_max_width = 220;
    state.refresh_text_widths(&tree);
    assert_eq!(state.taskbars[0].text_width, 217);
}

#[test]
fn vertical_icon_size_truncates_the_template_height_first() {
    let mut config = fixture_config();
    config.panel.horizontal = false;
    config.panel.width = 200;
    config.panel.height = 100;
    config.panel.fractional_width = false;
    config.panel.fractional_height = false;
    config.panel.padding_xlr = 0;
    config.panel.padding_y = 0;
    config.panel.background = 1;
    config.taskbar.padding_xlr = 0;
    config.taskbar.padding_y = 0;
    config.taskbar.padding_x = 0;
    config.task.icon = true;
    config.task.maximum_height = 33;
    config.task.padding_y = 5;
    config.task.padding_xlr = 0;
    config.task.padding_x = 0;
    config.task.background = [1; TaskState::COUNT];
    assert_eq!(
        panel_task_icon_size(&config, false, 0.96, 1280, 800, 100),
        21
    );
    let h = Harness::with_orientation(config, &[spec(1, "Short", TaskState::Normal)], false, 0.96);
    let (view, _) = h.views()[0];
    assert_eq!(view.icon_size, 21);
    assert_eq!(view.text_x, 21);
}

#[test]
#[ignore = "environment-dependent font/Imlib2 metrics; run on the reference desktop"]
fn panel_task_template_cross_truncates_both_paddings_once() {
    let mut config = fixture_config();
    config.panel.height = 41;
    config.panel.fractional_height = false;
    config.panel.padding_y = 2;
    config.panel.background = 1;
    config.taskbar.padding_y = 2;
    config.taskbar.background = [0; tint2_config::TaskbarState::COUNT];
    let h = Harness::with_orientation(config, &[spec(1, "Short", TaskState::Normal)], true, 0.96);
    let (view, area) = h.views()[0];
    // 41 - 2*2*0.96 = 37.24 -> 37; 37 - 2*2*0.96 = 33.16 -> 33.
    assert_eq!(area.height, 33);
    assert_eq!(h.state.task_template_cross_size, 33);
    assert_eq!(view.text_y, 7);
}

#[test]
fn full_width_hit_test_reaches_a_task_inside_the_panel_cross_padding() {
    let mut config = fixture_config();
    config.panel.height = 50;
    config.panel.padding_y = 4;
    let h = Harness::new(config, &[spec(1, "Short", TaskState::Normal)]);
    let area = h.area_for_title("Short");
    let ctx = LayoutCtx::with_backgrounds(true, &h.config.backgrounds);
    let x = h.tree[area].x + h.tree[area].width / 2;
    // Above the task area but inside the panel/taskbar cross extent.
    let found = find_area_under_mouse(&h.tree, h.panel, x, 1, &ctx);
    assert_eq!(found, area);
}

#[test]
fn task_view_debug_does_not_dump_icon_pixels() {
    let mut with_icon = spec(1, "Debug", TaskState::Normal);
    with_icon.icon = Some(icon([1, 2, 3, 255]));
    let h = Harness::new(fixture_config(), &[with_icon]);
    let area = h.area_for_title("Debug");
    let debug = format!("{:?}", h.state.view_for_area(area).unwrap());
    assert!(debug.contains("TaskView"));
    assert!(debug.contains("icon_source"));
    assert!(!debug.contains("pixels"));
    assert!(debug.len() < 2000);
}

#[test]
fn panel_icon_size_selects_the_exact_multi_size_record() {
    let mut config = fixture_config();
    config.task.padding_y = 5;
    let size = panel_task_icon_size(&config, true, 1.0, 1280, 800, 42);
    assert_eq!(size, 32);
    let records = [32u32, 48, 96]
        .into_iter()
        .map(|width| IconRecord {
            width,
            height: width,
            pixels: Vec::new(),
        })
        .collect::<Vec<_>>();
    assert_eq!(best_icon(&records, size as u32).expect("record").width, 32);
}

#[test]
#[ignore = "environment-dependent font/Imlib2 metrics; run on the reference desktop"]
fn icon_variants_are_skipped_without_an_icon_and_invalidate_on_change() {
    let mut config = fixture_config();
    config.task.icon = false;
    let mut with_icon = spec(1, "No icon variant", TaskState::Normal);
    with_icon.icon = Some(icon([10, 20, 30, 255]));
    with_icon.mean_color = Color {
        rgb: [10.0 / 255.0, 20.0 / 255.0, 30.0 / 255.0],
        alpha: 1.0,
    };
    let tint = with_icon.mean_color;
    let mut h = Harness::new(config, &[with_icon]);
    let area = h.area_for_title("No icon variant");
    {
        let view = h.state.view_for_area(area).unwrap();
        assert!(view.images.iter().all(Option::is_none));
        assert!(view.images_hover.iter().all(Option::is_none));
        assert!(view.images_press.iter().all(Option::is_none));
        // The tint color is still available from the model.
        assert_eq!(view.current_content_color(), tint);
    }

    // Re-enable icons; a changed icon Arc must invalidate the cached images.
    h.config.task.icon = true;
    let mut first = spec(1, "No icon variant", TaskState::Normal);
    first.icon = Some(icon([250, 0, 0, 255]));
    first.mean_color = Color {
        rgb: [250.0 / 255.0, 0.0, 0.0],
        alpha: 1.0,
    };
    h.set_specs(&[first.clone()]);
    let red = h
        .state
        .view_for_area(area)
        .unwrap()
        .current_image()
        .unwrap()
        .pixel(0, 0);
    // The harness never laid the task out, so the icon size is the 1x1
    // sentinel; C's forced-alpha Imlib2 downscale of a 4x4 opaque source to
    // 1x1 yields alpha 195.
    assert_eq!(red, (250, 0, 0, 195));
    assert_eq!(
        h.state.view_for_area(area).unwrap().current_content_color(),
        first.mean_color
    );

    let mut second = first;
    second.icon = Some(icon([0, 250, 0, 255]));
    second.mean_color = Color {
        rgb: [0.0, 250.0 / 255.0, 0.0],
        alpha: 1.0,
    };
    h.set_specs(&[second.clone()]);
    let green = h
        .state
        .view_for_area(area)
        .unwrap()
        .current_image()
        .unwrap()
        .pixel(0, 0);
    assert_eq!(green, (0, 250, 0, 195));

    // Reusing the area for another window clears the hover state.
    assert!(h.state.set_task_mouse(Some(area), false));
    let mut third = second;
    third.window = 2;
    third.title = "Reused".to_owned();
    h.set_specs(&[third]);
    assert_eq!(
        h.state.view_for_area(area).unwrap().mouse_state,
        MouseState::Normal
    );
}

#[test]
fn task_background_radius_is_clamped_to_half_the_template_height() {
    let mut config = fixture_config();
    config.backgrounds[1].radius = 100;
    let h = Harness::new(config, &[spec(1, "Radius", TaskState::Normal)]);
    let view = h.state.view_for_area(h.area_for_title("Radius")).unwrap();
    assert_eq!(h.state.task_text_area_height, 42);
    assert_eq!(view.background_radius, 21);
}
