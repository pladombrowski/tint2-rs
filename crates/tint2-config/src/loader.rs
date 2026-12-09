//! Default configuration path resolution, ported from C
//! `config.c::config_read_default_path`.
//!
//! C resolves the user config first and, when it is missing, copies the first
//! `$XDG_CONFIG_DIRS/tint2/tint2rc` or writes the embedded theme. This module
//! keeps that policy free of parsing so it is testable with explicit paths;
//! [`crate::parse_file`] is the caller's next step.

use std::ffi::OsStr;
use std::fs;
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};

/// Directory below the XDG config roots.
pub const CONFIG_DIR: &str = "tint2";
/// Config file name below the XDG config roots.
pub const CONFIG_FILE: &str = "tint2rc";

/// User config directory: `$XDG_CONFIG_HOME/tint2`, or `~/.config/tint2`.
pub fn user_config_dir() -> Option<PathBuf> {
    let base = match std::env::var_os("XDG_CONFIG_HOME") {
        Some(value) if !value.is_empty() => PathBuf::from(value),
        _ => PathBuf::from(std::env::var_os("HOME")?).join(".config"),
    };
    Some(base.join(CONFIG_DIR))
}

/// User config file path.
pub fn user_config_path() -> Option<PathBuf> {
    Some(user_config_dir()?.join(CONFIG_FILE))
}

/// System config directories from `$XDG_CONFIG_DIRS` (default `/etc/xdg`).
///
/// Empty `:` components are skipped, matching the XDG base-directory rules.
pub fn system_config_dirs() -> Vec<PathBuf> {
    let value = std::env::var_os("XDG_CONFIG_DIRS");
    let raw = match value.as_deref() {
        Some(value) if !value.is_empty() => value,
        _ => return vec![PathBuf::from("/etc/xdg")],
    };
    let mut dirs = Vec::new();
    for component in raw.as_bytes().split(|byte| *byte == b':') {
        if component.is_empty() {
            continue;
        }
        dirs.push(PathBuf::from(OsStr::from_bytes(component)));
    }
    if dirs.is_empty() {
        dirs.push(PathBuf::from("/etc/xdg"));
    }
    dirs
}

/// Candidate system config files in `$XDG_CONFIG_DIRS` order.
pub fn system_config_paths() -> Vec<PathBuf> {
    system_config_dirs()
        .into_iter()
        .map(|dir| dir.join(CONFIG_DIR).join(CONFIG_FILE))
        .collect()
}

/// Resolves the default user config, creating it from the first existing
/// system config or from `embedded` when neither exists.
///
/// The user directory is created with mode `0700`, like C's
/// `g_mkdir_with_parents(..., 0700)`. An existing user config is never
/// rewritten.
pub fn ensure_default_config(embedded: &[u8]) -> io::Result<PathBuf> {
    let user_path = user_config_path()
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "HOME is not set"))?;
    ensure_default_config_at(&user_path, &system_config_paths(), embedded)
}

/// [`ensure_default_config`] with explicit paths, for tests and callers that
/// already resolved the XDG roots.
pub fn ensure_default_config_at(
    user_path: &Path,
    system_paths: &[PathBuf],
    embedded: &[u8],
) -> io::Result<PathBuf> {
    if user_path.exists() {
        return Ok(user_path.to_path_buf());
    }
    if let Some(parent) = user_path.parent() {
        fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(parent)?;
    }
    let system_source = system_paths.iter().find(|path| path.exists());
    match system_source {
        Some(source) => {
            fs::copy(source, user_path)?;
        }
        None => {
            fs::write(user_path, embedded)?;
        }
    }
    Ok(user_path.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::os::unix::fs::PermissionsExt;

    fn tempdir() -> tempfile::TempDir {
        tempfile::tempdir().expect("temporary directory")
    }

    #[test]
    fn existing_user_config_is_never_rewritten() {
        let tmp = tempdir();
        let user = tmp.path().join("user/tint2/tint2rc");
        fs::create_dir_all(user.parent().unwrap()).unwrap();
        fs::write(&user, b"panel_items = T\n").unwrap();
        let system = tmp.path().join("system/tint2/tint2rc");
        ensure_default_config_at(&user, &[system], b"embedded").unwrap();
        assert_eq!(fs::read(&user).unwrap(), b"panel_items = T\n");
    }

    #[test]
    fn first_existing_system_config_is_copied() {
        let tmp = tempdir();
        let user = tmp.path().join("user/tint2/tint2rc");
        let missing = tmp.path().join("missing/tint2/tint2rc");
        let first = tmp.path().join("system-a/tint2/tint2rc");
        let second = tmp.path().join("system-b/tint2/tint2rc");
        fs::create_dir_all(first.parent().unwrap()).unwrap();
        fs::create_dir_all(second.parent().unwrap()).unwrap();
        fs::write(&first, b"system a\n").unwrap();
        fs::write(&second, b"system b\n").unwrap();
        let resolved =
            ensure_default_config_at(&user, &[missing, first.clone(), second], b"embedded")
                .unwrap();
        assert_eq!(resolved, user);
        assert_eq!(fs::read(&user).unwrap(), b"system a\n");
    }

    #[test]
    fn embedded_config_is_written_with_a_private_directory() {
        let tmp = tempdir();
        let user = tmp.path().join("user/tint2/tint2rc");
        ensure_default_config_at(&user, &[], b"embedded config\n").unwrap();
        assert_eq!(fs::read(&user).unwrap(), b"embedded config\n");
        let mode = fs::metadata(user.parent().unwrap())
            .unwrap()
            .permissions()
            .mode();
        assert_eq!(mode & 0o777, 0o700);
    }
}
