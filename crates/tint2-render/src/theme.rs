//! Freedesktop icon theme loading and in-memory lookup.
//!
//! Ports the theme half of `launcher/icon-theme-common.c`: icon locations,
//! `index.theme` parsing, inheritance, the filesystem fallback scan and the
//! next-larger/closest lookup. The engine is pure Rust and in-memory: no
//! GLib, no imlib and no `~/.cache/tint2/icon.cache`, so a C tint2 running
//! against the same themes is never affected.
//!
//! Lookup proceeds through the C helper's stages: a full path or `~/` path
//! that exists is returned first; otherwise the default themes (requested
//! theme, inherited themes in breadth-first order, then `hicolor`), the
//! lazily loaded fallback themes, and finally unthemed icons directly inside
//! the icon locations. Within each theme the smallest directory at least as
//! large as the request wins; if no directory is large enough, the directory
//! with the smallest distance wins.
//!
//! Declared divergences from C:
//! - the filesystem fallback scan actually works. C tests `index.theme`
//!   instead of each child directory with `g_file_test`, so it never adds a
//!   directory; here, when a theme has no index or the index lists no
//!   directories, every theme directory in every icon location is scanned;
//! - inheritance is breadth-first in `Inherits` order. C inserts parents at
//!   the front of its queue, which interleaves deeper levels differently;
//!   theme order only affects tie-breaking when two themes both provide the
//!   icon;
//! - unthemed locations are searched once, after the fallback themes. C checks
//!   them inside each `get_icon_path_helper` call, so an icon present both
//!   unthemed and in a fallback theme resolves to the unthemed file in C and
//!   to the fallback theme file here;
//! - fallback themes are discovered in sorted name order (C uses `readdir`
//!   order), and filesystem-scanned directories are de-duplicated;
//! - matches are compared across all themes: a later theme wins with a
//!   smaller next-larger size or a smaller directory distance, and only tied
//!   values keep the first theme. C locks each slot to the first theme that
//!   produced a file and then only compares directories inside that theme;
//! - directory ties keep the first directory in `index.theme` order. C sorts
//!   directories by absolute size difference first, which can pick a different
//!   file when two distance values tie;
//! - a non-positive requested size is treated as 0 for matching, so the
//!   smallest directory wins; C passes the raw value and can prefer a
//!   `Size`-less Scalable directory (size -1);
//! - numeric index values and size-directory names must parse as a whole
//!   `i32`; malformed values are ignored instead of C's `sscanf` prefix.
//!   `Size`/`MinSize`/`MaxSize` absent values stay -1, like C;
//! - the final [`DEFAULT_ICON`] search covers the default and fallback themes
//!   only. C reuses `get_icon_path_helper`, which also scans unthemed
//!   locations;
//! - successful lookups are cached in memory, including full-path results but
//!   not the `DEFAULT_ICON` fallback, mirroring C's disk cache policy without
//!   writing it.

use std::collections::{HashMap, HashSet, VecDeque};
use std::ffi::OsStr;
use std::fs;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;
use std::sync::{OnceLock, PoisonError, RwLock};

use tint2_core::log::DEBUG_ICONS;
use tint2_core::tint2_log;
use tint2_core::value::expand_tilde;

/// Icon used when the requested icon cannot be found, like C `DEFAULT_ICON`.
pub const DEFAULT_ICON: &str = "application-x-executable";

/// Extensions tried for each icon, in C `get_icon_extensions` order. SVG is
/// always enabled in Rust.
const EXTENSIONS: [&str; 4] = [".png", ".xpm", ".svg", ""];

/// Largest `index.theme` file read from disk. Larger indexes reject the theme.
const MAX_THEME_INDEX_BYTES: u64 = 256 * 1024;

/// Maximum directories accepted from one or more `Directories` keys.
const MAX_THEME_DIRECTORIES: usize = 4096;

/// Maximum raw directory entries read from a no-index theme directory before
/// sorting. A small multiple of the entry cap bounds transient reads while
/// still giving the scan enough candidates to fill the cap.
const MAX_THEME_SCAN_ENTRIES: usize = MAX_THEME_DIRECTORIES * 2;

/// Maximum inherited theme names accepted from one or more `Inherits` keys.
const MAX_THEME_INHERITS: usize = 64;

/// Maximum fallback themes loaded lazily for one lookup engine.
const MAX_FALLBACK_THEMES: usize = 1024;

/// Icon names longer than this bypass the in-memory lookup cache.
const MAX_CACHE_KEY_BYTES: usize = 1024;

/// Maximum successful lookups kept in memory. Inserting a new key at the cap
/// clears the cache.
const MAX_LOOKUP_CACHE_ENTRIES: usize = 4096;

/// Directory type from the Freedesktop icon theme specification.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IconDirType {
    /// Only the exact `Size` counts.
    Fixed,
    /// The `Size ± Threshold` band counts.
    Threshold,
    /// The `MinSize..=MaxSize` range counts.
    Scalable,
}

/// One directory entry of a theme, relative to `<location>/<theme>`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct IconDir {
    /// Theme-relative path, for example `32x32/apps`.
    pub name: String,
    /// Nominal size in pixels; -1 when the index omits `Size`.
    pub size: i32,
    /// Smallest usable size; defaults to `size` when `Size` is read.
    pub min_size: i32,
    /// Largest usable size; defaults to `size` when `Size` is read.
    pub max_size: i32,
    /// Threshold band for [`IconDirType::Threshold`], 2 by default.
    pub threshold: i32,
    /// Directory type.
    pub dir_type: IconDirType,
}

impl IconDir {
    /// Creates an entry with the C defaults before its section is read.
    fn from_name(name: String) -> Self {
        Self {
            name,
            size: -1,
            min_size: -1,
            max_size: -1,
            threshold: 2,
            dir_type: IconDirType::Threshold,
        }
    }

    /// C `directory_size_distance`: how far `requested` is from this directory.
    ///
    /// `Fixed` uses the absolute size difference, `Scalable` uses the distance
    /// to `MinSize`/`MaxSize`, and `Threshold` uses `Size ± Threshold` with
    /// `MinSize`/`MaxSize` outside the band, exactly like C even when an
    /// inconsistent index makes the result negative.
    pub fn distance(&self, requested: i32) -> i32 {
        let requested = i64::from(requested);
        let size = i64::from(self.size);
        let min_size = i64::from(self.min_size);
        let max_size = i64::from(self.max_size);
        let distance = match self.dir_type {
            IconDirType::Fixed => (size - requested).abs(),
            IconDirType::Scalable => {
                if requested < min_size {
                    min_size - requested
                } else if requested > max_size {
                    requested - max_size
                } else {
                    0
                }
            }
            IconDirType::Threshold => {
                let threshold = i64::from(self.threshold);
                if requested < size - threshold {
                    min_size - requested
                } else if requested > size + threshold {
                    requested - max_size
                } else {
                    0
                }
            }
        };
        // C computes this in `int` and overflows on pathological values; clamp
        // so malformed indexes stay deterministic instead of panicking.
        distance.clamp(i64::from(i32::MIN), i64::from(i32::MAX)) as i32
    }

    /// Applies one key from the directory's section, ignoring unknown or
    /// malformed values.
    fn apply(&mut self, key: &str, value: &str) {
        match key {
            "Size" => {
                if let Some(size) = parse_index_int(value) {
                    self.size = size;
                    if self.max_size == -1 {
                        self.max_size = size;
                    }
                    if self.min_size == -1 {
                        self.min_size = size;
                    }
                }
            }
            "MaxSize" => {
                if let Some(size) = parse_index_int(value) {
                    self.max_size = size;
                }
            }
            "MinSize" => {
                if let Some(size) = parse_index_int(value) {
                    self.min_size = size;
                }
            }
            "Threshold" => {
                if let Some(threshold) = parse_index_int(value) {
                    self.threshold = threshold;
                }
            }
            "Type" => {
                // C defaults to Scalable for any value other than Fixed or
                // Threshold; an absent Type keeps the initial Threshold.
                self.dir_type = match value {
                    "Fixed" => IconDirType::Fixed,
                    "Threshold" => IconDirType::Threshold,
                    _ => IconDirType::Scalable,
                };
            }
            _ => {}
        }
    }
}

/// A parsed theme: its name, inheritance list and directories.
#[derive(Clone, Debug)]
struct Theme {
    name: String,
    inherits: Vec<String>,
    directories: Vec<IconDir>,
}

/// A Freedesktop icon theme lookup engine.
#[derive(Debug)]
pub struct IconTheme {
    name: String,
    /// Diagnostic only: lookup sizes are pixels.
    dpi: i32,
    /// Icon locations in search order.
    locations: Vec<PathBuf>,
    /// Requested theme, inherited themes and `hicolor`, in lookup order.
    themes: Vec<Theme>,
    /// Discovered on the first miss, like C `load_fallbacks`.
    fallback_themes: OnceLock<Vec<Theme>>,
    /// Successful direct lookups keyed by `(icon_name, size)`, bounded to
    /// [`MAX_LOOKUP_CACHE_ENTRIES`].
    cache: RwLock<HashMap<(String, i32), PathBuf>>,
}

impl IconTheme {
    /// Loads `name` with `root` treated as an XDG data directory.
    ///
    /// Search locations are `root/icons`, `root/pixmaps` and `root/.icons`
    /// (existing directories only, de-duplicated, in that order). This is the
    /// constructor used by tests and callers with a custom icon root; use
    /// [`IconTheme::load_system`] for the standard locations.
    ///
    /// Returns `None` when `name` is empty, or when neither the requested
    /// theme nor any inherited theme or `hicolor` exists in the locations.
    pub fn load(name: &str, root: &Path, dpi: i32) -> Option<Self> {
        if name.is_empty() {
            return None;
        }
        Self::with_locations(name, test_locations(root), dpi)
    }

    /// Loads `name` from the standard XDG icon locations, in C order.
    ///
    /// The order is `$XDG_DATA_HOME/.icons`, `~/.icons`,
    /// `~/.local/share/icons`, each `$XDG_DATA_DIRS` entry with `/.icons` and
    /// `/.pixmaps`, then `/usr/local/share/{icons,pixmaps}`,
    /// `/usr/share/{icons,pixmaps}` and `/opt/share/{icons,pixmaps}`. Exact
    /// duplicates are removed preserving the first occurrence.
    /// `$XDG_DATA_DIRS` contributes entries only when it is set and
    /// non-empty; unset and set-empty both contribute nothing, matching C's
    /// `strtok_r` behavior.
    ///
    /// Returns `None` under the same conditions as [`IconTheme::load`].
    pub fn load_system(name: &str, dpi: i32) -> Option<Self> {
        if name.is_empty() {
            return None;
        }
        Self::with_locations(name, standard_locations(), dpi)
    }

    /// Theme name passed to [`IconTheme::load`]/[`IconTheme::load_system`].
    pub fn name(&self) -> &str {
        &self.name
    }

    /// DPI supplied by the caller. Lookup sizes are pixels, so this is
    /// diagnostic only.
    pub fn dpi(&self) -> i32 {
        self.dpi
    }

    /// Returns the parsed directories of a default theme, in index order.
    ///
    /// The requested theme, its inheritance chain and `hicolor` are included;
    /// lazily loaded fallback themes are not. Intended for diagnostics and
    /// tests.
    pub fn theme_directories(&self, theme_name: &str) -> Option<&[IconDir]> {
        self.themes
            .iter()
            .find(|theme| theme.name == theme_name)
            .map(|theme| theme.directories.as_slice())
    }

    /// Looks up `icon_name` at `size` pixels and returns the first match.
    ///
    /// An absolute path, or a `~/` path, that exists is returned directly.
    /// Otherwise the default themes are searched for the smallest directory at
    /// least `size` pixels large; if none contains the icon, the directory
    /// with the smallest distance wins. Fallback themes are loaded on the
    /// first miss, then unthemed icons directly inside the icon locations, and
    /// finally [`DEFAULT_ICON`].
    ///
    /// Successful lookups for the requested name, including fallback themes,
    /// unthemed locations and full paths, are cached in memory keyed by
    /// `(icon_name, size)` and never written to disk. Missing icons and the
    /// `DEFAULT_ICON` fallback are not cached, like C. The cache is bounded to
    /// 4096 entries; inserting a new key at the cap clears it. Icon names
    /// longer than 1024 bytes bypass the cache but are still looked up.
    /// Non-positive sizes are matched as 0.
    ///
    /// Icon names are trusted local values, like C: absolute paths and `..`
    /// components are allowed, and lookup does not confine names to the theme
    /// tree.
    pub fn lookup(&self, icon_name: &str, size: i32) -> Option<PathBuf> {
        let debug = DEBUG_ICONS.load(Ordering::Relaxed);
        if debug {
            tint2_log!("Searching icon {icon_name} size {size}");
        }
        let result = self.lookup_impl(icon_name, size);
        if debug {
            match &result {
                Some(path) => tint2_log!("Found icon: {}", path.display()),
                None => tint2_log!("Icon {icon_name} not found"),
            }
        }
        result
    }

    fn lookup_impl(&self, icon_name: &str, size: i32) -> Option<PathBuf> {
        if let Some(path) = self.cached_path(icon_name, size) {
            return Some(path);
        }

        if let Some(path) = icon_path_from_full_path(icon_name, None) {
            self.remember_path(icon_name, size, &path);
            return Some(path);
        }

        let requested = size.max(0);
        if !icon_name.is_empty() {
            if let Some(path) = self.search_themes(&self.themes, icon_name, requested) {
                self.remember_path(icon_name, size, &path);
                return Some(path);
            }
            if let Some(path) = self.search_themes(self.fallback_themes(), icon_name, requested) {
                self.remember_path(icon_name, size, &path);
                return Some(path);
            }
            if let Some(path) = self.search_unthemed(icon_name) {
                self.remember_path(icon_name, size, &path);
                return Some(path);
            }
            if DEBUG_ICONS.load(Ordering::Relaxed) {
                tint2_log!("Icon {icon_name} not found in themes");
            }
        }

        if let Some(path) = self.search_themes(&self.themes, DEFAULT_ICON, requested) {
            return Some(path);
        }
        self.search_themes(self.fallback_themes(), DEFAULT_ICON, requested)
    }

    /// Drops every cached lookup. Loaded themes and fallback themes stay.
    pub fn clear_cache(&self) {
        self.cache
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .clear();
    }

    fn with_locations(name: &str, locations: Vec<PathBuf>, dpi: i32) -> Option<Self> {
        let mut themes = Vec::new();
        let mut queued = HashSet::new();
        load_themes_helper(name, &locations, &mut themes, &mut queued);
        load_themes_helper("hicolor", &locations, &mut themes, &mut queued);
        if themes.is_empty() {
            return None;
        }
        if DEBUG_ICONS.load(Ordering::Relaxed) {
            for theme in &themes {
                tint2_log!("Searching theme: {}", theme.name);
            }
        }
        Some(Self {
            name: name.to_owned(),
            dpi,
            locations,
            themes,
            fallback_themes: OnceLock::new(),
            cache: RwLock::new(HashMap::new()),
        })
    }

    fn cached_path(&self, icon_name: &str, size: i32) -> Option<PathBuf> {
        if icon_name.len() > MAX_CACHE_KEY_BYTES {
            return None;
        }
        let cache = self.cache.read().unwrap_or_else(PoisonError::into_inner);
        cache
            .get(&(icon_name.to_owned(), size))
            .filter(|path| path.exists())
            .cloned()
    }

    fn remember_path(&self, icon_name: &str, size: i32, path: &Path) {
        if icon_name.len() > MAX_CACHE_KEY_BYTES {
            return;
        }
        let key = (icon_name.to_owned(), size);
        let mut cache = self.cache.write().unwrap_or_else(PoisonError::into_inner);
        // The cache is bounded; clearing at the cap is cheaper and simpler than
        // tracking eviction order and keeps memory proportional to lookups.
        if cache.len() >= MAX_LOOKUP_CACHE_ENTRIES && !cache.contains_key(&key) {
            cache.clear();
        }
        cache.insert(key, path.to_path_buf());
    }

    fn fallback_themes(&self) -> &[Theme] {
        self.fallback_themes
            .get_or_init(|| self.discover_fallback_themes())
    }

    fn discover_fallback_themes(&self) -> Vec<Theme> {
        let mut themes = Vec::new();
        let mut queued: HashSet<String> =
            self.themes.iter().map(|theme| theme.name.clone()).collect();
        'locations: for location in &self.locations {
            for name in sorted_fallback_theme_names(location) {
                if themes.len() >= MAX_FALLBACK_THEMES {
                    break 'locations;
                }
                load_themes_helper(&name, &self.locations, &mut themes, &mut queued);
                if themes.len() > MAX_FALLBACK_THEMES {
                    themes.truncate(MAX_FALLBACK_THEMES);
                    break 'locations;
                }
            }
        }
        themes
    }
}

// ---------------------------------------------------------------------------
// Index parsing
// ---------------------------------------------------------------------------

/// Parses an `index.theme` file.
///
/// Key/value lines are trimmed, full-line `#` comments are ignored, and only
/// `[Icon Theme]` and directory sections listed in `Directories` are read.
/// Repeated `Inherits` and `Directories` keys append like C, but values beyond
/// [`MAX_THEME_INHERITS`] and [`MAX_THEME_DIRECTORIES`] are ignored. Duplicate
/// directory names keep the first entry's index, matching the old linear
/// lookup.
fn parse_index(text: &str, name: &str) -> Theme {
    let mut theme = Theme {
        name: name.to_owned(),
        inherits: Vec::new(),
        directories: Vec::new(),
    };
    let mut directory_indices: HashMap<String, usize> = HashMap::new();
    // C starts in the header, before the first section.
    let mut section: Option<String> = Some("Icon Theme".to_owned());

    for raw_line in text.lines() {
        let line = raw_line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }

        if let Some(section_name) = line
            .strip_prefix('[')
            .and_then(|line| line.strip_suffix(']'))
        {
            section = Some(section_name.to_owned());
            continue;
        }

        let Some((key, value)) = parse_theme_line(line) else {
            continue;
        };
        match section.as_deref() {
            Some("Icon Theme") => match key.as_str() {
                "Inherits" => {
                    let remaining = MAX_THEME_INHERITS.saturating_sub(theme.inherits.len());
                    theme
                        .inherits
                        .extend(split_list(&value).into_iter().take(remaining));
                }
                "Directories" => {
                    let remaining = MAX_THEME_DIRECTORIES.saturating_sub(theme.directories.len());
                    for name in split_list(&value).into_iter().take(remaining) {
                        let index = theme.directories.len();
                        directory_indices.entry(name.clone()).or_insert(index);
                        theme.directories.push(IconDir::from_name(name));
                    }
                }
                _ => {}
            },
            Some(section_name) => {
                if let Some(&index) = directory_indices.get(section_name) {
                    theme.directories[index].apply(&key, &value);
                }
            }
            None => {}
        }
    }

    theme
}

/// Splits a key/value line at the first `=`, trimming both sides.
///
/// Empty keys and values are ignored, matching C `parse_dektop_line`.
fn parse_theme_line(line: &str) -> Option<(String, String)> {
    let (key, value) = line.split_once('=')?;
    let key = key.trim();
    let value = value.trim();
    if key.is_empty() || value.is_empty() {
        return None;
    }
    Some((key.to_owned(), value.to_owned()))
}

/// Splits a comma list, trimming items and dropping empty ones like `strtok`.
fn split_list(value: &str) -> Vec<String> {
    value
        .split(',')
        .map(str::trim)
        .filter(|item| !item.is_empty())
        .map(str::to_owned)
        .collect()
}

/// Whole-value integer parsing for index fields. A malformed value leaves the
/// C default in place instead of setting 0.
fn parse_index_int(value: &str) -> Option<i32> {
    value.parse().ok()
}

/// Scans the size-named directories of a theme that has no usable index.
///
/// For each immediate `<size>` or `<size>x<size>` directory, every immediate
/// subdirectory becomes a Fixed entry `<size-dir>/<subdir>` with
/// `min_size == max_size == size`, matching the intended C
/// `load_theme_from_fs_dir` behavior. Entries already present are skipped, and
/// both the number of entries read and the resulting directory list are
/// bounded by [`MAX_THEME_DIRECTORIES`].
fn scan_theme_dirs(theme_dir: &Path, directories: &mut Vec<IconDir>, seen: &mut HashSet<String>) {
    if directories.len() >= MAX_THEME_DIRECTORIES {
        return;
    }
    let Ok(entries) = fs::read_dir(theme_dir) else {
        return;
    };
    let mut size_dirs: Vec<(String, i32)> = entries
        .take(MAX_THEME_SCAN_ENTRIES)
        .filter_map(Result::ok)
        .filter(|entry| entry.path().is_dir())
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            let size = parse_size_name(&name)?;
            Some((name, size))
        })
        .collect();
    size_dirs.sort_by(|left, right| left.0.cmp(&right.0));

    for (size_name, size) in size_dirs {
        let remaining = MAX_THEME_DIRECTORIES.saturating_sub(directories.len());
        if remaining == 0 {
            return;
        }
        let Ok(entries) = fs::read_dir(theme_dir.join(&size_name)) else {
            continue;
        };
        let mut subdirs: Vec<String> = entries
            .take(remaining)
            .filter_map(Result::ok)
            .filter(|entry| entry.path().is_dir())
            .filter_map(|entry| entry.file_name().into_string().ok())
            .collect();
        subdirs.sort();
        for subdir in subdirs {
            if directories.len() >= MAX_THEME_DIRECTORIES {
                return;
            }
            let name = format!("{size_name}/{subdir}");
            if !seen.insert(name.clone()) {
                continue;
            }
            directories.push(IconDir {
                name,
                size,
                min_size: size,
                max_size: size,
                threshold: 2,
                dir_type: IconDirType::Fixed,
            });
        }
    }
}

/// Parses a size-named directory: `48x48` or `48`.
fn parse_size_name(name: &str) -> Option<i32> {
    if let Some((width, height)) = name.split_once('x') {
        let width = parse_index_int(width)?;
        let height = parse_index_int(height)?;
        if width == height {
            return Some(width);
        }
        return None;
    }
    parse_index_int(name)
}

// ---------------------------------------------------------------------------
// Theme loading and inheritance
// ---------------------------------------------------------------------------

/// Loads `name` and every theme it inherits, breadth-first in `Inherits`
/// order, appending each found theme to `themes`.
///
/// `queued` is shared by all calls (requested theme, `hicolor`, fallbacks) so
/// a theme is attempted only once and cycles terminate, like C
/// `load_themes_helper`.
fn load_themes_helper(
    name: &str,
    locations: &[PathBuf],
    themes: &mut Vec<Theme>,
    queued: &mut HashSet<String>,
) {
    if name.is_empty() || !queued.insert(name.to_owned()) {
        return;
    }

    let mut queue = VecDeque::from([name.to_owned()]);
    while let Some(theme_name) = queue.pop_front() {
        let Some(theme) = load_theme(&theme_name, locations) else {
            continue;
        };
        for parent in &theme.inherits {
            if queued.insert(parent.clone()) {
                queue.push_back(parent.clone());
            }
        }
        themes.push(theme);
    }
}

/// Loads one theme, without following inheritance.
///
/// The first existing `<location>/<name>/index.theme` wins. If no index exists
/// or it lists no directories, every `<location>/<name>` in every location is
/// scanned for size-named directories instead. Returns `None` when the theme
/// has no index and no theme directory anywhere, or when the first index
/// exceeds [`MAX_THEME_INDEX_BYTES`].
fn load_theme(name: &str, locations: &[PathBuf]) -> Option<Theme> {
    let mut theme = None;
    for location in locations {
        let index = join_component(location, name).join("index.theme");
        if index.is_file() {
            let Ok(metadata) = fs::metadata(&index) else {
                break;
            };
            if metadata.len() > MAX_THEME_INDEX_BYTES {
                // An oversized index rejects the theme instead of falling back
                // to a filesystem scan; it is never read.
                return None;
            }
            let Some(text) = read_text_limited(&index, MAX_THEME_INDEX_BYTES) else {
                break;
            };
            theme = Some(parse_index(&text, name));
            break;
        }
    }

    let needs_scan = theme
        .as_ref()
        .is_none_or(|theme| theme.directories.is_empty());
    if needs_scan {
        let mut directories = Vec::new();
        let mut seen: HashSet<String> = HashSet::new();
        let mut found_theme_dir = false;
        for location in locations {
            let theme_dir = join_component(location, name);
            if theme_dir.is_dir() {
                found_theme_dir = true;
                scan_theme_dirs(&theme_dir, &mut directories, &mut seen);
            }
        }
        match theme.as_mut() {
            Some(theme) => theme.directories = directories,
            None if found_theme_dir => {
                theme = Some(Theme {
                    name: name.to_owned(),
                    inherits: Vec::new(),
                    directories,
                });
            }
            None => {}
        }
    }

    theme
}

/// Opens `path` and reads at most `limit` bytes as UTF-8.
///
/// The opened handle is checked for regular-file type and size, and the read
/// is capped at `limit + 1`, so a file growing after the caller's metadata
/// check cannot force an unbounded read.
fn read_text_limited(path: &Path, limit: u64) -> Option<String> {
    let file = fs::File::open(path).ok()?;
    let metadata = file.metadata().ok()?;
    if !metadata.is_file() || metadata.len() > limit {
        return None;
    }
    let mut text = String::new();
    file.take(limit + 1).read_to_string(&mut text).ok()?;
    if text.len() as u64 > limit {
        return None;
    }
    Some(text)
}

/// Sorted immediate child directory names of `location` that contain an
/// `index.theme`, used to make fallback discovery deterministic.
///
/// At most [`MAX_FALLBACK_THEMES`] names are collected per location before
/// sorting; the outer fallback loop also caps the loaded themes.
fn sorted_fallback_theme_names(location: &Path) -> Vec<String> {
    let Ok(entries) = fs::read_dir(location) else {
        return Vec::new();
    };
    let mut names: Vec<String> = entries
        .filter_map(Result::ok)
        .filter(|entry| entry.path().is_dir())
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| location.join(name).join("index.theme").is_file())
        .take(MAX_FALLBACK_THEMES)
        .collect();
    names.sort();
    names
}

// ---------------------------------------------------------------------------
// Icon locations
// ---------------------------------------------------------------------------

/// Standard icon locations in C `get_icon_locations` order.
fn standard_locations() -> Vec<PathBuf> {
    let data_home = std::env::var_os("XDG_DATA_HOME");
    let data_dirs = std::env::var_os("XDG_DATA_DIRS");
    let home = home_path();
    locations_from_env(data_home.as_deref(), data_dirs.as_deref(), home.as_deref())
}

/// Builds the standard location list from explicit environment values.
///
/// Separated from [`standard_locations`] so tests can cover the order without
/// mutating process-wide environment variables.
fn locations_from_env(
    data_home: Option<&OsStr>,
    data_dirs: Option<&OsStr>,
    home: Option<&Path>,
) -> Vec<PathBuf> {
    let mut locations = Vec::new();

    if let Some(value) = data_home {
        for path in colon_paths(value) {
            locations.push(path.join(".icons"));
        }
    }

    if let Some(home) = home {
        locations.push(home.join(".icons"));
        locations.push(home.join(".local/share/icons"));
    }

    if let Some(value) = data_dirs {
        for path in colon_paths(value) {
            locations.push(path.join(".icons"));
            locations.push(path.join(".pixmaps"));
        }
    }

    for path in [
        "/usr/local/share/icons",
        "/usr/local/share/pixmaps",
        "/usr/share/icons",
        "/usr/share/pixmaps",
        "/opt/share/icons",
        "/opt/share/pixmaps",
    ] {
        locations.push(PathBuf::from(path));
    }

    dedup_paths(locations)
}

/// Splits a colon-separated `OsStr` into non-empty paths, like `strtok_r`.
fn colon_paths(value: &OsStr) -> Vec<PathBuf> {
    use std::os::unix::ffi::OsStrExt;

    value
        .as_bytes()
        .split(|byte| *byte == b':')
        .filter(|token| !token.is_empty())
        .map(|token| PathBuf::from(OsStr::from_bytes(token)))
        .collect()
}

/// Removes exact duplicate paths, keeping the first occurrence.
fn dedup_paths(paths: Vec<PathBuf>) -> Vec<PathBuf> {
    let mut deduped = Vec::with_capacity(paths.len());
    for path in paths {
        if !deduped.contains(&path) {
            deduped.push(path);
        }
    }
    deduped
}

/// Appends a theme-relative component like C's `snprintf("%s/%s")`.
///
/// C concatenates strings, so a component that starts with `/` stays inside
/// the preceding directory (the doubled separator is normalized by the file
/// system). `Path::join` would instead replace the base with the absolute
/// component, so leading separators are trimmed here.
fn join_component(base: &Path, component: &str) -> PathBuf {
    base.join(component.trim_start_matches('/'))
}

/// Home directory as expanded from `~`, without touching process state.
fn home_path() -> Option<PathBuf> {
    let home = expand_tilde("~");
    if home == "~" {
        None
    } else {
        Some(PathBuf::from(home))
    }
}

/// Test/custom-root locations: `root/icons`, `root/pixmaps`, `root/.icons`.
fn test_locations(root: &Path) -> Vec<PathBuf> {
    let mut locations = Vec::new();
    for name in ["icons", "pixmaps", ".icons"] {
        let path = root.join(name);
        if path.is_dir() && !locations.contains(&path) {
            locations.push(path);
        }
    }
    locations
}

// ---------------------------------------------------------------------------
// Lookup
// ---------------------------------------------------------------------------

impl IconTheme {
    /// Searches `themes` for `icon_name`.
    ///
    /// It keeps the smallest directory whose nominal size is at least
    /// `requested` and the directory with the smallest distance. Strict
    /// comparisons keep the first theme, then the first directory, on ties;
    /// only directories that actually contain the icon participate.
    fn search_themes(&self, themes: &[Theme], icon_name: &str, requested: i32) -> Option<PathBuf> {
        let mut next_larger: Option<(i32, PathBuf)> = None;
        let mut closest: Option<(i32, PathBuf)> = None;

        for theme in themes {
            for directory in &theme.directories {
                let distance = directory.distance(requested);
                let larger = directory.size >= requested
                    && next_larger
                        .as_ref()
                        .is_none_or(|(size, _)| directory.size < *size);
                let closer = closest.as_ref().is_none_or(|(best, _)| distance < *best);
                if !larger && !closer {
                    continue;
                }

                let Some(path) = self.find_in_theme(theme, directory, icon_name) else {
                    continue;
                };
                if larger {
                    next_larger = Some((directory.size, path.clone()));
                }
                if closer {
                    closest = Some((distance, path));
                }
            }
        }

        next_larger
            .map(|(_, path)| path)
            .or_else(|| closest.map(|(_, path)| path))
    }

    /// Checks every location and extension for one theme directory. The first
    /// existing path in location-major, extension-minor order wins.
    fn find_in_theme(
        &self,
        theme: &Theme,
        directory: &IconDir,
        icon_name: &str,
    ) -> Option<PathBuf> {
        for location in &self.locations {
            let theme_dir = join_component(location, &theme.name);
            let directory_path = join_component(&theme_dir, &directory.name);
            for extension in EXTENSIONS {
                let path = join_component(&directory_path, &format!("{icon_name}{extension}"));
                if path.exists() {
                    return Some(path);
                }
            }
        }
        None
    }

    /// Searches `<location>/<icon_name><extension>` directly.
    fn search_unthemed(&self, icon_name: &str) -> Option<PathBuf> {
        for location in &self.locations {
            for extension in EXTENSIONS {
                let path = join_component(location, &format!("{icon_name}{extension}"));
                if path.exists() {
                    return Some(path);
                }
            }
        }
        None
    }
}

/// C `icon_path_from_full_path`: accepts an existing absolute path or an
/// existing `~/` path.
///
/// `home` is an explicit override used by tests; production passes `None` and
/// uses [`tint2_core::value::expand_tilde`].
fn icon_path_from_full_path(icon_name: &str, home: Option<&Path>) -> Option<PathBuf> {
    let direct = Path::new(icon_name);
    if direct.is_absolute() && direct.exists() {
        return Some(direct.to_path_buf());
    }

    let expanded = match home {
        Some(home) => expand_icon_path(icon_name, home),
        None => {
            let expanded = PathBuf::from(expand_tilde(icon_name));
            if expanded.is_absolute() {
                Some(expanded)
            } else {
                None
            }
        }
    }?;

    if expanded.is_absolute() && expanded.exists() {
        Some(expanded)
    } else {
        None
    }
}

/// Expands `~` and `~/...` with an explicit home directory.
fn expand_icon_path(icon_name: &str, home: &Path) -> Option<PathBuf> {
    if icon_name == "~" {
        Some(home.to_path_buf())
    } else {
        icon_name.strip_prefix("~/").map(|rest| home.join(rest))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tilde_paths_use_an_explicit_home() {
        let home = tempfile::tempdir().unwrap();
        std::fs::create_dir(home.path().join("icons")).unwrap();
        let icon = home.path().join("icons/foo.png");
        std::fs::write(&icon, b"").unwrap();

        assert_eq!(
            icon_path_from_full_path("~/icons/foo.png", Some(home.path())),
            Some(icon)
        );
        assert_eq!(
            icon_path_from_full_path("~/missing.png", Some(home.path())),
            None
        );
        assert_eq!(
            icon_path_from_full_path("relative.png", Some(home.path())),
            None
        );
        assert_eq!(icon_path_from_full_path("~~/x", Some(home.path())), None);
    }

    #[test]
    fn system_locations_match_c_order() {
        let locations = locations_from_env(
            Some(OsStr::new("/xdg/home")),
            Some(OsStr::new("/data/a:/data/b")),
            Some(Path::new("/home/user")),
        );
        assert_eq!(
            locations,
            vec![
                PathBuf::from("/xdg/home/.icons"),
                PathBuf::from("/home/user/.icons"),
                PathBuf::from("/home/user/.local/share/icons"),
                PathBuf::from("/data/a/.icons"),
                PathBuf::from("/data/a/.pixmaps"),
                PathBuf::from("/data/b/.icons"),
                PathBuf::from("/data/b/.pixmaps"),
                PathBuf::from("/usr/local/share/icons"),
                PathBuf::from("/usr/local/share/pixmaps"),
                PathBuf::from("/usr/share/icons"),
                PathBuf::from("/usr/share/pixmaps"),
                PathBuf::from("/opt/share/icons"),
                PathBuf::from("/opt/share/pixmaps"),
            ]
        );
    }

    #[test]
    fn system_locations_unset_data_dirs_contribute_nothing() {
        let locations = locations_from_env(
            Some(OsStr::new("/usr/share")),
            None,
            Some(Path::new("/home/user")),
        );
        assert_eq!(
            locations,
            vec![
                PathBuf::from("/usr/share/.icons"),
                PathBuf::from("/home/user/.icons"),
                PathBuf::from("/home/user/.local/share/icons"),
                PathBuf::from("/usr/local/share/icons"),
                PathBuf::from("/usr/local/share/pixmaps"),
                PathBuf::from("/usr/share/icons"),
                PathBuf::from("/usr/share/pixmaps"),
                PathBuf::from("/opt/share/icons"),
                PathBuf::from("/opt/share/pixmaps"),
            ]
        );
    }

    #[test]
    fn empty_environment_entries_contribute_nothing() {
        for data_dirs in ["", ":", "::"] {
            let locations =
                locations_from_env(Some(OsStr::new("")), Some(OsStr::new(data_dirs)), None);
            assert_eq!(
                locations,
                fixed_icon_locations(),
                "XDG_DATA_DIRS={data_dirs:?}"
            );
        }
    }

    #[test]
    fn system_locations_dedup_exact_paths() {
        let locations = locations_from_env(
            Some(OsStr::new("/usr/share")),
            Some(OsStr::new("/usr/share:/opt/share")),
            None,
        );
        assert_eq!(
            locations,
            vec![
                PathBuf::from("/usr/share/.icons"),
                PathBuf::from("/usr/share/.pixmaps"),
                PathBuf::from("/opt/share/.icons"),
                PathBuf::from("/opt/share/.pixmaps"),
                PathBuf::from("/usr/local/share/icons"),
                PathBuf::from("/usr/local/share/pixmaps"),
                PathBuf::from("/usr/share/icons"),
                PathBuf::from("/usr/share/pixmaps"),
                PathBuf::from("/opt/share/icons"),
                PathBuf::from("/opt/share/pixmaps"),
            ]
        );
    }

    #[test]
    fn fallback_theme_names_are_sorted_and_filtered() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        for name in ["bbb", "aaa"] {
            let theme = root.join(name);
            std::fs::create_dir_all(&theme).unwrap();
            std::fs::write(theme.join("index.theme"), b"").unwrap();
        }
        std::fs::create_dir(root.join("ccc")).unwrap();
        std::fs::write(root.join("plain-file"), b"").unwrap();

        assert_eq!(
            sorted_fallback_theme_names(root),
            vec!["aaa".to_owned(), "bbb".to_owned()]
        );
    }

    #[test]
    fn fallback_theme_name_scan_is_capped() {
        let dir = tempfile::tempdir().unwrap();
        for index in 0..(MAX_FALLBACK_THEMES + 8) {
            let theme = dir.path().join(format!("t{index:05}"));
            std::fs::create_dir_all(&theme).unwrap();
            std::fs::write(theme.join("index.theme"), b"").unwrap();
        }

        let names = sorted_fallback_theme_names(dir.path());
        assert_eq!(names.len(), MAX_FALLBACK_THEMES);
        assert!(names.windows(2).all(|pair| pair[0] <= pair[1]));
    }

    #[test]
    fn parse_index_caps_directories_and_inherits() {
        let inherits: Vec<String> = (0..100).map(|index| format!("p{index}")).collect();
        let directories: Vec<String> = (0..5000).map(|index| format!("d{index}")).collect();
        let text = format!(
            "[Icon Theme]\nInherits={}\nDirectories={}\n",
            inherits.join(","),
            directories.join(",")
        );

        let theme = parse_index(&text, "big");
        assert_eq!(theme.inherits.len(), MAX_THEME_INHERITS);
        assert_eq!(theme.directories.len(), MAX_THEME_DIRECTORIES);
    }

    #[test]
    fn duplicate_directories_keep_first_entry() {
        let theme = parse_index(
            "[Icon Theme]\nDirectories=dup,dup\n\n[dup]\nSize=24\nType=Fixed\n",
            "dup",
        );
        assert_eq!(theme.directories.len(), 2);
        assert_eq!(theme.directories[0].size, 24);
        assert_eq!(theme.directories[1].size, -1);
    }

    #[test]
    fn lookup_cache_is_bounded() {
        let dir = tempfile::tempdir().unwrap();
        let theme_dir = dir.path().join("icons/hicolor");
        std::fs::create_dir_all(theme_dir.join("16x16/apps")).unwrap();
        std::fs::write(
            theme_dir.join("index.theme"),
            "[Icon Theme]\nDirectories=16x16/apps\n\n[16x16/apps]\nSize=16\nType=Fixed\n",
        )
        .unwrap();
        std::fs::write(theme_dir.join("16x16/apps/foo.png"), b"").unwrap();

        let theme = IconTheme::load("hicolor", dir.path(), 96).unwrap();
        for size in 1..=MAX_LOOKUP_CACHE_ENTRIES as i32 + 1 {
            assert!(theme.lookup("foo", size).is_some(), "size {size}");
        }
        let len = theme.cache.read().unwrap().len();
        assert!(len > 0);
        assert!(len <= MAX_LOOKUP_CACHE_ENTRIES);
    }

    #[test]
    fn long_cache_keys_bypass_cache() {
        let dir = tempfile::tempdir().unwrap();
        let theme_dir = dir.path().join("icons/hicolor");
        std::fs::create_dir_all(theme_dir.join("16x16/apps")).unwrap();
        std::fs::write(
            theme_dir.join("index.theme"),
            "[Icon Theme]\nDirectories=16x16/apps\n\n[16x16/apps]\nSize=16\nType=Fixed\n",
        )
        .unwrap();
        std::fs::write(theme_dir.join("16x16/apps/foo.png"), b"").unwrap();

        let theme = IconTheme::load("hicolor", dir.path(), 96).unwrap();
        let long_name = "a".repeat(MAX_CACHE_KEY_BYTES + 1);
        theme.remember_path(&long_name, 16, Path::new("/tmp/icon.png"));
        assert!(theme.cache.read().unwrap().is_empty());
        assert!(theme.cached_path(&long_name, 16).is_none());
        // The lookup still searches; it only skips the cache.
        assert!(theme.lookup(&long_name, 16).is_none());
    }

    fn fixed_icon_locations() -> Vec<PathBuf> {
        [
            "/usr/local/share/icons",
            "/usr/local/share/pixmaps",
            "/usr/share/icons",
            "/usr/share/pixmaps",
            "/opt/share/icons",
            "/opt/share/pixmaps",
        ]
        .into_iter()
        .map(PathBuf::from)
        .collect()
    }
}
