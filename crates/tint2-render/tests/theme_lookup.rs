//! Freedesktop icon theme index, inheritance and lookup tests.

use std::path::{Path, PathBuf};

use tint2_render::{IconDir, IconDirType, IconTheme};

const HICOLOR_INDEX: &str = "\
[Icon Theme]
Directories=16x16/apps,32x32/apps

[16x16/apps]
Size=16
Type=Fixed

[32x32/apps]
Size=32
Type=Fixed
";

fn write_file(path: &Path) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, b"").unwrap();
}

fn write_theme(root: &Path, location: &str, name: &str, index: &str) -> PathBuf {
    let dir = root.join(location).join(name);
    std::fs::create_dir_all(&dir).unwrap();
    std::fs::write(dir.join("index.theme"), index).unwrap();
    dir
}

fn write_icon(theme_dir: &Path, relative: &str) -> PathBuf {
    let path = theme_dir.join(relative);
    write_file(&path);
    path
}

fn hicolor_tree(root: &Path) -> PathBuf {
    let dir = write_theme(root, "icons", "hicolor", HICOLOR_INDEX);
    write_icon(&dir, "16x16/apps/foo.png");
    write_icon(&dir, "32x32/apps/foo.png");
    dir
}

#[test]
fn prefers_next_larger_then_closest() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    hicolor_tree(root);
    let mytheme = write_theme(
        root,
        "icons",
        "mytheme",
        "\
[Icon Theme]
Inherits=hicolor
Directories=24x24/apps

[24x24/apps]
Size=24
Type=Fixed
",
    );
    let baz = write_icon(&mytheme, "24x24/apps/baz.png");

    let theme = IconTheme::load("mytheme", root, 96).unwrap();
    assert_eq!(
        theme.lookup("foo", 20).unwrap(),
        root.join("icons/hicolor/32x32/apps/foo.png")
    );
    assert_eq!(
        theme.lookup("foo", 40).unwrap(),
        root.join("icons/hicolor/32x32/apps/foo.png")
    );
    assert_eq!(
        theme.lookup("foo", 16).unwrap(),
        root.join("icons/hicolor/16x16/apps/foo.png")
    );
    assert_eq!(theme.lookup("baz", 24).unwrap(), baz);
}

#[test]
fn inherits_hicolor_and_searches_pixmaps() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    hicolor_tree(root);
    write_theme(root, "icons", "mytheme", "[Icon Theme]\nInherits=hicolor\n");
    let plain = root.join("pixmaps/plain.png");
    write_file(&plain);

    let theme = IconTheme::load("mytheme", root, 96).unwrap();
    assert_eq!(
        theme.lookup("foo", 16).unwrap(),
        root.join("icons/hicolor/16x16/apps/foo.png")
    );
    assert_eq!(theme.lookup("plain", 16).unwrap(), plain);
}

#[test]
fn location_order_prefers_icons_before_pixmaps() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    hicolor_tree(root);
    let under_icons = root.join("icons/plain.png");
    write_file(&under_icons);
    write_file(&root.join("pixmaps/plain.png"));

    let theme = IconTheme::load("hicolor", root, 96).unwrap();
    assert_eq!(theme.lookup("plain", 16).unwrap(), under_icons);
}

#[test]
fn extension_order_is_png_xpm_svg_then_none() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let theme_dir = write_theme(
        root,
        "icons",
        "mytheme",
        "\
[Icon Theme]
Directories=16x16/apps

[16x16/apps]
Size=16
Type=Fixed
",
    );
    let png = write_icon(&theme_dir, "16x16/apps/ext.png");
    let xpm = write_icon(&theme_dir, "16x16/apps/ext.xpm");
    let svg = write_icon(&theme_dir, "16x16/apps/ext.svg");
    let bare = write_icon(&theme_dir, "16x16/apps/bare");

    let theme = IconTheme::load("mytheme", root, 96).unwrap();
    assert_eq!(theme.lookup("ext", 16).unwrap(), png);
    std::fs::remove_file(&png).unwrap();
    theme.clear_cache();
    assert_eq!(theme.lookup("ext", 16).unwrap(), xpm);
    std::fs::remove_file(&xpm).unwrap();
    theme.clear_cache();
    assert_eq!(theme.lookup("ext", 16).unwrap(), svg);
    assert_eq!(theme.lookup("bare", 16).unwrap(), bare);
}

#[test]
fn full_path_and_tilde_icon_names_work() {
    // The `~/` half is covered by `theme::tests::tilde_paths_use_an_explicit_home`
    // without mutating HOME, which would race with parallel tests.
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    hicolor_tree(root);
    let outside = root.join("outside.png");
    write_file(&outside);

    let theme = IconTheme::load("hicolor", root, 96).unwrap();
    assert_eq!(
        theme.lookup(outside.to_str().unwrap(), 16).unwrap(),
        outside
    );
    assert!(
        theme
            .lookup(root.join("missing.png").to_str().unwrap(), 16)
            .is_none()
    );
    // A non-existing absolute name is not re-probed with extensions against
    // the absolute path: C keeps icon names inside the theme paths.
    assert!(
        theme
            .lookup(root.join("outside").to_str().unwrap(), 16)
            .is_none()
    );
}

#[test]
fn directory_distance_fixed_threshold_scalable() {
    let fixed = IconDir {
        name: "fixed".to_owned(),
        size: 16,
        min_size: 16,
        max_size: 16,
        threshold: 2,
        dir_type: IconDirType::Fixed,
    };
    assert_eq!(fixed.distance(16), 0);
    assert_eq!(fixed.distance(20), 4);
    assert_eq!(fixed.distance(4), 12);

    let scalable = IconDir {
        name: "scalable".to_owned(),
        size: 16,
        min_size: 8,
        max_size: 64,
        threshold: 2,
        dir_type: IconDirType::Scalable,
    };
    assert_eq!(scalable.distance(8), 0);
    assert_eq!(scalable.distance(32), 0);
    assert_eq!(scalable.distance(64), 0);
    assert_eq!(scalable.distance(4), 4);
    assert_eq!(scalable.distance(100), 36);

    let threshold = IconDir {
        name: "threshold".to_owned(),
        size: 24,
        min_size: 24,
        max_size: 24,
        threshold: 2,
        dir_type: IconDirType::Threshold,
    };
    assert_eq!(threshold.distance(22), 0);
    assert_eq!(threshold.distance(24), 0);
    assert_eq!(threshold.distance(26), 0);
    assert_eq!(threshold.distance(20), 4);
    assert_eq!(threshold.distance(28), 4);

    // C uses MinSize/MaxSize verbatim outside the band, even when they are
    // inconsistent with Size; the lower side can even go negative.
    let overridden = IconDir {
        name: "overridden".to_owned(),
        size: 24,
        min_size: 16,
        max_size: 32,
        threshold: 2,
        dir_type: IconDirType::Threshold,
    };
    assert_eq!(overridden.distance(10), 6);
    assert_eq!(overridden.distance(20), -4);
    assert_eq!(overridden.distance(40), 8);
}

#[test]
fn index_defaults() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write_theme(
        root,
        "icons",
        "mytheme",
        "\
[Icon Theme]
Directories=size-only,no-size,unknown-type,threshold-set

[size-only]
Size=24

[no-size]
Type=Fixed

[unknown-type]
Size=32
Type=Bogus

[threshold-set]
Size=48
Threshold=5
",
    );

    let theme = IconTheme::load("mytheme", root, 96).unwrap();
    let dirs = theme.theme_directories("mytheme").unwrap();
    assert_eq!(dirs.len(), 4);

    // Size fills MinSize/MaxSize; an absent Type keeps C's initial Threshold.
    assert_eq!(
        (dirs[0].size, dirs[0].min_size, dirs[0].max_size),
        (24, 24, 24)
    );
    assert_eq!(dirs[0].threshold, 2);
    assert_eq!(dirs[0].dir_type, IconDirType::Threshold);

    // No Size leaves the C -1 defaults.
    assert_eq!(
        (dirs[1].size, dirs[1].min_size, dirs[1].max_size),
        (-1, -1, -1)
    );
    assert_eq!(dirs[1].threshold, 2);
    assert_eq!(dirs[1].dir_type, IconDirType::Fixed);

    // Unknown explicit types are Scalable.
    assert_eq!(dirs[2].size, 32);
    assert_eq!(dirs[2].dir_type, IconDirType::Scalable);

    assert_eq!(dirs[3].size, 48);
    assert_eq!(dirs[3].threshold, 5);
    assert_eq!(dirs[3].dir_type, IconDirType::Threshold);
}

#[test]
fn oversized_index_rejects_theme() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let theme_dir = root.join("icons/big");
    std::fs::create_dir_all(theme_dir.join("48x48/apps")).unwrap();
    std::fs::write(theme_dir.join("index.theme"), "#".repeat(256 * 1024 + 1)).unwrap();
    write_icon(&theme_dir, "48x48/apps/foo.png");

    // The oversized index is rejected instead of read or fs-scanned.
    assert!(IconTheme::load("big", root, 96).is_none());
}

#[test]
fn cycle_inherits_does_not_loop() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let a = write_theme(
        root,
        "icons",
        "a",
        "\
[Icon Theme]
Inherits=b
Directories=16x16/apps

[16x16/apps]
Size=16
Type=Fixed
",
    );
    let a_icon = write_icon(&a, "16x16/apps/a.png");
    let b = write_theme(
        root,
        "icons",
        "b",
        "\
[Icon Theme]
Inherits=a
Directories=32x32/apps

[32x32/apps]
Size=32
Type=Fixed
",
    );
    let b_icon = write_icon(&b, "32x32/apps/b.png");

    let theme = IconTheme::load("a", root, 96).unwrap();
    assert_eq!(theme.lookup("a", 16).unwrap(), a_icon);
    assert_eq!(theme.lookup("b", 32).unwrap(), b_icon);
}

#[test]
fn bfs_inheritance_order_breaks_size_ties() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write_theme(root, "icons", "a", "[Icon Theme]\nInherits=b,c\n");
    write_theme(root, "icons", "b", "[Icon Theme]\nInherits=d\n");
    let c = write_theme(
        root,
        "icons",
        "c",
        "\
[Icon Theme]
Directories=16x16/apps

[16x16/apps]
Size=16
Type=Fixed
",
    );
    let c_icon = write_icon(&c, "16x16/apps/same.png");
    let d = write_theme(
        root,
        "icons",
        "d",
        "\
[Icon Theme]
Directories=16x16/apps

[16x16/apps]
Size=16
Type=Fixed
",
    );
    write_icon(&d, "16x16/apps/same.png");

    let theme = IconTheme::load("a", root, 96).unwrap();
    // BFS order is a, b, c, d: c is queued before b's parent d, so c wins the
    // equal-size tie even though d is one level closer to the first parent.
    assert_eq!(theme.lookup("same", 16).unwrap(), c_icon);
}

#[test]
fn no_index_scans_size_directories() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let theme_dir = root.join("icons/plain");
    let foo = write_icon(&theme_dir, "48x48/apps/foo.png");

    let theme = IconTheme::load("plain", root, 96).unwrap();
    assert_eq!(theme.lookup("foo", 48).unwrap(), foo);
    // 48 is the only directory, so it is also the closest for a smaller size.
    assert_eq!(theme.lookup("foo", 20).unwrap(), foo);
}

#[test]
fn no_index_scan_stops_at_directory_cap() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let theme_dir = root.join("icons/many");
    for index in 0..9000 {
        std::fs::create_dir_all(theme_dir.join(format!("{index}x{index}/apps"))).unwrap();
    }

    let theme = IconTheme::load("many", root, 96).unwrap();
    let dirs = theme.theme_directories("many").unwrap();
    assert_eq!(dirs.len(), 4096);
}

#[test]
fn no_index_scan_dedups_across_locations() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    for location in ["icons", ".icons"] {
        std::fs::create_dir_all(root.join(location).join("dup/48x48/apps")).unwrap();
    }

    let theme = IconTheme::load("dup", root, 96).unwrap();
    let dirs = theme.theme_directories("dup").unwrap();
    assert_eq!(dirs.len(), 1);
    assert_eq!(dirs[0].name, "48x48/apps");
}

#[test]
fn fallback_theme_used_when_default_misses() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let mytheme = write_theme(
        root,
        "icons",
        "mytheme",
        "\
[Icon Theme]
Directories=16x16/apps

[16x16/apps]
Size=16
Type=Fixed
",
    );
    let present = write_icon(&mytheme, "16x16/apps/present.png");
    let other = write_theme(
        root,
        "icons",
        "other",
        "\
[Icon Theme]
Directories=32x32/apps

[32x32/apps]
Size=32
Type=Fixed
",
    );
    let bar = write_icon(&other, "32x32/apps/bar.png");

    let theme = IconTheme::load("mytheme", root, 96).unwrap();
    assert_eq!(theme.lookup("present", 16).unwrap(), present);
    assert_eq!(theme.lookup("bar", 16).unwrap(), bar);
}

#[test]
fn fallback_themes_are_discovered_in_sorted_order() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    write_theme(
        root,
        "icons",
        "main",
        "\
[Icon Theme]
Directories=16x16/apps

[16x16/apps]
Size=16
Type=Fixed
",
    );
    let a = write_theme(
        root,
        "icons",
        "aaa",
        "\
[Icon Theme]
Directories=16x16/apps

[16x16/apps]
Size=16
Type=Fixed
",
    );
    let a_icon = write_icon(&a, "16x16/apps/fallback.png");
    let b = write_theme(
        root,
        "icons",
        "bbb",
        "\
[Icon Theme]
Directories=16x16/apps

[16x16/apps]
Size=16
Type=Fixed
",
    );
    write_icon(&b, "16x16/apps/fallback.png");

    let theme = IconTheme::load("main", root, 96).unwrap();
    // Both fallback themes provide the icon; sorted discovery picks aaa first.
    assert_eq!(theme.lookup("fallback", 16).unwrap(), a_icon);
}

#[test]
fn default_icon_fallback() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let mytheme = write_theme(
        root,
        "icons",
        "mytheme",
        "\
[Icon Theme]
Directories=48x48/apps

[48x48/apps]
Size=48
Type=Fixed
",
    );
    let default = write_icon(&mytheme, "48x48/apps/application-x-executable.png");

    let theme = IconTheme::load("mytheme", root, 96).unwrap();
    assert_eq!(theme.lookup("not-here", 16).unwrap(), default);
}

#[test]
fn cache_is_memory_only_and_repeated_lookup_stable() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    hicolor_tree(root);

    let theme = IconTheme::load("hicolor", root, 96).unwrap();
    let before = tree_files(root);
    let first = theme.lookup("foo", 16).unwrap();
    let second = theme.lookup("foo", 16).unwrap();
    assert_eq!(first, second);
    assert_eq!(
        tree_files(root),
        before,
        "lookup must not write a cache file"
    );

    theme.clear_cache();
    assert_eq!(theme.lookup("foo", 16).unwrap(), first);
}

#[test]
fn does_not_exist_returns_none_without_default_icon() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let hicolor = write_theme(root, "icons", "hicolor", HICOLOR_INDEX);
    write_icon(&hicolor, "16x16/apps/foo.png");

    let theme = IconTheme::load("hicolor", root, 96).unwrap();
    assert_eq!(theme.lookup("missing", 16), None);
}

#[test]
fn invalid_index_lines_are_ignored() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let theme_dir = write_theme(
        root,
        "icons",
        "mytheme",
        "\
[Icon Theme]
# full-line comment
garbage without equals
= missing key
Directories=48x48/apps,,32x32/apps
UnknownKey=whatever

[48x48/apps]
Size=not-a-number
Size=48
Type=Bogus
Threshold=also-not-a-number

[not-a-listed-directory]
Size=99
",
    );
    let foo = write_icon(&theme_dir, "48x48/apps/foo.png");

    let theme = IconTheme::load("mytheme", root, 96).unwrap();
    assert_eq!(theme.lookup("foo", 40).unwrap(), foo);
    let dirs = theme.theme_directories("mytheme").unwrap();
    assert_eq!(dirs.len(), 2);
    assert_eq!(dirs[0].name, "48x48/apps");
    assert_eq!(dirs[0].size, 48);
    assert_eq!(dirs[0].threshold, 2);
    assert_eq!(dirs[0].dir_type, IconDirType::Scalable);
    // The unlisted section left `32x32/apps` at its defaults.
    assert_eq!(dirs[1].name, "32x32/apps");
    assert_eq!(dirs[1].size, -1);
}

#[test]
fn empty_name_returns_none() {
    let tmp = tempfile::tempdir().unwrap();
    assert!(IconTheme::load("", tmp.path(), 96).is_none());
}

#[test]
fn non_positive_size_uses_smallest_directory() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    hicolor_tree(root);

    let theme = IconTheme::load("hicolor", root, 96).unwrap();
    let small = root.join("icons/hicolor/16x16/apps/foo.png");
    assert_eq!(theme.lookup("foo", 0).unwrap(), small);
    assert_eq!(theme.lookup("foo", -5).unwrap(), small);
}

#[test]
fn first_theme_wins_equal_size() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let first_theme = write_theme(
        root,
        "icons",
        "a",
        "\
[Icon Theme]
Directories=32x32/apps

[32x32/apps]
Size=32
Type=Fixed
",
    );
    let first = write_icon(&first_theme, "32x32/apps/tie.png");
    let second_theme = write_theme(
        root,
        "icons",
        "b",
        "\
[Icon Theme]
Directories=32x32/apps

[32x32/apps]
Size=32
Type=Fixed
",
    );
    write_icon(&second_theme, "32x32/apps/tie.png");

    let theme = IconTheme::load("a", root, 96).unwrap();
    assert_eq!(theme.lookup("tie", 16).unwrap(), first);
}

#[test]
fn smallest_size_wins_across_themes() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let a = write_theme(
        root,
        "icons",
        "a",
        "\
[Icon Theme]
Inherits=b
Directories=32x32/apps

[32x32/apps]
Size=32
Type=Fixed
",
    );
    write_icon(&a, "32x32/apps/icon.png");
    let b = write_theme(
        root,
        "icons",
        "b",
        "\
[Icon Theme]
Directories=24x24/apps

[24x24/apps]
Size=24
Type=Fixed
",
    );
    let b_icon = write_icon(&b, "24x24/apps/icon.png");

    let theme = IconTheme::load("a", root, 96).unwrap();
    // The inherited theme comes second but offers the smaller next-larger size.
    assert_eq!(theme.lookup("icon", 20).unwrap(), b_icon);
}

#[test]
fn closest_match_can_come_from_later_theme() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    let a = write_theme(
        root,
        "icons",
        "a",
        "\
[Icon Theme]
Inherits=b
Directories=16x16/apps

[16x16/apps]
Size=16
Type=Fixed
",
    );
    write_icon(&a, "16x16/apps/icon.png");
    let b = write_theme(
        root,
        "icons",
        "b",
        "\
[Icon Theme]
Directories=32x32/apps

[32x32/apps]
Size=32
Type=Fixed
",
    );
    let b_icon = write_icon(&b, "32x32/apps/icon.png");

    let theme = IconTheme::load("a", root, 96).unwrap();
    // No directory is large enough for 40, so the smaller distance wins.
    assert_eq!(theme.lookup("icon", 40).unwrap(), b_icon);
}

fn tree_files(root: &Path) -> Vec<PathBuf> {
    let mut files = Vec::new();
    let mut pending = vec![root.to_path_buf()];
    while let Some(directory) = pending.pop() {
        for entry in std::fs::read_dir(&directory).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                pending.push(path);
            } else {
                files.push(path);
            }
        }
    }
    files.sort();
    files
}
