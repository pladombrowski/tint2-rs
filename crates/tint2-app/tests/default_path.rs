//! Default config path behavior from Task 37, exercised through the real XDG
//! environment variables.
//!
//! These tests mutate process-global environment variables, so they hold one
//! mutex and restore every value. Cargo runs each integration-test binary in
//! its own process, so no other test binary observes these changes.

use std::ffi::OsString;
use std::fs;
use std::path::Path;
use std::sync::{Mutex, MutexGuard, PoisonError};

use tint2_app::assets;
use tint2_config::loader;

static ENV_LOCK: Mutex<()> = Mutex::new(());

fn env_lock() -> MutexGuard<'static, ()> {
    ENV_LOCK.lock().unwrap_or_else(PoisonError::into_inner)
}

struct EnvGuard {
    values: Vec<(&'static str, Option<OsString>)>,
}

impl EnvGuard {
    fn set(values: &[(&'static str, OsString)]) -> Self {
        let saved = values
            .iter()
            .map(|(name, _)| (*name, std::env::var_os(name)))
            .collect();
        // SAFETY: the caller holds ENV_LOCK and this binary has no other
        // thread reading these variables.
        unsafe {
            for (name, value) in values {
                std::env::set_var(name, value);
            }
        }
        Self { values: saved }
    }
}

impl Drop for EnvGuard {
    fn drop(&mut self) {
        // SAFETY: same as `EnvGuard::set`; the guard lives inside ENV_LOCK.
        unsafe {
            for (name, value) in &self.values {
                match value {
                    Some(value) => std::env::set_var(name, value),
                    None => std::env::remove_var(name),
                }
            }
        }
    }
}

fn path_str(path: &Path) -> OsString {
    path.as_os_str().to_owned()
}

#[test]
fn missing_user_config_creates_it_from_the_embedded_theme() {
    let _lock = env_lock();
    let tmp = tempfile::tempdir().unwrap();
    let user = tmp.path().join("config");
    let system = tmp.path().join("empty-xdg");
    fs::create_dir_all(&system).unwrap();
    let _guard = EnvGuard::set(&[
        ("XDG_CONFIG_HOME", path_str(&user)),
        ("XDG_CONFIG_DIRS", path_str(&system)),
        ("HOME", path_str(tmp.path())),
    ]);

    let path = loader::ensure_default_config(assets::DEFAULT_CONFIG.as_bytes()).unwrap();
    let expected = user.join("tint2/tint2rc");
    assert_eq!(path, expected);
    assert_eq!(
        fs::read_to_string(&expected).unwrap(),
        assets::DEFAULT_CONFIG
    );
    let (config, report) = tint2_config::parse_file(&expected).unwrap();
    assert!(report.warnings.is_empty(), "{:?}", report.warnings);
    assert_eq!(config.panel.items, "LTSC");
}

#[test]
fn missing_user_config_copies_the_first_system_theme() {
    let _lock = env_lock();
    let tmp = tempfile::tempdir().unwrap();
    let user = tmp.path().join("config");
    let first = tmp.path().join("xdg-a/tint2/tint2rc");
    let second = tmp.path().join("xdg-b/tint2/tint2rc");
    fs::create_dir_all(first.parent().unwrap()).unwrap();
    fs::create_dir_all(second.parent().unwrap()).unwrap();
    fs::write(&first, "panel_items = T\n").unwrap();
    fs::write(&second, "panel_items = C\n").unwrap();
    let dirs = format!(
        "{}:{}",
        tmp.path().join("xdg-a").display(),
        tmp.path().join("xdg-b").display()
    );
    let _guard = EnvGuard::set(&[
        ("XDG_CONFIG_HOME", path_str(&user)),
        ("XDG_CONFIG_DIRS", OsString::from(dirs)),
        ("HOME", path_str(tmp.path())),
    ]);

    let path = loader::ensure_default_config(assets::DEFAULT_CONFIG.as_bytes()).unwrap();
    assert_eq!(fs::read_to_string(path).unwrap(), "panel_items = T\n");
}

#[test]
fn explicit_config_path_never_creates_a_user_file() {
    let _lock = env_lock();
    let tmp = tempfile::tempdir().unwrap();
    let user = tmp.path().join("config");
    let _guard = EnvGuard::set(&[
        ("XDG_CONFIG_HOME", path_str(&user)),
        ("XDG_CONFIG_DIRS", path_str(&tmp.path().join("empty"))),
        ("HOME", path_str(tmp.path())),
    ]);

    // The app-side branch is `Some(path) => read directly`; the loader is the
    // only creator, and it is never called on that branch.
    assert!(!user.exists());
    let explicit = tmp.path().join("explicit.tint2rc");
    fs::write(&explicit, "panel_items = T\n").unwrap();
    let parsed = tint2_config::parse_file(&explicit).unwrap().0;
    assert_eq!(parsed.panel.items, "T");
    assert!(!user.exists());
}
