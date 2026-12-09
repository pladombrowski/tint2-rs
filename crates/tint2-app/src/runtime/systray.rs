//! System tray manager and XEmbed icon lifecycle, ported from
//! `tint2/src/systray/systraybar.c`.
//!
//! One [`SystrayRuntime`] owns the `_NET_SYSTEM_TRAY_S<screen>` selection for
//! the panel chosen by `systray_monitor`. It creates a selection-handle
//! window, announces `MANAGER`, accepts dock requests, builds one embed parent
//! per icon as a child of the panel window, and moves those parents after the
//! panel layout has placed the tray area.

use std::cmp::Ordering;
use std::ffi::CString;
use std::time::{Duration, Instant};

use tint2_config::{Asb, SystraySort};
use tint2_core::tint2_log;
use tint2_render::{IconImage, create_heuristic_mask, icon_from_get_image};
use tint2_ui::PanelRuntime;
use tint2_x11::tray::{self, ParentBackground, TrayAtoms, TrayRequest};
use tint2_x11::xrender::{self, RenderFormats};
use tint2_x11::{X11, X11Error, create_colormap};
use x11rb::protocol::Event;
use x11rb::protocol::damage::Damage;
use x11rb::protocol::xproto::{
    CONFIGURE_NOTIFY_EVENT, Colormap, ConfigureNotifyEvent, ConnectionExt as _, EventMask, Window,
    WindowClass,
};

/// C `min_refresh_period`: fastest composited icon re-render interval.
pub const MIN_REFRESH_PERIOD: Duration = Duration::from_millis(50);
/// C `max_fast_refreshes`: too-fast refreshes allowed before an explicit timer.
pub const MAX_FAST_REFRESHES: u32 = 5;
/// C `resize_period_threshold`: resizes closer than this count as fast.
const RESIZE_PERIOD_THRESHOLD: Duration = Duration::from_millis(1000);
/// C `fast_resize_period`: delay after three fast bad resizes.
const FAST_RESIZE_PERIOD: Duration = Duration::from_millis(50);
/// C `slow_resize_period`: delay after ten bad resizes.
const SLOW_RESIZE_PERIOD: Duration = Duration::from_millis(5000);
/// C `min_bad_resize_events`: immediate corrections before the timer.
const MIN_BAD_RESIZE_EVENTS: u32 = 3;
/// C `max_bad_resize_events`: resizes that still get the fast timer.
const MAX_BAD_RESIZE_EVENTS: u32 = 10;

/// Result of one icon capture attempt.
enum CaptureOutcome {
    /// Pixels were captured (or skipped without changing the icon list).
    Rendered,
    /// The icon window disappeared and its entry was removed.
    Removed,
    /// Compositing setup failed and the tray manager was restarted.
    Restarted,
}

/// What to do after a capture error.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum CaptureFailureAction {
    /// Retry after [`MIN_REFRESH_PERIOD`], keeping composited rendering.
    Retry,
    /// Drop the tray entry for a vanished window.
    Remove,
    /// Disable compositing and restart the manager.
    Restart,
    /// Log and keep the previous image (unknown depth).
    Keep,
}

/// Classifies a capture error independently of the X calls that produced it.
fn capture_failure_action(error: &xrender::CaptureError, alive: bool) -> CaptureFailureAction {
    match error {
        xrender::CaptureError::WindowGone => {
            if alive {
                CaptureFailureAction::Retry
            } else {
                CaptureFailureAction::Remove
            }
        }
        xrender::CaptureError::Transient(_) => {
            if alive {
                CaptureFailureAction::Retry
            } else {
                CaptureFailureAction::Remove
            }
        }
        xrender::CaptureError::Setup(_) | xrender::CaptureError::Unsupported => {
            CaptureFailureAction::Restart
        }
        xrender::CaptureError::UnsupportedDepth(_) => CaptureFailureAction::Keep,
    }
}

/// Options captured when the tray manager is created for one panel.
#[derive(Clone, Debug)]
pub struct SystrayOptions {
    /// `systray_icon_size` cap; 0 means uncapped.
    pub max_icon_size: i32,
    /// Computed tray icon size from the panel before the first dock.
    pub initial_icon_size: i32,
    /// `disable_transparency` from the panel config.
    pub disable_transparency: bool,
    /// `systray_name_filter` source, compiled lazily on the first dock.
    pub name_filter: Option<String>,
    /// `systray_sort`.
    pub sort: SystraySort,
    /// `systray_icon_asb`; forced to `100 0 0` when not composited.
    pub icon_asb: Asb,
}

/// One docked icon and its embedding windows.
#[derive(Clone, Debug)]
pub struct TrayWindow {
    /// The application's icon window.
    pub icon: Window,
    /// The parent window tint2 creates and reparents `icon` into.
    pub parent: Window,
    pub name: String,
    /// Full `_NET_WM_PID` value, or 0 when absent.
    pub pid: u32,
    /// Monotonic dock order used by Task 29's sorting.
    pub creation_index: u64,
    /// Icon depth from `GetWindowAttributes`.
    pub depth: u8,
    /// Set after withdraw/reparent/XEmbed notify were issued.
    pub reparented: bool,
    /// Set when the icon reparented to the expected parent and was mapped.
    pub embedded: bool,
    /// Last parent rectangle applied by the layout pass.
    pub geometry: Option<tint2_ui::SystrayIconGeometry>,
    /// Captured ARGB pixels when composited; `None` until the first capture.
    pub image: Option<IconImage>,
    /// XDamage object on `parent`, created when composited.
    damage: Option<Damage>,
    /// C `time_last_render`; `None` before the first capture.
    last_render: Option<Instant>,
    /// C `num_fast_renders`.
    fast_renders: u32,
    /// Pending delayed capture from the damage throttle.
    render_due: Option<Instant>,
    /// Successful capture count, used by the X11 render tests.
    render_count: u64,
    /// C `bad_size_counter`.
    bad_size_counter: u32,
    /// C `time_last_resize`.
    last_resize: Option<Instant>,
    /// Pending delayed resize correction.
    resize_due: Option<Instant>,
}

/// One live tray manager.
pub struct SystrayRuntime {
    atoms: TrayAtoms,
    panel_index: usize,
    panel_window: Window,
    selection_window: Option<Window>,
    icons: Vec<TrayWindow>,
    enabled: bool,
    /// C `systray_composited`: `!disable_transparency && visual32 && colormap32`,
    /// independent of whether a compositor owns `_NET_WM_CM_S0`.
    composited: bool,
    /// Owned ARGB colormap backing [`Self::composited`]; freed by [`Self::stop`].
    tray_colormap: Option<Colormap>,
    disable_transparency: bool,
    name_filter: Option<String>,
    compiled_filter: Option<Box<libc::regex_t>>,
    filter_failed: bool,
    sort: SystraySort,
    /// Effective `systray_icon_asb`; neutral when not composited.
    icon_asb: Asb,
    /// C `systray_composited = 0` after a capture setup failure.
    compositing_disabled: bool,
    /// Standard picture formats resolved once before the first capture.
    render_formats: Option<RenderFormats>,
    /// A new icon image or timer state requires the panel to repaint.
    redraw_requested: bool,
    /// Non-composited icons need `XClearArea` after the panel repainted fake
    /// transparency (wallpaper/background refresh).
    clear_requested: bool,
    creation_counter: u64,
    panel_hidden: bool,
    visibility_known: bool,
    icon_size_hint: i32,
    last_panel_size: (i32, i32),
    start_attempted: bool,
}

impl SystrayRuntime {
    /// Creates the runtime; the selection is not acquired until [`Self::start`].
    pub fn new(
        x11: &X11,
        panel_index: usize,
        panel_window: Window,
        options: SystrayOptions,
    ) -> Result<Self, X11Error> {
        let atoms = TrayAtoms::new(x11)?;
        let mut runtime = Self {
            atoms,
            panel_index,
            panel_window,
            selection_window: None,
            icons: Vec::new(),
            enabled: true,
            composited: false,
            tray_colormap: None,
            disable_transparency: options.disable_transparency,
            name_filter: options.name_filter,
            compiled_filter: None,
            filter_failed: false,
            sort: options.sort,
            icon_asb: Asb::new(100, 0, 0),
            compositing_disabled: false,
            render_formats: None,
            redraw_requested: false,
            clear_requested: false,
            creation_counter: 0,
            panel_hidden: false,
            visibility_known: false,
            icon_size_hint: options.initial_icon_size.max(0),
            last_panel_size: (0, 0),
            start_attempted: false,
        };
        // C `init_systray`: composited rendering only needs the ARGB visual and
        // its colormap, not a live compositor selection. A compositor can be
        // started later; the selection's visual property must already be ARGB.
        runtime.ensure_visual(x11);
        if runtime.composited {
            runtime.icon_asb = options.icon_asb;
            runtime.prepare_compositing(x11);
        }
        tint2_log!(
            "Systray composited rendering {}",
            if runtime.composited { "on" } else { "off" }
        );
        if !runtime.composited {
            // C `init_systray` forces these globals and warns unconditionally.
            runtime.icon_asb = Asb::new(100, 0, 0);
            tint2_log!("systray_asb forced to 100 0 0");
        }
        Ok(runtime)
    }

    /// Resolves the picture formats and registers the DAMAGE/Composite event
    /// codes. Failure disables composited rendering instead of aborting startup.
    fn prepare_compositing(&mut self, x11: &X11) {
        if !self.composited || self.compositing_disabled {
            return;
        }
        let formats = xrender::query_formats(x11);
        let damage = xrender::register_damage(x11);
        let composite = xrender::register_composite(x11);
        match (formats, damage, composite) {
            (Ok(Some(formats)), Ok(true), Ok(true)) => {
                self.render_formats = Some(formats);
            }
            (Ok(_), Ok(_), Ok(_)) => {
                tint2_log!("Systray composited rendering unavailable; using fake transparency");
                self.disable_compositing(x11);
            }
            (Err(error), _, _) | (_, Err(error), _) | (_, _, Err(error)) => {
                tint2_log!("cannot initialize composited systray rendering: {error}");
                self.disable_compositing(x11);
            }
        }
    }

    /// C `systray_composited = 0`: drop the ARGB colormap and force neutral ASB.
    fn disable_compositing(&mut self, x11: &X11) {
        self.compositing_disabled = true;
        self.composited = false;
        self.render_formats = None;
        self.icon_asb = Asb::new(100, 0, 0);
        if let Some(colormap) = self.tray_colormap.take() {
            let _ = x11.conn.free_colormap(colormap);
        }
    }

    /// Creates the ARGB colormap if the server/options allow composited icons.
    fn ensure_visual(&mut self, x11: &X11) {
        if self.composited || self.disable_transparency || self.compositing_disabled {
            return;
        }
        let Some(visual) = x11.argb_visual else {
            return;
        };
        match create_colormap(x11, Some(&visual)) {
            Ok(colormap) => {
                self.composited = true;
                self.tray_colormap = Some(colormap);
            }
            Err(error) => tint2_log!("cannot create systray ARGB colormap: {error}"),
        }
    }

    /// The panel index this manager serves.
    pub fn panel_index(&self) -> usize {
        self.panel_index
    }

    /// The panel main window the embed parents are children of.
    pub fn panel_window(&self) -> Window {
        self.panel_window
    }

    /// The selection-handle window, while the manager owns the selection.
    pub fn selection_window(&self) -> Option<Window> {
        self.selection_window
    }

    /// True unless a `SelectionClear` disabled the manager.
    pub fn is_enabled(&self) -> bool {
        self.enabled
    }

    /// C `systray_composited`: ARGB visual + colormap and transparency enabled.
    pub fn composited(&self) -> bool {
        self.composited
    }

    /// Effective `systray_icon_asb`; always `100 0 0` when not composited.
    pub fn icon_asb(&self) -> Asb {
        self.icon_asb
    }

    /// Current sorting method.
    pub fn sort(&self) -> SystraySort {
        self.sort
    }

    /// Changes `systray_sort`; returns true when the icon order changed.
    pub fn set_sort(&mut self, sort: SystraySort) -> bool {
        if self.sort == sort {
            return false;
        }
        self.sort = sort;
        let before = self.icons.iter().map(|icon| icon.icon).collect::<Vec<_>>();
        self.sort_icons();
        let changed = before
            .iter()
            .copied()
            .ne(self.icons.iter().map(|icon| icon.icon));
        if changed {
            self.redraw_requested = true;
        }
        changed
    }

    /// Captured pixels of icon `index`, or `None` before the first capture.
    pub fn icon_image(&self, index: usize) -> Option<&IconImage> {
        self.icons.get(index).and_then(|icon| icon.image.as_ref())
    }

    /// Number of successful captures for icon `index` (damage-throttle tests).
    pub fn icon_render_count(&self, index: usize) -> u64 {
        self.icons.get(index).map_or(0, |icon| icon.render_count)
    }

    /// Captured images in the current sorted icon order.
    pub fn icon_images(&self) -> Vec<Option<IconImage>> {
        self.icons.iter().map(|icon| icon.image.clone()).collect()
    }

    /// Captures one icon immediately, bypassing the damage throttle.
    ///
    /// C `refresh_systray_icons` uses this after a panel refresh. Returns true
    /// when the icon list changed (a vanished icon was removed or compositing
    /// was restarted).
    pub fn refresh_icon(&mut self, x11: &X11, index: usize) -> bool {
        if index >= self.icons.len() {
            return false;
        }
        let now = Instant::now();
        self.icons[index].last_render = Some(now);
        self.icons[index].fast_renders = 0;
        matches!(
            self.render_icon(x11, index, now),
            CaptureOutcome::Removed | CaptureOutcome::Restarted
        )
    }

    /// True while a throttled capture is waiting for its timer.
    pub fn icon_render_pending(&self, index: usize) -> bool {
        self.icons
            .get(index)
            .is_some_and(|icon| icon.render_due.is_some())
    }

    /// C `bad_size_counter`, for the resize-loop tests.
    pub fn icon_bad_size_counter(&self, index: usize) -> u32 {
        self.icons
            .get(index)
            .map_or(0, |icon| icon.bad_size_counter)
    }

    /// True while a delayed resize correction is armed.
    pub fn icon_resize_pending(&self, index: usize) -> bool {
        self.icons
            .get(index)
            .is_some_and(|icon| icon.resize_due.is_some())
    }

    /// True while the icon list order or a captured image changed.
    pub fn take_redraw_request(&mut self) -> bool {
        std::mem::take(&mut self.redraw_requested)
    }

    /// Requests an `XClearArea` pass for real child icons after the panel
    /// repaints its fake-transparency background.
    pub fn request_clear(&mut self) {
        if !self.composited {
            self.clear_requested = true;
        }
    }

    /// The ARGB colormap backing [`Self::composited`], when enabled.
    pub fn colormap(&self) -> Option<Colormap> {
        self.tray_colormap
    }

    pub fn icon_count(&self) -> usize {
        self.icons.len()
    }

    pub fn icons(&self) -> &[TrayWindow] {
        &self.icons
    }

    pub fn icon(&self, index: usize) -> Option<&TrayWindow> {
        self.icons.get(index)
    }

    /// C `systray_find_icon`: true for a docked icon window or its embed
    /// parent. The main event loop must route these to the tray manager and
    /// never to the taskbar, otherwise a tray icon's `_NET_WM_STATE` would add
    /// it as a task and write `_NET_WM_ICON_GEOMETRY`.
    pub fn owns_window(&self, window: Window) -> bool {
        self.icons
            .iter()
            .any(|icon| icon.icon == window || icon.parent == window)
    }

    fn find_icon(&self, window: Window) -> Option<usize> {
        self.icons.iter().position(|icon| icon.icon == window)
    }

    fn find_parent(&self, window: Window) -> Option<usize> {
        self.icons.iter().position(|icon| icon.parent == window)
    }

    /// C `g_slist_sort(..., compare_traywindows)`.
    fn sort_icons(&mut self) {
        let sort = self.sort;
        // `sort_by` is stable, matching g_slist_sort's merge sort for equal
        // keys (equal names under ascending/descending keep dock order).
        self.icons
            .sort_by(|left, right| compare_icons(left, right, sort));
    }
}

/// C `compare_traywindows`: ASCII-case-insensitive `WM_NAME` for the name
/// orders and the monotonic creation counter for left/right orders.
fn compare_icons(left: &TrayWindow, right: &TrayWindow, sort: SystraySort) -> Ordering {
    match sort {
        SystraySort::Ascending => ascii_case_insensitive_cmp(&left.name, &right.name),
        SystraySort::Descending => ascii_case_insensitive_cmp(&left.name, &right.name).reverse(),
        SystraySort::Left2Right => left.creation_index.cmp(&right.creation_index),
        SystraySort::Right2Left => right.creation_index.cmp(&left.creation_index),
    }
}

/// `g_ascii_strncasecmp(a, b, -1)`: only ASCII letters are folded.
fn ascii_case_insensitive_cmp(left: &str, right: &str) -> Ordering {
    let mut left = left.bytes();
    let mut right = right.bytes();
    loop {
        match (left.next(), right.next()) {
            (Some(a), Some(b)) => {
                let a = a.to_ascii_lowercase();
                let b = b.to_ascii_lowercase();
                if a != b {
                    return a.cmp(&b);
                }
            }
            (None, None) => return Ordering::Equal,
            (None, Some(_)) => return Ordering::Less,
            (Some(_), None) => return Ordering::Greater,
        }
    }
}

impl Drop for SystrayRuntime {
    fn drop(&mut self) {
        if let Some(mut regex) = self.compiled_filter.take() {
            // SAFETY: `regex` was returned by a successful `regcomp` on this
            // same allocation and is freed exactly once, here.
            unsafe {
                libc::regfree(&mut *regex);
            }
        }
    }
}

impl SystrayRuntime {
    /// C `start_net`: owns the selection and announces `MANAGER`.
    ///
    /// A pre-existing owner is reported and leaves the manager unstarted;
    /// [`Self::retry_on_resize`] tries again when the panel size changes.
    pub fn start(&mut self, x11: &X11) -> Result<bool, X11Error> {
        if !self.enabled {
            return Ok(false);
        }
        if self.selection_window.is_some() {
            return Ok(true);
        }
        self.start_attempted = true;
        if let Some(owner) = tray::selection_owner(x11, self.atoms.selection)? {
            match tray::get_net_wm_pid(x11, owner) {
                Some(pid) => tint2_log!("another systray is running, pid={pid}"),
                None => tint2_log!("another systray is running"),
            }
            return Ok(false);
        }

        self.ensure_visual(x11);
        let window = tray::create_selection_window(x11)?;
        let visual = if self.composited {
            x11.argb_visual
                .map(|visual| visual.id)
                .unwrap_or(x11.default_visual.id)
        } else {
            x11.default_visual.id
        };
        let result = (|| -> Result<bool, X11Error> {
            tray::set_tray_properties(x11, self.atoms, window, self.icon_size_hint, visual)?;
            tray::own_selection(x11, self.atoms.selection, window)?;
            x11.sync()?;
            if tray::selection_owner(x11, self.atoms.selection)? != Some(window) {
                tint2_log!("cannot find systray manager");
                return Ok(false);
            }
            tray::send_manager(x11, self.atoms.manager, self.atoms.selection, window);
            x11.flush()?;
            Ok(true)
        })();
        match result {
            Ok(true) => {
                self.selection_window = Some(window);
                tint2_log!("systray started (window {window})");
                Ok(true)
            }
            Ok(false) => {
                tray::destroy_window(x11, window);
                let _ = x11.flush();
                Ok(false)
            }
            Err(error) => {
                // Partial start: never leave an unknown selection-handle
                // window or a stale `selection_window` behind.
                tray::destroy_window(x11, window);
                let _ = x11.flush();
                Err(error)
            }
        }
    }

    /// Retries a failed start when the host panel changes size.
    pub fn retry_on_resize(&mut self, x11: &X11, panel_size: (i32, i32)) -> Result<bool, X11Error> {
        if self.selection_window.is_some() || !self.enabled {
            self.last_panel_size = panel_size;
            return Ok(false);
        }
        if self.start_attempted && self.last_panel_size == panel_size {
            return Ok(false);
        }
        self.last_panel_size = panel_size;
        self.start(x11)
    }

    /// C `stop_net`: removes every icon and destroys the selection window.
    pub fn stop(&mut self, x11: &X11) {
        while !self.icons.is_empty() {
            self.remove_index(x11, 0, true);
        }
        if let Some(window) = self.selection_window.take() {
            tray::destroy_window(x11, window);
        }
        if let Some(colormap) = self.tray_colormap.take() {
            let _ = x11.conn.free_colormap(colormap);
        }
        // Reset the lifecycle so an explicit stop followed by start behaves
        // like a fresh manager (C stop_net + start_net).
        self.enabled = true;
        self.start_attempted = false;
        self.last_panel_size = (0, 0);
        self.composited = false;
        self.visibility_known = false;
        self.panel_hidden = false;
        self.redraw_requested = false;
        let _ = x11.flush();
    }

    /// Handles one X event; returns true when the icon list changed and the
    /// panel must apply the new count/positions.
    pub fn handle_event(&mut self, x11: &X11, event: &Event) -> bool {
        match event {
            Event::ClientMessage(event) => self.handle_client_message(x11, event),
            Event::SelectionClear(event) => {
                if event.selection == self.atoms.selection
                    && self.selection_window == Some(event.owner)
                {
                    self.lose_selection(x11);
                    true
                } else {
                    false
                }
            }
            Event::ReparentNotify(event) => {
                let Some(index) = self.find_icon(event.window) else {
                    return false;
                };
                if self.icons[index].parent == event.parent {
                    self.embed_icon(x11, index)
                } else {
                    self.remove_index(x11, index, true);
                    true
                }
            }
            Event::DestroyNotify(event) => {
                if let Some(index) = self.find_icon(event.window) {
                    self.remove_index(x11, index, true);
                    true
                } else {
                    // The parent has no StructureNotify selection (Task 28);
                    // destroying it also destroys the icon child, whose own
                    // DestroyNotify removes the tray entry.
                    false
                }
            }
            Event::PropertyNotify(event) => {
                let Some(index) = self.find_icon(event.window) else {
                    return false;
                };
                if event.atom != x11.atoms.wm_name {
                    return false;
                }
                let name = tint2_x11::get_window_name(x11, event.window).unwrap_or_default();
                if name == self.icons[index].name {
                    return false;
                }
                self.icons[index].name = name;
                // C re-sorts only for the name orders; left/right keep the
                // creation counter regardless of title changes.
                if matches!(self.sort, SystraySort::Ascending | SystraySort::Descending) {
                    let before = self.icons.iter().map(|icon| icon.icon).collect::<Vec<_>>();
                    self.sort_icons();
                    if before
                        .iter()
                        .copied()
                        .ne(self.icons.iter().map(|icon| icon.icon))
                    {
                        self.redraw_requested = true;
                        return true;
                    }
                }
                false
            }
            Event::DamageNotify(event) => {
                if let Some(index) = self.find_parent(event.drawable) {
                    self.note_damage(x11, index, Instant::now());
                }
                false
            }
            Event::ResizeRequest(event) => {
                if let Some(index) = self.find_icon(event.window) {
                    self.note_bad_size(
                        x11,
                        index,
                        (i32::from(event.width), i32::from(event.height)),
                        (0, 0),
                        Instant::now(),
                    );
                }
                false
            }
            Event::ConfigureRequest(event) => {
                let Some(index) = self.find_icon(event.window) else {
                    return false;
                };
                use x11rb::protocol::xproto::ConfigWindow;
                let mask = event.value_mask;
                if mask.intersects(
                    ConfigWindow::X | ConfigWindow::Y | ConfigWindow::WIDTH | ConfigWindow::HEIGHT,
                ) {
                    let geometry = self.icons[index].geometry.unwrap_or_default();
                    let requested = (
                        if mask.contains(ConfigWindow::WIDTH) {
                            i32::from(event.width)
                        } else {
                            geometry.width
                        },
                        if mask.contains(ConfigWindow::HEIGHT) {
                            i32::from(event.height)
                        } else {
                            geometry.height
                        },
                    );
                    let position = (
                        if mask.contains(ConfigWindow::X) {
                            i32::from(event.x)
                        } else {
                            0
                        },
                        if mask.contains(ConfigWindow::Y) {
                            i32::from(event.y)
                        } else {
                            0
                        },
                    );
                    self.note_bad_size(x11, index, requested, position, Instant::now());
                }
                false
            }
            Event::ConfigureNotify(event) => {
                // C `systray_reconfigure_event`: a wrong size *or* a non-zero
                // origin is a bad configure; a correct one stops the timer.
                if let Some(index) = self.find_icon(event.window) {
                    self.note_bad_size(
                        x11,
                        index,
                        (i32::from(event.width), i32::from(event.height)),
                        (i32::from(event.x), i32::from(event.y)),
                        Instant::now(),
                    );
                }
                false
            }
            _ => false,
        }
    }

    fn handle_client_message(
        &mut self,
        x11: &X11,
        event: &x11rb::protocol::xproto::ClientMessageEvent,
    ) -> bool {
        if self.selection_window != Some(event.window)
            || event.format != 32
            || event.type_ != self.atoms.opcode
        {
            return false;
        }
        match tray::parse_request(event.data.as_data32()) {
            TrayRequest::Dock(window) if window != 0 => self.add_icon(x11, window),
            TrayRequest::Dock(_) => false,
            TrayRequest::BeginMessage | TrayRequest::CancelMessage => {
                tint2_log!("systray balloon messages are ignored");
                false
            }
            TrayRequest::Unknown(opcode) => {
                if opcode == self.atoms.message_data {
                    tint2_log!("message from dockapp");
                } else {
                    tint2_log!("SYSTEM_TRAY: unknown message type {opcode}");
                }
                false
            }
        }
    }

    /// C `SelectionClear` safety improvement: drop icons and disable the tray.
    fn lose_selection(&mut self, x11: &X11) {
        while !self.icons.is_empty() {
            self.remove_index(x11, 0, true);
        }
        if let Some(window) = self.selection_window.take() {
            tray::destroy_window(x11, window);
        }
        if let Some(colormap) = self.tray_colormap.take() {
            let _ = x11.conn.free_colormap(colormap);
        }
        self.composited = false;
        self.enabled = false;
        self.start_attempted = false;
        self.last_panel_size = (0, 0);
        self.visibility_known = false;
        self.redraw_requested = false;
        tint2_log!("lost the systray selection; systray disabled");
        let _ = x11.flush();
    }
}

impl SystrayRuntime {
    /// C `add_icon`: validates, filters and embeds a requested dock window.
    fn add_icon(&mut self, x11: &X11, window: Window) -> bool {
        if window == 0
            || window == x11.root
            || window == self.panel_window
            || self.selection_window == Some(window)
            || self.find_icon(window).is_some()
            || self.find_parent(window).is_some()
        {
            return false;
        }
        let name = tint2_x11::get_window_name(x11, window).unwrap_or_default();
        if self.reject_icon(&name) {
            return false;
        }

        // Validate the window before selecting any event on it: a bad dock
        // request (root, cross-screen or InputOnly window) must not change the
        // root/panel event masks or leave a ghost parent behind.
        let attributes = match x11.conn.get_window_attributes(window) {
            Ok(cookie) => match cookie.reply() {
                Ok(attributes) => attributes,
                Err(error) => {
                    tint2_log!("cannot embed systray icon {window}: {error}");
                    return false;
                }
            },
            Err(error) => {
                tint2_log!("cannot embed systray icon {window}: {error}");
                return false;
            }
        };
        if attributes.class != WindowClass::INPUT_OUTPUT {
            tint2_log!("refusing to embed non-reparentable systray window {window}");
            return false;
        }
        let tree = match x11.conn.query_tree(window) {
            Ok(cookie) => match cookie.reply() {
                Ok(tree) => tree,
                Err(error) => {
                    tint2_log!("cannot query systray icon tree {window}: {error}");
                    return false;
                }
            },
            Err(error) => {
                tint2_log!("cannot query systray icon tree {window}: {error}");
                return false;
            }
        };
        if tree.root != x11.root {
            tint2_log!("refusing cross-screen systray window {window}");
            return false;
        }

        tray::select_icon_events(x11, window);
        let geometry_reply = match x11.conn.get_geometry(window) {
            Ok(cookie) => match cookie.reply() {
                Ok(geometry) => geometry,
                Err(error) => {
                    tint2_log!("cannot read systray icon geometry {window}: {error}");
                    tray::deselect_events(x11, window);
                    return false;
                }
            },
            Err(error) => {
                tint2_log!("cannot read systray icon geometry {window}: {error}");
                tray::deselect_events(x11, window);
                return false;
            }
        };
        let depth = geometry_reply.depth;
        let pid = tray::get_net_wm_pid(x11, window).unwrap_or(0);
        let use_icon_visual = self.composited || depth != x11.screen_depth;
        let (visual, colormap, background) = if self.disable_transparency {
            let visual = if use_icon_visual {
                attributes.visual
            } else {
                x11.default_visual.id
            };
            let colormap = use_icon_visual.then_some(attributes.colormap);
            (visual, colormap, ParentBackground::ParentRelative)
        } else if use_icon_visual {
            (
                attributes.visual,
                Some(attributes.colormap),
                ParentBackground::Black,
            )
        } else {
            (
                x11.default_visual.id,
                None,
                ParentBackground::ParentRelative,
            )
        };

        let size = self.icon_size_hint.max(1);
        let parent = match tray::create_icon_parent(
            x11,
            self.panel_window,
            depth,
            visual,
            colormap,
            size,
            size,
            background,
        ) {
            Ok(parent) => parent,
            Err(error) => {
                tint2_log!("cannot create systray parent for {window}: {error}");
                tray::deselect_events(x11, window);
                return false;
            }
        };

        let icon = TrayWindow {
            icon: window,
            parent,
            name: name.clone(),
            pid,
            creation_index: self.creation_counter,
            depth,
            reparented: false,
            embedded: false,
            geometry: None,
            image: None,
            damage: None,
            last_render: None,
            fast_renders: 0,
            render_due: None,
            render_count: 0,
            bad_size_counter: 0,
            last_resize: None,
            resize_due: None,
        };
        // C appends, except right2left prepends, then sorts the whole list.
        if self.sort == SystraySort::Right2Left {
            self.icons.insert(0, icon);
        } else {
            self.icons.push(icon);
        }
        self.sort_icons();
        self.creation_counter = self.creation_counter.wrapping_add(1);
        self.redraw_requested = true;
        tint2_log!(
            "add_icon: {window} ({name}), pid {pid}, depth {}, {}x{}",
            depth,
            geometry_reply.width,
            geometry_reply.height
        );
        if !self.panel_hidden {
            tray::map_raised(x11, parent);
        }
        let _ = x11.flush();
        true
    }

    /// Returns true when `name` matches `systray_name_filter`.
    fn reject_icon(&mut self, name: &str) -> bool {
        let Some(pattern) = self.name_filter.as_deref() else {
            return false;
        };
        if pattern.is_empty() || self.filter_failed {
            return false;
        }
        if self.compiled_filter.is_none() {
            let Ok(pattern) = CString::new(pattern) else {
                tint2_log!("Could not compile regex {pattern}");
                self.filter_failed = true;
                return false;
            };
            let mut regex: Box<libc::regex_t> = Box::new(unsafe { std::mem::zeroed() });
            // SAFETY: `pattern` is a NUL-terminated C string and `regex` is a
            // fresh, properly aligned `regex_t`; `regcomp` initializes it.
            // The compiled expression is freed exactly once in `Drop`.
            let result = unsafe { libc::regcomp(&mut *regex, pattern.as_ptr(), 0) };
            if result != 0 {
                tint2_log!("Could not compile regex {pattern:?}");
                self.filter_failed = true;
                return false;
            }
            self.compiled_filter = Some(regex);
        }
        let Ok(name) = CString::new(name) else {
            return false;
        };
        // SAFETY: both pointers are valid NUL-terminated strings and `regex`
        // was successfully compiled above.
        let matches = unsafe {
            libc::regexec(
                &**self.compiled_filter.as_ref().expect("compiled above"),
                name.as_ptr(),
                0,
                std::ptr::null_mut(),
                0,
            )
        } == 0;
        if matches {
            tint2_log!("Filtering out systray icon {:?}", name.to_string_lossy());
        }
        matches
    }

    /// C `systray_render_icon_composited` throttle decision plus capture.
    fn note_damage(&mut self, x11: &X11, index: usize, now: Instant) {
        if !self.composited || index >= self.icons.len() {
            return;
        }
        let mut render_now = true;
        {
            let icon = &mut self.icons[index];
            if let Some(last) = icon.last_render
                && now < last + MIN_REFRESH_PERIOD
            {
                icon.fast_renders += 1;
                if icon.fast_renders > MAX_FAST_REFRESHES {
                    // Too many updates in one refresh window: arm the 50 ms
                    // timer instead of spinning on damage events.
                    icon.render_due = Some(now + MIN_REFRESH_PERIOD);
                    render_now = false;
                }
            } else {
                // C only refreshes the timestamp when a full period elapsed;
                // the fast renders below `max_fast_refreshes` do not extend it.
                icon.last_render = Some(now);
                icon.fast_renders = 0;
            }
        }
        if render_now {
            self.render_icon(x11, index, now);
        }
    }

    /// Captures one composited icon into its [`IconImage`].
    ///
    /// The damage throttle has already decided this render is allowed. A
    /// capture setup failure disables compositing and restarts the manager so
    /// every icon redocks with real child windows (C `on_systray_error`).
    fn render_icon(&mut self, x11: &X11, index: usize, now: Instant) -> CaptureOutcome {
        if !self.composited || index >= self.icons.len() {
            return CaptureOutcome::Rendered;
        }
        if !self.icons[index].embedded || !self.icons[index].reparented {
            self.icons[index].render_due = Some(now + MIN_REFRESH_PERIOD);
            return CaptureOutcome::Rendered;
        }
        let Some(geometry) = self.icons[index].geometry else {
            self.icons[index].render_due = Some(now + MIN_REFRESH_PERIOD);
            return CaptureOutcome::Rendered;
        };
        if geometry.width <= 0 || geometry.height <= 0 {
            self.icons[index].render_due = Some(now + MIN_REFRESH_PERIOD);
            return CaptureOutcome::Rendered;
        }

        let icon = self.icons[index].icon;
        let depth = self.icons[index].depth;
        let alive = x11
            .conn
            .get_window_attributes(icon)
            .ok()
            .and_then(|cookie| cookie.reply().ok())
            .is_some();
        if !alive {
            self.remove_index(x11, index, true);
            return CaptureOutcome::Removed;
        }

        let Some(formats) = self.render_formats else {
            self.restart_without_compositing(x11);
            return CaptureOutcome::Restarted;
        };
        let width = geometry.width.clamp(1, i32::from(u16::MAX)) as u16;
        let height = geometry.height.clamp(1, i32::from(u16::MAX)) as u16;
        let outcome = match xrender::capture_icon(x11, icon, width, height, depth, &formats) {
            Ok(captured) => match icon_from_get_image(
                &captured.data,
                u32::from(captured.width),
                u32::from(captured.height),
            ) {
                Some(mut image) => {
                    if depth == 24 {
                        // 24-bit icons use the corner color as transparency.
                        create_heuristic_mask(&mut image);
                    }
                    if self.icon_asb != Asb::new(100, 0, 0) {
                        image = image.adjust_asb(
                            self.icon_asb.alpha,
                            self.icon_asb.saturation,
                            self.icon_asb.brightness,
                        );
                    }
                    self.icons[index].image = Some(image);
                    self.icons[index].render_due = None;
                    self.icons[index].render_count += 1;
                    self.redraw_requested = true;
                    if let Some(damage) = self.icons[index].damage {
                        xrender::subtract_damage(x11, damage);
                    }
                    CaptureOutcome::Rendered
                }
                None => {
                    self.restart_without_compositing(x11);
                    CaptureOutcome::Restarted
                }
            },
            Err(error) => match self.handle_capture_failure(x11, index, error, now) {
                CaptureFailureAction::Retry | CaptureFailureAction::Keep => {
                    CaptureOutcome::Rendered
                }
                CaptureFailureAction::Remove => CaptureOutcome::Removed,
                CaptureFailureAction::Restart => CaptureOutcome::Restarted,
            },
        };
        let _ = x11.flush();
        outcome
    }

    /// Applies one capture error: transient errors stay composited and retry,
    /// vanished windows are removed, and setup failures restart without
    /// compositing. Returns the action taken.
    fn handle_capture_failure(
        &mut self,
        x11: &X11,
        index: usize,
        error: xrender::CaptureError,
        now: Instant,
    ) -> CaptureFailureAction {
        let icon = self.icons[index].icon;
        let alive = x11
            .conn
            .get_window_attributes(icon)
            .ok()
            .and_then(|cookie| cookie.reply().ok())
            .is_some();
        let action = capture_failure_action(&error, alive);
        match action {
            CaptureFailureAction::Retry => {
                tint2_log!("systray: transient rendering error for icon {icon}; retrying");
                self.icons[index].render_due = Some(now + MIN_REFRESH_PERIOD);
            }
            CaptureFailureAction::Remove => {
                self.remove_index(x11, index, true);
            }
            CaptureFailureAction::Restart => {
                tint2_log!("systray: rendering error for icon {icon}: {error:?}");
                self.restart_without_compositing(x11);
            }
            CaptureFailureAction::Keep => {
                if let xrender::CaptureError::UnsupportedDepth(depth) = error {
                    tint2_log!("Strange tray icon found with depth: {depth}");
                }
                self.icons[index].render_due = None;
            }
        }
        action
    }

    /// C `on_systray_error`: `systray_composited = 0; stop_net(); start_net()`.
    fn restart_without_compositing(&mut self, x11: &X11) {
        tint2_log!("Disabling compositing and restarting systray...");
        self.disable_compositing(x11);
        self.stop(x11);
        if let Err(error) = self.start(x11) {
            tint2_log!("cannot restart systray after a rendering error: {error}");
        }
        self.redraw_requested = true;
    }

    /// Runs due capture/resize timers; returns true when the icon list changed.
    ///
    /// The event loop calls this once per pass and includes
    /// [`Self::poll_timeout_ms`] in its `poll` timeout, so a throttled damage
    /// update is rendered on time without spinning.
    pub fn process_due(&mut self, x11: &X11, now: Instant) -> bool {
        let mut list_changed = false;
        let mut index = 0;
        while index < self.icons.len() {
            if let Some(due) = self.icons[index].resize_due
                && due <= now
            {
                self.icons[index].resize_due = None;
                self.apply_resize(x11, index);
            }
            let render_due = self.icons[index].render_due;
            if render_due.is_some_and(|due| due <= now) {
                self.icons[index].render_due = None;
                self.icons[index].last_render = Some(now);
                self.icons[index].fast_renders = 0;
                match self.render_icon(x11, index, now) {
                    CaptureOutcome::Removed => {
                        list_changed = true;
                        continue;
                    }
                    CaptureOutcome::Restarted => return true,
                    CaptureOutcome::Rendered => {}
                }
            }
            index += 1;
        }
        list_changed
    }

    /// Milliseconds until the next tray timer, capped for `poll(2)`.
    pub fn poll_timeout_ms(&self, now: Instant) -> u16 {
        let mut timeout = u16::MAX;
        for icon in &self.icons {
            for due in [icon.render_due, icon.resize_due].into_iter().flatten() {
                let millis = due.saturating_duration_since(now).as_millis();
                let millis = u16::try_from(millis).unwrap_or(u16::MAX).max(1);
                timeout = timeout.min(millis);
            }
        }
        timeout
    }

    /// C `systray_reconfigure_event`/`systray_resize_request_event` timer.
    fn note_bad_size(
        &mut self,
        x11: &X11,
        index: usize,
        requested: (i32, i32),
        position: (i32, i32),
        now: Instant,
    ) {
        if index >= self.icons.len() || !self.icons[index].reparented {
            return;
        }
        let Some(geometry) = self.icons[index].geometry else {
            return;
        };
        if requested == (geometry.width, geometry.height) && position == (0, 0) {
            // C stops the resize timer but keeps the bad-size counter; only a
            // slow (>=1 s) resize above resets it.
            self.icons[index].resize_due = None;
            return;
        }

        let mut immediate = false;
        {
            let icon = &mut self.icons[index];
            if icon.bad_size_counter < MAX_BAD_RESIZE_EVENTS {
                let fast = icon
                    .last_resize
                    .is_some_and(|last| now < last + RESIZE_PERIOD_THRESHOLD);
                if fast {
                    icon.bad_size_counter += 1;
                } else {
                    icon.last_resize = Some(now);
                    icon.bad_size_counter = 0;
                }
                if icon.bad_size_counter < MIN_BAD_RESIZE_EVENTS {
                    immediate = true;
                } else if icon.resize_due.is_none() {
                    // C `change_timer` only arms a disabled timer; re-arming on
                    // every event would postpone the correction forever under
                    // continuous resize traffic.
                    icon.resize_due = Some(now + FAST_RESIZE_PERIOD);
                }
            } else {
                if icon.bad_size_counter == MAX_BAD_RESIZE_EVENTS {
                    icon.bad_size_counter += 1;
                    tint2_log!(
                        "Detected resize loop for tray icon {} ({}), throttling resize events",
                        icon.icon,
                        icon.name
                    );
                }
                if icon.resize_due.is_none() {
                    icon.resize_due = Some(now + SLOW_RESIZE_PERIOD);
                }
            }
        }
        if immediate {
            self.apply_resize(x11, index);
        }
        self.redraw_requested = true;
    }

    /// Re-applies the tray size to one icon and sends the synthetic
    /// `ConfigureNotify` GTK clients require.
    fn apply_resize(&mut self, x11: &X11, index: usize) {
        let Some(geometry) = self.icons[index].geometry else {
            return;
        };
        let icon = self.icons[index].icon;
        // C `systray_resize_icon` deliberately avoids XMoveResizeWindow here:
        // GTK answers both the move and the synthetic ConfigureNotify with
        // another size request, producing the loop this timer protects.
        send_synthetic_configure(x11, icon, geometry.width, geometry.height);
        self.redraw_requested = true;
        let _ = x11.flush();
    }
}

impl SystrayRuntime {
    /// Moves every embed parent to its layout rectangle and reparents new
    /// icons. Call after the host panel relayouted and before rendering.
    /// Sets `_NET_SYSTEM_TRAY_ICON_SIZE` from the panel's computed icon size.
    ///
    /// The value is available even while the tray is empty, so the property is
    /// published before `MANAGER`; later panel resizes update it.
    pub fn set_icon_size(&mut self, x11: &X11, icon_size: i32) {
        if icon_size <= 0 {
            self.icon_size_hint = 0;
            return;
        }
        if icon_size == self.icon_size_hint {
            return;
        }
        self.icon_size_hint = icon_size;
        if let Some(selection_window) = self.selection_window {
            let _ = tray::set_cardinal(
                x11,
                selection_window,
                self.atoms.icon_size,
                icon_size as u32,
            );
        }
    }

    pub fn apply_layout(&mut self, x11: &X11, panel: &PanelRuntime) -> Result<(), X11Error> {
        let hidden = panel.is_hidden();
        let visibility_changed = !self.visibility_known || hidden != self.panel_hidden;
        self.visibility_known = true;
        self.panel_hidden = hidden;
        let clear_requested = std::mem::take(&mut self.clear_requested);

        let mut index = 0;
        while index < self.icons.len() {
            let Some(geometry) = panel.systray_icon(index) else {
                index += 1;
                continue;
            };
            self.set_icon_size(x11, geometry.width);
            let changed = self.icons[index].geometry != Some(geometry);
            let mut size_changed = false;
            if changed {
                if let Some(previous) = self.icons[index].geometry {
                    size_changed =
                        previous.width != geometry.width || previous.height != geometry.height;
                }
                let parent = self.icons[index].parent;
                tray::move_resize(
                    x11,
                    parent,
                    geometry.x,
                    geometry.y,
                    geometry.width,
                    geometry.height,
                );
                self.icons[index].geometry = Some(geometry);
                if self.icons[index].reparented {
                    let icon = self.icons[index].icon;
                    tray::move_resize(x11, icon, 0, 0, geometry.width, geometry.height);
                    send_synthetic_configure(x11, icon, geometry.width, geometry.height);
                }
                if size_changed && self.composited {
                    // C's client resize generates damage; request a capture so
                    // the image size follows the icon size even for clients
                    // that do not repaint after the synthetic ConfigureNotify.
                    self.icons[index].render_due = Some(Instant::now());
                }
            }
            if !self.icons[index].reparented && !self.reparent_icon(x11, index) {
                // `reparent_icon` removed the failed entry; the next icon now
                // occupies this index.
                continue;
            }
            if visibility_changed {
                let parent = self.icons[index].parent;
                if self.panel_hidden {
                    // C `autohide_hide` unmaps all panel subwindows: the embed
                    // parent must disappear even before its icon was embedded.
                    tray::unmap_window(x11, parent);
                    if self.icons[index].embedded {
                        tray::unmap_window(x11, self.icons[index].icon);
                    }
                } else if self.icons[index].embedded {
                    tray::map_raised(x11, parent);
                    tray::map_window(x11, self.icons[index].icon);
                }
            }
            if self.icons[index].embedded
                && !self.composited
                && ((visibility_changed && !self.panel_hidden) || size_changed || clear_requested)
            {
                // Real child windows: repaint the parent background and let
                // the icon redraw itself after a panel layout/background change.
                tray::clear_area(x11, self.icons[index].parent);
                tray::clear_area(x11, self.icons[index].icon);
            }
            index += 1;
        }
        x11.flush()?;
        Ok(())
    }

    /// C `reparent_icon`: withdraws, reparents, sizes and sends XEmbed notify.
    ///
    /// Every fallible step is checked; a BadWindow from the client is handled
    /// by destroying the parent and removing the entry instead of leaving a
    /// ghost icon in the list.
    fn reparent_icon(&mut self, x11: &X11, index: usize) -> bool {
        if self.icons[index].reparented {
            return true;
        }
        let icon = self.icons[index].icon;
        let parent = self.icons[index].parent;
        let geometry = self.icons[index].geometry.unwrap_or_default();
        let result = tray::withdraw_window(x11, icon)
            .and_then(|_| tray::reparent_window(x11, icon, parent, 0, 0))
            .and_then(|_| {
                tray::move_resize_checked(x11, icon, 0, 0, geometry.width, geometry.height)
            });
        if let Err(error) = result {
            tint2_log!("cannot reparent systray icon {icon} into {parent}: {error}");
            self.remove_index(x11, index, true);
            return false;
        }
        tray::send_embedded_notify(x11, self.atoms.xembed, icon, parent);
        self.icons[index].reparented = true;
        let _ = x11.flush();
        true
    }

    /// C `embed_icon`: redirects, raises and maps the icon and its parent.
    ///
    /// Returns true when the icon list changed (the icon was removed or the
    /// manager restarted without compositing).
    fn embed_icon(&mut self, x11: &X11, index: usize) -> bool {
        if self.icons[index].embedded {
            return false;
        }
        let icon = self.icons[index].icon;
        let parent = self.icons[index].parent;
        if self.composited {
            let damage = match xrender::create_damage(x11, parent) {
                Ok(damage) => damage,
                Err(error) => {
                    tint2_log!("cannot create systray damage for {parent}: {error}");
                    self.restart_without_compositing(x11);
                    return true;
                }
            };
            self.icons[index].damage = Some(damage);
            if let Err(error) = xrender::redirect_window(x11, parent) {
                tint2_log!("cannot redirect systray parent {parent}: {error}");
                xrender::destroy_damage(x11, damage);
                self.icons[index].damage = None;
                self.restart_without_compositing(x11);
                return true;
            }
        }
        tray::map_window(x11, icon);
        if !self.panel_hidden {
            tray::map_raised(x11, parent);
        }
        self.icons[index].embedded = true;
        self.redraw_requested = true;
        if self.composited {
            self.icons[index].last_render = Some(Instant::now());
            self.icons[index].fast_renders = 0;
            let outcome = self.render_icon(x11, index, Instant::now());
            if matches!(outcome, CaptureOutcome::Removed | CaptureOutcome::Restarted) {
                return true;
            }
        } else {
            tray::clear_area(x11, parent);
            tray::clear_area(x11, icon);
        }
        let _ = x11.flush();
        false
    }

    /// C `remove_icon`: detaches and destroys the icon's windows.
    ///
    /// `destroy_parent` is false when the parent was already destroyed by an
    /// external client (DestroyNotify), which also destroyed the icon child.
    fn remove_index(&mut self, x11: &X11, index: usize, destroy_parent: bool) {
        if index >= self.icons.len() {
            return;
        }
        let icon = self.icons.remove(index);
        tint2_log!("remove_icon: {} ({})", icon.icon, icon.name);
        if let Some(damage) = icon.damage {
            xrender::destroy_damage(x11, damage);
        }
        if destroy_parent {
            if icon.damage.is_some() {
                xrender::unredirect_window(x11, icon.parent);
            }
            tray::deselect_events(x11, icon.icon);
            tray::unmap_window(x11, icon.icon);
            let _ = tray::reparent_window(x11, icon.icon, x11.root, 0, 0);
            tray::destroy_window(x11, icon.parent);
        }
        self.redraw_requested = true;
        let _ = x11.flush();
    }
}

/// Sends the synthetic `ConfigureNotify` C uses because GTK tray icons ignore
/// a direct resize.
fn send_synthetic_configure(x11: &X11, window: Window, width: i32, height: i32) {
    let event = ConfigureNotifyEvent {
        response_type: CONFIGURE_NOTIFY_EVENT,
        sequence: 0,
        event: window,
        window,
        above_sibling: 0,
        x: 0,
        y: 0,
        width: width.clamp(1, i32::from(u16::MAX)) as u16,
        height: height.clamp(1, i32::from(u16::MAX)) as u16,
        border_width: 0,
        override_redirect: false,
    };
    let _ = x11
        .conn
        .send_event(false, window, EventMask::STRUCTURE_NOTIFY, event);
}

#[cfg(test)]
mod tests {
    use super::*;

    fn test_display() -> Option<String> {
        let display = std::env::var("TINT2_TEST_DISPLAY")
            .ok()
            .or_else(|| std::env::var("DISPLAY").ok())?;
        if display.is_empty() || tint2_x11::is_live_display(&display) {
            eprintln!("skipping X11 systray unit test on display {display:?}");
            return None;
        }
        Some(display)
    }

    fn options() -> SystrayOptions {
        SystrayOptions {
            max_icon_size: 32,
            initial_icon_size: 32,
            disable_transparency: false,
            name_filter: None,
            sort: SystraySort::Left2Right,
            icon_asb: Asb::new(100, 0, 0),
        }
    }

    fn fake_icon(icon: Window) -> TrayWindow {
        TrayWindow {
            icon,
            parent: 0,
            name: "fake".to_owned(),
            pid: 0,
            creation_index: 0,
            depth: 24,
            reparented: true,
            embedded: true,
            geometry: Some(tint2_ui::SystrayIconGeometry {
                x: 0,
                y: 0,
                width: 24,
                height: 24,
            }),
            image: None,
            damage: None,
            last_render: None,
            fast_renders: 0,
            render_due: None,
            render_count: 0,
            bad_size_counter: 0,
            last_resize: None,
            resize_due: None,
        }
    }

    #[test]
    fn capture_failure_actions_split_transient_and_setup() {
        let transient = xrender::CaptureError::Transient(X11Error::IdsExhausted);
        assert_eq!(
            capture_failure_action(&transient, true),
            CaptureFailureAction::Retry
        );
        assert_eq!(
            capture_failure_action(&transient, false),
            CaptureFailureAction::Remove
        );
        assert_eq!(
            capture_failure_action(&xrender::CaptureError::WindowGone, false),
            CaptureFailureAction::Remove
        );
        assert_eq!(
            capture_failure_action(&xrender::CaptureError::Setup(X11Error::IdsExhausted), true),
            CaptureFailureAction::Restart
        );
        assert_eq!(
            capture_failure_action(&xrender::CaptureError::Unsupported, true),
            CaptureFailureAction::Restart
        );
        assert_eq!(
            capture_failure_action(&xrender::CaptureError::UnsupportedDepth(16), true),
            CaptureFailureAction::Keep
        );
    }

    #[test]
    fn transient_failure_keeps_compositing_and_schedules_retry() {
        let Some(display) = test_display() else {
            return;
        };
        let x11 = X11::connect_to_display(&display).expect("connect display");
        if x11.argb_visual.is_none() {
            return;
        }
        let mut runtime = SystrayRuntime::new(&x11, 0, x11.root, options()).expect("runtime");
        if !runtime.composited() {
            return;
        }
        runtime.icons.push(fake_icon(x11.root));
        let action = runtime.handle_capture_failure(
            &x11,
            0,
            xrender::CaptureError::Transient(X11Error::IdsExhausted),
            Instant::now(),
        );
        assert_eq!(action, CaptureFailureAction::Retry);
        assert!(runtime.composited());
        assert_eq!(runtime.icon_count(), 1);
        assert!(runtime.icons[0].render_due.is_some());
        assert!(runtime.tray_colormap.is_some());
        runtime.icons.clear();
        runtime.stop(&x11);
    }

    #[test]
    fn setup_failure_restarts_without_compositing() {
        let Some(display) = test_display() else {
            return;
        };
        let x11 = X11::connect_to_display(&display).expect("connect display");
        if x11.argb_visual.is_none() {
            return;
        }
        let mut runtime = SystrayRuntime::new(&x11, 0, x11.root, options()).expect("runtime");
        if !runtime.composited() {
            return;
        }
        runtime.restart_without_compositing(&x11);
        assert!(!runtime.composited());
        assert!(runtime.compositing_disabled);
        assert!(runtime.render_formats.is_none());
        assert!(runtime.tray_colormap.is_none());
        runtime.stop(&x11);
    }
}
