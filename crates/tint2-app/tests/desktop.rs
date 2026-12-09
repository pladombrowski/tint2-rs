//! Desktop-entry parsing and app-location tests.

use std::fs;
use std::path::{Path, PathBuf};

use tint2_app::desktop::{
    DesktopEntry, app_locations_from_env, expand_exec, find_desktop_file,
    find_desktop_file_in_locations, home_dir_from_env, language_names_from, load_launcher_app_dir,
    load_launcher_specs_in_locations_with_languages, read_desktop_file_from_dir,
    read_desktop_file_with_languages, read_named_desktop_file_in_locations, reload_launcher_specs,
    spec_from_entry,
};

fn fixture(name: &str) -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("../../tests/fixtures/applications")
        .join(name)
}

fn languages(values: &[&str]) -> Vec<String> {
    values.iter().map(|value| (*value).to_owned()).collect()
}

#[test]
fn parses_desktop_entry_and_localized_names() {
    let e = read_desktop_file_with_languages(&fixture("one.desktop"), &languages(&["C"])).unwrap();
    assert_eq!(e.name.as_deref(), Some("Fixture One"));
    assert_eq!(e.generic_name.as_deref(), Some("Test App"));
    assert_eq!(e.icon.as_deref(), Some("fixture-icon"));
    assert_eq!(e.exec.as_deref(), Some("touch /tmp/one %f"));
    assert!(!e.start_in_terminal);
    assert!(e.startup_notification);
    assert_eq!(
        e.path.as_deref(),
        Some(fixture("one.desktop").to_string_lossy().as_ref())
    );
}

#[test]
fn exec_expansion_matches_c_quirks() {
    let mut e = DesktopEntry {
        name: Some("My App".into()),
        icon: Some("myicon".into()),
        exec: Some("run %i %c %u %U %f %F %k %% \\% end".into()),
        ..Default::default()
    };
    expand_exec(&mut e, "/path/app.desktop");
    assert_eq!(
        e.exec.unwrap(),
        "run --icon 'myicon' 'My App'   %f %F   % end"
    );
}

#[test]
fn localized_name_prefers_language_order() {
    let pt_br = read_desktop_file_with_languages(
        &fixture("two.desktop"),
        &languages(&["pt_BR", "pt", "C"]),
    )
    .unwrap();
    assert_eq!(pt_br.name.as_deref(), Some("Fixture Dois"));

    let pt = read_desktop_file_with_languages(&fixture("two.desktop"), &languages(&["pt", "C"]))
        .unwrap();
    assert_eq!(pt.name.as_deref(), Some("Fixture Dois PT"));

    let fallback =
        read_desktop_file_with_languages(&fixture("two.desktop"), &languages(&["fr", "C"]))
            .unwrap();
    assert_eq!(fallback.name.as_deref(), Some("Fixture Two"));
}

#[test]
fn exec_expansion_handles_trailing_percent_lone_backslash_and_missing_icon() {
    let mut entry = DesktopEntry {
        exec: Some("run %".into()),
        ..DesktopEntry::default()
    };
    expand_exec(&mut entry, "/path/a.desktop");
    assert_eq!(entry.exec.as_deref(), Some("run "));

    entry.exec = Some("run \\".into());
    expand_exec(&mut entry, "/path/a.desktop");
    assert_eq!(entry.exec.as_deref(), Some("run \\"));

    entry.exec = Some("run %i end".into());
    entry.icon = None;
    entry.name = Some("Name".into());
    expand_exec(&mut entry, "/path/a.desktop");
    assert_eq!(
        entry.exec.as_deref(),
        Some("run  end"),
        "%i without an Icon disappears"
    );

    entry.exec = Some("%%\\%%k".into());
    expand_exec(&mut entry, "/path/a.desktop");
    assert_eq!(entry.exec.as_deref(), Some("%"));
}

#[test]
fn crlf_duplicate_sections_and_invalid_utf8_are_handled() {
    let dir = tempfile::tempdir().unwrap();

    let crlf = dir.path().join("crlf.desktop");
    fs::write(&crlf, b"[Desktop Entry]\r\nName=CRLF\r\nExec=/bin/crlf\r\n").unwrap();
    let entry = read_desktop_file_with_languages(&crlf, &languages(&["C"])).unwrap();
    assert_eq!(entry.name.as_deref(), Some("CRLF"));
    assert_eq!(entry.exec.as_deref(), Some("/bin/crlf"));

    let duplicate = dir.path().join("duplicate.desktop");
    fs::write(
        &duplicate,
        "[Desktop Entry]\nName=One\nExec=/bin/one\n\
         [Desktop Entry]\nName=Two\nExec=/bin/two\n",
    )
    .unwrap();
    let entry = read_desktop_file_with_languages(&duplicate, &languages(&["C"])).unwrap();
    assert_eq!(entry.name.as_deref(), Some("One"));
    assert_eq!(
        entry.exec.as_deref(),
        Some("/bin/one"),
        "reopening the same section keeps the first Exec"
    );

    let invalid = dir.path().join("invalid-utf8.desktop");
    fs::write(
        &invalid,
        b"[Desktop Entry]\nName=Bad \xff Name\nExec=/bin/valid\n",
    )
    .unwrap();
    let entry = read_desktop_file_with_languages(&invalid, &languages(&["C"])).unwrap();
    assert_eq!(entry.exec.as_deref(), Some("/bin/valid"));
    assert!(entry.name.as_deref().unwrap().contains('\u{fffd}'));
}

#[test]
fn non_utf8_desktop_file_names_keep_their_source_path() {
    use std::ffi::OsString;
    use std::os::unix::ffi::OsStringExt;

    let dir = tempfile::tempdir().unwrap();
    let apps_dir = dir.path().join("applications");
    fs::create_dir_all(&apps_dir).unwrap();
    let path = apps_dir.join(OsString::from_vec(b"bad\xff.desktop".to_vec()));
    fs::write(&path, "[Desktop Entry]\nExec=/bin/nonutf8\n").unwrap();

    let mut config = tint2_config::LauncherConfig::default();
    config
        .apps_dirs
        .push(apps_dir.to_string_lossy().into_owned());
    let specs = load_launcher_specs_in_locations_with_languages(&config, &[], &languages(&["C"]));
    assert_eq!(specs.len(), 1);
    assert_eq!(specs[0].cmd, "/bin/nonutf8");
    assert_eq!(specs[0].source_path, path);

    let reloaded = reload_launcher_specs(&[specs[0].source_path.clone()], &[], &languages(&["C"]));
    assert_eq!(reloaded.len(), 1);
    assert_eq!(
        reloaded[0].as_ref().unwrap().source_path,
        path,
        "theme reload preserves the non-UTF-8 source path"
    );
    fs::remove_file(&path).unwrap();
    let reloaded = reload_launcher_specs(&[specs[0].source_path.clone()], &[], &languages(&["C"]));
    assert!(reloaded[0].is_none());
}

#[test]
fn oversized_desktop_files_are_rejected() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("huge.desktop");
    let mut data = b"[Desktop Entry]\nExec=/bin/true\n".to_vec();
    data.resize(1024 * 1024 + 1, b'x');
    fs::write(&path, data).unwrap();
    let error = read_desktop_file_with_languages(&path, &languages(&["C"]))
        .expect_err("the 1 MiB cap rejects the file");
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidData);
}

#[test]
fn unlocalized_name_wins_only_without_a_better_localized_key() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("order.desktop");
    fs::write(
        &path,
        "[Desktop Entry]\nName=Default\nName[pt]=Portugues\nExec=true\n",
    )
    .unwrap();
    let entry = read_desktop_file_with_languages(&path, &languages(&["pt", "C"])).unwrap();
    assert_eq!(entry.name.as_deref(), Some("Portugues"));

    let path = dir.path().join("later.desktop");
    fs::write(
        &path,
        "[Desktop Entry]\nName=Default\nName[de]=Deutsch\nName[pt]=Portugues\nExec=true\n",
    )
    .unwrap();
    let entry = read_desktop_file_with_languages(&path, &languages(&["de", "pt", "C"])).unwrap();
    assert_eq!(
        entry.name.as_deref(),
        Some("Deutsch"),
        "the earliest language in the list wins"
    );
}

#[test]
fn language_names_match_the_glib_shape() {
    assert_eq!(
        language_names_from(Some("pt_BR:de"), None, None, Some("fr_FR.UTF-8")),
        vec!["pt_BR", "pt", "de", "C"],
        "LANGUAGE wins and LANG is not concatenated"
    );
    assert_eq!(
        language_names_from(
            None,
            Some("sr_RS.UTF-8@latin"),
            Some("pt_BR"),
            Some("en_US.UTF-8")
        ),
        vec!["sr_RS", "sr", "C"],
        "LC_ALL wins over LC_MESSAGES and LANG"
    );
    assert_eq!(
        language_names_from(None, None, Some("pt_BR.UTF-8"), Some("en_US")),
        vec!["pt_BR", "pt", "C"],
        "LC_MESSAGES wins over LANG"
    );
    assert_eq!(
        language_names_from(Some(""), None, None, Some("fr_FR.UTF-8")),
        vec!["fr_FR", "fr", "C"],
        "an empty LANGUAGE falls through"
    );
    assert_eq!(language_names_from(None, None, None, Some("C")), vec!["C"]);
}

#[test]
fn parsing_uses_only_the_desktop_entry_section() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("sections.desktop");
    fs::write(
        &path,
        "Name=Outside\n[Desktop Entry]\nName=Inside\nNoDisplay=true\nExec=/bin/main\n\
         [Desktop Action new]\nName=Action\nExec=action %u\n",
    )
    .unwrap();
    let entry = read_desktop_file_with_languages(&path, &languages(&["C"])).unwrap();
    assert_eq!(entry.name.as_deref(), Some("Inside"));
    assert!(entry.hidden_from_menus);
    assert_eq!(
        entry.exec.as_deref(),
        Some("/bin/main"),
        "the action section must be ignored"
    );
}

#[test]
fn malformed_lines_and_missing_exec_are_handled() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("malformed.desktop");
    fs::write(
        &path,
        "[Desktop Entry]\nignored line\n=empty key\nEmptyValue=\nName= Bad \n\
         Exec =spaced\nTerminal=TRUE\nStartupNotify=no\n",
    )
    .unwrap();
    let entry = read_desktop_file_with_languages(&path, &languages(&["C"]));
    assert!(
        entry.is_err(),
        "keys are not trimmed: 'Exec ' is not 'Exec', so the entry has no command"
    );

    let path = dir.path().join("spaced-values.desktop");
    fs::write(
        &path,
        "[Desktop Entry]\nName= Bad \nExec=/bin/true\nTerminal=TRUE\nStartupNotify=no\n",
    )
    .unwrap();
    let entry = read_desktop_file_with_languages(&path, &languages(&["C"])).unwrap();
    assert_eq!(
        entry.name.as_deref(),
        Some(" Bad "),
        "values are not trimmed"
    );
    assert!(entry.start_in_terminal);
    assert!(!entry.startup_notification);
}

#[test]
fn desktop_entry_defaults_and_missing_exec() {
    let mut entry = DesktopEntry::default();
    assert!(!entry.start_in_terminal);
    assert!(entry.startup_notification, "C default is true");

    entry.exec = Some("run %f".into());
    entry.start_in_terminal = true;

    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("no-exec.desktop");
    fs::write(&path, "[Desktop Entry]\nName=No Exec\n").unwrap();
    assert!(read_desktop_file_with_languages(&path, &languages(&["C"])).is_err());
}

#[test]
fn first_exec_path_icon_win_and_terminal_is_case_insensitive() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("first.desktop");
    fs::write(
        &path,
        "[Desktop Entry]\nExec=/bin/first\nExec=/bin/second\nPath=/first\nPath=/second\n\
         Icon=first-icon\nIcon=second-icon\nTerminal=TrUe\nStartupNotify=False\n",
    )
    .unwrap();
    let entry = read_desktop_file_with_languages(&path, &languages(&["C"])).unwrap();
    assert_eq!(entry.exec.as_deref(), Some("/bin/first"));
    assert_eq!(entry.cwd.as_deref(), Some("/first"));
    assert_eq!(entry.icon.as_deref(), Some("first-icon"));
    assert!(entry.start_in_terminal);
    assert!(!entry.startup_notification);
}

#[test]
fn direct_paths_and_home_are_not_trimmed() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("direct.desktop");
    fs::write(&path, "[Desktop Entry]\nExec=touch /tmp/direct %f\n").unwrap();
    let entry = read_desktop_file_with_languages(&path, &languages(&["C"])).unwrap();
    assert_eq!(entry.exec.as_deref(), Some("touch /tmp/direct %f"));
}

#[test]
fn app_locations_follow_c_order_and_dedupe() {
    let locations = app_locations_from_env(
        Some("/data/home"),
        Some("/home/user"),
        Some("/usr/share:/data/home:/opt/x"),
    );
    assert_eq!(
        locations,
        vec![
            PathBuf::from("/data/home/applications"),
            PathBuf::from("/home/user/.local/share/applications"),
            PathBuf::from("/usr/share/applications"),
            PathBuf::from("/opt/x/applications"),
            PathBuf::from("/usr/local/share/applications"),
            PathBuf::from("/opt/share/applications"),
        ],
        "/data/home is de-duplicated and the built-in paths are appended"
    );

    let none = app_locations_from_env(None, Some("/home/user"), None);
    assert_eq!(
        none[0],
        PathBuf::from("/home/user/.local/share/applications")
    );
    assert_eq!(none[1], PathBuf::from("/usr/local/share/applications"));
}

#[test]
fn home_lookup_falls_back_to_passwd_when_home_is_unset() {
    assert_eq!(
        home_dir_from_env(Some("/home/env")),
        Some("/home/env".to_owned())
    );
    assert_eq!(
        home_dir_from_env(Some("")),
        home_dir_from_env(None),
        "an empty HOME uses the passwd fallback"
    );
    let passwd_home = home_dir_from_env(None).expect("passwd home on this system");
    assert!(!passwd_home.is_empty());
    assert_ne!(passwd_home, "~");
    let locations = app_locations_from_env(None, None, None);
    assert!(
        locations.contains(
            &PathBuf::from(&passwd_home)
                .join(".local")
                .join("share")
                .join("applications")
        ),
        "the passwd home is searched when HOME is unset"
    );
}

#[test]
fn launcher_apps_dir_scans_subdirs_first_then_files_naturally() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("z")).unwrap();
    fs::create_dir(root.join("a10")).unwrap();
    fs::create_dir(root.join("a2")).unwrap();
    for path in [
        "z/z.desktop",
        "a10/ten.desktop",
        "a2/two.desktop",
        "a10.desktop",
        "a2.desktop",
        "b.desktop",
        "ignored.txt",
    ] {
        fs::write(root.join(path), "[Desktop Entry]\nExec=true\n").unwrap();
    }

    let files = load_launcher_app_dir(root);
    let names: Vec<String> = files
        .iter()
        .map(|path| {
            path.strip_prefix(root)
                .unwrap()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    assert_eq!(
        names,
        [
            "a2/two.desktop".to_owned(),
            "a10/ten.desktop".to_owned(),
            "z/z.desktop".to_owned(),
            "a2.desktop".to_owned(),
            "a10.desktop".to_owned(),
            "b.desktop".to_owned(),
        ],
        "subdirectories first, then top-level files, both natural"
    );
}

#[test]
fn named_search_tries_the_direct_file_then_subdirs_naturally() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let langs = languages(&["C"]);
    for subdir in ["b", "a10", "a2"] {
        fs::create_dir(root.join(subdir)).unwrap();
        fs::write(
            root.join(subdir).join("target.desktop"),
            format!("[Desktop Entry]\nName={subdir}\nExec=/bin/{subdir}\n"),
        )
        .unwrap();
    }

    let found = find_desktop_file_in_locations("target.desktop", &[root.to_path_buf()], &langs)
        .expect("recursive subdirectory search");
    assert_eq!(found, root.join("a2").join("target.desktop"));

    fs::write(
        root.join("target.desktop"),
        "[Desktop Entry]\nName=Direct\nExec=/bin/direct\n",
    )
    .unwrap();
    let found = find_desktop_file_in_locations("target.desktop", &[root.to_path_buf()], &langs)
        .expect("direct file search");
    assert_eq!(found, root.join("target.desktop"));

    assert!(
        find_desktop_file_in_locations("missing.desktop", &[root.to_path_buf()], &langs).is_none()
    );
}

#[test]
fn named_lookup_keeps_requested_path_for_exec_expansion() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("sub")).unwrap();
    fs::write(
        root.join("sub/firefox.desktop"),
        "[Desktop Entry]\nExec=run %c\n",
    )
    .unwrap();
    let langs = languages(&["C"]);

    let entry =
        read_named_desktop_file_in_locations("firefox.desktop", &[root.to_path_buf()], &langs)
            .expect("named desktop lookup");
    assert_eq!(entry.path.as_deref(), Some("firefox.desktop"));
    assert_eq!(
        entry.exec.as_deref(),
        Some("run 'firefox.desktop'"),
        "%c quotes the requested name, not the resolved file path"
    );

    let spec = spec_from_entry("firefox.desktop", &entry);
    assert_eq!(spec.tooltip, "run 'firefox.desktop'");
}

#[test]
fn named_item_app_resolves_and_keeps_the_requested_c_argument() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("sub")).unwrap();
    fs::write(
        root.join("sub/firefox.desktop"),
        "[Desktop Entry]\nExec=run %c\n",
    )
    .unwrap();

    let mut config = tint2_config::LauncherConfig::default();
    config.item_apps.push("firefox.desktop".to_owned());
    let specs = load_launcher_specs_in_locations_with_languages(
        &config,
        &[root.to_path_buf()],
        &languages(&["C"]),
    );
    assert_eq!(specs.len(), 1);
    assert!(specs[0].on_screen);
    assert_eq!(specs[0].config_path, "firefox.desktop");
    assert_eq!(specs[0].cmd, "run 'firefox.desktop'");
    assert_eq!(specs[0].tooltip, "run 'firefox.desktop'");
}

#[test]
fn direct_helpers_find_and_read_from_a_directory() {
    let direct = fixture("one.desktop");
    assert_eq!(
        find_desktop_file(direct.to_string_lossy().as_ref()),
        Some(direct.clone())
    );

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir(root.join("sub")).unwrap();
    fs::write(
        root.join("sub/target.desktop"),
        "[Desktop Entry]\nExec=run %c\n",
    )
    .unwrap();
    let (path, entry) = read_desktop_file_from_dir(root, "target.desktop", &languages(&["C"]))
        .expect("recursive from_dir lookup");
    assert_eq!(path, root.join("sub/target.desktop"));
    assert_eq!(entry.path.as_deref(), Some("target.desktop"));
    assert_eq!(entry.exec.as_deref(), Some("run 'target.desktop'"));
}

#[test]
fn launcher_specs_include_item_apps_and_app_dir_expansion() {
    let dir = tempfile::tempdir().unwrap();
    let apps_dir = dir.path().join("applications");
    fs::create_dir_all(apps_dir.join("sub")).unwrap();
    fs::write(
        apps_dir.join("direct.desktop"),
        "[Desktop Entry]\nName=Direct\nGenericName=App\nExec=/bin/direct %f\nIcon=direct-icon\n",
    )
    .unwrap();
    fs::write(
        apps_dir.join("sub/nested.desktop"),
        "[Desktop Entry]\nName=Nested\nExec=/bin/nested\nTerminal=true\n",
    )
    .unwrap();

    let mut config = tint2_config::LauncherConfig::default();
    config
        .item_apps
        .push(fixture("one.desktop").to_string_lossy().into_owned());
    config.item_apps.push("does-not-exist.desktop".to_owned());
    config
        .apps_dirs
        .push(apps_dir.to_string_lossy().into_owned());

    let specs = load_launcher_specs_in_locations_with_languages(&config, &[], &languages(&["C"]));
    assert_eq!(specs.len(), 4, "two item apps plus two discovered files");
    assert_eq!(
        specs[0].config_path,
        fixture("one.desktop").to_string_lossy()
    );
    assert_eq!(specs[0].tooltip, "Fixture One (Test App)");
    assert!(specs[0].on_screen);
    assert!(!specs[1].on_screen, "a missing desktop file stays hidden");
    assert_eq!(specs[1].icon_name, tint2_render::DEFAULT_ICON);
    assert!(specs[1].cmd.is_empty());
    assert_eq!(
        specs[2].config_path,
        apps_dir.join("sub/nested.desktop").to_string_lossy()
    );
    assert!(specs[2].start_in_terminal);
    assert_eq!(
        specs[3].config_path,
        apps_dir.join("direct.desktop").to_string_lossy()
    );
    assert_eq!(specs[3].tooltip, "Direct (App)");
    assert_eq!(specs[3].icon_name, "direct-icon");
}

#[test]
fn recursive_app_scans_stop_at_symlink_loops_and_depth_cap() {
    use std::os::unix::fs::symlink;

    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    fs::create_dir_all(root.join("a/loop")).unwrap();
    fs::remove_dir(root.join("a/loop")).unwrap();
    symlink(root, root.join("a/loop")).unwrap();
    fs::create_dir_all(root.join("a/z")).unwrap();
    fs::write(
        root.join("a/z/target.desktop"),
        "[Desktop Entry]\nExec=/bin/target\n",
    )
    .unwrap();
    let langs = languages(&["C"]);
    assert_eq!(
        find_desktop_file_in_locations("target.desktop", &[root.to_path_buf()], &langs),
        Some(root.join("a/z/target.desktop")),
        "the loop is skipped but sibling subdirectories are still searched"
    );

    let mut deep = root.to_path_buf();
    for index in 0..80 {
        deep = deep.join(format!("d{index}"));
    }
    fs::create_dir_all(&deep).unwrap();
    assert!(
        find_desktop_file_in_locations("missing.desktop", &[root.to_path_buf()], &langs).is_none(),
        "the depth cap stops pathological nesting"
    );

    fs::write(
        root.join("visible.desktop"),
        "[Desktop Entry]\nExec=/bin/visible\n",
    )
    .unwrap();
    let files = load_launcher_app_dir(root);
    assert_eq!(
        files,
        vec![
            root.join("a/z/target.desktop"),
            root.join("visible.desktop")
        ]
    );
}

#[test]
fn launcher_specs_honor_explicit_languages() {
    let mut config = tint2_config::LauncherConfig::default();
    config
        .item_apps
        .push(fixture("two.desktop").to_string_lossy().into_owned());
    let specs = load_launcher_specs_in_locations_with_languages(
        &config,
        &[],
        &languages(&["pt_BR", "pt", "C"]),
    );
    assert_eq!(specs.len(), 1);
    assert_eq!(specs[0].tooltip, "Fixture Dois (Second Test App)");
}

#[test]
fn theme_reload_does_not_rescan_apps_dirs_and_hides_missing_files() {
    let dir = tempfile::tempdir().unwrap();
    let apps_dir = dir.path().join("applications");
    fs::create_dir_all(&apps_dir).unwrap();
    let original = apps_dir.join("one.desktop");
    fs::write(&original, "[Desktop Entry]\nName=One\nExec=/bin/one\n").unwrap();

    let mut config = tint2_config::LauncherConfig::default();
    config
        .apps_dirs
        .push(apps_dir.to_string_lossy().into_owned());
    let langs = languages(&["C"]);
    let specs = load_launcher_specs_in_locations_with_languages(&config, &[], &langs);
    assert_eq!(specs.len(), 1);
    let paths: Vec<PathBuf> = specs.iter().map(|spec| spec.source_path.clone()).collect();

    // A new desktop file discovered by a restart must not appear in the
    // existing icon path list used by a theme reload.
    fs::write(
        apps_dir.join("two.desktop"),
        "[Desktop Entry]\nName=Two\nExec=/bin/two\n",
    )
    .unwrap();
    let reloaded = reload_launcher_specs(&paths, &[], &langs);
    assert_eq!(reloaded.len(), 1, "theme reload keeps the icon count");
    assert!(reloaded[0].is_some());
    assert_eq!(reloaded[0].as_ref().unwrap().source_path, paths[0]);

    // Removing the desktop file hides that existing icon on reload.
    fs::remove_file(&original).unwrap();
    let reloaded = reload_launcher_specs(&paths, &[], &langs);
    assert_eq!(reloaded.len(), 1);
    assert!(reloaded[0].is_none());

    // A restart rescans and would see the new file.
    let restarted = load_launcher_specs_in_locations_with_languages(&config, &[], &langs);
    assert_eq!(restarted.len(), 1);
    assert_eq!(
        restarted[0].config_path,
        apps_dir.join("two.desktop").to_string_lossy()
    );
}
