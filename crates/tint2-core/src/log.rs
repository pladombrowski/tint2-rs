//! tint2-compatible logging and debug switches.

use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, Ordering};

pub static DEBUG_GEOMETRY: AtomicBool = AtomicBool::new(false);
pub static DEBUG_GRADIENTS: AtomicBool = AtomicBool::new(false);
pub static DEBUG_ICONS: AtomicBool = AtomicBool::new(false);
pub static DEBUG_FPS: AtomicBool = AtomicBool::new(false);
pub static DEBUG_FRAMES: AtomicBool = AtomicBool::new(false);
pub static DEBUG_TIMERS: AtomicBool = AtomicBool::new(false);
pub static DEBUG_EXECUTORS: AtomicBool = AtomicBool::new(false);
pub static DEBUG_BLINK: AtomicBool = AtomicBool::new(false);
pub static SYSTRAY_PROFILING: AtomicBool = AtomicBool::new(false);

/// FPS threshold below which tracing events are printed when `DEBUG_FPS` is set.
pub static TRACING_FPS_THRESHOLD: OnceLock<f64> = OnceLock::new();

const DEFAULT_TRACING_FPS_THRESHOLD: f64 = 60.0;

fn env_flag(name: &str) -> bool {
    std::env::var_os(name).is_some()
}

/// Initializes the debug switches from the environment, mirroring C's `handle_env_vars`.
pub fn init_from_env() {
    DEBUG_GEOMETRY.store(env_flag("DEBUG_GEOMETRY"), Ordering::Relaxed);
    DEBUG_GRADIENTS.store(env_flag("DEBUG_GRADIENTS"), Ordering::Relaxed);
    DEBUG_ICONS.store(env_flag("DEBUG_ICONS"), Ordering::Relaxed);
    DEBUG_FPS.store(env_flag("DEBUG_FPS"), Ordering::Relaxed);
    DEBUG_FRAMES.store(env_flag("DEBUG_FRAMES"), Ordering::Relaxed);
    DEBUG_TIMERS.store(env_flag("DEBUG_TIMERS"), Ordering::Relaxed);
    DEBUG_EXECUTORS.store(env_flag("DEBUG_EXECUTORS"), Ordering::Relaxed);
    DEBUG_BLINK.store(env_flag("DEBUG_BLINK"), Ordering::Relaxed);
    SYSTRAY_PROFILING.store(env_flag("SYSTRAY_PROFILING"), Ordering::Relaxed);

    let threshold = std::env::var("TRACING_FPS_THRESHOLD")
        .ok()
        .and_then(|value| value.trim().parse::<f64>().ok())
        .unwrap_or(DEFAULT_TRACING_FPS_THRESHOLD);
    let _ = TRACING_FPS_THRESHOLD.set(threshold);
}

/// The active FPS tracing threshold (60 unless `TRACING_FPS_THRESHOLD` parsed).
pub fn tracing_fps_threshold() -> f64 {
    *TRACING_FPS_THRESHOLD
        .get()
        .unwrap_or(&DEFAULT_TRACING_FPS_THRESHOLD)
}

#[macro_export]
macro_rules! tint2_log {
    ($($arg:tt)*) => {
        eprintln!("tint2: {}", format_args!($($arg)*))
    };
}
