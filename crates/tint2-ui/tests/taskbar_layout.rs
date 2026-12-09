//! Task 25 taskbar layout tests, ported from `taskbar.c`, `taskbarname.c`,
//! `task.c` and `panel.c`.

use std::path::Path;
use std::time::{Duration, Instant};

use tint2_config::{
    Alignment as ConfigAlignment, Config, TaskState, TaskbarMode, TaskbarSort, parse_file,
};
use tint2_core::geometry::Rect;
use tint2_render::TextMetrics;
use tint2_ui::area::{Alignment, Area, AreaId, AreaTree, SizeMode};
use tint2_ui::kind::AreaKind;
use tint2_ui::layout::{LayoutCtx, WidgetCtx, compute_desired_size, relayout_with_constraint};
use tint2_ui::{
    TaskGeometry, TaskId, TaskInfo, TaskSpec, TaskbarState, VisibilityCtx, distribute_sizes,
    sort_all, sort_taskbar, sort_taskbar_for_win, update_visibility,
};

fn info(title: &str, application: &str) -> TaskInfo {
    TaskInfo {
        title: title.to_owned(),
        application: application.to_owned(),
        ..TaskInfo::default()
    }
}

fn ids(state: &TaskbarState, desktop: usize) -> Vec<TaskId> {
    state.taskbars[desktop].tasks.clone()
}

#[test]
fn single_desktop_hides_non_current_taskbars() {
    let mut state = TaskbarState::test_with_desktops(3, TaskbarMode::SingleDesktop, 1);
    update_visibility(&mut state, &VisibilityCtx::test());
    assert!(!state.taskbars[0].on_screen);
    assert!(state.taskbars[1].on_screen);
    assert!(!state.taskbars[2].on_screen);
}

#[test]
fn multi_desktop_hide_if_empty_hides_only_empty_taskbars() {
    let mut state = TaskbarState::test_with_desktops(2, TaskbarMode::MultiDesktop, 0);
    state.taskbars[0].tasks = vec![TaskId(0)];
    state.taskbars[1].tasks = vec![];
    let mut ctx = VisibilityCtx::test();
    ctx.hide_if_empty = true;
    update_visibility(&mut state, &ctx);
    assert!(state.taskbars[0].on_screen);
    assert!(!state.taskbars[1].on_screen);

    // The current desktop taskbar stays visible even when empty.
    state.taskbars[0].tasks.clear();
    update_visibility(&mut state, &ctx);
    assert!(state.taskbars[0].on_screen);
    assert!(!state.taskbars[1].on_screen);
}

#[test]
fn distribute_size_matches_c_alignment_and_slack_rules() {
    // LEFT: 300 total - 4 padding - 0 fixed = 296 across 3 tasks => 98 each,
    // slack 2 stays unused at the end.
    let r = distribute_sizes(&[0, 0], &[2, 1], 300, 4, 100, Alignment::Left);
    assert_eq!(r.widths, vec![98, 98, 98]);
    assert_eq!(r.taskbar_widths, vec![196, 98]);
    assert_eq!(r.slack, 2);
    assert_eq!(r.alignments, vec![Alignment::Left, Alignment::Left]);

    // RIGHT adds the whole slack to the first taskbar container, never to a
    // task width. Fixed reserves are subtracted first.
    let r = distribute_sizes(&[10, 5], &[2, 1], 300, 4, 0, Alignment::Right);
    assert_eq!(r.widths, vec![93, 93, 93]);
    assert_eq!(r.taskbar_widths, vec![198, 98]); // 10 + 2*93 + 2 slack
    assert_eq!(r.slack, 2);

    // CENTER adds the same half to the first and last containers; an odd
    // slack pixel is left unused.
    let r = distribute_sizes(&[0, 0], &[2, 1], 300, 4, 0, Alignment::Center);
    assert_eq!(r.widths, vec![98, 98, 98]);
    assert_eq!(r.taskbar_widths, vec![197, 99]);
    assert_eq!(r.slack, 2);
    assert_eq!(r.alignments, vec![Alignment::Right, Alignment::Left]);

    // Odd slack: half = 0, so both containers keep the base widths and one
    // pixel is unused.
    let r = distribute_sizes(&[0, 0], &[3, 2], 300, 4, 0, Alignment::Center);
    assert_eq!(r.widths, vec![59; 5]);
    assert_eq!(r.taskbar_widths, vec![177, 118]);
    assert_eq!(r.slack, 1);
    assert_eq!(r.taskbar_widths.iter().sum::<i32>(), 295);

    // A single visible taskbar receives both halves and is centered.
    let r = distribute_sizes(&[0], &[3], 300, 4, 0, Alignment::Center);
    assert_eq!(r.widths, vec![98; 3]);
    assert_eq!(r.taskbar_widths, vec![296]);
    assert_eq!(r.alignments, vec![Alignment::Center]);

    // Even an odd single-taskbar slack keeps only the two halves.
    let r = distribute_sizes(&[0], &[5], 300, 4, 0, Alignment::Center);
    assert_eq!(r.widths, vec![59; 5]);
    assert_eq!(r.taskbar_widths, vec![295]);
    assert_eq!(r.alignments, vec![Alignment::Center]);
    assert_eq!(r.slack, 1);

    // Zero tasks: the first visible taskbar gets all remaining space.
    let r = distribute_sizes(&[10, 10], &[0, 0], 300, 4, 0, Alignment::Left);
    assert!(r.widths.is_empty());
    assert_eq!(r.taskbar_widths, vec![286, 10]);
    assert_eq!(r.slack, 276);

    // C caps only when alignment != LEFT.
    let r = distribute_sizes(&[10, 10], &[5, 1], 2000, 4, 300, Alignment::Left);
    assert_eq!(r.widths, vec![329; 6]);
    assert_eq!(r.taskbar_widths, vec![1655, 329 + 10]);
    assert_eq!(r.slack, 2);

    // RIGHT caps before slack; slack goes to the first taskbar container.
    let r = distribute_sizes(&[10, 10], &[5, 1], 2000, 4, 300, Alignment::Right);
    assert_eq!(r.widths, vec![300; 6]);
    assert_eq!(r.taskbar_widths, vec![1686, 310]);
    assert_eq!(r.slack, 176);
}

fn layout_center_distribute(
    panel_width: i32,
    task_counts: &[usize],
) -> (AreaTree, Vec<AreaId>, Vec<(i32, Alignment)>) {
    let mut config = Config::default_tint2();
    config.panel.items = "T".to_owned();
    config.panel.items_set = true;
    config.panel.width = panel_width;
    config.panel.height = 40;
    config.panel.fractional_width = false;
    config.panel.fractional_height = false;
    config.panel.padding_xlr = 0;
    config.panel.padding_y = 0;
    config.panel.padding_x = 0;
    config.panel.horizontal = true;
    config.taskbar.mode = TaskbarMode::MultiDesktop;
    config.taskbar.distribute_size = true;
    config.taskbar.alignment = ConfigAlignment::Center;
    config.taskbar.padding_xlr = 0;
    config.taskbar.padding_y = 0;
    config.taskbar.padding_x = 0;
    config.taskbar.name.enabled = false;

    let placement = tint2_ui::panel_placement(&config, &monitor(800, 300), 0);
    let (mut tree, panel, objects) =
        tint2_ui::assemble_panel_area(&config, &placement, task_counts.len());
    let pairs: Vec<(AreaId, Option<AreaId>)> =
        objects.taskbars.iter().map(|&area| (area, None)).collect();
    let mut state = tint2_ui::new_taskbar_state(
        &config,
        true,
        1.0,
        800,
        300,
        40,
        0,
        1,
        &pairs,
        &(0..task_counts.len())
            .map(|index| (index + 1).to_string())
            .collect::<Vec<_>>(),
    );
    let specs: Vec<Vec<TaskSpec>> = task_counts
        .iter()
        .enumerate()
        .map(|(desktop, &count)| {
            (0..count)
                .map(|task| TaskSpec {
                    window: (desktop * 100 + task) as u32 + 1,
                    title: format!("Task {desktop}-{task}"),
                    application: "test".to_owned(),
                    desktop: desktop as u32,
                    monitor: 0,
                    state: TaskState::Normal,
                    urgent_tick: 0,
                    rect: Rect::default(),
                    last_activation: None,
                    icon: None,
                    icon_sizes: Vec::new(),
                    mean_color: tint2_config::Color::TRANSPARENT,
                })
                .collect()
        })
        .collect();
    state.sync_tasks(&mut tree, &config, &specs);
    let ctx = VisibilityCtx::test();
    update_visibility(&mut state, &ctx);
    state.apply_visibility(&mut tree);
    let metrics = TextMetrics::new();
    let mut objects = objects;
    tint2_ui::layout_panel_with_taskbars(
        &mut tree,
        panel,
        &config,
        1.0,
        &metrics,
        &mut objects,
        None,
        &[],
        None,
        None,
        Some(&state),
    );
    let result = objects
        .taskbars
        .iter()
        .map(|&area| (tree[area].width, tree[area].alignment))
        .collect();
    (tree, objects.taskbars, result)
}

#[test]
fn panel_distribute_center_uses_c_half_slack_rules() {
    // 302 total across 2 taskbars, 3 tasks => 100 each, slack 2, half 1.
    let (_tree, _areas, sizes) = layout_center_distribute(302, &[2, 1]);
    assert_eq!(
        sizes,
        vec![(201, Alignment::Right), (101, Alignment::Left),]
    );

    // 301 total => slack 1, half 0: both containers keep their base sizes and
    // the odd pixel is unused; the first/last alignments still flip.
    let (_tree, _areas, sizes) = layout_center_distribute(301, &[2, 1]);
    assert_eq!(sizes, vec![(200, Alignment::Right), (100, Alignment::Left)]);

    // One visible taskbar gets both halves (half 0 for slack 1) and centers.
    let (_tree, _areas, sizes) = layout_center_distribute(301, &[3]);
    assert_eq!(sizes, vec![(300, Alignment::Center)]);
    let (_tree, _areas, sizes) = layout_center_distribute(302, &[3]);
    assert_eq!(sizes, vec![(302, Alignment::Center)]);
}

#[test]
fn name_area_stays_first_after_sorting_and_taskbars_keep_tombstones() {
    use tint2_ui::area::Area;
    let mut tree = AreaTree::default();
    let root = tree.add(Area {
        width: 500,
        height: 30,
        on_screen: true,
        ..Area::new("Panel")
    });
    let taskbar = tree.add_child(
        root,
        Area {
            kind: AreaKind::Taskbar { desktop: 0 },
            on_screen: true,
            ..Area::new("Taskbar 0")
        },
    );
    let name = tree.add_child(
        taskbar,
        Area {
            kind: AreaKind::TaskbarName { desktop: 0 },
            on_screen: true,
            ..Area::new("TaskbarName 0")
        },
    );
    let mut state = TaskbarState::test_with_desktops(1, TaskbarMode::SingleDesktop, 0);
    state.sort = TaskbarSort::Title;
    state.taskbars[0].area = taskbar;
    state.taskbars[0].name_area = Some(name);
    state.taskbars[0].on_screen = true;
    let zeta = state.add_test_task(0, info("Zeta", "z"));
    let alpha = state.add_test_task(0, info("Alpha", "a"));
    for id in [zeta, alpha] {
        let area = tree.add_child(
            taskbar,
            Area {
                kind: AreaKind::Task {
                    handle: id.0 as u32,
                },
                on_screen: true,
                ..Area::new(format!("Task {}", id.0))
            },
        );
        state.task_areas.insert(id, area);
    }
    sort_all(&mut state);
    state.apply_order(&mut tree);
    let children: Vec<AreaId> = tree.children(taskbar).collect();
    assert_eq!(children[0], name);
    assert_eq!(state.taskbars[0].tasks, vec![alpha, zeta]);
    assert_eq!(children[1], state.task_areas[&alpha]);
    assert_eq!(children[2], state.task_areas[&zeta]);
}

#[test]
fn sticky_tasks_follow_current_desktop_and_always_show_rule() {
    let mut state = TaskbarState::test_with_desktops(2, TaskbarMode::MultiDesktop, 0);
    let mut sticky = info("Sticky", "sticky");
    sticky.desktop = tint2_x11::ALL_DESKTOPS;
    let id0 = state.add_test_task(0, sticky.clone());
    let id1 = state.add_test_task(1, sticky);
    let mut ctx = VisibilityCtx::test();
    update_visibility(&mut state, &ctx);
    // The sticky task is visible on the current desktop and hidden on the
    // other taskbar unless always_show_all_desktop_tasks is set.
    assert_eq!(state.visible.get(&id0), Some(&true));
    assert_eq!(state.visible.get(&id1), Some(&false));

    ctx.always_show_sticky = true;
    update_visibility(&mut state, &ctx);
    assert_eq!(state.visible.get(&id0), Some(&true));
    assert_eq!(state.visible.get(&id1), Some(&true));
}

#[test]
fn hide_inactive_desktop_and_monitor_filters() {
    let mut state = TaskbarState::test_with_desktops(2, TaskbarMode::MultiDesktop, 0);
    let mut normal = info("Normal", "normal");
    normal.desktop = 0;
    normal.monitor = 0;
    let id = state.add_test_task(0, normal);
    update_visibility(&mut state, &VisibilityCtx::test());

    let mut ctx = VisibilityCtx::test();
    ctx.hide_inactive = true;
    update_visibility(&mut state, &ctx);
    assert_eq!(state.visible.get(&id), Some(&false));

    let mut active = info("Active", "active");
    active.state = TaskState::Active;
    state.tasks.insert(id, active);
    update_visibility(&mut state, &ctx);
    assert_eq!(state.visible.get(&id), Some(&true));

    // hide_different_desktop hides tasks on non-current taskbars.
    ctx.hide_inactive = false;
    let mut other = info("Other", "other");
    other.desktop = 0;
    let other_id = state.add_test_task(1, other);
    update_visibility(&mut state, &ctx);
    assert_eq!(state.visible.get(&other_id), Some(&true));
    ctx.hide_different_desktop = true;
    update_visibility(&mut state, &ctx);
    assert_eq!(state.visible.get(&other_id), Some(&false));

    // hide_different_monitor compares the panel index.
    let mut foreign = info("Foreign", "foreign");
    foreign.monitor = 1;
    let foreign_id = state.add_test_task(0, foreign);
    ctx.hide_different_desktop = false;
    ctx.hide_different_monitor = true;
    update_visibility(&mut state, &ctx);
    assert_eq!(state.visible.get(&foreign_id), Some(&false));
    ctx.panel_monitor = 1;
    update_visibility(&mut state, &ctx);
    assert_eq!(state.visible.get(&foreign_id), Some(&true));
}

#[test]
fn hide_different_monitor_compares_absolute_window_and_panel_monitors() {
    // One panel on absolute monitor 1, window on monitor 0.
    let mut state = TaskbarState::test_with_desktops(1, TaskbarMode::MultiDesktop, 0);
    state.num_panels = 1;
    let mut task = info("OnMonitor0", "m0");
    task.monitor = 0;
    let id = state.add_test_task(0, task);
    let mut ctx = VisibilityCtx::test();
    ctx.panel_monitor = 1;
    ctx.hide_different_monitor = true;
    update_visibility(&mut state, &ctx);
    assert_eq!(state.visible.get(&id), Some(&false));

    // Without the flag a single panel keeps the task visible, even though the
    // absolute monitors differ.
    ctx.hide_different_monitor = false;
    update_visibility(&mut state, &ctx);
    assert_eq!(state.visible.get(&id), Some(&true));

    // With multiple panels the filter is always active. A window monitor with
    // no configured panel (3) is hidden too.
    state.num_panels = 2;
    ctx.panel_monitor = 0;
    update_visibility(&mut state, &ctx);
    assert_eq!(state.visible.get(&id), Some(&true));
    state.tasks.get_mut(&id).unwrap().monitor = 1;
    update_visibility(&mut state, &ctx);
    assert_eq!(state.visible.get(&id), Some(&false));
    state.tasks.get_mut(&id).unwrap().monitor = 3;
    update_visibility(&mut state, &ctx);
    assert_eq!(state.visible.get(&id), Some(&false));
}

#[test]
fn sort_titles_and_applications_use_natural_case_insensitive_order() {
    let mut state = TaskbarState::test_with_desktops(1, TaskbarMode::SingleDesktop, 0);
    state.sort = TaskbarSort::Title;
    state.add_test_task(0, info("Window 10", "zeta"));
    state.add_test_task(0, info("window 2", "alpha"));
    state.add_test_task(0, info("Window 1", "beta"));
    let changed = sort_all(&mut state);
    assert!(changed);
    let titles: Vec<String> = ids(&state, 0)
        .iter()
        .map(|id| state.tasks[id].title.clone())
        .collect();
    assert_eq!(titles, vec!["Window 1", "window 2", "Window 10"]);
    assert!(
        !sort_all(&mut state),
        "already sorted taskbar must not churn"
    );

    state.sort = TaskbarSort::Application;
    let changed = sort_all(&mut state);
    assert!(changed);
    let applications: Vec<String> = ids(&state, 0)
        .iter()
        .map(|id| state.tasks[id].application.clone())
        .collect();
    assert_eq!(applications, vec!["alpha", "beta", "zeta"]);

    // `none` never reorders or reports a change.
    state.sort = TaskbarSort::NoSort;
    let order = ids(&state, 0);
    assert!(!sort_all(&mut state));
    assert_eq!(ids(&state, 0), order);
}

#[test]
fn center_sort_uses_containment_then_orientation_specific_centers() {
    let mut state = TaskbarState::test_with_desktops(1, TaskbarMode::SingleDesktop, 0);
    state.sort = TaskbarSort::Center;
    let mut outer = info("Outer", "o");
    outer.rect = Rect {
        x: 0,
        y: 0,
        width: 100,
        height: 100,
    };
    let mut inner = info("Inner", "i");
    inner.rect = Rect {
        x: 10,
        y: 10,
        width: 50,
        height: 50,
    };
    let mut right = info("Right", "r");
    right.rect = Rect {
        x: 110,
        y: 0,
        width: 50,
        height: 50,
    };
    let right_id = state.add_test_task(0, right);
    let outer_id = state.add_test_task(0, outer);
    let inner_id = state.add_test_task(0, inner);
    sort_all(&mut state);
    assert_eq!(ids(&state, 0), vec![outer_id, inner_id, right_id]);

    // Vertical panels compare the y center first.
    state.horizontal = false;
    let mut low = info("Low", "l");
    low.rect = Rect {
        x: 0,
        y: 200,
        width: 10,
        height: 10,
    };
    let mut high = info("High", "h");
    high.rect = Rect {
        x: 100,
        y: 0,
        width: 10,
        height: 10,
    };
    let low_id = state.add_test_task(0, low);
    let high_id = state.add_test_task(0, high);
    sort_all(&mut state);
    let order = ids(&state, 0);
    let high_pos = order.iter().position(|id| *id == high_id).unwrap();
    let low_pos = order.iter().position(|id| *id == low_id).unwrap();
    assert!(high_pos < low_pos);
}

#[test]
fn sort_taskbar_for_win_refreshes_every_instance_before_sorting() {
    let mut state = TaskbarState::test_with_desktops(2, TaskbarMode::MultiDesktop, 0);
    state.sort = TaskbarSort::Center;
    let mut moved = info("Moved", "moved");
    moved.window = 0x42;
    moved.rect = Rect {
        x: 200,
        y: 0,
        width: 20,
        height: 20,
    };
    let moved = state.add_test_task(0, moved);
    let mut other = info("Other", "other");
    other.window = 0x43;
    other.rect = Rect {
        x: 100,
        y: 0,
        width: 20,
        height: 20,
    };
    let other = state.add_test_task(0, other);
    // The second sticky instance has stale geometry; `sort_taskbar_for_win`
    // copies the first instance's rectangle to it.
    state.tasks.insert(
        moved,
        TaskInfo {
            rect: Rect {
                x: 200,
                y: 0,
                width: 20,
                height: 20,
            },
            ..state.tasks[&moved].clone()
        },
    );
    let stale = state.add_test_task(
        1,
        TaskInfo {
            window: 0x42,
            rect: Rect::default(),
            ..info("Moved", "moved")
        },
    );
    assert!(sort_taskbar_for_win(
        &mut state,
        0x42,
        Rect {
            x: 200,
            y: 0,
            width: 20,
            height: 20,
        }
    ));
    assert_eq!(
        state.tasks[&stale].rect,
        Rect {
            x: 200,
            y: 0,
            width: 20,
            height: 20,
        }
    );
    assert_eq!(ids(&state, 0), vec![other, moved]);
}

#[test]
fn lru_and_mru_put_never_activated_tasks_first_and_last() {
    let mut state = TaskbarState::test_with_desktops(1, TaskbarMode::SingleDesktop, 0);
    state.sort = TaskbarSort::Lru;
    let now = Instant::now();
    let never = state.add_test_task(0, info("Never", "n"));
    let mut old = info("Old", "o");
    old.last_activation = Some(now - Duration::from_secs(20));
    let old = state.add_test_task(0, old);
    let mut recent = info("Recent", "r");
    recent.last_activation = Some(now);
    let recent = state.add_test_task(0, recent);
    sort_all(&mut state);
    assert_eq!(ids(&state, 0), vec![never, old, recent]);

    state.sort = TaskbarSort::Mrv;
    sort_all(&mut state);
    assert_eq!(ids(&state, 0), vec![recent, old, never]);

    // Equal rectangles/activation times compare equal and keep the order.
    state.sort = TaskbarSort::Center;
    let order_before = ids(&state, 0);
    assert!(!sort_taskbar(&mut state, 0));
    assert_eq!(ids(&state, 0), order_before);
}

#[test]
fn name_width_is_text_plus_padding_and_borders() {
    let mut config = Config::default_tint2();
    config.taskbar.name.enabled = true;
    config.taskbar.name.padding_xlr = 4;

    let metrics = TextMetrics::new();
    let mut tree = AreaTree::default();
    let root = tree.add(Area {
        width: 800,
        height: 30,
        on_screen: true,
        ..Area::new("Panel")
    });
    let name_area = tree.add_child(
        root,
        Area {
            kind: AreaKind::TaskbarName { desktop: 0 },
            size_mode: SizeMode::Fixed,
            padding_xlr: 4,
            on_screen: true,
            ..Area::new("TaskbarName 0")
        },
    );

    let mut state = TaskbarState::test_with_desktops(1, TaskbarMode::SingleDesktop, 0);
    state.name_texts = vec!["A very long desktop name".to_owned()];
    state.name_font = tint2_render::FontSpec::parse("sans Bold 10");
    let widgets = WidgetCtx {
        scale: 1.0,
        panel_width: 800,
        panel_height: 30,
        panel_shrink: false,
        buttons: &config.buttons,
        separators: &config.separators,
        metrics: &metrics,
    };
    let ctx =
        LayoutCtx::with_widgets(true, &config.backgrounds, &widgets).with_taskbars(Some(&state));
    let desired = compute_desired_size(&tree, name_area, &ctx);
    let (text_width, _) = metrics.measure(
        &state.name_font,
        "A very long desktop name",
        800,
        30,
        false,
        1.0,
    );
    assert_eq!(desired, text_width + 8);

    state.name_texts = vec!["1".to_owned()];
    let ctx =
        LayoutCtx::with_widgets(true, &config.backgrounds, &widgets).with_taskbars(Some(&state));
    assert!(compute_desired_size(&tree, name_area, &ctx) < desired);
}

fn monitor(width: i32, height: i32) -> tint2_x11::Monitor {
    tint2_x11::Monitor::new(0, 0, width, height, true)
}

fn layout_taskbar(config: &Config, horizontal: bool) -> (AreaTree, Vec<AreaId>) {
    let placement = tint2_ui::panel_placement(config, &monitor(800, 300), 0);
    let (mut tree, panel, objects) = tint2_ui::assemble_panel_area(config, &placement, 1);
    let pairs: Vec<(AreaId, Option<AreaId>)> =
        objects.taskbars.iter().map(|&area| (area, None)).collect();
    let state = tint2_ui::new_taskbar_state(
        config,
        horizontal,
        1.0,
        800,
        300,
        40,
        0,
        1,
        &pairs,
        &["1".to_owned()],
    );
    let mut state = state;
    let ctx = VisibilityCtx::test();
    update_visibility(&mut state, &ctx);
    state.apply_visibility(&mut tree);
    let taskbars = objects.taskbars.clone();
    let metrics = TextMetrics::new();
    let mut objects = objects;
    tint2_ui::layout_panel_with_taskbars(
        &mut tree,
        panel,
        config,
        1.0,
        &metrics,
        &mut objects,
        None,
        &[],
        None,
        None,
        Some(&state),
    );
    (tree, taskbars)
}

#[test]
fn taskbar_cross_geometry_matches_c_horizontal_and_vertical() {
    let mut config = Config::default_tint2();
    config.panel.items = "T".to_owned();
    config.panel.items_set = true;
    config.panel.width = 600;
    config.panel.height = 40;
    config.panel.fractional_width = false;
    config.panel.fractional_height = false;
    config.panel.padding_xlr = 5;
    config.panel.padding_y = 4;
    config.panel.horizontal = true;
    let (tree, taskbars) = layout_taskbar(&config, true);
    assert_eq!(tree[taskbars[0]].y, 4);
    assert_eq!(tree[taskbars[0]].height, 32);

    config.panel.horizontal = false;
    // Vertical panel_size: the first token is the long dimension and the
    // second the thickness.
    config.panel.width = 300;
    config.panel.height = 40;
    let (tree, taskbars) = layout_taskbar(&config, false);
    assert_eq!(tree[taskbars[0]].x, 4);
    assert_eq!(tree[taskbars[0]].width, 32);
}

#[test]
fn fractional_scale_uses_whole_expression_geometry() {
    let mut config = Config::default_tint2();
    config.panel.items = "T".to_owned();
    config.panel.items_set = true;
    config.panel.width = 600;
    config.panel.height = 40;
    config.panel.fractional_width = false;
    config.panel.fractional_height = false;
    config.panel.padding_xlr = 0;
    config.panel.padding_y = 0;
    config.panel.padding_x = 0;
    config.panel.horizontal = true;
    config.panel.scale_dpi_ref = 64.0;
    config.taskbar.padding_xlr = 4;
    config.taskbar.padding_y = 2;
    config.taskbar.padding_x = 4;
    config.taskbar.name.enabled = true;
    config.taskbar.name.padding_xlr = 5;
    config.taskbar.name.font = None;
    config.taskbar.name.has_font = false;

    let monitor = monitor(1200, 300);
    let scale = tint2_ui::panel_scale(&config, &monitor);
    assert!((scale - 1.5).abs() < f64::EPSILON);
    let placement = tint2_ui::panel_placement(&config, &monitor, 0);
    assert_eq!((placement.width, placement.height), (900, 60));
    let (mut tree, panel, objects) = tint2_ui::assemble_panel_area(&config, &placement, 1);
    let pairs: Vec<(AreaId, Option<AreaId>)> = objects
        .taskbars
        .iter()
        .map(|&area| {
            let name = tree[area]
                .children
                .iter()
                .copied()
                .find(|&child| matches!(tree[child].kind, AreaKind::TaskbarName { .. }));
            (area, name)
        })
        .collect();
    let mut state = tint2_ui::new_taskbar_state(
        &config,
        true,
        scale,
        1200,
        300,
        60,
        0,
        1,
        &pairs,
        &["1".to_owned()],
    );
    let metrics = TextMetrics::new();
    let mut objects = objects;
    let ctx = VisibilityCtx::test();
    update_visibility(&mut state, &ctx);
    state.apply_visibility(&mut tree);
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

    // Establish the taskbar geometry before adding the late task (C's
    // initialize_positions runs before add_task).
    let spec = TaskSpec {
        window: 0x77,
        title: "Scaled".to_owned(),
        application: "scaled".to_owned(),
        desktop: 0,
        monitor: 0,
        state: TaskState::Normal,
        urgent_tick: 0,
        rect: Rect::default(),
        last_activation: None,
        icon: None,
        icon_sizes: Vec::new(),
        mean_color: tint2_config::Color::TRANSPARENT,
    };
    state.sync_tasks(&mut tree, &config, &[vec![spec]]);
    update_visibility(&mut state, &ctx);
    state.apply_visibility(&mut tree);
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

    let taskbar = objects.taskbars[0];
    let name = state.taskbars[0].name_area.unwrap();
    let task_area = *state.task_areas.values().next().unwrap();
    // C: name width = text + 2*5*1.5 (15) + borders, not 2*trunc(7.5).
    let (text_width, _) = metrics.measure(
        &state.name_font,
        "1",
        placement.width,
        placement.height,
        false,
        scale,
    );
    assert_eq!(tree[name].width, text_width + 15);
    // C: task y = taskbar y + normal bg top border + paddingy*scale;
    // height = taskbar height - normal bg borders - 2*paddingy*scale.
    // The default taskbar background has no border in this test.
    assert_eq!(tree[taskbar].height, 60);
    assert_eq!(tree[task_area].y, 3);
    assert_eq!(tree[task_area].height, 54);
}

#[test]
fn refresh_text_width_falls_back_to_maximum_width_when_no_task_is_visible() {
    let mut tree = AreaTree::default();
    let root = tree.add(Area {
        width: 500,
        height: 30,
        on_screen: true,
        ..Area::new("Panel")
    });
    let taskbar = tree.add_child(
        root,
        Area {
            kind: AreaKind::Taskbar { desktop: 0 },
            on_screen: true,
            width: 500,
            height: 30,
            ..Area::new("Taskbar 0")
        },
    );
    let mut state = TaskbarState::test_with_desktops(1, TaskbarMode::SingleDesktop, 0);
    state.taskbars[0].area = taskbar;
    state.task_max_width = 220;
    state.refresh_text_widths(&tree);
    assert_eq!(state.taskbars[0].text_width, 220);
}

#[test]
fn fractional_scale_with_panel_padding_uses_task_template() {
    const FIXTURE: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/fixtures/configs/taskbar-scale-padding.tint2rc"
    );
    for horizontal in [true, false] {
        let (mut config, _) = parse_file(Path::new(FIXTURE)).expect("scale-padding fixture");
        config.finalize(1280, 800);
        config.panel.horizontal = horizontal;
        let monitor = monitor(1280, 800);
        let scale = tint2_ui::panel_scale(&config, &monitor);
        assert!((scale - 1.5).abs() < f64::EPSILON);
        let placement = tint2_ui::panel_placement(&config, &monitor, 0);
        let cross = if horizontal {
            placement.height
        } else {
            placement.width
        };
        assert_eq!(cross, 60);

        let (mut tree, panel, objects) = tint2_ui::assemble_panel_area(&config, &placement, 1);
        let pairs: Vec<(AreaId, Option<AreaId>)> = objects
            .taskbars
            .iter()
            .map(|&area| {
                let name = tree[area]
                    .children
                    .iter()
                    .copied()
                    .find(|&child| matches!(tree[child].kind, AreaKind::TaskbarName { .. }));
                (area, name)
            })
            .collect();
        let mut state = tint2_ui::new_taskbar_state(
            &config,
            horizontal,
            scale,
            1280,
            800,
            cross,
            0,
            1,
            &pairs,
            &["1".to_owned()],
        );
        let metrics = TextMetrics::new();
        let mut objects = objects;
        let ctx = VisibilityCtx::test();
        update_visibility(&mut state, &ctx);
        state.apply_visibility(&mut tree);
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

        let spec = TaskSpec {
            window: 0x88,
            title: "ScaledPadding".to_owned(),
            application: "scaled".to_owned(),
            desktop: 0,
            monitor: 0,
            state: TaskState::Normal,
            urgent_tick: 0,
            rect: Rect::default(),
            last_activation: None,
            icon: None,
            icon_sizes: Vec::new(),
            mean_color: tint2_config::Color::TRANSPARENT,
        };
        state.sync_tasks(&mut tree, &config, &[vec![spec]]);
        update_visibility(&mut state, &ctx);
        state.apply_visibility(&mut tree);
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

        let taskbar = objects.taskbars[0];
        let task_area = *state.task_areas.values().next().unwrap();
        if horizontal {
            assert_eq!((tree[taskbar].y, tree[taskbar].height), (4, 52));
            assert_eq!((tree[task_area].y, tree[task_area].height), (10, 40));
        } else {
            assert_eq!((tree[taskbar].x, tree[taskbar].width), (4, 52));
            assert_eq!((tree[task_area].x, tree[task_area].width), (10, 40));
        }
    }
}

#[test]
fn repeated_taskbar_items_are_both_laid_out() {
    let mut config = Config::default_tint2();
    config.panel.items = "TT".to_owned();
    config.panel.items_set = true;
    config.panel.width = 600;
    config.panel.height = 40;
    config.panel.fractional_width = false;
    config.panel.fractional_height = false;
    let placement = tint2_ui::panel_placement(&config, &monitor(800, 300), 0);
    let (mut tree, panel, objects) = tint2_ui::assemble_panel_area(&config, &placement, 1);
    assert_eq!(objects.taskbars.len(), 1);
    let children: Vec<AreaId> = tree.children(panel).collect();
    assert_eq!(children, vec![objects.taskbars[0], objects.taskbars[0]]);

    let area = objects.taskbars[0];
    tree[area].on_screen = true;
    let ctx = LayoutCtx::new(true);
    relayout_with_constraint(&mut tree, panel, 0);
    let _ = ctx;
    // C keeps the same area id repeated in the panel child list and the
    // constraint pass visits it twice, so the final width is the per-visit
    // share (300), not the full panel width.
    assert_eq!(tree[area].width, 300);
}

#[test]
fn icon_geometry_skips_hidden_taskbars_and_never_deletes_live_windows() {
    let mut tree = AreaTree::default();
    let root = tree.add(Area {
        width: 500,
        height: 30,
        on_screen: true,
        ..Area::new("Panel")
    });
    let taskbar = tree.add_child(
        root,
        Area {
            kind: AreaKind::Taskbar { desktop: 0 },
            on_screen: false,
            ..Area::new("Taskbar 0")
        },
    );
    let task_area = tree.add_child(
        taskbar,
        Area {
            kind: AreaKind::Task { handle: 0x42 },
            on_screen: true,
            x: 10,
            y: 3,
            width: 80,
            height: 24,
            ..Area::new("Task")
        },
    );
    let mut state = TaskbarState::test_with_desktops(1, TaskbarMode::SingleDesktop, 0);
    state.taskbars[0].area = taskbar;
    state.taskbars[0].on_screen = false;
    let mut task = info("Window", "window");
    task.window = 0x42;
    let id = state.add_test_task(0, task);
    state.task_areas.insert(id, task_area);

    // Hidden taskbar: no initial property at all.
    assert!(state.task_area_geometry(&tree).is_empty());

    // Visible taskbar: live geometry.
    state.taskbars[0].on_screen = true;
    assert_eq!(
        state.task_area_geometry(&tree),
        vec![TaskGeometry {
            window: 0x42,
            area: Rect {
                x: 10,
                y: 3,
                width: 80,
                height: 24,
            },
            visible: true,
            desktop: 0,
        }]
    );

    // Task hidden by a task-level filter: emit a delete, not a write.
    tree[task_area].on_screen = false;
    let geometry = state.task_area_geometry(&tree);
    assert_eq!(geometry.len(), 1);
    assert_eq!(geometry[0].window, 0x42);
    assert!(!geometry[0].visible);

    // A removed window that still has a live sticky instance must not produce
    // a trailing delete entry.
    tree[task_area].on_screen = true;
    state.removed_windows.push(0x42);
    let geometry = state.task_area_geometry(&tree);
    assert_eq!(geometry.len(), 1);
    assert!(geometry[0].visible);

    // A truly removed window gets its delete entry.
    state.removed_windows.push(0x99);
    let geometry = state.task_area_geometry(&tree);
    assert_eq!(geometry.len(), 2);
    assert_eq!(
        geometry[1],
        TaskGeometry {
            window: 0x99,
            area: Rect::default(),
            visible: false,
            desktop: usize::MAX,
        }
    );
}

#[test]
fn hidden_task_area_is_a_tombstone_and_new_task_appends() {
    let mut config = Config::default_tint2();
    config.panel.items = "T".to_owned();
    config.panel.items_set = true;
    let placement = tint2_ui::panel_placement(&config, &monitor(800, 300), 0);
    let (mut tree, _panel, objects) = tint2_ui::assemble_panel_area(&config, &placement, 1);
    let pairs: Vec<(AreaId, Option<AreaId>)> =
        objects.taskbars.iter().map(|&area| (area, None)).collect();
    let mut state = tint2_ui::new_taskbar_state(
        &config,
        true,
        1.0,
        800,
        300,
        40,
        0,
        1,
        &pairs,
        &["1".to_owned()],
    );
    let first = TaskSpec {
        window: 0x11,
        title: "First".to_owned(),
        application: "first".to_owned(),
        desktop: 0,
        monitor: 0,
        state: TaskState::Normal,
        urgent_tick: 0,
        rect: Rect::default(),
        last_activation: None,
        icon: None,
        icon_sizes: Vec::new(),
        mean_color: tint2_config::Color::TRANSPARENT,
    };
    assert!(state.sync_tasks(&mut tree, &config, &[vec![first.clone()]]));
    let area = *state.task_areas.values().next().unwrap();
    assert!(tree[area].on_screen);
    let old_area = area;

    let second = TaskSpec {
        window: 0x22,
        title: "Second".to_owned(),
        ..first
    };
    assert!(state.sync_tasks(&mut tree, &config, &[vec![second]]));
    assert_eq!(state.taskbars[0].tasks.len(), 1);
    // The removed task's tombstone is reused instead of growing the arena.
    assert_eq!(*state.task_areas.values().next().unwrap(), old_area);
    assert!(tree[old_area].on_screen);
}
