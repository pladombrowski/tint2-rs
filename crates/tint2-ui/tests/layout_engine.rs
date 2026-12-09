//! Layout engine tests ported from tint2 `util/area.c`.

use std::panic::{AssertUnwindSafe, catch_unwind};

use tint2_config::{Background, BorderSides};
use tint2_ui::area::{Alignment, Area, AreaTree, SizeMode};
use tint2_ui::kind::AreaKind;
use tint2_ui::layout::{
    LayoutCtx, ResizeOutcome, area_is_under_mouse, compute_desired_size, find_area_under_mouse,
    full_width_area_is_under_mouse, initialize_positions_with_ctx, relayout, relayout_oriented,
    relayout_with_constraint, relayout_with_constraint_ctx, relayout_with_constraint_oriented,
    relayout_with_ctx,
};

fn fixed_area(width: i32) -> Area {
    let mut a = Area::new("Fixed");
    a.size_mode = SizeMode::Fixed;
    a.desired = width;
    a.on_screen = true;
    a
}

#[test]
fn places_fixed_children_with_padding_and_spacing() {
    let mut tree = AreaTree::default();
    let root = tree.add(Area {
        width: 1000,
        height: 30,
        padding_xlr: 5,
        padding_y: 0,
        padding_x: 2,
        size_mode: SizeMode::Dynamic,
        on_screen: true,
        ..Area::new("Panel")
    });
    for w in [50, 50, 50] {
        tree.add_child(root, fixed_area(w));
    }
    relayout(&mut tree, root);
    let xs: Vec<i32> = tree.children(root).map(|id| tree[id].x).collect();
    assert_eq!(xs, vec![5, 57, 109]);
    assert!(
        tree.children(root)
            .all(|id| tree[id].y == 0 && tree[id].height == 30)
    );
}

#[test]
fn centers_children_like_c() {
    let mut tree = AreaTree::default();
    let mut root = Area::new("Panel");
    root.width = 1000;
    root.height = 30;
    root.alignment = Alignment::Center;
    root.on_screen = true;
    let root = tree.add(root);
    for w in [100, 100] {
        tree.add_child(root, fixed_area(w));
    }
    relayout(&mut tree, root);
    let xs: Vec<i32> = tree.children(root).map(|id| tree[id].x).collect();
    assert_eq!(xs, vec![400, 500]);
}

#[test]
fn distribute_size_gives_remainder_to_earliest_children() {
    let mut tree = AreaTree::default();
    let root = tree.add(Area {
        width: 10,
        height: 10,
        on_screen: true,
        ..Area::new("Panel")
    });
    for _ in 0..3 {
        tree.add_child(
            root,
            Area {
                size_mode: SizeMode::Dynamic,
                on_screen: true,
                ..Area::new("T")
            },
        );
    }
    relayout_with_constraint(&mut tree, root, 0);
    let widths: Vec<i32> = tree.children(root).map(|id| tree[id].width).collect();
    assert_eq!(widths, vec![4, 3, 3]);
}

#[test]
fn right_alignment_walks_children_backwards() {
    let mut tree = AreaTree::default();
    let root = tree.add(Area {
        width: 1000,
        height: 30,
        padding_xlr: 5,
        padding_x: 2,
        alignment: Alignment::Right,
        on_screen: true,
        ..Area::new("Panel")
    });
    for w in [50, 50, 50] {
        tree.add_child(root, fixed_area(w));
    }
    relayout(&mut tree, root);
    let xs: Vec<i32> = tree.children(root).map(|id| tree[id].x).collect();
    assert_eq!(xs, vec![841, 893, 945]);
}

#[test]
fn center_spacing_quirk_skips_hidden_first_list_node() {
    let mut tree = AreaTree::default();
    let root = tree.add(Area {
        width: 1000,
        height: 30,
        padding_xlr: 5,
        padding_x: 2,
        alignment: Alignment::Center,
        on_screen: true,
        ..Area::new("Panel")
    });
    let hidden = fixed_area(100);
    tree.add_child(
        root,
        Area {
            on_screen: false,
            ..hidden
        },
    );
    let first = tree.add_child(root, fixed_area(100));
    let second = tree.add_child(root, fixed_area(100));

    relayout(&mut tree, root);

    // C compares the list node with `a->children`, not the first visible
    // child, so the first visible child still contributes spacing.
    assert_eq!(tree[first].x, 403);
    assert_eq!(tree[second].x, 505);
}

#[test]
fn vertical_left_uses_cross_axis_padding_and_main_axis_spacing() {
    let mut tree = AreaTree::default();
    let root = tree.add(Area {
        width: 30,
        height: 1000,
        padding_xlr: 5,
        padding_y: 2,
        padding_x: 3,
        alignment: Alignment::Left,
        on_screen: true,
        ..Area::new("Panel")
    });
    for _ in 0..3 {
        tree.add_child(root, fixed_area(50));
    }
    relayout_oriented(&mut tree, root, false);
    let ys: Vec<i32> = tree.children(root).map(|id| tree[id].y).collect();
    assert_eq!(ys, vec![5, 58, 111]);
    assert!(
        tree.children(root)
            .all(|id| tree[id].x == 2 && tree[id].width == 26)
    );
}

#[test]
fn vertical_right_places_children_backwards() {
    let mut tree = AreaTree::default();
    let root = tree.add(Area {
        width: 30,
        height: 1000,
        padding_xlr: 5,
        padding_x: 2,
        alignment: Alignment::Right,
        on_screen: true,
        ..Area::new("Panel")
    });
    for _ in 0..3 {
        tree.add_child(root, fixed_area(50));
    }
    relayout_oriented(&mut tree, root, false);
    let ys: Vec<i32> = tree.children(root).map(|id| tree[id].y).collect();
    assert_eq!(ys, vec![841, 893, 945]);
}

#[test]
fn vertical_center_centers_children() {
    let mut tree = AreaTree::default();
    let root = tree.add(Area {
        width: 30,
        height: 1000,
        padding_xlr: 5,
        padding_x: 2,
        alignment: Alignment::Center,
        on_screen: true,
        ..Area::new("Panel")
    });
    for _ in 0..3 {
        tree.add_child(root, fixed_area(50));
    }
    relayout_oriented(&mut tree, root, false);
    let ys: Vec<i32> = tree.children(root).map(|id| tree[id].y).collect();
    assert_eq!(ys, vec![428, 480, 532]);
}

#[test]
fn off_screen_children_are_not_positioned() {
    let mut tree = AreaTree::default();
    let root = tree.add(Area {
        width: 300,
        height: 30,
        padding_x: 10,
        on_screen: true,
        ..Area::new("Panel")
    });
    let first = tree.add_child(root, fixed_area(50));
    let hidden = tree.add_child(
        root,
        Area {
            on_screen: false,
            ..fixed_area(50)
        },
    );
    let third = tree.add_child(root, fixed_area(50));

    relayout(&mut tree, root);

    assert_eq!(tree[first].x, 0);
    assert_eq!(tree[hidden].x, 0);
    assert_eq!(tree[third].x, 60);
    assert_eq!(tree[hidden].width, 0);
}

#[test]
fn off_screen_children_are_excluded_from_constraint() {
    let mut tree = AreaTree::default();
    let root = tree.add(Area {
        width: 100,
        height: 10,
        on_screen: true,
        ..Area::new("Panel")
    });
    let first = tree.add_child(
        root,
        Area {
            size_mode: SizeMode::Dynamic,
            on_screen: true,
            ..Area::new("T")
        },
    );
    let hidden = tree.add_child(
        root,
        Area {
            size_mode: SizeMode::Dynamic,
            on_screen: false,
            ..Area::new("T")
        },
    );
    let third = tree.add_child(
        root,
        Area {
            size_mode: SizeMode::Dynamic,
            on_screen: true,
            ..Area::new("T")
        },
    );

    relayout_with_constraint(&mut tree, root, 0);

    assert_eq!(tree[first].width, 50);
    assert_eq!(tree[hidden].width, 0);
    assert_eq!(tree[third].width, 50);
}

#[test]
fn asymmetric_borders_apply_through_layout_ctx() {
    let background = Background {
        border_mask: BorderSides::LEFT | BorderSides::TOP,
        border_width: 4,
        ..Background::default()
    };
    let backgrounds = [background];
    let mut ctx = LayoutCtx::with_backgrounds(true, &backgrounds);

    let mut tree = AreaTree::default();
    let root = tree.add(Area {
        width: 100,
        height: 40,
        on_screen: true,
        ..Area::new("Panel")
    });
    let child = tree.add_child(root, fixed_area(10));

    initialize_positions_with_ctx(&mut tree, root, &ctx);
    assert_eq!(tree[child].y, 4);
    assert_eq!(tree[child].height, 36);

    relayout_with_ctx(&mut tree, root, &mut ctx);
    assert_eq!(tree[child].x, 4);
    assert_eq!(tree[child].width, 10);
}

#[test]
fn right_alignment_ignores_off_screen_last_child() {
    let mut tree = AreaTree::default();
    let root = tree.add(Area {
        width: 1000,
        height: 30,
        padding_xlr: 5,
        padding_x: 2,
        alignment: Alignment::Right,
        on_screen: true,
        ..Area::new("Panel")
    });
    let first = tree.add_child(root, fixed_area(50));
    let second = tree.add_child(root, fixed_area(50));
    let hidden = tree.add_child(
        root,
        Area {
            on_screen: false,
            ..fixed_area(50)
        },
    );

    relayout(&mut tree, root);

    assert_eq!(tree[first].x, 893);
    assert_eq!(tree[second].x, 945);
    assert_eq!(tree[hidden].x, 0);
    assert_eq!(tree[hidden].width, 0);
}

#[test]
fn three_level_tree_positions_leaf_inside_container() {
    let mut tree = AreaTree::default();
    let root = tree.add(Area {
        width: 500,
        height: 30,
        padding_xlr: 5,
        padding_x: 2,
        on_screen: true,
        ..Area::new("Panel")
    });
    let container = tree.add_child(
        root,
        Area {
            width: 100,
            padding_xlr: 3,
            padding_x: 1,
            on_screen: true,
            ..Area::new("Container")
        },
    );
    let leaf = tree.add_child(container, fixed_area(20));

    relayout(&mut tree, root);

    assert_eq!(tree[container].x, 5);
    assert_eq!(tree[container].y, 0);
    assert_eq!(tree[container].width, 100);
    assert_eq!(tree[container].height, 30);
    assert_eq!(tree[leaf].x, 8);
    assert_eq!(tree[leaf].y, 0);
    assert_eq!(tree[leaf].width, 20);
    assert_eq!(tree[leaf].height, 30);
}

#[test]
fn container_desired_size_uses_padding_borders_and_spacing() {
    let background = Background {
        border_mask: BorderSides::ALL,
        border_width: 3,
        ..Background::default()
    };
    let backgrounds = [background];
    let ctx = LayoutCtx::with_backgrounds(true, &backgrounds);

    let mut tree = AreaTree::default();
    let root = tree.add(Area {
        width: 1000,
        height: 30,
        padding_xlr: 5,
        padding_x: 2,
        on_screen: true,
        ..Area::new("Panel")
    });
    for _ in 0..2 {
        tree.add_child(
            root,
            Area {
                padding_xlr: 4,
                on_screen: true,
                ..Area::new("Child")
            },
        );
    }
    tree.add_child(
        root,
        Area {
            size_mode: SizeMode::Fixed,
            desired: 999,
            on_screen: false,
            ..Area::new("Hidden")
        },
    );

    // 2*5 padding + 3+3 border + 2*(2*4 padding + 3+3 border) + 2 spacing.
    assert_eq!(compute_desired_size(&tree, root, &ctx), 46);
    // Without configured backgrounds all borders are zero.
    assert_eq!(compute_desired_size(&tree, root, &LayoutCtx::new(true)), 28);
}

#[test]
fn constraint_caps_all_dynamic_children_at_maximum() {
    let mut tree = AreaTree::default();
    let root = tree.add(Area {
        width: 100,
        height: 10,
        on_screen: true,
        ..Area::new("Panel")
    });
    for _ in 0..3 {
        tree.add_child(
            root,
            Area {
                size_mode: SizeMode::Dynamic,
                on_screen: true,
                ..Area::new("T")
            },
        );
    }
    relayout_with_constraint(&mut tree, root, 20);
    let widths: Vec<i32> = tree.children(root).map(|id| tree[id].width).collect();
    assert_eq!(widths, vec![20, 20, 20]);
}

#[test]
fn constraint_vertical_positive_maximum_caps_heights() {
    let mut tree = AreaTree::default();
    let root = tree.add(Area {
        width: 30,
        height: 100,
        on_screen: true,
        ..Area::new("Panel")
    });
    for _ in 0..3 {
        tree.add_child(
            root,
            Area {
                size_mode: SizeMode::Dynamic,
                on_screen: true,
                ..Area::new("T")
            },
        );
    }
    relayout_with_constraint_oriented(&mut tree, root, 20, false);
    let heights: Vec<i32> = tree.children(root).map(|id| tree[id].height).collect();
    assert_eq!(heights, vec![20, 20, 20]);
}

#[test]
fn constraint_vertical_negative_maximum_caps_but_horizontal_does_not() {
    let mut tree = AreaTree::default();
    let root = tree.add(Area {
        width: 30,
        height: 100,
        on_screen: true,
        ..Area::new("Panel")
    });
    for _ in 0..3 {
        tree.add_child(
            root,
            Area {
                size_mode: SizeMode::Dynamic,
                on_screen: true,
                ..Area::new("T")
            },
        );
    }
    relayout_with_constraint_oriented(&mut tree, root, -1, false);
    let heights: Vec<i32> = tree.children(root).map(|id| tree[id].height).collect();
    // C's vertical path tests `maximum_size != 0`, so a negative maximum caps.
    assert_eq!(heights, vec![-1, -1, -1]);

    let mut horizontal = AreaTree::default();
    let root = horizontal.add(Area {
        width: 100,
        height: 10,
        on_screen: true,
        ..Area::new("Panel")
    });
    for _ in 0..2 {
        horizontal.add_child(
            root,
            Area {
                size_mode: SizeMode::Dynamic,
                on_screen: true,
                ..Area::new("T")
            },
        );
    }
    relayout_with_constraint_oriented(&mut horizontal, root, -1, true);
    let widths: Vec<i32> = horizontal
        .children(root)
        .map(|id| horizontal[id].width)
        .collect();
    // The horizontal path tests `maximum_size > 0`, so -1 is ignored.
    assert_eq!(widths, vec![50, 50]);
}

#[test]
fn constraint_with_zero_dynamic_children_keeps_widths() {
    let mut tree = AreaTree::default();
    let root = tree.add(Area {
        width: 100,
        height: 10,
        on_screen: true,
        ..Area::new("Panel")
    });
    let fixed = tree.add_child(
        root,
        Area {
            size_mode: SizeMode::Fixed,
            width: 30,
            on_screen: true,
            ..Area::new("Fixed")
        },
    );
    let hidden = tree.add_child(
        root,
        Area {
            size_mode: SizeMode::Dynamic,
            width: 7,
            on_screen: false,
            ..Area::new("Hidden")
        },
    );

    let result = relayout_with_constraint(&mut tree, root, 0);

    assert_eq!(result, 0);
    assert_eq!(tree[fixed].width, 30);
    assert_eq!(tree[hidden].width, 7);
}

#[test]
fn constraint_mixes_fixed_and_dynamic_with_borders_and_padding() {
    let background = Background {
        border_mask: BorderSides::ALL,
        border_width: 2,
        ..Background::default()
    };
    let backgrounds = [background];
    let ctx = LayoutCtx::with_backgrounds(true, &backgrounds);

    let mut tree = AreaTree::default();
    let root = tree.add(Area {
        width: 200,
        height: 10,
        padding_xlr: 5,
        padding_x: 3,
        on_screen: true,
        ..Area::new("Panel")
    });
    let fixed = tree.add_child(
        root,
        Area {
            size_mode: SizeMode::Fixed,
            width: 30,
            on_screen: true,
            ..Area::new("Fixed")
        },
    );
    let dynamic1 = tree.add_child(
        root,
        Area {
            size_mode: SizeMode::Dynamic,
            on_screen: true,
            ..Area::new("Dynamic1")
        },
    );
    let hidden = tree.add_child(
        root,
        Area {
            size_mode: SizeMode::Fixed,
            width: 99,
            on_screen: false,
            ..Area::new("Hidden")
        },
    );
    let dynamic2 = tree.add_child(
        root,
        Area {
            size_mode: SizeMode::Dynamic,
            on_screen: true,
            ..Area::new("Dynamic2")
        },
    );

    relayout_with_constraint_ctx(&mut tree, root, 0, &ctx);

    // 200 - 2*5 padding - 4 borders - 30 fixed - 2*3 spacing = 150 / 2.
    assert_eq!(tree[fixed].width, 30);
    assert_eq!(tree[dynamic1].width, 75);
    assert_eq!(tree[dynamic2].width, 75);
    assert_eq!(tree[hidden].width, 99);
}

#[test]
fn fixed_area_without_resize_uses_desired_size() {
    let mut tree = AreaTree::default();
    let root = tree.add(Area {
        width: 300,
        height: 30,
        on_screen: true,
        ..Area::new("Panel")
    });
    let child = tree.add_child(
        root,
        Area {
            size_mode: SizeMode::Fixed,
            desired: 80,
            on_screen: true,
            ..Area::new("Fixed")
        },
    );

    relayout(&mut tree, root);

    assert_eq!(tree[child].width, 80);
    assert!(tree[child].changed);
    assert!(tree[child].redraw_needed);
}

#[test]
fn freespace_unchanged_size_is_authoritative() {
    let mut tree = AreaTree::default();
    let root = tree.add(Area {
        width: 300,
        height: 30,
        on_screen: true,
        ..Area::new("Panel")
    });
    let child = tree.add_child(
        root,
        Area {
            kind: AreaKind::Freespace,
            size_mode: SizeMode::Fixed,
            desired: 30,
            width: 40,
            on_screen: true,
            ..Area::new("Freespace")
        },
    );

    relayout(&mut tree, root);

    // Freespace is handled with Unchanged, so the fixed fallback must not
    // replace the current width with `desired`.
    assert_eq!(tree[child].width, 40);
    assert_eq!(
        compute_desired_size(&tree, child, &LayoutCtx::new(true)),
        40
    );
}

#[test]
fn vertical_freespace_unchanged_height_is_authoritative() {
    let mut tree = AreaTree::default();
    let root = tree.add(Area {
        width: 30,
        height: 300,
        on_screen: true,
        ..Area::new("Panel")
    });
    let child = tree.add_child(
        root,
        Area {
            kind: AreaKind::Freespace,
            size_mode: SizeMode::Fixed,
            desired: 30,
            width: 30,
            height: 40,
            on_screen: true,
            ..Area::new("Freespace")
        },
    );

    relayout_oriented(&mut tree, root, false);

    assert_eq!(tree[child].height, 40);
    assert_eq!(
        compute_desired_size(&tree, child, &LayoutCtx::new(false)),
        40
    );
}

#[test]
fn button_and_separator_relayout_use_desired() {
    let mut tree = AreaTree::default();
    let root = tree.add(Area {
        width: 300,
        height: 30,
        padding_xlr: 5,
        padding_x: 2,
        on_screen: true,
        ..Area::new("Panel")
    });
    let button = tree.add_child(
        root,
        Area {
            kind: AreaKind::Button { index: 0 },
            size_mode: SizeMode::Fixed,
            desired: 40,
            on_screen: true,
            ..Area::new("Button")
        },
    );
    let separator = tree.add_child(
        root,
        Area {
            kind: AreaKind::Separator { index: 0 },
            size_mode: SizeMode::Fixed,
            desired: 12,
            on_screen: true,
            ..Area::new("Separator")
        },
    );

    relayout(&mut tree, root);

    assert_eq!(tree[button].width, 40);
    assert_eq!(tree[button].x, 5);
    assert_eq!(tree[separator].width, 12);
    assert_eq!(tree[separator].x, 47);
    assert_eq!(
        compute_desired_size(&tree, button, &LayoutCtx::new(true)),
        40
    );
    assert_eq!(
        compute_desired_size(&tree, separator, &LayoutCtx::new(true)),
        12
    );
}

#[test]
fn cross_axis_geometry_change_requests_redraw() {
    let mut tree = AreaTree::default();
    let root = tree.add(Area {
        width: 300,
        height: 30,
        on_screen: true,
        ..Area::new("Panel")
    });
    let child = tree.add_child(root, fixed_area(50));

    relayout(&mut tree, root);
    tree[child].redraw_needed = false;
    tree[root].redraw_needed = false;
    tree[root].height = 40;

    relayout(&mut tree, root);

    assert_eq!(tree[child].height, 40);
    assert!(tree[child].redraw_needed);
}

#[test]
fn fixed_child_cross_change_reruns_widget_resize() {
    let mut tree = AreaTree::default();
    let root = tree.add(Area {
        width: 300,
        height: 30,
        on_screen: true,
        ..Area::new("Panel")
    });
    let child = tree.add_child(
        root,
        Area {
            kind: AreaKind::Button { index: 0 },
            size_mode: SizeMode::Fixed,
            desired: 40,
            on_screen: true,
            ..Area::new("Button")
        },
    );

    relayout(&mut tree, root);
    assert_eq!(tree[child].width, 40);
    assert!(!tree[child].resize_needed);

    // A cross-axis change marks the fixed child for resize; the new desired
    // value proves the widget resize actually ran during this relayout.
    tree[child].desired = 60;
    tree[root].height = 50;
    relayout(&mut tree, root);

    assert_eq!(tree[child].height, 50);
    assert_eq!(tree[child].width, 60);
    assert!(!tree[child].resize_needed);
    assert!(tree[child].redraw_needed);
}

#[test]
fn stable_relayout_does_not_requeue_redraw() {
    let mut tree = AreaTree::default();
    let root = tree.add(Area {
        width: 300,
        height: 30,
        on_screen: true,
        ..Area::new("Panel")
    });
    let child = tree.add_child(root, fixed_area(50));

    relayout(&mut tree, root);
    tree[child].redraw_needed = false;
    tree[root].redraw_needed = false;

    relayout(&mut tree, root);

    assert!(!tree[child].redraw_needed);
    assert!(!tree[child].resize_needed);
    assert_eq!(tree[child].height, 30);
}

#[test]
fn background_index_out_of_range_means_zero_borders() {
    let background = Background {
        border_mask: BorderSides::ALL,
        border_width: 5,
        ..Background::default()
    };
    let backgrounds = [background];
    let mut ctx = LayoutCtx::with_backgrounds(true, &backgrounds);

    let mut tree = AreaTree::default();
    let root = tree.add(Area {
        width: 100,
        height: 30,
        background: 99,
        on_screen: true,
        ..Area::new("Panel")
    });
    let child = tree.add_child(
        root,
        Area {
            background: 99,
            ..fixed_area(10)
        },
    );

    relayout_with_ctx(&mut tree, root, &mut ctx);

    assert_eq!(tree[child].x, 0);
    assert_eq!(tree[child].y, 0);
    assert_eq!(tree[child].width, 10);
    assert_eq!(tree[child].height, 30);
}

#[test]
fn right_border_only_offsets_right_alignment() {
    let background = Background {
        border_mask: BorderSides::RIGHT,
        border_width: 7,
        ..Background::default()
    };
    let backgrounds = [background];
    let mut ctx = LayoutCtx::with_backgrounds(true, &backgrounds);

    let mut tree = AreaTree::default();
    let root = tree.add(Area {
        width: 1000,
        height: 30,
        alignment: Alignment::Right,
        on_screen: true,
        ..Area::new("Panel")
    });
    let child = tree.add_child(root, fixed_area(50));

    relayout_with_ctx(&mut tree, root, &mut ctx);

    // Only the RIGHT side is selected: no left/top/bottom offsets apply.
    assert_eq!(tree[child].x, 943);
    assert_eq!(tree[child].y, 0);
    assert_eq!(tree[child].height, 30);
}

#[test]
fn bottom_border_only_offsets_vertical_right_alignment() {
    let background = Background {
        border_mask: BorderSides::BOTTOM,
        border_width: 6,
        ..Background::default()
    };
    let backgrounds = [background];
    let mut ctx = LayoutCtx::with_backgrounds(false, &backgrounds);

    let mut tree = AreaTree::default();
    let root = tree.add(Area {
        width: 30,
        height: 1000,
        alignment: Alignment::Right,
        on_screen: true,
        ..Area::new("Panel")
    });
    let child = tree.add_child(root, fixed_area(50));

    relayout_with_ctx(&mut tree, root, &mut ctx);

    // Only BOTTOM applies; the vertical left border and top border are zero.
    assert_eq!(tree[child].y, 944);
    assert_eq!(tree[child].x, 0);
    assert_eq!(tree[child].width, 30);
}

#[test]
fn compute_desired_size_fixed_leaf_uses_desired() {
    let ctx = LayoutCtx::new(true);
    let mut tree = AreaTree::default();
    let root = tree.add(Area {
        width: 100,
        height: 30,
        on_screen: true,
        ..Area::new("Panel")
    });
    let fixed = tree.add_child(
        root,
        Area {
            padding_xlr: 4,
            ..fixed_area(70)
        },
    );
    let zero = tree.add_child(
        root,
        Area {
            desired: 0,
            padding_xlr: 4,
            on_screen: true,
            size_mode: SizeMode::Fixed,
            ..Area::new("Zero")
        },
    );

    assert_eq!(compute_desired_size(&tree, fixed, &ctx), 70);
    // Unhandled fixed areas return `desired` even when it is zero, matching
    // the relayout_fixed fallback.
    assert_eq!(compute_desired_size(&tree, zero, &ctx), 0);
    assert_eq!(compute_desired_size(&tree, root, &ctx), 70);
}

#[test]
fn placeholder_kinds_keep_desired_size_equal_to_laid_out_size() {
    let kinds = [
        AreaKind::Panel,
        AreaKind::Button { index: 0 },
        AreaKind::Separator { index: 0 },
        AreaKind::Freespace,
        AreaKind::Clock,
    ];

    for kind in kinds {
        let ctx = LayoutCtx::new(true);
        let mut tree = AreaTree::default();
        let root = tree.add(Area {
            width: 300,
            height: 30,
            on_screen: true,
            ..Area::new("Panel")
        });
        let child = tree.add_child(
            root,
            Area {
                kind,
                size_mode: SizeMode::Fixed,
                desired: 40,
                width: 25,
                height: 30,
                on_screen: true,
                ..Area::new(kind.name())
            },
        );

        relayout(&mut tree, root);

        let desired = compute_desired_size(&tree, child, &ctx);
        assert_eq!(
            desired, tree[child].width,
            "desired/actual mismatch for {kind:?}"
        );
    }
}

fn placed(name: &str, x: i32, y: i32, width: i32, height: i32, on_screen: bool) -> Area {
    Area {
        x,
        y,
        width,
        height,
        on_screen,
        ..Area::new(name)
    }
}

#[test]
fn hit_test_bounds_are_inclusive_and_reject_empty_areas() {
    let ctx = LayoutCtx::new(true);
    let mut tree = AreaTree::default();
    let root = tree.add(placed("Panel", 0, 0, 200, 100, true));
    let child = tree.add_child(root, placed("Child", 50, 20, 50, 40, true));
    let empty = tree.add_child(root, placed("Empty", 0, 0, 0, 30, true));
    let hidden = tree.add_child(root, placed("Hidden", 10, 10, 100, 100, false));
    let grandchild = tree.add_child(child, placed("Grand", 60, 25, 20, 10, true));

    assert!(area_is_under_mouse(&tree, child, 50, 20, &ctx));
    assert!(area_is_under_mouse(&tree, child, 100, 60, &ctx));
    assert!(!area_is_under_mouse(&tree, child, 101, 60, &ctx));
    assert!(!area_is_under_mouse(&tree, child, 100, 61, &ctx));
    assert!(!area_is_under_mouse(&tree, empty, 0, 0, &ctx));
    assert!(!area_is_under_mouse(&tree, hidden, 20, 20, &ctx));

    assert_eq!(find_area_under_mouse(&tree, root, 65, 30, &ctx), grandchild);
    assert_eq!(find_area_under_mouse(&tree, root, 95, 55, &ctx), child);
    assert_eq!(find_area_under_mouse(&tree, root, 10, 10, &ctx), root);
}

#[test]
fn full_width_hit_test_checks_only_the_panel_main_axis() {
    let mut tree = AreaTree::default();
    let area = tree.add(placed("Area", 10, 20, 100, 30, true));
    let hidden = tree.add(placed("Hidden", 10, 20, 100, 30, false));

    let horizontal = LayoutCtx::new(true);
    assert!(full_width_area_is_under_mouse(
        &tree,
        area,
        60,
        999,
        &horizontal
    ));
    assert!(full_width_area_is_under_mouse(
        &tree,
        area,
        110,
        25,
        &horizontal
    ));
    assert!(!full_width_area_is_under_mouse(
        &tree,
        area,
        111,
        25,
        &horizontal
    ));
    assert!(!full_width_area_is_under_mouse(
        &tree,
        area,
        9,
        25,
        &horizontal
    ));
    assert!(!full_width_area_is_under_mouse(
        &tree,
        hidden,
        60,
        25,
        &horizontal
    ));

    let vertical = LayoutCtx::new(false);
    assert!(full_width_area_is_under_mouse(
        &tree, area, 999, 50, &vertical
    ));
    assert!(full_width_area_is_under_mouse(
        &tree, area, 15, 20, &vertical
    ));
    assert!(!full_width_area_is_under_mouse(
        &tree, area, 15, 51, &vertical
    ));
    assert!(!full_width_area_is_under_mouse(
        &tree, area, 15, 19, &vertical
    ));
}

#[test]
fn button_dispatch_changes_then_reports_unchanged() {
    let mut tree = AreaTree::default();
    let root = tree.add(Area {
        width: 100,
        height: 30,
        on_screen: true,
        ..Area::new("Panel")
    });
    let child = tree.add_child(
        root,
        Area {
            kind: AreaKind::Button { index: 0 },
            size_mode: SizeMode::Fixed,
            desired: 40,
            on_screen: true,
            ..Area::new("Button")
        },
    );
    let ctx = LayoutCtx::new(true);

    assert_eq!(ctx.resize_widget(&mut tree, child), ResizeOutcome::Changed);
    assert_eq!(tree[child].width, 40);
    assert_eq!(
        ctx.resize_widget(&mut tree, child),
        ResizeOutcome::Unchanged
    );
}

#[test]
fn separator_dispatch_changes_then_reports_unchanged() {
    let mut tree = AreaTree::default();
    let root = tree.add(Area {
        width: 100,
        height: 30,
        on_screen: true,
        ..Area::new("Panel")
    });
    let child = tree.add_child(
        root,
        Area {
            kind: AreaKind::Separator { index: 0 },
            size_mode: SizeMode::Fixed,
            desired: 12,
            on_screen: true,
            ..Area::new("Separator")
        },
    );
    let ctx = LayoutCtx::new(true);

    assert_eq!(ctx.resize_widget(&mut tree, child), ResizeOutcome::Changed);
    assert_eq!(tree[child].width, 12);
    assert_eq!(
        ctx.resize_widget(&mut tree, child),
        ResizeOutcome::Unchanged
    );
}

#[test]
fn freespace_dispatch_is_handled_noop() {
    let mut tree = AreaTree::default();
    let root = tree.add(Area {
        width: 100,
        height: 30,
        on_screen: true,
        ..Area::new("Panel")
    });
    let child = tree.add_child(
        root,
        Area {
            kind: AreaKind::Freespace,
            size_mode: SizeMode::Fixed,
            desired: 30,
            on_screen: true,
            ..Area::new("Freespace")
        },
    );

    assert_eq!(
        LayoutCtx::new(true).resize_widget(&mut tree, child),
        ResizeOutcome::Unchanged
    );
    assert_eq!(tree[child].width, 0);
}

#[test]
fn unimplemented_kind_dispatch_is_unhandled() {
    let mut tree = AreaTree::default();
    let root = tree.add(Area {
        width: 100,
        height: 30,
        on_screen: true,
        ..Area::new("Panel")
    });
    let child = tree.add_child(
        root,
        Area {
            kind: AreaKind::Tooltip,
            size_mode: SizeMode::Fixed,
            desired: 10,
            on_screen: true,
            ..Area::new("Tooltip")
        },
    );

    assert_eq!(
        LayoutCtx::new(true).resize_widget(&mut tree, child),
        ResizeOutcome::Unhandled
    );
    assert_eq!(tree[child].width, 0);
}

#[test]
fn panel_dispatch_is_unhandled() {
    let mut tree = AreaTree::default();
    let root = tree.add(Area {
        kind: AreaKind::Panel,
        size_mode: SizeMode::Fixed,
        desired: 25,
        width: 0,
        height: 30,
        on_screen: true,
        ..Area::new("Panel")
    });

    assert_eq!(
        LayoutCtx::new(true).resize_widget(&mut tree, root),
        ResizeOutcome::Unhandled
    );
    assert_eq!(tree[root].width, 0);
}

#[test]
fn invalid_add_child_parent_panics_without_mutating_tree() {
    let mut tree = AreaTree::default();
    let root = tree.add(Area::new("Panel"));
    let before = tree.len();

    let result = catch_unwind(AssertUnwindSafe(|| {
        tree.add_child(99, Area::new("Orphan"));
    }));

    let panic = result.expect_err("invalid parent must panic");
    let message = panic
        .downcast_ref::<String>()
        .map(String::as_str)
        .unwrap_or_default();
    assert!(message.contains("invalid parent id"));
    assert_eq!(tree.len(), before);
    assert!(tree.get(before).is_none());
    assert_eq!(tree.children(root).count(), 0);
}
