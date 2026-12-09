//! Tag describing which widget an [`crate::area::Area`] belongs to.
//!
//! C simulates inheritance by embedding `Area` as the first member of every
//! widget struct and stores per-widget state in the panel runtime. The Rust
//! port keeps the geometry in the arena and uses [`AreaKind`] only as a
//! dispatch tag; widget state lives in the panel runtime keyed by these
//! indices.

/// One variant per tint2 widget, with the index of the configured object.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum AreaKind {
    /// The panel root area.
    #[default]
    Panel,
    /// A desktop taskbar.
    Taskbar { desktop: usize },
    /// The taskbar name label.
    TaskbarName { desktop: usize },
    /// A window task button; `handle` is the X11 window id.
    Task { handle: u32 },
    /// The clock.
    Clock,
    /// The battery indicator.
    Battery,
    /// The launcher container.
    Launcher,
    /// One launcher icon.
    LauncherIcon { index: usize },
    /// One executor item.
    Execp { index: usize },
    /// One configured button.
    Button { index: usize },
    /// One configured separator.
    Separator { index: usize },
    /// A free-space spacer.
    Freespace,
    /// The systray container.
    Systray,
    /// The tooltip window.
    Tooltip,
}

impl AreaKind {
    /// Stable name used for logs and geometry dumps.
    pub const fn name(self) -> &'static str {
        match self {
            AreaKind::Panel => "Panel",
            AreaKind::Taskbar { .. } => "Taskbar",
            AreaKind::TaskbarName { .. } => "TaskbarName",
            AreaKind::Task { .. } => "Task",
            AreaKind::Clock => "Clock",
            AreaKind::Battery => "Battery",
            AreaKind::Launcher => "Launcher",
            AreaKind::LauncherIcon { .. } => "LauncherIcon",
            AreaKind::Execp { .. } => "Execp",
            AreaKind::Button { .. } => "Button",
            AreaKind::Separator { .. } => "Separator",
            AreaKind::Freespace => "Freespace",
            AreaKind::Systray => "Systray",
            AreaKind::Tooltip => "Tooltip",
        }
    }
}
