//! `.desktop` entry parsing and application discovery, ported from
//! `tint2/src/launcher/apps-common.c` and `load_launcher_app_dir` in
//! `tint2/src/config.c`.
//!
//! Parsing deliberately keeps C's byte-level quirks: keys and values are not
//! trimmed, an empty key or value invalidates the line, only `[Desktop Entry]`
//! is read, and the first `Exec`, `Path` and `Icon` win. Localized `Name` and
//! `GenericName` keys use GLib's language list and C's index logic, where the
//! earliest matching language wins and an unlocalized key only wins when no
//! better localized key was seen first.

use std::io::{self, Read};
use std::path::{Path, PathBuf};

use tint2_core::strnatcmp::strnatcasecmp;
use tint2_render::DEFAULT_ICON;
use tint2_ui::LauncherSpec;

/// Largest desktop file read before parsing. Larger files are rejected like an
/// invalid entry instead of allocating without a bound.
const MAX_DESKTOP_FILE_BYTES: u64 = 1024 * 1024;

/// Maximum recursive application-directory depth, including symlink loops.
const MAX_APP_RECURSION_DEPTH: usize = 64;

/// One parsed `.desktop` entry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DesktopEntry {
    /// C `DesktopEntry.path`: the direct path passed in, or the requested name
    /// for a named lookup. Used by the `%c` expansion.
    pub path: Option<String>,
    pub name: Option<String>,
    pub generic_name: Option<String>,
    pub icon: Option<String>,
    pub exec: Option<String>,
    /// C `DesktopEntry.cwd`, read from `Path`.
    pub cwd: Option<String>,
    /// C `hidden_from_menus`, read from `NoDisplay`; the launcher ignores it.
    pub hidden_from_menus: bool,
    /// C `start_in_terminal`, from `Terminal`.
    pub start_in_terminal: bool,
    /// C `startup_notification`, from `StartupNotify`; defaults to true.
    pub startup_notification: bool,
}

impl Default for DesktopEntry {
    fn default() -> Self {
        DesktopEntry {
            path: None,
            name: None,
            generic_name: None,
            icon: None,
            exec: None,
            cwd: None,
            hidden_from_menus: false,
            start_in_terminal: false,
            startup_notification: true,
        }
    }
}

/// Splits a desktop line at its first `=`, rejecting an empty key or value.
///
/// No trimming is performed, matching C `parse_dektop_line`; a line with no
/// `=` returns `None`.
fn parse_desktop_line(line: &str) -> Option<(&str, &str)> {
    let (key, value) = line.split_once('=')?;
    if key.is_empty() || value.is_empty() {
        return None;
    }
    Some((key, value))
}

/// Expands the `%` placeholders in `entry.exec`, like C `expand_exec`.
///
/// `%i` becomes `--icon '<Icon>'` when an icon exists, `%c` becomes
/// `'<Name>'` (or `'<path>'` without a name), `%f`/`%F` are preserved for the
/// click path, `%k` and every other `%x` are removed, `%%` removes both
/// characters and `\%` becomes `%`. Quote characters are not escaped, exactly
/// like C.
pub fn expand_exec(entry: &mut DesktopEntry, path: &str) {
    let Some(exec) = entry.exec.take() else {
        return;
    };
    let icon = entry.icon.as_deref();
    let name = entry.name.as_deref();

    let mut result = String::with_capacity(exec.len() + 100);
    let mut chars = exec.chars().peekable();
    while let Some(ch) = chars.next() {
        match ch {
            '\\' => match chars.peek().copied() {
                Some('%') => {
                    chars.next();
                    result.push('%');
                }
                Some(other) => {
                    result.push('\\');
                    result.push(other);
                    chars.next();
                }
                None => result.push('\\'),
            },
            '%' => match chars.next() {
                Some('i') => {
                    if let Some(icon) = icon {
                        result.push_str("--icon '");
                        result.push_str(icon);
                        result.push('\'');
                    }
                }
                Some('c') => {
                    result.push('\'');
                    result.push_str(name.unwrap_or(path));
                    result.push('\'');
                }
                Some('f') => result.push_str("%f"),
                Some('F') => result.push_str("%F"),
                // `%k`, unknown placeholders and a trailing `%` disappear.
                Some(_) | None => {}
            },
            other => result.push(other),
        }
    }
    entry.exec = Some(result);
}

/// Builds the language list the way GLib/`g_get_language_names` does.
///
/// Only the first applicable source is used, in `LANGUAGE`, `LC_ALL`,
/// `LC_MESSAGES`, `LANG` order. `:` separates entries in `LANGUAGE`; each
/// locale loses its `.encoding` and `@modifier`, and both the full and base
/// names are added. `C` is always appended and duplicate names are removed
/// preserving the first occurrence.
pub fn language_names_from(
    language: Option<&str>,
    lc_all: Option<&str>,
    lc_messages: Option<&str>,
    lang: Option<&str>,
) -> Vec<String> {
    let mut result = Vec::new();
    let mut push = |name: &str| {
        if !name.is_empty() && !result.iter().any(|existing| existing == name) {
            result.push(name.to_owned());
        }
    };

    if let Some(value) = language.filter(|value| !value.is_empty()) {
        for token in value.split(':') {
            add_locale_names(token, &mut push);
        }
    } else if let Some(value) = [lc_all, lc_messages, lang]
        .into_iter()
        .flatten()
        .find(|value| !value.is_empty())
    {
        add_locale_names(value, &mut push);
    }
    push("C");
    result
}

/// Adds the full and base forms of one locale token.
fn add_locale_names(value: &str, push: &mut impl FnMut(&str)) {
    let stripped = value.split('@').next().unwrap_or("");
    let full = stripped.split('.').next().unwrap_or("");
    if full.is_empty() {
        return;
    }
    push(full);
    if let Some((base, _)) = full.split_once('_') {
        push(base);
    }
}

/// [`language_names_from`] using the process environment.
pub fn language_names_from_env() -> Vec<String> {
    let value = |name: &str| std::env::var(name).ok();
    language_names_from(
        value("LANGUAGE").as_deref(),
        value("LC_ALL").as_deref(),
        value("LC_MESSAGES").as_deref(),
        value("LANG").as_deref(),
    )
}

/// Reads one `.desktop` file using the process language list.
///
/// Returns [`io::ErrorKind::NotFound`] when the file cannot be opened and
/// [`io::ErrorKind::InvalidData`] when it has no `Exec` key, mirroring C's
/// boolean result.
pub fn read_desktop_file(path: &Path) -> io::Result<DesktopEntry> {
    if path_has_separator(path) {
        read_desktop_file_with_languages(path, &language_names_from_env())
    } else {
        read_named_os_in_locations(
            path.as_os_str(),
            &app_locations(),
            &language_names_from_env(),
        )
    }
}

/// True when the original (possibly non-UTF-8) path contains `/`.
fn path_has_separator(path: &Path) -> bool {
    use std::os::unix::ffi::OsStrExt;
    path.as_os_str().as_bytes().contains(&b'/')
}

/// [`read_desktop_file`] with an explicit language list, for deterministic
/// localization tests.
pub fn read_desktop_file_with_languages(
    path: &Path,
    languages: &[String],
) -> io::Result<DesktopEntry> {
    let desktop_path = path.to_string_lossy().into_owned();
    read_desktop_file_full_path(path, languages, &desktop_path)
}

/// Parses `path` while keeping `desktop_path` as the entry's `path` field and
/// `%c` fallback, matching C's `read_desktop_file` for named searches.
fn read_desktop_file_full_path(
    path: &Path,
    languages: &[String],
    desktop_path: &str,
) -> io::Result<DesktopEntry> {
    let mut file = std::fs::File::open(path)?;
    let mut data = Vec::new();
    file.by_ref()
        .take(MAX_DESKTOP_FILE_BYTES + 1)
        .read_to_end(&mut data)?;
    if data.len() as u64 > MAX_DESKTOP_FILE_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{path:?}: desktop file is larger than 1 MiB"),
        ));
    }
    // Desktop files are byte-oriented in C. Lossy decoding keeps malformed
    // UTF-8 from aborting the parse; ASCII keys and separators still work.
    let text = String::from_utf8_lossy(&data);
    let path_text = path.to_string_lossy();
    let mut entry = DesktopEntry {
        path: Some(desktop_path.to_owned()),
        ..DesktopEntry::default()
    };

    let default_index = languages.len();
    let mut name_index = default_index + 1;
    let mut generic_index = default_index + 1;
    let mut inside_desktop_entry = false;

    for line in text.split('\n') {
        if line.is_empty() {
            continue;
        }
        // Accept Unix and Windows line endings while leaving spaces and tabs
        // in keys/values untouched.
        let line = line.strip_suffix('\r').unwrap_or(line);
        if line.starts_with('[') {
            inside_desktop_entry = line == "[Desktop Entry]";
        }
        if !inside_desktop_entry {
            continue;
        }
        let Some((key, value)) = parse_desktop_line(line) else {
            continue;
        };

        if key.starts_with("Name") {
            if key == "Name" {
                if name_index > default_index {
                    entry.name = Some(value.to_owned());
                    name_index = default_index;
                }
            } else if let Some(index) = language_key_index(key, "Name", languages, name_index) {
                entry.name = Some(value.to_owned());
                name_index = index;
            }
        } else if key.starts_with("GenericName") {
            if key == "GenericName" {
                if generic_index > default_index {
                    entry.generic_name = Some(value.to_owned());
                    generic_index = default_index;
                }
            } else if let Some(index) =
                language_key_index(key, "GenericName", languages, generic_index)
            {
                entry.generic_name = Some(value.to_owned());
                generic_index = index;
            }
        } else if entry.exec.is_none() && key == "Exec" {
            entry.exec = Some(value.to_owned());
        } else if entry.cwd.is_none() && key == "Path" {
            entry.cwd = Some(value.to_owned());
        } else if entry.icon.is_none() && key == "Icon" {
            entry.icon = Some(value.to_owned());
        } else if key == "NoDisplay" {
            entry.hidden_from_menus = value.eq_ignore_ascii_case("true");
        } else if key == "Terminal" {
            entry.start_in_terminal = value.eq_ignore_ascii_case("true");
        } else if key == "StartupNotify" {
            entry.startup_notification = value.eq_ignore_ascii_case("true");
        }
    }

    if entry.exec.is_none() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            format!("{path_text}: no Exec key in [Desktop Entry]"),
        ));
    }
    expand_exec(&mut entry, desktop_path);
    Ok(entry)
}

/// Returns the language index for `key`, if it is `prefix[language]` and better
/// than the current `limit` index, matching C's loop bound `i < index`.
fn language_key_index(
    key: &str,
    prefix: &str,
    languages: &[String],
    limit: usize,
) -> Option<usize> {
    languages
        .iter()
        .take(limit)
        .enumerate()
        .find_map(|(index, language)| {
            let expected = format!("{prefix}[{language}]");
            (key == expected).then_some(index)
        })
}

/// Application directories in C `get_apps_locations` order, from explicit
/// environment values. Empty environment entries are skipped; a missing/empty
/// home uses the passwd fallback and the final list is de-duplicated preserving
/// the first occurrence.
pub fn app_locations_from_env(
    xdg_data_home: Option<&str>,
    home: Option<&str>,
    xdg_data_dirs: Option<&str>,
) -> Vec<PathBuf> {
    let mut locations = Vec::new();
    if let Some(value) = xdg_data_home.filter(|value| !value.is_empty()) {
        locations.push(PathBuf::from(value).join("applications"));
    }
    if let Some(home) = home_dir_from_env(home) {
        locations.push(
            PathBuf::from(home)
                .join(".local")
                .join("share")
                .join("applications"),
        );
    }
    if let Some(value) = xdg_data_dirs {
        for token in value.split(':').filter(|token| !token.is_empty()) {
            locations.push(PathBuf::from(token).join("applications"));
        }
    }
    locations.push(PathBuf::from("/usr/local/share/applications"));
    locations.push(PathBuf::from("/usr/share/applications"));
    locations.push(PathBuf::from("/opt/share/applications"));

    let mut unique = Vec::with_capacity(locations.len());
    for location in locations {
        if !unique.contains(&location) {
            unique.push(location);
        }
    }
    unique
}

/// [`app_locations_from_env`] using the process environment.
///
/// `$HOME` falls back to the passwd entry like GLib `g_get_home_dir`, so
/// `~/.local/share/applications` is still searched when `HOME` is unset.
pub fn app_locations() -> Vec<PathBuf> {
    let value = |name: &str| std::env::var(name).ok();
    app_locations_from_env(
        value("XDG_DATA_HOME").as_deref(),
        value("HOME").as_deref(),
        value("XDG_DATA_DIRS").as_deref(),
    )
}

/// Resolves the application home directory: non-empty `$HOME`, then the
/// passwd entry via [`tint2_core::value::expand_tilde`].
pub fn home_dir_from_env(env_home: Option<&str>) -> Option<String> {
    if let Some(home) = env_home.filter(|home| !home.is_empty()) {
        return Some(home.to_owned());
    }
    let expanded = tint2_core::value::expand_tilde("~");
    (expanded != "~").then_some(expanded)
}

/// Locates `name` through the default application locations.
///
/// A name containing `/` is treated as a direct path and returned only when it
/// is a readable valid entry.
pub fn find_desktop_file(name: &str) -> Option<PathBuf> {
    find_desktop_file_in_locations(name, &app_locations(), &language_names_from_env())
}

/// [`find_desktop_file`] with explicit locations and languages.
pub fn find_desktop_file_in_locations(
    name: &str,
    locations: &[PathBuf],
    languages: &[String],
) -> Option<PathBuf> {
    if name.contains('/') {
        let path = PathBuf::from(name);
        return read_desktop_file_with_languages(&path, languages)
            .ok()
            .map(|_| path);
    }
    for location in locations {
        if let Some(path) =
            find_desktop_path_in_dir(location, std::ffi::OsStr::new(name), languages)
        {
            return Some(path);
        }
    }
    None
}

/// Reads a named desktop file, searching the default app locations.
///
/// The returned entry keeps `name` as its desktop path, so `%c` without a
/// `Name` and the tooltip's Exec fallback quote the requested argument like C,
/// even when the file was found in a subdirectory.
pub fn read_named_desktop_file(name: &str) -> io::Result<DesktopEntry> {
    read_named_os_in_locations(
        std::ffi::OsStr::new(name),
        &app_locations(),
        &language_names_from_env(),
    )
}

/// [`read_named_desktop_file`] with explicit locations and languages.
pub fn read_named_desktop_file_in_locations(
    name: &str,
    locations: &[PathBuf],
    languages: &[String],
) -> io::Result<DesktopEntry> {
    read_named_os_in_locations(std::ffi::OsStr::new(name), locations, languages)
}

fn read_named_os_in_locations(
    name: &std::ffi::OsStr,
    locations: &[PathBuf],
    languages: &[String],
) -> io::Result<DesktopEntry> {
    let display = name.to_string_lossy();
    if display.contains('/') {
        return read_desktop_file_with_languages(Path::new(name), languages);
    }
    for location in locations {
        if let Some(path) = find_desktop_path_in_dir(location, name, languages) {
            return read_desktop_file_full_path(&path, languages, &display);
        }
    }
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        format!("desktop file {display:?} not found in the application directories"),
    ))
}

/// C `read_desktop_file_from_dir`: try the direct child first, then recursive
/// subdirectories in natural case-insensitive order.
///
/// Returns both the found path and the parsed entry; the entry path is
/// `file_name`, matching C's caller-owned `entry->path`.
pub fn read_desktop_file_from_dir(
    dir: &Path,
    file_name: &str,
    languages: &[String],
) -> Option<(PathBuf, DesktopEntry)> {
    let name = std::ffi::OsStr::new(file_name);
    let path = find_desktop_path_in_dir(dir, name, languages)?;
    let entry = read_desktop_file_full_path(&path, languages, file_name).ok()?;
    Some((path, entry))
}

fn find_desktop_path_in_dir(
    dir: &Path,
    file_name: &std::ffi::OsStr,
    languages: &[String],
) -> Option<PathBuf> {
    let mut visited = std::collections::HashSet::new();
    find_desktop_path_in_dir_at(dir, file_name, languages, 0, &mut visited)
}

fn find_desktop_path_in_dir_at(
    dir: &Path,
    file_name: &std::ffi::OsStr,
    languages: &[String],
    depth: usize,
    visited: &mut std::collections::HashSet<PathBuf>,
) -> Option<PathBuf> {
    if depth > MAX_APP_RECURSION_DEPTH {
        return None;
    }
    let canonical = std::fs::canonicalize(dir).unwrap_or_else(|_| dir.to_path_buf());
    if !visited.insert(canonical) {
        return None;
    }
    let display = file_name.to_string_lossy();
    let direct = dir.join(file_name);
    if read_desktop_file_full_path(&direct, languages, &display).is_ok() {
        return Some(direct);
    }

    let mut subdirs = Vec::new();
    if let Ok(entries) = std::fs::read_dir(dir) {
        for entry in entries.flatten() {
            let path = entry.path();
            if path.is_dir() {
                subdirs.push(path);
            }
        }
    }
    sort_natural(&mut subdirs);

    for subdir in subdirs {
        if let Some(found) =
            find_desktop_path_in_dir_at(&subdir, file_name, languages, depth + 1, visited)
        {
            return Some(found);
        }
    }
    None
}

/// C `load_launcher_app_dir`: recurse into subdirectories first, then append
/// the `.desktop` files, both sorted naturally and case-insensitively.
pub fn load_launcher_app_dir(path: &Path) -> Vec<PathBuf> {
    let mut result = Vec::new();
    let mut visited = std::collections::HashSet::new();
    load_launcher_app_dir_into(path, &mut result, 0, &mut visited);
    result
}

fn load_launcher_app_dir_into(
    path: &Path,
    result: &mut Vec<PathBuf>,
    depth: usize,
    visited: &mut std::collections::HashSet<PathBuf>,
) {
    if depth > MAX_APP_RECURSION_DEPTH {
        return;
    }
    let canonical = std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    if !visited.insert(canonical) {
        return;
    }
    let mut subdirs = Vec::new();
    let mut files = Vec::new();
    if let Ok(entries) = std::fs::read_dir(path) {
        for entry in entries.flatten() {
            let child = entry.path();
            if child.is_dir() {
                subdirs.push(child);
            } else if child
                .file_name()
                .is_some_and(|name| name.to_string_lossy().ends_with(".desktop"))
            {
                files.push(child);
            }
        }
    }
    sort_natural(&mut subdirs);
    sort_natural(&mut files);

    for subdir in subdirs {
        load_launcher_app_dir_into(&subdir, result, depth + 1, visited);
    }
    result.extend(files);
}

/// Stable natural case-insensitive sort matching C `g_list_sort` with
/// `strnatcasecmp`.
fn sort_natural(paths: &mut [PathBuf]) {
    paths.sort_by(|left, right| {
        strnatcasecmp(
            &left.file_name().unwrap_or_default().to_string_lossy(),
            &right.file_name().unwrap_or_default().to_string_lossy(),
        )
    });
}

/// Expands the configured launcher item paths into runtime specs.
///
/// Explicit `launcher_item_app` entries come first, followed by each
/// `launcher_apps_dir` expansion. A failed read still produces a hidden spec,
/// matching C's `launcher_reload_icon` error path.
pub fn load_launcher_specs(config: &tint2_config::LauncherConfig) -> Vec<LauncherSpec> {
    load_launcher_specs_in_locations(config, &app_locations())
}

/// [`load_launcher_specs`] with explicit application locations, for tests.
pub fn load_launcher_specs_in_locations(
    config: &tint2_config::LauncherConfig,
    locations: &[PathBuf],
) -> Vec<LauncherSpec> {
    load_launcher_specs_in_locations_with_languages(config, locations, &language_names_from_env())
}

/// [`load_launcher_specs_in_locations`] with an explicit language list.
pub fn load_launcher_specs_in_locations_with_languages(
    config: &tint2_config::LauncherConfig,
    locations: &[PathBuf],
    languages: &[String],
) -> Vec<LauncherSpec> {
    let mut specs = Vec::with_capacity(config.item_apps.len());
    for path in &config.item_apps {
        specs.push(
            read_launcher_spec_in_locations(path, locations, languages)
                .unwrap_or_else(|| LauncherSpec::hidden(path.clone())),
        );
    }
    for directory in &config.apps_dirs {
        for path in load_launcher_app_dir(Path::new(directory)) {
            let display = path.to_string_lossy().into_owned();
            match read_desktop_file_with_languages(&path, languages) {
                Ok(entry) => {
                    specs.push(spec_from_entry_path(&display, &path, &entry));
                }
                Err(error) => {
                    tint2_core::tint2_log!("launcher: could not read {display}: {error}");
                    specs.push(LauncherSpec::hidden_with_source(display, path));
                }
            }
        }
    }
    specs
}

/// Reloads the configured launcher paths without rescanning `apps_dirs`.
///
/// `None` means the desktop file is now unreadable or invalid; the caller
/// hides that icon and keeps its stale command, matching C
/// `launcher_reload_icon`. The original `PathBuf`s preserve non-UTF-8 names.
pub fn reload_launcher_specs(
    paths: &[PathBuf],
    locations: &[PathBuf],
    languages: &[String],
) -> Vec<Option<LauncherSpec>> {
    paths
        .iter()
        .map(|path| read_launcher_spec_path(path, &path.to_string_lossy(), locations, languages))
        .collect()
}

/// Reads one configured launcher path, direct or by name.
pub fn read_launcher_spec_in_locations(
    path: &str,
    locations: &[PathBuf],
    languages: &[String],
) -> Option<LauncherSpec> {
    read_launcher_spec_path(Path::new(path), path, locations, languages)
}

/// Reads one launcher path, direct or by name, keeping the requested display
/// string and the exact source [`Path`] (which may be non-UTF-8).
pub fn read_launcher_spec_path(
    path: &Path,
    display: &str,
    locations: &[PathBuf],
    languages: &[String],
) -> Option<LauncherSpec> {
    let entry = if path_has_separator(path) {
        read_desktop_file_with_languages(path, languages)
    } else {
        read_named_os_in_locations(path.as_os_str(), locations, languages)
    };
    match entry {
        Ok(entry) => Some(spec_from_entry_path(display, path, &entry)),
        Err(error) => {
            tint2_core::tint2_log!("launcher: could not read {display}: {error}");
            None
        }
    }
}

/// Converts a parsed entry into the launcher's icon spec.
pub fn spec_from_entry(config_path: &str, entry: &DesktopEntry) -> LauncherSpec {
    LauncherSpec {
        config_path: config_path.to_owned(),
        source_path: PathBuf::from(config_path),
        cmd: entry.exec.clone().unwrap_or_default(),
        cwd: entry.cwd.clone(),
        start_in_terminal: entry.start_in_terminal,
        startup_notification: entry.startup_notification,
        icon_name: entry
            .icon
            .clone()
            .unwrap_or_else(|| DEFAULT_ICON.to_owned()),
        tooltip: tooltip_text(entry),
        on_screen: true,
    }
}

/// [`spec_from_entry`] with the exact source path used to open the file.
pub fn spec_from_entry_path(
    config_path: &str,
    source_path: &Path,
    entry: &DesktopEntry,
) -> LauncherSpec {
    let mut spec = spec_from_entry(config_path, entry);
    spec.source_path = source_path.to_path_buf();
    spec
}

/// Icon tooltip, exactly C `launcher_reload_icon`.
fn tooltip_text(entry: &DesktopEntry) -> String {
    match (&entry.name, &entry.generic_name) {
        (Some(name), Some(generic)) => format!("{name} ({generic})"),
        (Some(name), None) => name.clone(),
        (None, Some(generic)) => generic.clone(),
        (None, None) => entry.exec.clone().unwrap_or_default(),
    }
}
