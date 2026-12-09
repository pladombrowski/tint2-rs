//! Tooltip state machine, timers and content providers, ported from
//! `tint2/src/tooltip/tooltip.c` and the per-widget tooltip getters.
//!
//! One [`TooltipRuntime`] exists for the whole application (C `g_tooltip`).
//! The X11 window and drawing live in [`tint2_ui::TooltipWindow`]; this module
//! owns the placement, show/hide timers, image retry timer and the provider
//! registry. The event loop calls [`TooltipRuntime::trigger_show`],
//! [`TooltipRuntime::trigger_hide`] and [`TooltipRuntime::hide_now`] from panel
//! events, then [`TooltipRuntime::process_due`] before rendering and merges
//! [`TooltipRuntime::poll_timeout_ms`] into the poll timeout.
//!
//! Task tooltips (`AreaKind::Task`) use the task view's title (Task 26) and,
//! when `task_thumbnail=1`, the cached task thumbnail from
//! [`ThumbnailRuntime`]. A missing thumbnail renders the text immediately and
//! schedules the C 300 ms retry.

use std::rc::Rc;
use std::time::{Duration, Instant};

use tint2_config::Config;
use tint2_core::tint2_log;
use tint2_render::FontSpec;
use tint2_ui::area::{Area, AreaId};
use tint2_ui::kind::AreaKind;
use tint2_ui::layout::{LayoutCtx, find_area_under_mouse};
use tint2_ui::panel::PanelRuntime;
use tint2_ui::{TooltipStyle, TooltipWindow};
use tint2_x11::{X11, X11Error};
use x11rb::protocol::xproto::{ConnectionExt as _, Window};

use crate::runtime::execp::{ExecpRuntime, tooltip_for};
use crate::runtime::thumbnail::{ThumbnailRuntime, thumbnail_width};

/// C `change_timer(&g_tooltip.update_timer, ..., 300, ...)`: retry delay while
/// a thumbnail is missing.
pub const IMAGE_RETRY_MS: u64 = 300;

/// An image-bearing tooltip request.
///
/// The image itself lives in [`ThumbnailRuntime`], because C caches it per task
/// and refreshes it on timers; this request only names the X11 window.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ThumbnailRequest {
    /// The X11 window whose thumbnail is requested.
    pub window: u32,
}

/// Content returned by a tooltip provider.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum TooltipContent {
    Text(String),
    /// A text-only task tooltip. The task window is carried so task destruction
    /// can hide a mapped tooltip even when `task_thumbnail=0` keeps no cache.
    TaskText {
        text: String,
        window: Window,
    },
    TextWithImage {
        text: String,
        image: ThumbnailRequest,
    },
}

impl TooltipContent {
    /// The text shown by the tooltip.
    pub fn text(&self) -> &str {
        match self {
            Self::Text(text) | Self::TaskText { text, .. } | Self::TextWithImage { text, .. } => {
                text
            }
        }
    }

    /// The requested thumbnail window, when the content carries an image.
    pub fn image_request(&self) -> Option<ThumbnailRequest> {
        match self {
            Self::Text(_) | Self::TaskText { .. } => None,
            Self::TextWithImage { image, .. } => Some(*image),
        }
    }

    /// The task window this content belongs to, for destruction checks.
    pub fn task_window(&self) -> Option<Window> {
        match self {
            Self::Text(_) => None,
            Self::TaskText { window, .. } => Some(*window),
            Self::TextWithImage { image, .. } => Some(image.window),
        }
    }

    /// True when the content has no text and therefore cannot be shown.
    pub fn is_empty(&self) -> bool {
        self.text().is_empty()
    }

    /// True for the variant that may schedule the 300 ms thumbnail retry.
    pub fn has_image_request(&self) -> bool {
        matches!(self, Self::TextWithImage { .. })
    }
}

/// One area kind's tooltip getter, C `Area::_get_tooltip_text`.
pub trait TooltipProvider {
    /// Returns the tooltip for `area`, or `None` when it has none.
    fn tooltip(&self, area_id: AreaId, area: &Area) -> Option<TooltipContent>;
}

/// Snapshot of the widget state the providers need for one panel.
#[derive(Clone, Copy)]
pub struct TooltipProviderContext<'a> {
    pub config: &'a Config,
    pub clock: Option<&'a tint2_ui::ClockWidget>,
    pub battery: Option<&'a tint2_ui::BatteryWidget>,
    pub launcher: Option<&'a tint2_ui::LauncherWidget>,
    pub taskbars: Option<&'a tint2_ui::TaskbarState>,
    pub execps: &'a [ExecpRuntime],
    pub now: Instant,
}

impl<'a> TooltipProviderContext<'a> {
    /// Builds the provider snapshot from a live panel.
    pub fn for_panel(
        config: &'a Config,
        panel: &'a PanelRuntime,
        execps: &'a [ExecpRuntime],
        now: Instant,
    ) -> Self {
        Self {
            config,
            clock: panel.clock.as_ref(),
            battery: panel.battery.as_ref(),
            launcher: panel.launcher.as_ref(),
            taskbars: panel.taskbars.as_ref(),
            execps,
            now,
        }
    }
}

impl TooltipProvider for TooltipProviderContext<'_> {
    fn tooltip(&self, area_id: AreaId, area: &Area) -> Option<TooltipContent> {
        match area.kind {
            // clock.c installs the getter only when `clock_tooltip` is set.
            AreaKind::Clock => {
                let clock = self.clock.filter(|clock| clock.area_id == area_id)?;
                if clock.tooltip_format.is_none() || clock.tooltip_text.is_empty() {
                    return None;
                }
                Some(TooltipContent::Text(clock.tooltip_text.clone()))
            }
            // battery.c installs the getter when `battery_tooltip` is true.
            AreaKind::Battery => {
                let battery = self.battery.filter(|battery| battery.area_id == area_id)?;
                if !self.config.battery.tooltip || battery.tooltip_text.is_empty() {
                    return None;
                }
                Some(TooltipContent::Text(battery.tooltip_text.clone()))
            }
            // execplugin.c always installs the getter; user tooltip wins, then
            // stderr, then the timing text. An empty user tooltip suppresses
            // all three.
            AreaKind::Execp { index } => {
                tooltip_for(self.execps, index, self.now).map(TooltipContent::Text)
            }
            // button.c's getter returns NULL for an empty `button_tooltip`.
            AreaKind::Button { index } => self
                .config
                .buttons
                .get(index)
                .and_then(|button| button.tooltip.as_deref())
                .filter(|text| !text.is_empty())
                .map(|text| TooltipContent::Text(text.to_owned())),
            // launcher.c gates the getter on `launcher_tooltip`; the empty-text
            // check keeps a strdup("") from mapping an empty window.
            AreaKind::LauncherIcon { index } => self
                .launcher
                .and_then(|launcher| launcher.icons.get(index))
                .filter(|icon| icon.area_id == area_id)
                .and_then(|icon| icon.tooltip_text(&self.config.launcher))
                .map(|text| TooltipContent::Text(text.to_owned())),
            // C `task_get_tooltip` returns the title when `task_tooltip` is
            // enabled, and installs `task_get_thumbnail` when
            // `task_thumbnail=1`. The title is always non-empty ("Untitled"
            // fallback), but keep the empty check so an empty fixture title
            // cannot map.
            AreaKind::Task { .. } => self
                .taskbars
                .and_then(|taskbars| taskbars.view_for_area(area_id))
                .filter(|_| self.config.task.tooltip)
                .map(|view| (view.title.as_str(), view.window))
                .filter(|(title, _)| !title.is_empty())
                .map(|(title, window)| {
                    if self.config.task.thumbnail {
                        TooltipContent::TextWithImage {
                            text: title.to_owned(),
                            image: ThumbnailRequest { window },
                        }
                    } else {
                        TooltipContent::TaskText {
                            text: title.to_owned(),
                            window,
                        }
                    }
                }),
            _ => None,
        }
    }
}

/// One application-wide tooltip, C `g_tooltip`.
#[derive(Default)]
pub struct TooltipRuntime {
    window: Option<TooltipWindow>,
    /// Kept so `Drop` can destroy the window even after the event loop ends.
    x11: Option<Rc<X11>>,
    content: Option<TooltipContent>,
    area: Option<AreaId>,
    panel: Option<usize>,
    /// Trigger point in root coordinates, from the motion event.
    root_pos: (i32, i32),
    mapped: bool,
    just_shown: bool,
    show_due: Option<Instant>,
    hide_due: Option<Instant>,
    /// Immediate update requested by `trigger_show` when the pointer moved to a
    /// different area while the tooltip was visible.
    refresh_at: Option<Instant>,
    /// Thumbnail retry deadline, C `update_timer` at 300 ms.
    image_due: Option<Instant>,
}

impl TooltipRuntime {
    /// Creates the idle tooltip state. The X11 window is created lazily on the
    /// first show so snapshot runs never touch it.
    pub fn new() -> Self {
        Self::default()
    }

    /// True while the tooltip window is mapped.
    pub fn is_mapped(&self) -> bool {
        self.mapped
    }

    /// The stored content, when any; cleared by `trigger_hide`/`hide_now`.
    pub fn content(&self) -> Option<&TooltipContent> {
        self.content.as_ref()
    }

    /// Current tooltip window geometry, when the window exists.
    pub fn geometry(&self) -> Option<tint2_ui::TooltipGeometry> {
        self.window.as_ref().map(|window| window.geometry)
    }

    /// Text of the content currently held by the tooltip, when mapped or
    /// pending show.
    pub fn text(&self) -> Option<&str> {
        self.content.as_ref().map(TooltipContent::text)
    }

    /// The X11 tooltip window id, when it has been created.
    pub fn window_id(&self) -> Option<u32> {
        self.window.as_ref().map(|window| window.window)
    }

    /// C `tooltip_trigger_show`: remember the trigger point and start the show
    /// timer, or refresh immediately when the pointer changed areas while the
    /// tooltip is already visible.
    ///
    /// `show_timeout_ms` is `tooltip_show_timeout` in milliseconds; zero fires
    /// on the next [`Self::process_due`] call.
    #[allow(clippy::too_many_arguments)]
    pub fn trigger_show(
        &mut self,
        panel: usize,
        area: AreaId,
        content: TooltipContent,
        root_x: i32,
        root_y: i32,
        now: Instant,
        show_timeout_ms: i32,
    ) {
        // C compares `Area *` pointers, which are unique per panel. AreaId is
        // only unique within one AreaTree, so include the panel index.
        let area_changed = self.area != Some(area) || self.panel != Some(panel);
        self.root_pos = (root_x, root_y);
        self.panel = Some(panel);
        self.just_shown = true;

        if self.mapped {
            if area_changed {
                self.area = Some(area);
                self.content = Some(content);
                self.show_due = None;
                self.hide_due = None;
                self.image_due = None;
                self.refresh_at = Some(now);
            }
            // Same area mapped: C stores the new trigger point but does not
            // refresh the contents.
            return;
        }

        self.area = Some(area);
        self.content = Some(content);
        self.hide_due = None;
        self.image_due = None;
        self.show_due = Some(deadline(now, show_timeout_ms));
    }

    /// C `tooltip_trigger_hide`: drop the contents immediately, then unmap
    /// after `tooltip_hide_timeout`.
    ///
    /// When the tooltip is not visible this only cancels a pending show timer,
    /// matching C's `stop_tooltip_timer` branch.
    pub fn trigger_hide(&mut self, now: Instant, hide_timeout_ms: i32) {
        self.show_due = None;
        self.refresh_at = None;
        self.image_due = None;
        // C `tooltip_update_contents_for(NULL)` clears both the text and the
        // area pointer, so re-entering the same area during the hide timeout
        // counts as an area change and cancels the hide.
        self.area = None;
        self.content = None;
        if self.mapped {
            self.hide_due = Some(deadline(now, hide_timeout_ms));
        } else {
            self.hide_due = None;
        }
    }

    /// C `tooltip_hide(0)`: unmap immediately and forget the area/content.
    pub fn hide_now(&mut self, x11: &X11) -> Result<(), X11Error> {
        let was_mapped = self.mapped;
        self.show_due = None;
        self.hide_due = None;
        self.refresh_at = None;
        self.image_due = None;
        self.content = None;
        self.area = None;
        self.just_shown = false;
        if let Some(window) = self.window.as_mut() {
            window.unmap(x11)?;
        }
        if was_mapped {
            // C `tooltip_hide` flushes right after XUnmapWindow.
            x11.flush()?;
        }
        self.mapped = false;
        if was_mapped && debug_tooltip() {
            tint2_log!("tooltip hidden");
        }
        Ok(())
    }

    /// Milliseconds until the next tooltip timer, or [`u16::MAX`] when idle.
    pub fn poll_timeout_ms(&self, now: Instant) -> u16 {
        let mut timeout = u16::MAX;
        for due in [
            self.show_due,
            self.hide_due,
            self.refresh_at,
            self.image_due,
        ]
        .into_iter()
        .flatten()
        {
            let wait = due.saturating_duration_since(now);
            let millis = wait.as_millis().saturating_add(1).min(u128::from(u16::MAX)) as u16;
            timeout = timeout.min(millis.max(1));
        }
        timeout
    }

    /// Destroys the tooltip window and resets the full C `g_tooltip` state.
    ///
    /// Idempotent; also called by `Drop`. After `close`, `process_due` has no
    /// pending deadline and cannot recreate the window.
    pub fn close(&mut self) {
        if let (Some(window), Some(x11)) = (self.window.as_mut(), self.x11.as_ref()) {
            window.destroy(x11);
            let _ = x11.flush();
        }
        self.window = None;
        self.x11 = None;
        self.content = None;
        self.area = None;
        self.panel = None;
        self.root_pos = (0, 0);
        self.mapped = false;
        self.just_shown = false;
        self.show_due = None;
        self.hide_due = None;
        self.refresh_at = None;
        self.image_due = None;
    }
}

impl Drop for TooltipRuntime {
    fn drop(&mut self) {
        self.close();
    }
}

/// `now + milliseconds`, saturating for negative/zero/large configured values.
fn deadline(now: Instant, milliseconds: i32) -> Instant {
    let millis = u64::try_from(milliseconds.max(0)).unwrap_or(0);
    now.checked_add(Duration::from_millis(millis))
        .unwrap_or(now)
}

impl TooltipRuntime {
    /// Runs every due tooltip timer. Call once per event-loop iteration after
    /// draining X events and before rendering the panels.
    pub fn process_due(
        &mut self,
        x11: &Rc<X11>,
        config: &Config,
        panels: &[PanelRuntime],
        execps: &[ExecpRuntime],
        thumbnails: &mut ThumbnailRuntime,
        now: Instant,
    ) -> Result<(), X11Error> {
        // C's thumbnail tooltip timer only runs while a tooltip with an image
        // is mapped; a hide timeout clears the contents first.
        if !self.mapped || self.content.is_none() {
            thumbnails.set_tooltip(None, now);
        }
        if let Some(due) = self.show_due
            && now >= due
        {
            self.show_due = None;
            self.show(x11, config, panels, execps, thumbnails, now)?;
        }
        if let Some(due) = self.hide_due
            && now >= due
        {
            self.hide_due = None;
            self.hide_now(x11)?;
        }
        if let Some(due) = self.refresh_at
            && now >= due
        {
            self.refresh_at = None;
            self.refresh(x11, config, panels, thumbnails, now)?;
        }
        if let Some(due) = self.image_due
            && now >= due
        {
            self.image_due = None;
            self.retry_image(x11, config, panels, execps, thumbnails, now)?;
        }
        // Once-per-second tooltip refresh and the active-task second capture.
        // A changed cached image redraws the mapped tooltip immediately.
        let mut active: Vec<Window> = panels
            .iter()
            .filter_map(|panel| panel.taskbars.as_ref())
            .flat_map(|taskbars| taskbars.views.values())
            .filter(|view| view.state == tint2_config::TaskState::Active)
            .map(|view| view.window)
            .collect();
        active.sort_unstable();
        active.dedup();
        let events = thumbnails.process_due(x11, now, &active);
        if (events.tooltip_tick || !events.changed.is_empty()) && self.mapped {
            self.requery_and_update(
                x11,
                config,
                panels,
                execps,
                thumbnails,
                now,
                events.tooltip_tick,
            )?;
        }
        Ok(())
    }

    /// C `tooltip_show`: translate the trigger point to the panel, re-hit-test,
    /// and map/update only when the area still provides tooltip text.
    fn show(
        &mut self,
        x11: &Rc<X11>,
        config: &Config,
        panels: &[PanelRuntime],
        execps: &[ExecpRuntime],
        thumbnails: &mut ThumbnailRuntime,
        now: Instant,
    ) -> Result<(), X11Error> {
        let Some(panel_index) = self.panel else {
            return Ok(());
        };
        let Some(panel) = panels.get(panel_index) else {
            return Ok(());
        };
        let (mouse_x, mouse_y) = self.translate_to_panel(x11, panel);
        let layout = LayoutCtx::with_backgrounds(panel.horizontal, &config.backgrounds);
        let area_id =
            find_area_under_mouse(&panel.area, panel.panel_area, mouse_x, mouse_y, &layout);
        let provider = TooltipProviderContext::for_panel(config, panel, execps, now);
        let Some(content) = provider.tooltip(area_id, &panel.area[area_id]) else {
            self.area = None;
            self.content = None;
            return Ok(());
        };
        self.area = Some(area_id);
        self.content = Some(content);
        self.ensure_window(x11, panel)?;
        // Compute geometry and move/resize, then map, then draw (C order).
        // A zero-sized measurement must hide without ever calling
        // ConfigureWindow or MapWindow, leaving nothing stale at (0, 0).
        if !self.update_window(x11, config, panel, thumbnails, now, true)? {
            return Ok(());
        }
        self.mapped = true;
        x11.flush()?;
        if let (Some(content), Some(window)) = (self.content.as_ref(), self.window.as_ref()) {
            debug_log_shown(panel, &panel.area[area_id], content.text(), window.geometry);
        }
        Ok(())
    }

    /// Same-area refresh after a content change while the tooltip is mapped.
    fn refresh(
        &mut self,
        x11: &Rc<X11>,
        config: &Config,
        panels: &[PanelRuntime],
        thumbnails: &mut ThumbnailRuntime,
        now: Instant,
    ) -> Result<(), X11Error> {
        let Some(panel) = self.panel.and_then(|index| panels.get(index)) else {
            return Ok(());
        };
        self.update_window(x11, config, panel, thumbnails, now, false)
            .map(|_| ())
    }

    /// C `tooltip_update_contents_for` + `tooltip_update`: draw the stored
    /// content, hiding when it is empty, and schedule the 300 ms retry when the
    /// thumbnail is still missing.
    ///
    /// Returns false when nothing was drawn (empty content, no style or a
    /// zero/negative size); the caller must not map/configure the window then.
    fn update_window(
        &mut self,
        x11: &Rc<X11>,
        config: &Config,
        panel: &PanelRuntime,
        thumbnails: &mut ThumbnailRuntime,
        now: Instant,
        map_before_render: bool,
    ) -> Result<bool, X11Error> {
        let Some(content) = self.content.as_ref() else {
            self.hide_now(x11)?;
            return Ok(false);
        };
        let text = content.text().to_owned();
        if text.is_empty() {
            self.hide_now(x11)?;
            return Ok(false);
        }
        let has_image_request = content.has_image_request();
        let image_request = content.image_request();
        let size = thumbnail_width(config, panel.scale);
        let image = image_request
            .and_then(|request| thumbnails.get_or_capture(x11, config, size, request.window, now));
        let Some(area_id) = self.area else {
            return Ok(false);
        };
        let Some(area) = panel.area.get(area_id) else {
            return Ok(false);
        };
        let Some(background) = config
            .backgrounds
            .get(config.tooltip.background)
            .or_else(|| config.backgrounds.first())
        else {
            // C always has at least background 0; hide rather than map an
            // uninitialized window if a hand-built config has none.
            self.hide_now(x11)?;
            return Ok(false);
        };
        let font = FontSpec::parse(
            config
                .tooltip
                .font
                .as_deref()
                .unwrap_or(tint2_config::DEFAULT_FONT),
        );
        let style = TooltipStyle {
            font: &font,
            font_color: config.tooltip.font_color,
            background,
            padding_x: config.tooltip.padding_x,
            padding_y: config.tooltip.padding_y,
            scale: panel.scale,
            real_transparency: panel.real_transparency,
        };
        let metrics = style.metrics();
        let drawn_geometry = {
            let Some(window) = self.window.as_mut() else {
                return Ok(false);
            };
            let drawn = window.update(
                x11,
                &style,
                &text,
                image.as_ref(),
                &metrics,
                &panel.placement,
                &panel.monitor_info,
                area.x,
                area.y,
                area.width,
                area.height,
                self.just_shown,
                map_before_render,
            )?;
            drawn.then_some(window.geometry)
        };
        let Some(geometry) = drawn_geometry else {
            // A zero/negative measured size must not ConfigureWindow (BadValue)
            // and must not leave the initial 100x20 window visible.
            self.hide_now(x11)?;
            return Ok(false);
        };
        self.just_shown = false;

        if has_image_request && image.is_none() {
            self.image_due = Some(deadline(now, IMAGE_RETRY_MS as i32));
        } else {
            self.image_due = None;
        }
        if let Some(request) = image_request
            && image.is_some()
        {
            thumbnails.set_tooltip(Some((request.window, size)), now);
        } else {
            thumbnails.set_tooltip(None, now);
        }
        // The initial show logs after MapWindow; a refresh of an already
        // mapped tooltip logs here.
        if self.mapped {
            debug_log_shown(panel, area, &text, geometry);
        }
        Ok(true)
    }

    /// C `tooltip_update_contents_timeout`: re-run the area's getter (text and
    /// image), redrawing only when the thumbnail became available.
    ///
    /// Re-querying the provider matches `tooltip_update_contents_for(area)`:
    /// both getters are called again, not just `ThumbnailRequest::resolve`.
    fn retry_image(
        &mut self,
        x11: &Rc<X11>,
        config: &Config,
        panels: &[PanelRuntime],
        execps: &[ExecpRuntime],
        thumbnails: &mut ThumbnailRuntime,
        now: Instant,
    ) -> Result<(), X11Error> {
        // C's 300 ms `tooltip_update_contents_timeout` re-runs the getter but
        // never redraws text-only: the tooltip stays exactly as mapped until
        // the image finally exists.
        self.requery_and_update(x11, config, panels, execps, thumbnails, now, false)
    }

    /// Re-queries the provider for the current area and redraws with the new
    /// content. `draw_without_image` is true for the 1 s/active thumbnail ticks,
    /// where a changed task title must be visible even when the image is still
    /// missing; the 300 ms image retry leaves the text-only tooltip untouched.
    #[allow(clippy::too_many_arguments)]
    pub(crate) fn requery_and_update(
        &mut self,
        x11: &Rc<X11>,
        config: &Config,
        panels: &[PanelRuntime],
        execps: &[ExecpRuntime],
        thumbnails: &mut ThumbnailRuntime,
        now: Instant,
        draw_without_image: bool,
    ) -> Result<(), X11Error> {
        let Some(area_id) = self.area else {
            return Ok(());
        };
        let Some(panel) = self.panel.and_then(|index| panels.get(index)) else {
            return Ok(());
        };
        let provider = TooltipProviderContext::for_panel(config, panel, execps, now);
        let Some(content) = provider.tooltip(area_id, &panel.area[area_id]) else {
            self.content = None;
            return self.hide_now(x11);
        };
        let has_image = content.has_image_request();
        let image_ready = content.image_request().is_some_and(|request| {
            thumbnails
                .get_or_capture(
                    x11,
                    config,
                    thumbnail_width(config, panel.scale),
                    request.window,
                    now,
                )
                .is_some()
        });
        self.content = Some(content);
        if !has_image {
            // A text-only task tooltip still needs a redraw when its title
            // changed while mapped. The 300 ms image retry keeps the old
            // text-only pixels until the image exists.
            if draw_without_image {
                return self
                    .update_window(x11, config, panel, thumbnails, now, false)
                    .map(|_| ());
            }
            return Ok(());
        }
        if !image_ready && !draw_without_image {
            self.image_due = Some(deadline(now, IMAGE_RETRY_MS as i32));
            return Ok(());
        }
        self.update_window(x11, config, panel, thumbnails, now, false)
            .map(|_| ())
    }

    /// Hides a mapped tooltip whose task window is no longer present. This
    /// covers text-only task tooltips as well as cached image requests.
    pub fn hide_if_task_not_live(&mut self, x11: &X11, live: &[Window]) -> Result<bool, X11Error> {
        let Some(window) = self.content.as_ref().and_then(TooltipContent::task_window) else {
            return Ok(false);
        };
        if live.contains(&window) {
            return Ok(false);
        }
        self.hide_now(x11)?;
        Ok(true)
    }

    /// Re-queries the mapped tooltip after taskbar content changed, even when
    /// no thumbnail image timer exists (`task_thumbnail=0`).
    #[allow(clippy::too_many_arguments)]
    pub fn refresh_for_content_change(
        &mut self,
        x11: &Rc<X11>,
        config: &Config,
        panels: &[PanelRuntime],
        execps: &[ExecpRuntime],
        thumbnails: &mut ThumbnailRuntime,
        now: Instant,
    ) -> Result<(), X11Error> {
        if !self.mapped {
            return Ok(());
        }
        self.requery_and_update(x11, config, panels, execps, thumbnails, now, true)
    }

    /// Creates the tooltip window lazily with the triggering panel's visual,
    /// depth and colormap.
    fn ensure_window(&mut self, x11: &Rc<X11>, panel: &PanelRuntime) -> Result<(), X11Error> {
        if self.window.is_none() {
            let window = TooltipWindow::create(x11, panel.depth, &panel.visual, panel.colormap())?;
            self.window = Some(window);
            self.x11 = Some(Rc::clone(x11));
        }
        Ok(())
    }

    /// Root trigger point -> panel-window coordinates, C
    /// `XTranslateCoordinates(root -> panel main_win)`.
    fn translate_to_panel(&self, x11: &X11, panel: &PanelRuntime) -> (i32, i32) {
        let translated = x11
            .conn
            .translate_coordinates(
                x11.root,
                panel.window.window,
                i16::try_from(self.root_pos.0).unwrap_or(i16::MAX),
                i16::try_from(self.root_pos.1).unwrap_or(i16::MAX),
            )
            .ok()
            .and_then(|cookie| cookie.reply().ok());
        translated.map_or_else(
            || {
                (
                    self.root_pos.0.saturating_sub(panel.placement.x),
                    self.root_pos.1.saturating_sub(panel.placement.y),
                )
            },
            |reply| (i32::from(reply.dst_x), i32::from(reply.dst_y)),
        )
    }
}

/// `DEBUG_TOOLTIP=1` log after a tooltip is shown or refreshed.
fn debug_log_shown(
    panel: &PanelRuntime,
    area: &Area,
    text: &str,
    geometry: tint2_ui::TooltipGeometry,
) {
    if !debug_tooltip() {
        return;
    }
    tint2_log!(
        "tooltip shown monitor={} kind={} x={} y={} w={} h={} text={:?}",
        panel.placement.monitor,
        area.kind.name(),
        geometry.x,
        geometry.y,
        geometry.width,
        geometry.height,
        text,
    );
}

/// `DEBUG_TOOLTIP=1` startup dump: every visible area that currently provides
/// a tooltip, used by the smoke script to find a hover target.
pub fn dump_tooltip_areas(
    config: &Config,
    panels: &[PanelRuntime],
    execps: &[ExecpRuntime],
    now: Instant,
) {
    if !debug_tooltip() {
        return;
    }
    for panel in panels {
        let provider = TooltipProviderContext::for_panel(config, panel, execps, now);
        for id in 0..panel.area.len() {
            let area = &panel.area[id];
            if !area.on_screen {
                continue;
            }
            if let Some(content) = provider.tooltip(id, area) {
                tint2_log!(
                    "tooltip area monitor={} kind={} name={:?} x={} y={} w={} h={} text={:?}",
                    panel.placement.monitor,
                    area.kind.name(),
                    area.name,
                    area.x,
                    area.y,
                    area.width,
                    area.height,
                    content.text(),
                );
            }
        }
    }
}

/// True when `DEBUG_TOOLTIP` is set.
fn debug_tooltip() -> bool {
    std::env::var_os("DEBUG_TOOLTIP").is_some()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::path::Path;
    use std::sync::{Mutex, MutexGuard, PoisonError};

    use tint2_config::parse_file;
    use tint2_ui::panel::PanelRuntime;
    use tint2_x11::{Monitor, get_monitors, is_live_display};
    use x11rb::connection::Connection as _;
    use x11rb::protocol::xproto::{
        CreateGCAux, CreateWindowAux, ImageFormat, Rectangle, WindowClass,
    };

    const FIXTURE: &str = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../tests/fixtures/configs/tooltip.tint2rc"
    );

    static TEST_LOCK: Mutex<()> = Mutex::new(());

    fn test_lock() -> MutexGuard<'static, ()> {
        TEST_LOCK.lock().unwrap_or_else(PoisonError::into_inner)
    }

    fn text(value: &str) -> TooltipContent {
        TooltipContent::Text(value.to_owned())
    }

    fn test_x11() -> Option<Rc<X11>> {
        let display = std::env::var("TINT2_TEST_DISPLAY")
            .ok()
            .or_else(|| std::env::var("DISPLAY").ok())?;
        if display.is_empty() || is_live_display(&display) {
            eprintln!("skipping X11 tooltip runtime test: refusing display '{display}'");
            return None;
        }
        let explicit = std::env::var_os("TINT2_TEST_DISPLAY").is_some();
        match X11::connect_to_display(&display) {
            Ok(x11) => Some(Rc::new(x11)),
            Err(error) if explicit => panic!("TINT2_TEST_DISPLAY={display} failed: {error}"),
            Err(error) => {
                eprintln!("skipping X11 tooltip runtime test on {display}: {error}");
                None
            }
        }
    }

    fn fixture_config(x11: &X11) -> Config {
        let (mut config, _) = parse_file(Path::new(FIXTURE)).expect("tooltip fixture parses");
        config.finalize(i32::from(x11.screen_width), i32::from(x11.screen_height));
        config
    }

    fn build_panel(x11: &Rc<X11>, config: &Config) -> PanelRuntime {
        let monitors = get_monitors(x11).unwrap_or_default();
        let monitors = if monitors.is_empty() {
            vec![Monitor::new(
                0,
                0,
                i32::from(x11.screen_width),
                i32::from(x11.screen_height),
                true,
            )]
        } else {
            monitors
        };
        PanelRuntime::build(x11, config, 0, &monitors, 1, None, false)
            .expect("tooltip fixture panel builds")
    }

    fn clock_area(panel: &PanelRuntime) -> AreaId {
        panel.objects.clock.expect("fixture has a clock")
    }

    fn trigger_clock_show(runtime: &mut TooltipRuntime, panel: &PanelRuntime, now: Instant) {
        let area_id = clock_area(panel);
        let area = &panel.area[area_id];
        let root_x = panel.placement.x + area.x + area.width / 2;
        let root_y = panel.placement.y + area.y + area.height / 2;
        runtime.trigger_show(0, area_id, text("trigger"), root_x, root_y, now, 0);
    }

    fn assert_no_x_errors(x11: &X11) {
        let _ = x11.conn.get_input_focus().expect("sync request").reply();
        while let Some(event) = x11.conn.poll_for_event().expect("poll event") {
            assert!(
                !matches!(event, x11rb::protocol::Event::Error(_)),
                "unexpected X error: {event:?}"
            );
        }
    }

    /// A plain white viewable window used as the thumbnail source.
    fn create_test_source(x11: &X11) -> u32 {
        let window = x11.conn.generate_id().expect("source id");
        x11.conn
            .create_window(
                x11rb::COPY_DEPTH_FROM_PARENT,
                window,
                x11.root,
                0,
                0,
                200,
                150,
                0,
                WindowClass::INPUT_OUTPUT,
                x11rb::COPY_FROM_PARENT,
                &CreateWindowAux::new().background_pixel(0x00ff_ffff),
            )
            .expect("create source");
        x11.conn.map_window(window).expect("map source");
        let gc = x11.conn.generate_id().expect("gc");
        x11.conn
            .create_gc(gc, window, &CreateGCAux::new().foreground(0x00ff_ffff))
            .expect("gc");
        x11.conn
            .poly_fill_rectangle(
                window,
                gc,
                &[Rectangle {
                    x: 0,
                    y: 0,
                    width: 200,
                    height: 150,
                }],
            )
            .expect("fill");
        x11.conn.free_gc(gc).expect("free gc");
        let deadline = Instant::now() + std::time::Duration::from_secs(5);
        loop {
            let attributes = x11
                .conn
                .get_window_attributes(window)
                .expect("attributes request")
                .reply()
                .expect("attributes reply");
            if attributes.map_state == x11rb::protocol::xproto::MapState::VIEWABLE {
                break;
            }
            assert!(
                Instant::now() < deadline,
                "test source never became viewable"
            );
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        x11.sync().expect("sync source");
        window
    }

    fn window_is_nonblank(x11: &X11, window: u32) -> bool {
        let geometry = x11
            .conn
            .get_geometry(window)
            .expect("geometry request")
            .reply()
            .expect("geometry reply");
        let image = x11
            .conn
            .get_image(
                ImageFormat::Z_PIXMAP,
                window,
                0,
                0,
                geometry.width,
                geometry.height,
                !0,
            )
            .expect("image request")
            .reply()
            .expect("image reply");
        image.data.iter().any(|byte| *byte != 0)
    }

    #[test]
    fn process_due_maps_a_text_tooltip_with_nonblank_pixels() {
        let _guard = test_lock();
        let Some(x11) = test_x11() else {
            return;
        };
        let config = fixture_config(&x11);
        let panel = build_panel(&x11, &config);
        let mut runtime = TooltipRuntime::new();
        let mut thumbnails = ThumbnailRuntime::new();
        let now = Instant::now();
        trigger_clock_show(&mut runtime, &panel, now);
        runtime
            .process_due(
                &x11,
                &config,
                std::slice::from_ref(&panel),
                &[],
                &mut thumbnails,
                now,
            )
            .expect("show text tooltip");
        assert!(runtime.is_mapped());
        let window = runtime.window_id().expect("tooltip window");
        assert!(
            window_is_nonblank(&x11, window),
            "a mapped text tooltip must not be a blank pre-map paint"
        );
        assert_no_x_errors(&x11);
        runtime.close();
    }

    #[test]
    fn task_thumbnail_tooltip_is_drawn_after_mapping() {
        let _guard = test_lock();
        let Some(x11) = test_x11() else {
            return;
        };
        let mut config = fixture_config(&x11);
        config.task.thumbnail = true;
        config.task.thumbnail_width = 210;
        let panel = build_panel(&x11, &config);
        let source = create_test_source(&x11);
        let area_id = clock_area(&panel);
        let now = Instant::now();
        let mut runtime = TooltipRuntime::new();
        let mut thumbnails = ThumbnailRuntime::new();
        assert!(
            thumbnails
                .get_or_capture(&x11, &config, 210, source, now)
                .is_some(),
            "test source captures"
        );
        runtime.ensure_window(&x11, &panel).expect("tooltip window");
        runtime.content = Some(TooltipContent::TextWithImage {
            text: "task title".to_owned(),
            image: ThumbnailRequest { window: source },
        });
        runtime.area = Some(area_id);
        runtime.panel = Some(0);
        runtime.just_shown = false;
        assert!(
            runtime
                .update_window(&x11, &config, &panel, &mut thumbnails, now, true)
                .expect("draw thumbnail tooltip")
        );
        runtime.mapped = true;
        let window = runtime.window_id().expect("tooltip window");
        let geometry = runtime.geometry().expect("geometry");
        assert!(
            geometry.width >= 210,
            "tooltip width {} must include the thumbnail",
            geometry.width
        );
        assert!(
            window_is_nonblank(&x11, window),
            "thumbnail tooltip pixels must survive the map"
        );
        assert_no_x_errors(&x11);
        runtime.close();
        let _ = x11.conn.destroy_window(source);
    }

    #[test]
    fn mapped_tooltip_requeries_changed_provider_text() {
        let _guard = test_lock();
        let Some(x11) = test_x11() else {
            return;
        };
        let config = fixture_config(&x11);
        let mut panel = build_panel(&x11, &config);
        let mut runtime = TooltipRuntime::new();
        let mut thumbnails = ThumbnailRuntime::new();
        let now = Instant::now();
        trigger_clock_show(&mut runtime, &panel, now);
        runtime
            .process_due(
                &x11,
                &config,
                std::slice::from_ref(&panel),
                &[],
                &mut thumbnails,
                now,
            )
            .expect("show clock tooltip");
        assert!(runtime.is_mapped());
        panel.clock.as_mut().expect("clock").tooltip_text = "changed while mapped".to_owned();
        runtime
            .requery_and_update(
                &x11,
                &config,
                std::slice::from_ref(&panel),
                &[],
                &mut thumbnails,
                now,
                true,
            )
            .expect("mapped provider refresh");
        assert_eq!(
            runtime.content().map(TooltipContent::text),
            Some("changed while mapped")
        );
        assert!(runtime.is_mapped());
        runtime.close();
    }

    #[test]
    fn removed_task_image_window_hides_the_tooltip() {
        let _guard = test_lock();
        let Some(x11) = test_x11() else {
            return;
        };
        let mut runtime = TooltipRuntime::new();
        runtime.content = Some(TooltipContent::TaskText {
            text: "gone".to_owned(),
            window: 0x4242,
        });
        assert!(
            runtime
                .hide_if_task_not_live(&x11, &[])
                .expect("hide removed")
        );
        assert!(runtime.content().is_none());
        assert!(!runtime.is_mapped());
    }

    #[test]
    fn idle_tooltip_has_no_content_and_no_timeout() {
        let runtime = TooltipRuntime::new();
        assert!(!runtime.is_mapped());
        assert!(runtime.content().is_none());
        assert!(runtime.geometry().is_none());
        assert_eq!(runtime.poll_timeout_ms(Instant::now()), u16::MAX);
    }

    #[test]
    fn trigger_show_before_mapping_starts_the_show_timer() {
        let now = Instant::now();
        let mut runtime = TooltipRuntime::new();
        runtime.trigger_show(0, 7, text("clock"), 100, 200, now, 100);
        assert!(!runtime.is_mapped());
        assert_eq!(runtime.content().map(TooltipContent::text), Some("clock"));
        assert_eq!(runtime.area, Some(7));
        assert_eq!(runtime.root_pos, (100, 200));
        assert!(runtime.show_due.is_some());
        assert!(runtime.poll_timeout_ms(now) <= 101);
    }

    #[test]
    fn hiding_an_unmapped_tooltip_cancels_a_pending_show() {
        let now = Instant::now();
        let mut runtime = TooltipRuntime::new();
        runtime.trigger_show(0, 7, text("clock"), 0, 0, now, 500);
        runtime.trigger_hide(now, 100);
        assert!(runtime.content().is_none());
        assert!(runtime.area.is_none());
        assert!(runtime.show_due.is_none());
        assert!(runtime.hide_due.is_none());
    }

    #[test]
    fn moving_to_another_area_refreshes_immediately_when_visible() {
        let now = Instant::now();
        let mut runtime = TooltipRuntime::new();
        runtime.trigger_show(0, 1, text("first"), 0, 0, now, 0);
        // Simulate the show timer having mapped the window on area 1.
        runtime.show_due = None;
        runtime.mapped = true;

        runtime.trigger_show(1, 2, text("second"), 10, 20, now, 500);
        assert_eq!(runtime.area, Some(2));
        assert_eq!(runtime.content().map(TooltipContent::text), Some("second"));
        assert_eq!(runtime.panel, Some(1));
        assert!(runtime.show_due.is_none());
        assert!(runtime.refresh_at.is_some());
    }

    #[test]
    fn same_area_id_on_another_panel_refreshes_immediately() {
        let now = Instant::now();
        let mut runtime = TooltipRuntime::new();
        runtime.trigger_show(0, 1, text("first"), 0, 0, now, 0);
        runtime.show_due = None;
        runtime.mapped = true;

        // AreaId 1 exists in every panel's arena; only the panel changes.
        runtime.trigger_show(1, 1, text("second"), 10, 20, now, 500);
        assert_eq!(runtime.area, Some(1));
        assert_eq!(runtime.panel, Some(1));
        assert_eq!(runtime.content().map(TooltipContent::text), Some("second"));
        assert!(runtime.refresh_at.is_some());
        assert!(runtime.show_due.is_none());
    }

    #[test]
    fn moving_within_the_same_area_keeps_the_old_content() {
        let now = Instant::now();
        let mut runtime = TooltipRuntime::new();
        runtime.trigger_show(0, 1, text("first"), 0, 0, now, 0);
        runtime.show_due = None;
        runtime.mapped = true;

        runtime.trigger_show(0, 1, text("second"), 5, 6, now, 500);
        assert_eq!(
            runtime.content().map(TooltipContent::text),
            Some("first"),
            "C does not call the getter again while the same area is hovered"
        );
        assert_eq!(runtime.root_pos, (5, 6));
        assert!(runtime.refresh_at.is_none());
    }

    #[test]
    fn zero_and_negative_timeouts_are_immediate() {
        let now = Instant::now();
        for timeout in [0, -5] {
            let mut runtime = TooltipRuntime::new();
            runtime.trigger_show(0, 1, text("show"), 0, 0, now, timeout);
            assert!(
                runtime.show_due.is_some_and(|due| due <= now),
                "show timeout {timeout} must be due immediately"
            );
            assert!(runtime.poll_timeout_ms(now) <= 1);

            runtime.show_due = None;
            runtime.mapped = true;
            runtime.trigger_hide(now, timeout);
            assert!(
                runtime.hide_due.is_some_and(|due| due <= now),
                "hide timeout {timeout} must be due immediately"
            );
            assert!(runtime.poll_timeout_ms(now) <= 1);
        }
    }

    #[test]
    fn leave_then_motion_on_another_panel_cancels_the_hide() {
        let now = Instant::now();
        let mut runtime = TooltipRuntime::new();
        runtime.trigger_show(0, 1, text("first"), 0, 0, now, 0);
        runtime.show_due = None;
        runtime.mapped = true;

        // LeaveNotify on panel 0 schedules the normal hide timeout.
        runtime.trigger_hide(now, 100);
        assert!(
            runtime.mapped,
            "the window is still mapped during the timeout"
        );
        assert!(runtime.content().is_none());
        assert!(runtime.area.is_none());
        assert!(runtime.hide_due.is_some());

        // MotionNotify on panel 1 arrives before the timeout and shows the
        // other panel's tooltip without an unmap/remap cycle.
        runtime.trigger_show(1, 2, text("second"), 10, 20, now, 500);
        assert!(runtime.mapped);
        assert_eq!(runtime.panel, Some(1));
        assert_eq!(runtime.area, Some(2));
        assert_eq!(runtime.content().map(TooltipContent::text), Some("second"));
        assert!(runtime.hide_due.is_none());
        assert!(runtime.show_due.is_none());
        assert!(runtime.refresh_at.is_some());
    }

    #[test]
    fn close_resets_every_field() {
        let now = Instant::now();
        let mut runtime = TooltipRuntime::new();
        runtime.trigger_show(0, 1, text("first"), 4, 5, now, 100);
        runtime.mapped = true;
        runtime.just_shown = true;
        runtime.image_due = Some(now);

        runtime.close();
        assert!(runtime.window.is_none());
        assert!(runtime.x11.is_none());
        assert!(runtime.content().is_none());
        assert_eq!(runtime.area, None);
        assert_eq!(runtime.panel, None);
        assert_eq!(runtime.root_pos, (0, 0));
        assert!(!runtime.mapped);
        assert!(!runtime.just_shown);
        assert_eq!(runtime.show_due, None);
        assert_eq!(runtime.hide_due, None);
        assert_eq!(runtime.refresh_at, None);
        assert_eq!(runtime.image_due, None);
        assert_eq!(runtime.poll_timeout_ms(now), u16::MAX);
    }

    #[test]
    fn hiding_a_visible_tooltip_clears_content_and_starts_the_hide_timer() {
        let now = Instant::now();
        let mut runtime = TooltipRuntime::new();
        runtime.trigger_show(0, 1, text("first"), 0, 0, now, 0);
        runtime.show_due = None;
        runtime.mapped = true;

        runtime.trigger_hide(now, 100);
        assert!(runtime.content().is_none());
        assert!(runtime.area.is_none());
        assert!(runtime.mapped, "the window stays mapped until the timer");
        assert!(runtime.hide_due.is_some());
        assert!(runtime.poll_timeout_ms(now) <= 101);

        // Re-entering the same area during the hide timeout is an area change
        // because C cleared the pointer; it must cancel the hide and refresh.
        runtime.trigger_show(0, 1, text("again"), 0, 0, now, 500);
        assert_eq!(runtime.content().map(TooltipContent::text), Some("again"));
        assert!(runtime.hide_due.is_none());
        assert!(runtime.refresh_at.is_some());
    }

    #[test]
    fn zero_sized_clock_tooltip_hides_without_configuring_the_window() {
        let _guard = test_lock();
        let Some(x11) = test_x11() else {
            return;
        };
        let mut config = fixture_config(&x11);
        // `%n` is a newline: Pango keeps the font line height but reports a
        // zero logical width, which used to reach ConfigureWindow as width 0.
        config.clock.tooltip_format = Some("%n".to_owned());
        config.tooltip.padding_x = 0;
        config.tooltip.padding_y = 0;
        config.tooltip.background = 0;
        let panel = build_panel(&x11, &config);
        let mut runtime = TooltipRuntime::new();
        let now = Instant::now();
        trigger_clock_show(&mut runtime, &panel, now);
        runtime
            .process_due(
                &x11,
                &config,
                std::slice::from_ref(&panel),
                &[],
                &mut ThumbnailRuntime::new(),
                now,
            )
            .expect("zero-size show");

        assert!(
            runtime.window_id().is_some(),
            "the window is created lazily"
        );
        assert!(
            !runtime.is_mapped(),
            "zero-size content must hide the tooltip"
        );
        let window = runtime.window_id().expect("window id");
        let geometry = x11
            .conn
            .get_geometry(window)
            .expect("geometry request")
            .reply()
            .expect("geometry reply");
        assert_eq!(
            (geometry.width, geometry.height),
            (100, 20),
            "ConfigureWindow must not receive zero width/height"
        );
        let attributes = x11
            .conn
            .get_window_attributes(window)
            .expect("attributes request")
            .reply()
            .expect("attributes reply");
        assert_eq!(
            attributes.map_state,
            x11rb::protocol::xproto::MapState::UNMAPPED,
            "zero-size content must not be mapped"
        );
        assert_no_x_errors(&x11);
        runtime.close();
    }

    #[test]
    fn button_press_hide_and_close_do_not_recreate_the_window() {
        let _guard = test_lock();
        let Some(x11) = test_x11() else {
            return;
        };
        let config = fixture_config(&x11);
        let panel = build_panel(&x11, &config);
        let mut runtime = TooltipRuntime::new();
        let now = Instant::now();
        trigger_clock_show(&mut runtime, &panel, now);
        runtime
            .process_due(
                &x11,
                &config,
                std::slice::from_ref(&panel),
                &[],
                &mut ThumbnailRuntime::new(),
                now,
            )
            .expect("tooltip show");
        assert!(runtime.is_mapped());
        let window = runtime.window_id().expect("window id");

        // ButtonPress calls hide_now: immediate unmap, not the hide timer.
        runtime.hide_now(&x11).expect("button press hide");
        assert!(!runtime.is_mapped());
        let attributes = x11
            .conn
            .get_window_attributes(window)
            .expect("attributes request")
            .reply()
            .expect("attributes reply");
        assert_eq!(
            attributes.map_state,
            x11rb::protocol::xproto::MapState::UNMAPPED
        );

        // Show it again, then close: a later process_due must not recreate it.
        trigger_clock_show(&mut runtime, &panel, now);
        runtime
            .process_due(
                &x11,
                &config,
                std::slice::from_ref(&panel),
                &[],
                &mut ThumbnailRuntime::new(),
                now,
            )
            .expect("tooltip show again");
        assert!(runtime.is_mapped());
        runtime.close();
        assert!(runtime.window_id().is_none());
        runtime
            .process_due(
                &x11,
                &config,
                std::slice::from_ref(&panel),
                &[],
                &mut ThumbnailRuntime::new(),
                now,
            )
            .expect("process after close");
        assert!(
            runtime.window_id().is_none(),
            "close must cancel all timers"
        );
        assert!(!runtime.is_mapped());
    }

    #[test]
    fn image_retry_is_scheduled_and_requeries_the_provider() {
        let _guard = test_lock();
        let Some(x11) = test_x11() else {
            return;
        };
        let config = fixture_config(&x11);
        let panel = build_panel(&x11, &config);
        let mut runtime = TooltipRuntime::new();
        let now = Instant::now();
        trigger_clock_show(&mut runtime, &panel, now);
        runtime
            .process_due(
                &x11,
                &config,
                std::slice::from_ref(&panel),
                &[],
                &mut ThumbnailRuntime::new(),
                now,
            )
            .expect("tooltip show");

        // Simulate a task-style provider: the clock text plus an unresolved
        // thumbnail request. `update_window` must schedule the 300 ms retry.
        let area_id = clock_area(&panel);
        runtime.content = Some(TooltipContent::TextWithImage {
            text: "with image".to_owned(),
            image: ThumbnailRequest { window: 1 },
        });
        runtime.area = Some(area_id);
        runtime.panel = Some(0);
        runtime.just_shown = false;
        runtime
            .update_window(
                &x11,
                &config,
                &panel,
                &mut ThumbnailRuntime::new(),
                now,
                false,
            )
            .expect("text-only draw with a missing thumbnail");
        assert!(runtime.image_due.is_some());
        assert!(runtime.poll_timeout_ms(now) <= (IMAGE_RETRY_MS as u16) + 1);

        // C's update timer calls the whole getter again. The clock provider has
        // no image, so the content becomes text-only and the retry stops.
        runtime.image_due = None;
        let retry = now + Duration::from_millis(IMAGE_RETRY_MS + 1);
        runtime
            .retry_image(
                &x11,
                &config,
                std::slice::from_ref(&panel),
                &[],
                &mut ThumbnailRuntime::new(),
                retry,
            )
            .expect("image retry");
        assert!(matches!(runtime.content(), Some(TooltipContent::Text(_))));
        assert!(runtime.image_due.is_none());
        assert!(runtime.is_mapped());
        runtime.close();
    }
}
