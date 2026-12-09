//! Panel runtime: load config, build one panel per selected monitor, run the
//! poll-based X event loop, handle signals/reload/re-exec and tear down in C's
//! `cleanup()` order.
//!
//! The loop and its readiness order are ported from `main.c`; signals arrive
//! through a self-pipe ([`crate::signals`]) and the poll mechanics live in
//! [`crate::event`]. `SIGUSR1` rebuilds the session over the same X connection,
//! `SIGUSR2` re-execs the original argv, and `SIGINT`/`SIGTERM`/`SIGHUP` exit.

use std::cell::RefCell;
use std::ffi::{CString, OsString};
use std::io;
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Instant;

use tint2_config::{
    Background, Config, ConfigError, MonitorSelection, MouseState, loader, parse_file,
};
use tint2_core::tint2_log;
use tint2_render::{FontOptions, IconTheme};
use tint2_ui::area::{AreaId, AreaTree};
use tint2_ui::kind::AreaKind;
use tint2_ui::layout::{
    LayoutCtx, area_is_under_mouse, find_area_under_mouse, full_width_area_is_under_mouse,
};
use tint2_ui::panel::PanelRuntime;
use tint2_x11::{
    Desktops, FONT_SETTING, ICON_THEME_SETTING, Layer, Monitor, PanelPlacement, PanelPosition, X11,
    XSettings, XSettingsChange, XSettingsClient, activate_window, change_desktop,
    change_window_desktop, get_active_window, get_monitors, read_desktops, set_panel_layer,
};
use x11rb::connection::Connection as _;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{
    AtomEnum, ChangeWindowAttributesAux, ConfigureWindowAux, ConnectionExt as _, EventMask,
    KeyButMask, StackMode,
};

use crate::actions::{self, ClickKind, TaskActionContext, handles_click, mouse_action_for_button};
use crate::args::Args;
use crate::children::OnExit;
use crate::debug_dump;
use crate::desktop;
use crate::event::{self, Readiness};
use crate::exec::{AreaContext, Executor};
use crate::runtime::autohide::{self, Action as AutohideAction, AutohideRuntime};
use crate::runtime::battery::{BatteryRuntime, BatterySchedule, run_battery_commands};
use crate::runtime::clock as clock_runtime;
use crate::runtime::dnd::{self, DragSession};
use crate::runtime::execp::{
    ExecpRuntime, ResolvedMonitor, build_runtimes, handle_refresh_message, poll_timeout_ms,
    referenced_execp_count, views_for_panel,
};
use crate::runtime::screen::{ScreenEvent, ScreenRuntime};
use crate::runtime::startup::StartupRuntime;
use crate::runtime::systray::{SystrayOptions, SystrayRuntime};
use crate::runtime::taskbar::{TaskbarRuntime, aggregate_task_geometry};
use crate::runtime::thumbnail::{self, ThumbnailRuntime};
use crate::runtime::tooltip::{
    TooltipProvider, TooltipProviderContext, TooltipRuntime, dump_tooltip_areas,
};
use crate::runtime::uevent::{Uevent, UeventSocket};
use crate::runtime::xdnd::XdndRuntime;
use crate::signals::{Pending, Signals};
use crate::task_model::TaskModel;
use crate::timefmt;
use tint2_ui::TaskSpec;

/// Errors that reach `main`, including the config file and X11 layers.
pub type AppError = Box<dyn std::error::Error>;

/// Why one `init … event loop … cleanup` session ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SessionOutcome {
    /// `SIGINT`/`SIGTERM`/`SIGHUP` or a normal end.
    Exit,
    /// `SIGUSR1` or an internal C `emit_self_restart`.
    Restart(&'static str),
    /// `SIGUSR2`: `execvp` the original argv.
    Reexec,
}

/// Runs the panel process for `args`, returning after a clean shutdown.
///
/// One X connection survives every `SIGUSR1` restart, as Task 31 requires:
/// the loop rebuilds config, visual, theme and panels without reconnecting.
/// (C's `do { tint2(...) } while (restart)` reopens the Display during
/// `cleanup`, but the externally visible behavior is the same.) `SIGUSR2`
/// tears the session down and `execvp`s the original argv; the PID is
/// preserved because `exec` replaces the process image, contrary to the plan's
/// Task 31 test sketch (the C code `main.c::tint2` is the authority).
pub fn run(args: &Args) -> Result<(), AppError> {
    // C `init.c` before parsing/formatting: localized `strftime` strings,
    // POSIX numeric formatting for config floats and cairo.
    timefmt::init_locale();
    crate::signals::install_panic_hook();
    let mut signals = Signals::install()?;
    let x11 = Rc::new(X11::connect()?);
    // Keep the original argv for SIGUSR2 before the config/CLI layers can
    // alter anything; C re-execs argv unchanged.
    let argv: Vec<OsString> = std::env::args_os().collect();
    let mut saved_order: Vec<Vec<u32>> = Vec::new();

    loop {
        let (outcome, order) = run_session(&x11, args, &mut signals, saved_order, None)?;
        saved_order = order;
        // A signal that arrived during cleanup must be acted on immediately:
        // the last one wins, like C's `get_signal_pending()` after cleanup.
        let outcome = resolve_outcome_after_cleanup(outcome, &mut signals)?;
        if matches!(outcome, SessionOutcome::Restart(_)) {
            // Drop events already queued for the torn-down session before
            // building the next one. Root ConfigureNotify duplicates that are
            // still in flight afterwards are coalesced in `runtime::screen`.
            drain_pending_x_events(&x11);
        }
        match outcome {
            SessionOutcome::Exit => return Ok(()),
            SessionOutcome::Restart(reason) => {
                signals.clear_pending();
                tint2_log!("restarting tint2... ({reason})");
            }
            SessionOutcome::Reexec => {
                tint2_log!("reexecuting tint2...");
                let error = reexec(&argv, x11.fd());
                tint2_log!("exec failed: {error}");
                return Ok(());
            }
        }
    }
}

/// Runs one hidden dump (`--dump-geometry`/`--dump-tasks`/`--dump-tooltip`).
///
/// Initialization mirrors a normal start far enough to build the panels and
/// task model, then `run_session` prints the dump and tears everything down
/// without entering the event loop.
pub fn run_dump(args: &Args, kind: crate::args::DumpKind) -> Result<(), AppError> {
    timefmt::init_locale();
    let mut signals = Signals::install()?;
    let x11 = Rc::new(X11::connect()?);
    let (outcome, _) = run_session(&x11, args, &mut signals, Vec::new(), Some(kind))?;
    match outcome {
        SessionOutcome::Exit => Ok(()),
        // A signal received during the short init window is not a reason to
        // restart or exec: the dump process is about to exit.
        SessionOutcome::Restart(_) | SessionOutcome::Reexec => Ok(()),
    }
}

/// Drains signals that arrived while the session was being torn down.
///
/// The handler only writes the self-pipe; `Signals::pending` is not updated
/// until the pipe is read. Doing that here means a SIGTERM or SIGUSR2 received
/// during `cleanup()` is honored without first rebuilding a session (the bug
/// behind the old comment claiming the last signal won immediately).
fn resolve_outcome_after_cleanup(
    default: SessionOutcome,
    signals: &mut Signals,
) -> io::Result<SessionOutcome> {
    signals.drain()?;
    Ok(match signals.pending() {
        Some(Pending::Restart) => SessionOutcome::Restart("SIGUSR1"),
        Some(Pending::Reexec) => SessionOutcome::Reexec,
        Some(Pending::Terminate) => SessionOutcome::Exit,
        None => default,
    })
}

/// Largest `RESOURCE_MANAGER` property accepted, in bytes.
const MAX_RESOURCE_MANAGER_BYTES: u32 = 1024 * 1024;

/// Reads the root `RESOURCE_MANAGER` property and installs the Xft-derived
/// cairo font options that C gets from its cairo-xlib surfaces.
///
/// The read is bounded to [`MAX_RESOURCE_MANAGER_BYTES`]. An absent property,
/// a different type, a failed request or an oversized property all leave Xft's
/// defaults (GRAY/FULL/ON) in place. This runs at the start of every session,
/// before panels are built, so every panel and tooltip context sees one
/// consistent configuration.
fn configure_font_options(x11: &X11) {
    let reply = x11.conn.get_property(
        false,
        x11.root,
        AtomEnum::RESOURCE_MANAGER,
        AtomEnum::STRING,
        0,
        MAX_RESOURCE_MANAGER_BYTES / 4,
    );
    let options = match reply {
        Ok(cookie) => match cookie.reply() {
            Ok(reply) if reply.format == 8 && reply.type_ == AtomEnum::STRING.into() => {
                if reply.bytes_after > 0 {
                    tint2_log!(
                        "RESOURCE_MANAGER is larger than {MAX_RESOURCE_MANAGER_BYTES} bytes; using Xft defaults"
                    );
                    FontOptions::default()
                } else {
                    FontOptions::from_x_resources(&String::from_utf8_lossy(&reply.value))
                }
            }
            Ok(_) => FontOptions::default(),
            Err(error) => {
                tint2_log!("cannot read RESOURCE_MANAGER: {error}");
                FontOptions::default()
            }
        },
        Err(error) => {
            tint2_log!("cannot request RESOURCE_MANAGER: {error}");
            FontOptions::default()
        }
    };
    options.set_global();
}

/// Discards X events queued while the old session was being torn down.
///
/// C reopens the Display on SIGUSR1, so events queued for the closed connection
/// never replay. Rust keeps one connection, so this drain discards what is
/// already queued and [`crate::runtime::screen`] coalesces root
/// `ConfigureNotify` duplicates that arrive before the next session starts.
fn drain_pending_x_events(x11: &X11) {
    loop {
        match x11.conn.poll_for_event() {
            Ok(Some(_)) => continue,
            Ok(None) => break,
            Err(error) => {
                tint2_log!("discarding queued X events: {error}");
                break;
            }
        }
    }
}

/// Replaces the process image with the original argv, preserving the PID.
fn reexec(argv: &[OsString], x_fd: i32) -> io::Error {
    // The old connection must close while exec starts, or the X server keeps
    // the previous panel windows alive alongside the new ones.
    let _ = Signals::set_close_on_exec(x_fd);
    let mut strings = Vec::with_capacity(argv.len());
    for argument in argv {
        match CString::new(argument.as_os_str().as_bytes()) {
            Ok(value) => strings.push(value),
            Err(_) => {
                return io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "argv contains an embedded NUL byte",
                );
            }
        }
    }
    let mut pointers: Vec<*const libc::c_char> =
        strings.iter().map(|value| value.as_ptr()).collect();
    pointers.push(std::ptr::null());
    if strings.is_empty() {
        return io::Error::new(io::ErrorKind::InvalidInput, "argv is empty");
    }
    // SAFETY: every pointer is a valid NUL-terminated string kept alive in
    // `strings` and the vector ends with a null pointer, matching execvp.
    unsafe {
        libc::execvp(strings[0].as_ptr(), pointers.as_ptr());
    }
    io::Error::last_os_error()
}

/// One full C `tint2()` invocation: init, event loop, cleanup.
///
/// Returns the outcome plus the taskbar order snapshot so a restart can
/// restore the user's task order where possible.
fn run_session(
    x11: &Rc<X11>,
    args: &Args,
    signals: &mut Signals,
    saved_order: Vec<Vec<u32>>,
    dump: Option<crate::args::DumpKind>,
) -> Result<(SessionOutcome, Vec<Vec<u32>>), AppError> {
    configure_font_options(x11);
    let (mut config, config_path) = read_config(args)?;
    let (screen_width, screen_height) = screen_size(x11);
    config.finalize(screen_width, screen_height);
    tint2_log!("panel items: {}", config.panel.items);

    // Select root StructureNotify/PropertyChange before attaching XSETTINGS:
    // a manager that starts or restarts during startup sends its MANAGER
    // message to the root, and C has already selected it at this point.
    watch_root(x11)?;

    // The XSETTINGS manager owns its selection before panels are built. Keep
    // the client alive so the event loop can report later theme/font changes.
    let mut settings_client = XSettingsClient::attach(x11);
    let initial_settings = initial_settings_change(settings_client.settings());

    let monitors = read_monitors(x11);
    // `read_desktops` already falls back to one desktop, so no startup retry
    // is needed; live `_NET_NUMBER_OF_DESKTOPS` changes are routed through the
    // taskbar runtime in the event loop.
    let desktops = read_desktops(x11);
    let num_desktops = panel_desktop_count(&desktops);
    let selected = selected_monitors(&config, &monitors);
    let snapshot = args.snapshot_path.is_some();
    // C `save_screenshot` only ever writes `panels[0]`; building the other
    // monitors would just create windows that are immediately destroyed.
    let selected = if snapshot {
        selected.into_iter().take(1).collect()
    } else {
        selected
    };
    tint2_log!(
        "nb monitors {}, nb monitors used {}, nb desktops {}, panel scale selection: {:?}",
        monitors.len(),
        selected.len(),
        num_desktops,
        selected
    );

    // C `xsettings-client.c` replaces `default_font` before widgets are built;
    // C then rebuilds only widgets without an explicit font. Applying it to the
    // config here gives every fresh panel the same effective font.
    if let Some(font) = initial_settings
        .as_ref()
        .and_then(|change| change.font.as_deref())
    {
        apply_default_font(&mut config, font);
    }

    let theme_name = effective_icon_theme(
        &config,
        initial_settings
            .as_ref()
            .and_then(|change| change.icon_theme.as_deref()),
    );
    let mut theme = IconTheme::load_system(&theme_name, 96);
    if theme.is_none()
        && (config
            .buttons
            .iter()
            .any(|button| button.icon_name.is_some())
            || config.panel.items.contains('L'))
    {
        tint2_log!("no icon theme {theme_name:?} found; icons will not be drawn");
    }

    let mut settings_state = SettingsState::new(theme.as_ref().map(IconTheme::name));
    let pending_theme: Rc<RefCell<Option<String>>> = Rc::new(RefCell::new(None));
    settings_state.register_subscriber(Box::new(ThemeSubscriber {
        pending: Rc::clone(&pending_theme),
    }));
    if let Some(change) = &initial_settings {
        if let Some(theme) = &change.icon_theme {
            tint2_log!("XSETTINGS icon theme {theme}");
        }
        if let Some(font) = &change.font {
            tint2_log!("XSETTINGS font {font}");
        }
        let _ = settings_state.apply_changes(change, icon_theme_override_active(&config));
        // The startup font was already applied to `config`; do not treat it as
        // a live change that would request an immediate restart.
        settings_state.mark_font_dispatched();
    }

    let launcher_specs = desktop::load_launcher_specs(&config.launcher);
    let execp_count = referenced_execp_count(&config.panel.items);
    let resolved = resolved_execp_monitors(&config, &monitors, execp_count);
    let mut executor = Executor::new(config_path);
    executor.set_startup(Rc::clone(x11), config.startup_notifications);
    let startup = executor.startup_handle();
    // C `init_execp` truncates the executor list to the `E` slots in
    // `panel_items`; configs beyond them must never spawn commands.
    let mut execps = build_runtimes(&config);
    // Intentional Task 20 gating: the runtime exists only when a `B` item
    // creates a battery area. The parser folds legacy `battery=1` into
    // `panel_items`; a bare `bat1_format` does not add a `B` item, so it runs
    // no battery polling until a later task wires the C activation flag.
    let mut battery = config.panel.items.contains('B').then(|| {
        BatteryRuntime::new(
            args.battery_sys_prefix.clone().unwrap_or_default(),
            &config.battery,
        )
    });
    // C registers the power_supply notifier only when battery support is
    // active. A missing socket is logged once and the 30 s timer keeps working.
    let uevent = if battery.is_some() {
        match UeventSocket::open() {
            Ok(socket) => Some(socket),
            Err(error) => {
                crate::runtime::uevent::log_open_failure(&error);
                None
            }
        }
    } else {
        None
    };

    // Read the compositor once before any panel is built. PanelRuntime would
    // otherwise call `x11.real_transparency()` per panel, so a compositor
    // appearing during construction could produce mixed depths/visuals.
    let mut screen = ScreenRuntime::new(x11, config.panel.disable_transparency);
    let real_transparency = screen.real_transparency(x11, config.panel.disable_transparency);
    let mut panels = Vec::with_capacity(selected.len());
    for monitor in selected.iter().copied() {
        let mut runtime = PanelRuntime::build_with_real_transparency(
            x11,
            &config,
            monitor,
            &monitors,
            num_desktops,
            theme.as_ref(),
            snapshot,
            real_transparency,
        )
        .map_err(|error| -> AppError { Box::new(error) })?;
        runtime.install_launcher(&config, &launcher_specs, theme.as_ref());
        // `build` already formats with a fresh timestamp and lays out. Update
        // again with the time at this exact point so a second boundary crossed
        // during the build cannot render stale text, and only relayout when
        // that new text actually changed.
        let (epoch, _) = timefmt::now_epoch();
        if runtime.update_clock(epoch) {
            runtime.layout(&config);
        }
        let views = views_for_panel(&execps, &resolved, monitor);
        if runtime.update_execps(&config, &views) {
            runtime.layout(&config);
        }
        panels.push(runtime);
    }
    let mut autohide = AutohideRuntime::new(panels.len());

    // One tray selection for the whole process, hosted by the panel selected
    // by `systray_monitor` (C `systray_on_monitor`).
    let mut systray_runtime = if config.panel.items.contains('S') && !snapshot && dump.is_none() {
        let index = systray_panel_index(&config, &monitors, panels.len());
        if panels[index].objects.systray.is_some() {
            let options = SystrayOptions {
                max_icon_size: config.systray.icon_size,
                initial_icon_size: panels[index].systray_icon_size(&config).unwrap_or(0),
                disable_transparency: config.panel.disable_transparency,
                name_filter: config.systray.name_filter.clone(),
                sort: config.systray.sort,
                icon_asb: config.systray.icon_asb,
            };
            let mut runtime =
                SystrayRuntime::new(x11, index, panels[index].window.window, options)?;
            let panel = &panels[index];
            let size = (
                panel.area[panel.panel_area].width,
                panel.area[panel.panel_area].height,
            );
            runtime.retry_on_resize(x11, size)?;
            Some(runtime)
        } else {
            None
        }
    } else {
        None
    };

    // Task 24's model is built after the panels so tint2's own windows can be
    // excluded, then Task 25 installs the taskbar areas and task buttons.
    let panel_windows = panels
        .iter()
        .map(|panel| panel.window.window)
        .collect::<Vec<_>>();
    let icon_size = config.panel.height.max(0);
    let panel_icon_sizes: Vec<i32> = panels
        .iter()
        .map(|panel| {
            tint2_ui::panel_task_icon_size(
                &config,
                panel.horizontal,
                panel.scale,
                panel.monitor_info.width,
                panel.monitor_info.height,
                if panel.horizontal {
                    panel.placement.height
                } else {
                    panel.placement.width
                },
            )
        })
        .collect();
    let mut task_model = TaskModel::new(
        desktops.clone(),
        monitors.clone(),
        selected.clone(),
        panel_windows,
        icon_size,
    );
    task_model.set_panel_icon_sizes(panel_icon_sizes);
    task_model.set_load_icons(config.task.icon || config.task.has_content_tint);
    let mut taskbar_runtime = TaskbarRuntime::new(task_model);
    taskbar_runtime.refresh(x11);
    // `SIGUSR1` and `SIGUSR2` preserve the visible task order where the panel
    // count/desktop count still matches; new windows append in client-list
    // order.
    if !saved_order.is_empty() {
        taskbar_runtime.model.restore_order(saved_order);
        taskbar_runtime.refresh(x11);
    }
    apply_taskbar_panels(x11, &config, &mut panels, &mut taskbar_runtime)?;
    show_urgent_panel(x11, &mut panels, &mut taskbar_runtime, &mut autohide)?;
    if crate::runtime::taskbar::debug_tasks_enabled() {
        taskbar_runtime.debug_dump();
    }

    // C `init_battery_panel` runs `update_battery_tick` before the first
    // layout/render, so the low/full commands and visibility are current.
    let mut battery_schedule = None;
    if let Some(battery) = battery.as_mut() {
        let now = Instant::now();
        let events = battery.poll(config.battery.low_status);
        run_battery_commands(&mut executor, &config.battery, &events);
        let mut schedule = BatterySchedule::new(now);
        schedule.after_poll(now, &events);
        battery_schedule = Some(schedule);
        sync_battery_panels(&config, &mut panels, battery);
    }

    if let Some(runtime) = systray_runtime.as_mut() {
        sync_systray(x11, &config, &mut panels, runtime)?;
    }
    debug_dump::log_gradients(&panels);
    debug_dump::log_timer_setup(&config, &panels, battery.is_some(), !execps.is_empty());
    let mut fps = debug_dump::FpsCounter::new();
    // The normal startup paint is a real painted pass (C's first event-loop
    // render); snapshot/dump one-shots must never write DEBUG_FRAMES.
    let capture_frames = !snapshot && dump.is_none() && debug_dump::frames_enabled();
    let startup_frame = capture_frames.then(debug_dump::current_frame);
    let mut startup_painted = false;
    for (index, panel) in panels.iter_mut().enumerate() {
        startup_painted |= render_and_debug(x11, &config, panel, index, true, startup_frame)?;
    }
    if startup_painted && startup_frame.is_some() {
        debug_dump::advance_frame();
    }
    if startup_painted && debug_dump::fps_enabled() {
        let _ = fps.painted(Instant::now());
    }
    dump_launcher_geometry(&config, &panels);

    if let Some(kind) = dump {
        match kind {
            crate::args::DumpKind::Geometry => debug_dump::dump_geometry(&config, &panels),
            crate::args::DumpKind::Tasks => debug_dump::dump_tasks(&taskbar_runtime.model),
            crate::args::DumpKind::Tooltip => {
                debug_dump::dump_tooltip_live(x11, &config, &panels, &execps)?
            }
            crate::args::DumpKind::Config | crate::args::DumpKind::Monitors => {}
        }
        close_one_shot(x11, &mut panels, &mut execps, &mut taskbar_runtime);
        return Ok((SessionOutcome::Exit, Vec::new()));
    }

    // Smoke-test hook: Task 31 owns the autohide timers, so the XDND autohide
    // assertions need a deterministic hidden starting state. Never active in
    // a normal run.
    if std::env::var_os("TINT2_TEST_AUTOHIDE_HIDDEN").is_some() {
        for (index, panel) in panels.iter_mut().enumerate() {
            if panel.placement.autohide {
                panel.set_hidden(x11, true)?;
                render_and_debug(x11, &config, panel, index, true, None)?;
            }
        }
    }

    if snapshot {
        let path = args
            .snapshot_path
            .as_deref()
            .ok_or_else(|| io::Error::other("snapshot mode has no output path"))?;
        let path = PathBuf::from(path);
        // C `save_screenshot` clamps the panel width to the first monitor
        // before allocating the temporary pixmap.
        let max_width = monitors
            .first()
            .map_or(i32::from(x11.screen_width), |monitor| monitor.width);
        let Some(panel) = panels.first_mut() else {
            return Err(io::Error::other("snapshot mode built no panel").into());
        };
        if panel.area[panel.panel_area].width > max_width {
            panel.area[panel.panel_area].width = max_width;
            panel.area[panel.panel_area].resize_needed = true;
            panel.layout(&config);
        }
        panel.render(x11, &config, true)?;
        crate::snapshot::save(x11, panel, &path)?;
        close_one_shot(x11, &mut panels, &mut execps, &mut taskbar_runtime);
        return Ok((SessionOutcome::Exit, Vec::new()));
    }

    // C renders once at the configured size, then shrink_panel runs on the
    // subsequent refresh. Do that immediately, before the first poll, so a
    // panel_shrink panel is already centered when the event loop starts.
    if config.panel.shrink {
        for panel in panels.iter_mut() {
            panel.shrink(x11, &config)?;
        }
        // A shrunk panel moved; republish task icon geometry at the new
        // panel origin before the first event loop iteration.
        apply_taskbar_panels(x11, &config, &mut panels, &mut taskbar_runtime)?;
        if let Some(runtime) = systray_runtime.as_mut() {
            sync_systray(x11, &config, &mut panels, runtime)?;
        }
        let shrink_frame = debug_dump::frames_enabled().then(debug_dump::current_frame);
        let mut shrink_painted = false;
        for (index, panel) in panels.iter_mut().enumerate() {
            shrink_painted |= render_and_debug(x11, &config, panel, index, false, shrink_frame)?;
        }
        if shrink_painted && shrink_frame.is_some() {
            debug_dump::advance_frame();
        }
        if shrink_painted && debug_dump::fps_enabled() {
            let _ = fps.painted(Instant::now());
        }
    }

    dump_tooltip_areas(&config, &panels, &execps, Instant::now());

    // One tooltip for the whole application, C `g_tooltip`. It is created
    // lazily on the first hover and destroyed explicitly after the loop.
    let mut tooltip = TooltipRuntime::new();
    let mut thumbnails = ThumbnailRuntime::new();
    schedule_active_thumbnails(&mut thumbnails, &config, &panels, Instant::now());
    let result = event_loop(
        x11,
        &config,
        &mut panels,
        &mut execps,
        &resolved,
        &mut executor,
        battery.as_mut(),
        battery_schedule.as_mut(),
        uevent.as_ref(),
        startup.as_ref(),
        &mut settings_client,
        &mut settings_state,
        &mut theme,
        &pending_theme,
        &mut tooltip,
        &mut thumbnails,
        &mut taskbar_runtime,
        &mut systray_runtime,
        &mut autohide,
        &mut screen,
        &mut fps,
        signals,
    );

    // C `cleanup()` order: tooltip, tray manager, panels (windows, pixmaps,
    // colormaps), task-window event selection, execp pipes/process groups.
    // The theme wrapper and config drop with this frame.
    debug_dump::log_timer_shutdown();
    tooltip.close();
    if let Some(runtime) = systray_runtime.as_mut() {
        runtime.stop(x11);
    }
    for panel in panels.iter_mut() {
        panel.close();
    }
    for runtime in execps.iter_mut() {
        runtime.shutdown();
    }
    taskbar_runtime.save_order();
    let order = taskbar_runtime.model.order.clone();
    for window in taskbar_runtime.model.by_window.keys() {
        let _ = x11.conn.change_window_attributes(
            *window,
            &ChangeWindowAttributesAux::new().event_mask(EventMask::NO_EVENT),
        );
    }
    let _ = x11.flush();
    result.map(|outcome| (outcome, order))
}

/// Tears down a one-shot session in C `cleanup()` order without an event loop.
fn close_one_shot(
    x11: &Rc<X11>,
    panels: &mut [PanelRuntime],
    execps: &mut [ExecpRuntime],
    taskbar_runtime: &mut TaskbarRuntime,
) {
    debug_dump::log_timer_shutdown();
    for panel in panels.iter_mut() {
        panel.close();
    }
    for runtime in execps.iter_mut() {
        runtime.shutdown();
    }
    for window in taskbar_runtime.model.by_window.keys() {
        let _ = x11.conn.change_window_attributes(
            *window,
            &ChangeWindowAttributesAux::new().event_mask(EventMask::NO_EVENT),
        );
    }
    let _ = x11.flush();
}

pub(crate) fn read_config(args: &Args) -> Result<(Config, String), AppError> {
    let path = match &args.config_path {
        // C `config_read`: an explicit path is read directly and nothing is
        // created, even when it does not exist.
        Some(path) => PathBuf::from(path),
        // C `config_read_default_path`: find, copy or generate the user file.
        None => loader::ensure_default_config(crate::assets::DEFAULT_CONFIG.as_bytes())?,
    };
    eprintln!("tint2: Loading config file: {}", path.display());
    let config = load_config_file(&path)?;
    Ok((config, path.to_string_lossy().into_owned()))
}

fn load_config_file(path: &Path) -> Result<Config, AppError> {
    match parse_file(path) {
        Ok((config, report)) => {
            for warning in report.warnings {
                eprintln!("{warning}");
            }
            Ok(config)
        }
        // ConfigError currently has only the Io variant; keeping the binding
        // makes a future variant fail to compile here rather than be ignored.
        Err(error @ ConfigError::Io { .. }) => Err(error.to_string().into()),
    }
}

/// Current root geometry. The X connection survives `SIGUSR1`, so a screen
/// resize must re-read it instead of trusting the setup-time dimensions.
fn screen_size(x11: &X11) -> (i32, i32) {
    x11.conn
        .get_geometry(x11.root)
        .ok()
        .and_then(|cookie| cookie.reply().ok())
        .map_or(
            (i32::from(x11.screen_width), i32::from(x11.screen_height)),
            |reply| (i32::from(reply.width), i32::from(reply.height)),
        )
}

pub(crate) fn read_monitors(x11: &X11) -> Vec<Monitor> {
    let (screen_width, screen_height) = screen_size(x11);
    match get_monitors(x11) {
        Ok(monitors) if !monitors.is_empty() => monitors,
        Ok(_) => {
            tint2_log!("no monitors reported; using the whole screen");
            vec![Monitor::new(0, 0, screen_width, screen_height, true)]
        }
        Err(error) => {
            tint2_log!("monitor detection failed ({error}); using the whole screen");
            vec![Monitor::new(0, 0, screen_width, screen_height, true)]
        }
    }
}

/// C `server.num_desktops`, with the minimum of one used by `init_panel`.
fn panel_desktop_count(desktops: &Desktops) -> usize {
    desktops.count.max(1)
}

/// Resolves `panel_monitor` with C's `init_panel` fallbacks.
fn selected_monitors(config: &Config, monitors: &[Monitor]) -> Vec<usize> {
    let names: Vec<Vec<String>> = monitors
        .iter()
        .map(|monitor| monitor.names.clone())
        .collect();
    let primary = monitors.iter().position(|monitor| monitor.primary);
    match config.panel.monitor.resolve(&names, primary) {
        MonitorSelection::All => (0..monitors.len()).collect(),
        MonitorSelection::Index(index) if index < monitors.len() => vec![index],
        MonitorSelection::Index(_) => {
            tint2_log!("configured panel monitor is out of range; using monitor 1");
            vec![0]
        }
        // `resolve` replaces Primary and Name, but keep a defensive fallback.
        MonitorSelection::Primary | MonitorSelection::Name(_) => vec![0],
    }
}

/// Resolves `systray_monitor` to the hosting panel index.
///
/// C resolves the config value once, then `systray_on_monitor(i, num_panels)`
/// selects panel `i` or falls back to panel 0 when the index is out of range.
fn systray_panel_index(config: &Config, monitors: &[Monitor], panel_count: usize) -> usize {
    let names: Vec<Vec<String>> = monitors
        .iter()
        .map(|monitor| monitor.names.clone())
        .collect();
    let primary = monitors.iter().position(|monitor| monitor.primary);
    match config.systray.monitor.resolve(&names, primary) {
        MonitorSelection::Index(index) if index < panel_count => index,
        _ => 0,
    }
}

/// Applies the tray icon count and layout to the hosting panel.
///
/// The tray is visible exactly while it has icons; a count change relayouts
/// the panel before the embed parents are moved. `retry_on_resize` reproduces
/// C's "retry only on a later resize" after another manager owns the selection.
fn sync_systray(
    x11: &Rc<X11>,
    config: &Config,
    panels: &mut [PanelRuntime],
    runtime: &mut SystrayRuntime,
) -> Result<(), AppError> {
    let Some(panel) = panels.get_mut(runtime.panel_index()) else {
        return Ok(());
    };
    let size = (
        panel.area[panel.panel_area].width,
        panel.area[panel.panel_area].height,
    );
    runtime.retry_on_resize(x11, size)?;
    runtime.set_sort(config.systray.sort);
    if panel.set_systray_icon_count(runtime.icon_count()) {
        panel.layout(config);
    }
    if let Some(icon_size) = panel.systray_icon_size(config) {
        runtime.set_icon_size(x11, icon_size);
    }
    if panel.is_dirty() {
        runtime.request_clear();
    }
    runtime.apply_layout(x11, panel)?;
    // A failed reparent removes the icon inside `apply_layout`; re-check the
    // count so the panel relayouts in the same pass instead of one event later.
    if panel.set_systray_icon_count(runtime.icon_count()) {
        panel.layout(config);
        runtime.apply_layout(x11, panel)?;
    }
    if runtime.process_due(x11, Instant::now()) {
        if panel.set_systray_icon_count(runtime.icon_count()) {
            panel.layout(config);
        }
        runtime.apply_layout(x11, panel)?;
    }
    panel.set_systray_images(&runtime.icon_images());
    let names: Vec<String> = runtime
        .icons()
        .iter()
        .map(|icon| icon.name.clone())
        .collect();
    panel.set_systray_names(&names);
    if runtime.take_redraw_request() {
        panel.mark_dirty();
    }
    Ok(())
}

/// Resolves every executor's `execp_monitor` against the live monitor names,
/// matching C's parse-time resolution and `create_execp_frontend` filter.
fn resolved_execp_monitors(
    config: &Config,
    monitors: &[Monitor],
    count: usize,
) -> Vec<ResolvedMonitor> {
    let names: Vec<Vec<String>> = monitors
        .iter()
        .map(|monitor| monitor.names.clone())
        .collect();
    let primary = monitors.iter().position(|monitor| monitor.primary);
    config
        .execps
        .iter()
        .take(count)
        .map(|execp| ResolvedMonitor::from(&execp.monitor.resolve(&names, primary)))
        .collect()
}

fn watch_root(x11: &X11) -> Result<(), tint2_x11::X11Error> {
    x11.conn.change_window_attributes(
        x11.root,
        &ChangeWindowAttributesAux::new()
            .event_mask(EventMask::PROPERTY_CHANGE | EventMask::STRUCTURE_NOTIFY),
    )?;
    x11.flush()
}

/// A panel component that must reload when an XSETTINGS value is dispatched.
///
/// Task 22 registers the theme subscriber; widget default-font subscribers
/// land with the later font-refresh work. Dispatch means the callback was
/// invoked: whether the subscriber actually applied the value is the
/// subscriber's responsibility.
trait SettingsSubscriber {
    fn icon_theme_changed(&mut self, theme: &str);
    fn font_changed(&mut self, font: &str);
}

/// Records an XSETTINGS theme for the event loop to load after dispatch.
///
/// The subscriber cannot borrow the panels, so it only stores the latest theme;
/// [`apply_pending_theme`] rebuilds the wrapper and reloads every panel before
/// the next render.
struct ThemeSubscriber {
    pending: Rc<RefCell<Option<String>>>,
}

impl SettingsSubscriber for ThemeSubscriber {
    fn icon_theme_changed(&mut self, theme: &str) {
        *self.pending.borrow_mut() = Some(theme.to_owned());
    }

    fn font_changed(&mut self, _font: &str) {
        // The event loop observes `SettingsDispatched::font` and restarts the
        // session; widget font descriptions cannot be replaced in place.
    }
}

/// C `xsettings-client.c`'s `default_font` override. Every widget whose font
/// was not explicitly configured uses the XSETTINGS font exactly, including
/// the clock's otherwise-bold defaults; widgets with `has_font` keep their
/// configured font.
fn apply_default_font(config: &mut Config, font: &str) {
    if !config.task.has_font {
        config.task.font = Some(font.to_owned());
    }
    if !config.taskbar.name.has_font {
        config.taskbar.name.font = Some(font.to_owned());
    }
    if !config.battery.bat1_has_font {
        config.battery.bat1_font = Some(font.to_owned());
    }
    if !config.battery.bat2_has_font {
        config.battery.bat2_font = Some(font.to_owned());
    }
    if !config.clock.time1_has_font {
        config.clock.time1_font = Some(font.to_owned());
    }
    if !config.clock.time2_has_font {
        config.clock.time2_font = Some(font.to_owned());
    }
    for button in &mut config.buttons {
        if !button.has_font {
            button.font = Some(font.to_owned());
        }
    }
    for execp in &mut config.execps {
        if !execp.has_font {
            execp.font = Some(font.to_owned());
        }
    }
    if !config.tooltip.has_font {
        config.tooltip.font = Some(font.to_owned());
    }
}

/// C `load_icon_themes`: an override prefers the configured theme, otherwise
/// XSETTINGS wins. Both fall back to `hicolor`; an empty selected name also
/// means `hicolor`.
fn effective_icon_theme(config: &Config, settings_theme: Option<&str>) -> String {
    let configured = config.launcher.icon_theme.as_deref();
    let selected = if config.launcher.icon_theme_override {
        configured.or(settings_theme)
    } else {
        settings_theme.or(configured)
    };
    match selected {
        Some(name) => normalized_theme_name(name).to_owned(),
        None => "hicolor".to_owned(),
    }
}

/// Empty icon theme names mean `hicolor`, both at startup and on live updates.
fn normalized_theme_name(name: &str) -> &str {
    if name.is_empty() { "hicolor" } else { name }
}

/// C only keeps the configured launcher theme when both the override flag and
/// a configured theme name are present. An override without a configured name
/// still follows XSETTINGS.
fn icon_theme_override_active(config: &Config) -> bool {
    config.launcher.icon_theme_override && config.launcher.icon_theme.is_some()
}

/// The XSETTINGS theme/font state of the panel.
///
/// `seen_*` deduplicates raw updates, `desired_*` retains the latest observed
/// value for replays, and `dispatched_*` records the value last passed to
/// subscribers. The startup loaded theme is separate so registering a
/// subscriber for the theme that is already loaded does not trigger a reload.
#[derive(Default)]
struct SettingsState {
    /// The icon theme actually loaded at startup. `None` means loading failed.
    loaded_icon_theme: Option<String>,
    /// Latest XSETTINGS theme, retained so every new subscriber can replay it.
    desired_icon_theme: Option<String>,
    /// Theme last passed to subscribers, if any.
    dispatched_icon_theme: Option<String>,
    /// Latest XSETTINGS theme observed, used to ignore identical updates.
    seen_icon_theme: Option<String>,
    /// Latest XSETTINGS font, retained so every new subscriber can replay it.
    desired_font: Option<String>,
    /// Font last passed to subscribers, if any.
    dispatched_font: Option<String>,
    /// Latest XSETTINGS font observed, used to ignore identical updates.
    seen_font: Option<String>,
    /// Components notified when a value is dispatched.
    subscribers: Vec<Box<dyn SettingsSubscriber>>,
}

/// Which settings were dispatched to at least one subscriber.
///
/// A value that only updated `desired_*` (no subscribers yet) is not
/// dispatched, so its flag stays false. Subscriber success is not confirmed.
#[derive(Debug, Default, PartialEq, Eq)]
struct SettingsDispatched {
    icon_theme: bool,
    font: bool,
}

impl SettingsState {
    /// Creates the state with the theme name the panel really loaded, or
    /// `None` when the startup theme could not be loaded.
    fn new(loaded_icon_theme: Option<&str>) -> Self {
        Self {
            loaded_icon_theme: loaded_icon_theme.map(str::to_owned),
            ..Self::default()
        }
    }

    /// Registers a subscriber and replays the current desired values to it.
    ///
    /// Every registration replays, even when another subscriber already
    /// received the same value. A theme equal to the startup loaded theme is
    /// not replayed, because the panel already uses it. Desired values are kept
    /// for future subscribers.
    fn register_subscriber(
        &mut self,
        mut subscriber: Box<dyn SettingsSubscriber>,
    ) -> SettingsDispatched {
        let mut dispatched = SettingsDispatched::default();
        if let Some(theme) = self.desired_icon_theme.clone()
            && self.loaded_icon_theme.as_deref() != Some(theme.as_str())
        {
            subscriber.icon_theme_changed(&theme);
            self.dispatched_icon_theme = Some(theme);
            dispatched.icon_theme = true;
        }
        if let Some(font) = self.desired_font.clone() {
            subscriber.font_changed(&font);
            self.dispatched_font = Some(font);
            dispatched.font = true;
        }
        self.subscribers.push(subscriber);
        dispatched
    }

    /// Applies a raw change, dispatches it and reports what was dispatched.
    ///
    /// `launcher_icon_theme_override` keeps the configured launcher theme: the
    /// raw change is still logged by the caller, but no icon reload is
    /// dispatched. Values that arrive before any subscriber are stored as
    /// `desired_*` and replayed by [`Self::register_subscriber`]; their flags
    /// stay false until a subscriber receives them.
    fn apply_changes(
        &mut self,
        change: &XSettingsChange,
        icon_theme_override: bool,
    ) -> SettingsDispatched {
        let mut dispatched = SettingsDispatched::default();

        if !icon_theme_override && let Some(raw_theme) = &change.icon_theme {
            let theme = normalized_theme_name(raw_theme);
            if self.seen_icon_theme.as_deref() != Some(theme) {
                self.seen_icon_theme = Some(theme.to_owned());
                self.desired_icon_theme = Some(theme.to_owned());
                dispatched.icon_theme = self.dispatch_icon_theme(theme);
            }
        }
        if let Some(font) = &change.font
            && self.seen_font.as_ref() != Some(font)
        {
            self.seen_font = Some(font.clone());
            self.desired_font = Some(font.clone());
            dispatched.font = self.dispatch_font(font);
        }
        dispatched
    }

    fn dispatch_icon_theme(&mut self, theme: &str) -> bool {
        if self.subscribers.is_empty() {
            return false;
        }
        if self.dispatched_icon_theme.as_deref() == Some(theme) {
            return false;
        }
        // Before any subscriber has changed the theme, a value equal to the
        // startup theme is already in effect and needs no reload.
        if self.dispatched_icon_theme.is_none() && self.loaded_icon_theme.as_deref() == Some(theme)
        {
            return false;
        }
        for subscriber in &mut self.subscribers {
            subscriber.icon_theme_changed(theme);
        }
        self.dispatched_icon_theme = Some(theme.to_owned());
        true
    }

    fn dispatch_font(&mut self, font: &str) -> bool {
        if self.subscribers.is_empty() || self.dispatched_font.as_deref() == Some(font) {
            return false;
        }
        for subscriber in &mut self.subscribers {
            subscriber.font_changed(font);
        }
        self.dispatched_font = Some(font.to_owned());
        true
    }

    /// Marks the current desired font as already applied.
    ///
    /// Startup applies the XSETTINGS font to the config before panels are
    /// built, so the first `apply_changes` must not be mistaken for a live
    /// change that requests a restart.
    fn mark_font_dispatched(&mut self) {
        self.dispatched_font = self.desired_font.clone();
    }
}

/// The startup snapshot of the two settings tint2 consumes, if present.
fn initial_settings_change(settings: &XSettings) -> Option<XSettingsChange> {
    let icon_theme = settings.string(ICON_THEME_SETTING).map(str::to_owned);
    let font = settings.string(FONT_SETTING).map(str::to_owned);
    if icon_theme.is_none() && font.is_none() {
        return None;
    }
    Some(XSettingsChange { icon_theme, font })
}

fn log_settings_change(change: &XSettingsChange) {
    if let Some(theme) = &change.icon_theme {
        tint2_log!("XSETTINGS icon theme changed to {theme}");
    }
    if let Some(font) = &change.font {
        tint2_log!("XSETTINGS font changed to {font}");
    }
}

#[allow(clippy::too_many_arguments)]
fn event_loop(
    x11: &Rc<X11>,
    config: &Config,
    panels: &mut [PanelRuntime],
    execps: &mut [ExecpRuntime],
    resolved: &[ResolvedMonitor],
    executor: &mut Executor,
    mut battery: Option<&mut BatteryRuntime>,
    mut battery_schedule: Option<&mut BatterySchedule>,
    uevent: Option<&UeventSocket>,
    startup: Option<&Rc<RefCell<StartupRuntime>>>,
    settings_client: &mut XSettingsClient,
    settings_state: &mut SettingsState,
    theme: &mut Option<IconTheme>,
    pending_theme: &Rc<RefCell<Option<String>>>,
    tooltip: &mut TooltipRuntime,
    thumbnails: &mut ThumbnailRuntime,
    taskbar_runtime: &mut TaskbarRuntime,
    systray: &mut Option<SystrayRuntime>,
    autohide: &mut AutohideRuntime,
    screen: &mut ScreenRuntime,
    fps: &mut debug_dump::FpsCounter,
    signals: &mut Signals,
) -> Result<SessionOutcome, AppError> {
    // The caller already rendered and ran the initial shrink (C
    // `first_render` + first subsequent refresh). Later dirty refreshes still
    // shrink before their repaint.
    let (mut last_second, _) = timefmt::now_epoch();
    let debug_execp = std::env::var_os("DEBUG_EXECP").is_some();
    let mut drag = DragSession::default();
    let mut xdnd = XdndRuntime::new();
    let mut uevent_error_logged = false;

    // C starts the clock timer during `init_clock_panel`, so run the first tick
    // now instead of waiting up to a full second for the first `poll` timeout.
    if clock_runtime::on_tick(panels, last_second) {
        for panel in panels.iter_mut() {
            panel.layout(config);
        }
    }
    if render_dirty(x11, config, panels, taskbar_runtime)?
        && debug_dump::fps_enabled()
        && let Some(line) = fps.painted(Instant::now())
    {
        tint2_log!("{line}");
    }

    // C `init_panel` ends with `autohide_trigger_hide(p, false)`: a freshly
    // mapped autohide panel hides after `autohide_hide_timeout`.
    let now = Instant::now();
    for (index, panel) in panels.iter().enumerate() {
        if panel.placement.autohide && !autohide::pointer_over_child(x11, panel.window.window) {
            autohide.trigger(
                index,
                AutohideAction::Hide,
                false,
                config.panel.autohide_hide_ms,
                now,
            );
        }
    }

    loop {
        // C's loop condition is `while (!get_signal_pending())`. The self-pipe
        // is drained whenever the loop wakes and also before sleeping, so a
        // signal that arrived between iterations is never missed.
        signals.drain()?;
        if let Some(pending) = signals.pending() {
            return Ok(outcome_for(pending));
        }

        // C checks `XPending() > 0 || select(...)`; polling the XCB queue keeps
        // buffered events from sleeping behind a long timer deadline.
        let buffered = x11.conn.poll_for_event()?;
        let readiness = if buffered.is_some() {
            Readiness {
                x: true,
                ..Readiness::default()
            }
        } else {
            let timeout = loop_timeout(
                panels,
                execps,
                battery_schedule.as_deref(),
                tooltip,
                thumbnails,
                taskbar_runtime,
                systray,
                &xdnd,
                autohide,
                screen,
                startup.map(|startup| &**startup),
                Instant::now(),
            );
            let execp_fds: Vec<i32> = execps
                .iter()
                .flat_map(|runtime| runtime.poll_fds())
                .map(|fd| fd.as_raw_fd())
                .collect();
            event::wait(
                x11.fd(),
                signals.fd().as_raw_fd(),
                &execp_fds,
                uevent.map(UeventSocket::fd),
                timeout,
            )?
        };

        if readiness.signals || readiness.interrupted {
            signals.drain()?;
            if let Some(pending) = signals.pending() {
                return Ok(outcome_for(pending));
            }
        }

        // C `run_tint2_event_loop` order: uevent_handler, handle_sigchld_events,
        // handle_execp_events, handle_x_events (exactly one event), then
        // handle_expired_timers.
        let now = Instant::now();
        if readiness.extra
            && let Some(socket) = uevent
        {
            match socket.drain() {
                Ok(events) => {
                    for event in events {
                        let Some(runtime) = battery.as_deref_mut() else {
                            continue;
                        };
                        let battery_events = match event {
                            Uevent::Change => {
                                debug_dump::timer_fire("battery");
                                runtime.poll(config.battery.low_status)
                            }
                            Uevent::Add | Uevent::Remove => {
                                tint2_log!("reinitializing batteries after hardware change");
                                debug_dump::timer_fire("battery");
                                runtime.rescan(config.battery.low_status)
                            }
                        };
                        if let Some(schedule) = battery_schedule.as_deref_mut() {
                            schedule.after_poll(now, &battery_events);
                        }
                        run_battery_commands(executor, &config.battery, &battery_events);
                        sync_battery_panels(config, panels, runtime);
                    }
                }
                Err(error) => {
                    if !uevent_error_logged {
                        tint2_log!("power_supply uevent read failed: {error}");
                        uevent_error_logged = true;
                    }
                }
            }
        }
        //
        // The shared reaper is the only `waitpid(-1)` caller. Running it on
        // every wake keeps unknown children (`OnExit::None`) collected even if
        // a SIGCHLD byte was coalesced; `WNOHANG` makes the empty case cheap.
        for (pid, kind, status) in executor.reap() {
            if let Some(startup) = startup {
                startup.borrow_mut().complete_pid(pid);
            }
            if let OnExit::Execp { index } = kind
                && let Some(runtime) = execps.get_mut(index)
            {
                runtime.on_child_exit_pid(pid, status);
            }
        }

        let mut execp_changed = false;
        for runtime in execps.iter_mut() {
            runtime.poll(now);
            execp_changed |= runtime.has_new_output;
        }
        if execp_changed {
            debug_dump::timer_fire("execp");
            sync_execp_panels(config, panels, execps, resolved);
            for runtime in execps.iter_mut() {
                runtime.has_new_output = false;
            }
            if debug_execp {
                dump_execp_geometry(config, panels);
            }
        }

        let event = match buffered {
            Some(event) => Some(event),
            None if readiness.x => {
                let event = x11.conn.poll_for_event()?;
                // A readable X fd that yields no event and has a connection
                // error would spin poll forever; surface it instead.
                if event.is_none() && x11.conn.has_error().is_some() {
                    return Err(Box::new(io::Error::other("X connection closed")));
                }
                event
            }
            None => None,
        };
        // `_NET_STARTUP_ID` arrives with the new window's MapNotify or as a
        // property change before/after mapping; check both while a launch is
        // pending.
        let startup_window = event.as_ref().and_then(|event| match event {
            Event::MapNotify(event) => Some(event.window),
            Event::PropertyNotify(event) if event.atom == x11.atoms.net_startup_id => {
                Some(event.window)
            }
            _ => None,
        });
        if let Some(event) = event
            && let Some(reason) = handle_one_x_event(
                x11,
                config,
                panels,
                execps,
                executor,
                settings_client,
                settings_state,
                theme.as_ref(),
                tooltip,
                thumbnails,
                taskbar_runtime,
                &mut drag,
                &mut xdnd,
                systray,
                autohide,
                screen,
                event,
            )?
        {
            return Ok(SessionOutcome::Restart(reason));
        }
        if let (Some(window), Some(startup)) = (startup_window, startup) {
            startup.borrow_mut().complete_for_window(window);
        }

        // Expired timers, in C's order: autohide, journal/clock, battery,
        // urgent blink, tooltip/thumbnail/XDND due work, compositor detection.
        let timer_now = Instant::now();
        let autohide_due = autohide.take_expired(timer_now);
        if !autohide_due.is_empty() {
            debug_dump::timer_fire("autohide");
        }
        for (index, action) in autohide_due {
            match action {
                AutohideAction::Show => show_panel(x11, panels, autohide, index)?,
                AutohideAction::Hide => hide_panel(x11, config, panels, autohide, index)?,
            }
        }
        if let Some(reason) = screen.tick(x11, timer_now) {
            debug_dump::timer_fire("screen");
            tint2_log!("{}, restarting tint2...", reason.message());
            Signals::emit_restart();
        }
        if let Some(startup) = startup {
            startup.borrow_mut().expire(timer_now);
        }
        // C `execp_timer`: start a due refresh only in the timer pass, after
        // the pipe drain and the one X event.
        for runtime in execps.iter_mut() {
            runtime.maybe_start_again_with(executor, timer_now);
        }
        xdnd.process_timeout(x11, timer_now)?;
        if config.task.thumbnail && thumbnails.poll_timeout_ms(timer_now) == 0 {
            debug_dump::timer_fire("thumbnail");
        }
        tooltip.process_due(x11, config, panels, execps, thumbnails, timer_now)?;
        if apply_pending_theme(config, panels, theme, pending_theme) {
            dump_launcher_geometry(config, panels);
        }

        // Wall-clock tick: C `update_clocks_sec` reschedules at every second
        // change. When a formatted line changed, relayout so a wider string
        // gets its area before the render below.
        let (now_second, _) = timefmt::now_epoch();
        if now_second != last_second {
            last_second = now_second;
            debug_dump::timer_fire("clock");
            if clock_runtime::on_tick(panels, now_second) {
                for panel in panels.iter_mut() {
                    panel.layout(config);
                }
            }
        }

        // Battery tick: C's 30 s `battery_timer` and independent 10 ms/1 s
        // blink timer. Commands run on the poll tick, then panels copy the
        // formatted lines/visibility/red state.
        if let (Some(battery), Some(schedule)) =
            (battery.as_deref_mut(), battery_schedule.as_deref_mut())
        {
            let mut update = false;
            if schedule.poll_due(now) {
                debug_dump::timer_fire("battery");
                let events = battery.poll(config.battery.low_status);
                run_battery_commands(executor, &config.battery, &events);
                schedule.after_poll(now, &events);
                update = true;
            }
            if schedule.blink_due(now) {
                debug_dump::timer_fire("battery");
                battery.blink_tick();
                schedule.after_blink(now);
                update = true;
            }
            if update {
                sync_battery_panels(config, panels, battery);
            }
        }

        // Urgent task blink: C `blink_urgent` on the 10 ms/1 s timer.
        if taskbar_runtime.blink_due(now)
            && taskbar_runtime.blink_urgent(x11, config.panel.urgent_blink_count)
        {
            debug_dump::timer_fire("urgency");
            apply_taskbar_panels(x11, config, panels, taskbar_runtime)?;
            show_urgent_panel(x11, panels, taskbar_runtime, autohide)?;
            if debug_actions_enabled() {
                tint2_log!(
                    "action urgent blink windows={:?}",
                    taskbar_runtime.urgent_windows()
                );
            }
        }

        if let Some(runtime) = systray.as_mut() {
            sync_systray(x11, config, panels, runtime)?;
        }
        if render_dirty(x11, config, panels, taskbar_runtime)?
            && debug_dump::fps_enabled()
            && let Some(line) = fps.painted(Instant::now())
        {
            tint2_log!("{line}");
        }
    }
}

/// C `get_signal_pending()` after the loop.
fn outcome_for(pending: Pending) -> SessionOutcome {
    match pending {
        Pending::Restart => SessionOutcome::Restart("SIGUSR1"),
        Pending::Reexec => SessionOutcome::Reexec,
        Pending::Terminate => SessionOutcome::Exit,
    }
}

/// Earliest timer deadline across every runtime. `max(1)` keeps a zero
/// deadline from turning into a busy loop: the deadline is already expired and
/// the timer pass runs at the top of the next iteration.
#[allow(clippy::too_many_arguments)]
fn loop_timeout(
    panels: &[PanelRuntime],
    execps: &[ExecpRuntime],
    battery_schedule: Option<&BatterySchedule>,
    tooltip: &TooltipRuntime,
    thumbnails: &ThumbnailRuntime,
    taskbar_runtime: &TaskbarRuntime,
    systray: &Option<SystrayRuntime>,
    xdnd: &XdndRuntime,
    autohide: &AutohideRuntime,
    screen: &ScreenRuntime,
    startup: Option<&RefCell<StartupRuntime>>,
    now: Instant,
) -> u16 {
    let has_clock = panels.iter().any(|panel| panel.clock.is_some());
    let (_, usec) = timefmt::now_epoch();
    clock_runtime::poll_timeout_for(has_clock, usec)
        .min(poll_timeout_ms(execps, now))
        .min(battery_schedule.map_or(u16::MAX, |schedule| schedule.timeout_ms(now)))
        .min(tooltip.poll_timeout_ms(now))
        .min(thumbnails.poll_timeout_ms(now))
        .min(xdnd.poll_timeout_ms(now))
        .min(taskbar_runtime.urgent_timeout_ms(now))
        .min(
            systray
                .as_ref()
                .map_or(u16::MAX, |runtime| runtime.poll_timeout_ms(now)),
        )
        .min(autohide.timeout_ms(now))
        .min(screen.timeout_ms(now))
        .min(
            startup
                .and_then(|runtime| runtime.borrow().next_deadline())
                .map_or(u16::MAX, |deadline| {
                    deadline
                        .saturating_duration_since(now)
                        .as_millis()
                        .clamp(1, u128::from(u16::MAX)) as u16
                }),
        )
        .max(1)
}

/// Copies every executor's latest output into all panels and relayouts the
/// panels when text/icon/visibility changed.
fn sync_execp_panels(
    config: &Config,
    panels: &mut [PanelRuntime],
    execps: &[ExecpRuntime],
    resolved: &[ResolvedMonitor],
) -> bool {
    let mut changed = false;
    for panel in panels.iter_mut() {
        let views = views_for_panel(execps, resolved, panel.placement.monitor);
        changed |= panel.update_execps(config, &views);
    }
    if changed {
        for panel in panels.iter_mut() {
            panel.layout(config);
        }
    }
    changed
}

/// Copies the current battery lines/visibility into every panel and relayouts
/// when the battery area needs a new size or visibility.
fn sync_battery_panels(
    config: &Config,
    panels: &mut [PanelRuntime],
    battery: &BatteryRuntime,
) -> bool {
    let view = battery.view(config.battery.percentage_hide);
    let mut changed = false;
    for panel in panels.iter_mut() {
        changed |= panel.update_battery(&view);
    }
    if changed {
        for panel in panels.iter_mut() {
            panel.layout(config);
        }
    }
    dump_battery_geometry(config, panels, battery, &view);
    changed
}

/// `DEBUG_BATTERY=1` text/visibility/geometry dump used by the smoke script.
fn dump_battery_geometry(
    config: &Config,
    panels: &[PanelRuntime],
    battery: &BatteryRuntime,
    view: &tint2_ui::BatteryView,
) {
    if std::env::var_os("DEBUG_BATTERY").is_none() {
        return;
    }
    let state = battery.state();
    for panel in panels {
        let Some(id) = panel.objects.battery else {
            continue;
        };
        let area = &panel.area[id];
        tint2_log!(
            "battery monitor={} found={} percentage={} state={} ac={} text1={:?} text2={:?} \
             visible={} warn_red={} x={} y={} w={} h={} hide={}",
            panel.placement.monitor,
            state.found,
            state.percentage,
            state.state.as_str(),
            state.ac_connected,
            view.line1,
            view.line2,
            area.on_screen,
            view.warn_red,
            area.x,
            area.y,
            area.width,
            area.height,
            config.battery.percentage_hide,
        );
    }
}

/// `DEBUG_EXECP=1` geometry/text dump, a temporary stand-in for
/// `--dump-geometry` (Task 33).
fn dump_execp_geometry(config: &Config, panels: &[PanelRuntime]) {
    for panel in panels {
        for widget in &panel.execps {
            let Some(area) = panel.area.get(widget.area_id) else {
                continue;
            };
            let name = config
                .execps
                .get(widget.config_index)
                .map(|execp| execp.name.as_str())
                .unwrap_or("");
            tint2_log!(
                "execp name={name} index={} visible={} x={} y={} w={} h={} text={:?} \
                 text_x={} text_y={} text_w={} text_h={} icon_x={} icon_y={} icon_w={} icon_h={}",
                widget.config_index,
                area.on_screen,
                area.x,
                area.y,
                area.width,
                area.height,
                widget.text,
                widget.layout.text_x,
                widget.layout.text_y,
                widget.layout.text_w,
                widget.layout.text_h,
                widget.layout.icon_x,
                widget.layout.icon_y,
                widget.layout.icon_w,
                widget.layout.icon_h,
            );
        }
    }
}

/// Task instances for one panel, grouped by taskbar desktop.
fn taskbar_specs(runtime: &TaskbarRuntime, panel: usize) -> Vec<Vec<TaskSpec>> {
    let desktops = runtime.model.num_desktops();
    (0..desktops)
        .map(|desktop| {
            runtime
                .taskbar(panel, desktop)
                .iter()
                .filter_map(|id| runtime.model.tasks.get(*id))
                .map(|task| TaskSpec {
                    window: task.win,
                    title: task.title.clone(),
                    application: task.application.clone(),
                    desktop: task.desktop,
                    monitor: task.window_monitor,
                    state: task.state,
                    urgent_tick: task.urgent_tick,
                    rect: task.cached_rect,
                    last_activation: task.last_activation,
                    icon: task.icon.clone(),
                    icon_sizes: task.icon_sizes.clone(),
                    mean_color: task.mean_color,
                })
                .collect()
        })
        .collect()
}

/// Copies the shared task model into every panel's taskbar areas, updates
/// visibility/sort/layout and refreshes `_NET_WM_ICON_GEOMETRY`.
/// Only an active-window change arms the second capture; title/icon/geometry
/// content updates must not reset its 500 ms deadline.
fn should_schedule_active_thumbnails(change: crate::runtime::taskbar::TaskbarChange) -> bool {
    change.active
}

/// C `set_task_state(TASK_ACTIVE)` schedules one delayed second capture so a
/// slow-redrawing active window is refreshed after its activation animation.
fn schedule_active_thumbnails(
    thumbnails: &mut ThumbnailRuntime,
    config: &Config,
    panels: &[PanelRuntime],
    now: Instant,
) {
    if !config.task.thumbnail {
        return;
    }
    for panel in panels {
        let Some(taskbars) = panel.taskbars.as_ref() else {
            continue;
        };
        // Do not de-duplicate by window: the same task can appear on panels
        // with different scales and each size needs its own active deadline.
        let size = thumbnail::thumbnail_width(config, panel.scale);
        for view in taskbars.views.values() {
            if view.state == tint2_config::TaskState::Active {
                thumbnails.schedule_active(view.window, size, now);
            }
        }
    }
}

fn apply_taskbar_panels(
    x11: &Rc<X11>,
    config: &Config,
    panels: &mut [PanelRuntime],
    runtime: &mut TaskbarRuntime,
) -> Result<(), AppError> {
    let desktops = &runtime.model.desktops;
    let names: Vec<String> = (0..runtime.model.num_desktops())
        .map(|desktop| {
            desktops
                .names
                .get(desktop)
                .cloned()
                .unwrap_or_else(|| (desktop + 1).to_string())
        })
        .collect();
    let current_desktop = desktops.current;
    let num_panels = runtime.model.num_panels();
    let mut visible_orders = Vec::with_capacity(panels.len());
    for (index, panel) in panels.iter_mut().enumerate() {
        // Build one panel at a time; the previous double Vec clone copied every
        // task twice.
        let panel_specs = taskbar_specs(runtime, index);
        let panel_monitor = panel.placement.monitor;
        panel.apply_taskbars(
            config,
            &panel_specs,
            &names,
            current_desktop,
            num_panels,
            panel_monitor,
        );
        visible_orders.push(panel.visible_taskbar_orders());
    }
    runtime.set_visible_orders(visible_orders);

    update_taskbar_icon_geometry(x11, panels, runtime)?;
    dump_taskbar_geometry(panels, config);
    Ok(())
}

/// Republish `_NET_WM_ICON_GEOMETRY` for all panels. Geometry is converted to
/// root coordinates before aggregation so one window has at most one entry.
fn update_taskbar_icon_geometry(
    x11: &Rc<X11>,
    panels: &[PanelRuntime],
    runtime: &mut TaskbarRuntime,
) -> Result<(), AppError> {
    let mut entries = Vec::new();
    let mut removed = Vec::new();
    let mut live_windows = std::collections::HashSet::new();
    for panel in panels {
        let origin_x = panel.placement.x;
        let origin_y = panel.placement.y;
        entries.extend(panel.task_area_geometry().into_iter().map(|entry| {
            tint2_ui::TaskGeometry {
                area: tint2_core::geometry::Rect {
                    x: origin_x.saturating_add(entry.area.x),
                    y: origin_y.saturating_add(entry.area.y),
                    width: entry.area.width,
                    height: entry.area.height,
                },
                ..entry
            }
        }));
        if let Some(state) = panel.taskbars.as_ref() {
            removed.extend(state.removed_windows.iter().copied());
            live_windows.extend(state.live_windows());
        }
    }
    let current_desktop = runtime.model.desktops.current;
    let areas = aggregate_task_geometry(entries, removed, &live_windows, current_desktop);
    runtime.update_icon_geometry_absolute(x11, &areas)?;
    Ok(())
}

/// `DEBUG_GEOMETRY=1` taskbar/task dump used by `scripts/smoke-taskbar.sh`.
fn dump_taskbar_geometry(panels: &[PanelRuntime], _config: &Config) {
    if std::env::var_os("DEBUG_GEOMETRY").is_none() {
        return;
    }
    for (panel_index, panel) in panels.iter().enumerate() {
        let Some(state) = panel.taskbars.as_ref() else {
            continue;
        };
        for taskbar in &state.taskbars {
            let area = &panel.area[taskbar.area];
            if !taskbar.on_screen {
                // Match C `area_dump_geometry`: a hidden container prints only
                // `hidden`, with no box and no children.
                tint2_log!(
                    "geometry taskbar panel={} desktop={} x=0 y=0 w=0 h=0 visible=false tasks={}",
                    panel_index,
                    taskbar.desktop,
                    taskbar.tasks.len()
                );
                continue;
            }
            tint2_log!(
                "geometry taskbar panel={} desktop={} x={} y={} w={} h={} visible=true tasks={}",
                panel_index,
                taskbar.desktop,
                area.x,
                area.y,
                area.width,
                area.height,
                taskbar.tasks.len()
            );
            if let Some(name_area) = taskbar.name_area {
                let name = &panel.area[name_area];
                tint2_log!(
                    "geometry taskbarname panel={} desktop={} x={} y={} w={} h={} visible={} text={:?}",
                    panel_index,
                    taskbar.desktop,
                    name.x,
                    name.y,
                    name.width,
                    name.height,
                    name.on_screen,
                    state
                        .name_texts
                        .get(taskbar.desktop)
                        .map(String::as_str)
                        .unwrap_or("")
                );
            }
            for id in &taskbar.tasks {
                let (Some(info), Some(&area_id)) = (state.tasks.get(id), state.task_areas.get(id))
                else {
                    continue;
                };
                let area = &panel.area[area_id];
                if let Some(view) = state.view_for_area(area_id) {
                    tint2_log!(
                        "geometry task panel={} desktop={} window=0x{:x} x={} y={} w={} h={} visible={} \
                         state={:?} text={:?} text_x={} text_y={} text_w={} text_h={} icon_x={} icon_y={} icon_size={}",
                        panel_index,
                        taskbar.desktop,
                        info.window,
                        area.x,
                        area.y,
                        area.width,
                        area.height,
                        area.on_screen,
                        view.state,
                        view.title,
                        view.text_x,
                        view.text_y,
                        view.text_width,
                        view.text_height,
                        view.icon_x,
                        view.icon_y,
                        view.icon_size
                    );
                } else {
                    tint2_log!(
                        "geometry task panel={} desktop={} window=0x{:x} x={} y={} w={} h={} visible={}",
                        panel_index,
                        taskbar.desktop,
                        info.window,
                        area.x,
                        area.y,
                        area.width,
                        area.height,
                        area.on_screen
                    );
                }
            }
        }
        for &window in &state.removed_windows {
            tint2_log!(
                "geometry task panel={} desktop=removed window=0x{:x} x=0 y=0 w=0 h=0 visible=false",
                panel_index,
                window
            );
        }
    }
}

/// Renders one panel and runs C `render_panel`'s debug hooks when it painted.
fn render_and_debug(
    x11: &Rc<X11>,
    config: &Config,
    panel: &mut PanelRuntime,
    panel_index: usize,
    force: bool,
    frame: Option<u32>,
) -> Result<bool, AppError> {
    let rendered = force || panel.is_dirty();
    panel.render(x11, config, force)?;
    debug_dump::after_render(x11, config, panel, panel_index, rendered, frame);
    Ok(rendered)
}

/// Shrinks and repaints dirty panels.
fn render_dirty(
    x11: &Rc<X11>,
    config: &Config,
    panels: &mut [PanelRuntime],
    runtime: &mut TaskbarRuntime,
) -> Result<bool, AppError> {
    let pending_render = panels.iter().any(PanelRuntime::is_dirty);
    if pending_render {
        for panel in panels.iter_mut() {
            panel.shrink(x11, config)?;
        }
        // A shrink moved the panel; republish icon geometry at the new
        // origin before the repaint (C `update_minimized_icon_positions`).
        update_taskbar_icon_geometry(x11, panels, runtime)?;
        dump_taskbar_geometry(panels, config);
    }
    // One frame number per pass that actually paints; a clean loop iteration
    // must not consume or advance a frame.
    let frame = (pending_render && debug_dump::frames_enabled()).then(debug_dump::current_frame);
    let mut painted = false;
    for (index, panel) in panels.iter_mut().enumerate() {
        painted |= render_and_debug(x11, config, panel, index, false, frame)?;
    }
    if painted && frame.is_some() {
        debug_dump::advance_frame();
    }
    Ok(painted)
}

/// C `mouse_over(..., pressed = e->xmotion.state & button_mask)`.
///
/// Any of buttons 1-5 held during a motion keeps the pressed visual; the area
/// setters additionally gate it on `panel_config.mouse_effects`.
fn motion_mouse_state(state: KeyButMask) -> MouseState {
    let buttons = KeyButMask::BUTTON1
        | KeyButMask::BUTTON2
        | KeyButMask::BUTTON3
        | KeyButMask::BUTTON4
        | KeyButMask::BUTTON5;
    if state.intersects(buttons) {
        MouseState::Down
    } else {
        MouseState::Over
    }
}

/// Deepest visible area under a panel-local point.
fn hit_area(config: &Config, panel: &PanelRuntime, x: i32, y: i32) -> AreaId {
    let layout = LayoutCtx::with_backgrounds(panel.horizontal, &config.backgrounds);
    find_area_under_mouse(&panel.area, panel.panel_area, x, y, &layout)
}

/// Taskbar desktop under the pointer, including its taskbarname child.
fn taskbar_desktop_at(config: &Config, panel: &PanelRuntime, x: i32, y: i32) -> Option<usize> {
    let mut current = Some(hit_area(config, panel, x, y));
    while let Some(id) = current {
        match panel.area[id].kind {
            AreaKind::Taskbar { desktop } | AreaKind::TaskbarName { desktop } => {
                return Some(desktop);
            }
            _ => current = panel.area[id].parent,
        }
    }
    None
}

/// X window of the task button under the pointer.
fn task_window_at(config: &Config, panel: &PanelRuntime, x: i32, y: i32) -> Option<u32> {
    match panel.area[hit_area(config, panel, x, y)].kind {
        AreaKind::Task { handle } => Some(handle),
        _ => None,
    }
}

/// C `tint2_handles_click`'s object search order for one panel point.
fn click_kind_at(config: &Config, panel: &PanelRuntime, x: i32, y: i32) -> ClickKind {
    let area = hit_area(config, panel, x, y);
    match panel.area[area].kind {
        AreaKind::Task { .. } => return ClickKind::Task,
        AreaKind::LauncherIcon { .. } => return ClickKind::Launcher,
        AreaKind::Launcher => {
            return if panel.launcher_icon_at(config, x, y).is_some() {
                ClickKind::Launcher
            } else {
                ClickKind::Other
            };
        }
        _ => {}
    }
    // A taskbar or its name label consumes button 1 in multi-desktop mode.
    if taskbar_desktop_at(config, panel, x, y).is_some() {
        return ClickKind::Taskbar;
    }
    match panel.area[area].kind {
        AreaKind::Clock => ClickKind::Clock,
        AreaKind::Battery => ClickKind::Battery,
        AreaKind::Execp { .. } => ClickKind::Execp,
        AreaKind::Button { .. } => ClickKind::Button,
        _ => ClickKind::Other,
    }
}

/// C `tint2_handles_click` for the panel under the pointer.
fn panel_handles_click(config: &Config, panel: &PanelRuntime, x: i32, y: i32, button: u8) -> bool {
    handles_click(click_kind_at(config, panel, x, y), button, config)
}

/// C's bottom-layer `XLowerWindow` after a press/release.
fn lower_bottom_panel(
    x11: &X11,
    config: &Config,
    panels: &[PanelRuntime],
    window: u32,
) -> Result<(), AppError> {
    if !matches!(config.panel.layer, tint2_config::Layer::Bottom) {
        return Ok(());
    }
    if panels.iter().any(|panel| panel.window.window == window) {
        x11.conn.configure_window(
            window,
            &ConfigureWindowAux::new().stack_mode(StackMode::BELOW),
        )?;
        x11.flush()?;
    }
    Ok(())
}

fn debug_actions_enabled() -> bool {
    std::env::var_os("DEBUG_ACTIONS").is_some()
}

/// Processes exactly one X event (C `handle_x_events` consumes one per loop).
/// Returns a restart reason when a root/compositor/settings event requests a
/// session rebuild.
#[allow(clippy::too_many_arguments)]
fn handle_one_x_event(
    x11: &Rc<X11>,
    config: &Config,
    panels: &mut [PanelRuntime],
    execps: &mut [ExecpRuntime],
    executor: &mut Executor,
    settings_client: &mut XSettingsClient,
    settings_state: &mut SettingsState,
    theme: Option<&IconTheme>,
    tooltip: &mut TooltipRuntime,
    thumbnails: &mut ThumbnailRuntime,
    taskbar_runtime: &mut TaskbarRuntime,
    drag: &mut DragSession,
    xdnd: &mut XdndRuntime,
    systray: &mut Option<SystrayRuntime>,
    autohide: &mut AutohideRuntime,
    screen: &mut ScreenRuntime,
    event: Event,
) -> Result<Option<&'static str>, AppError> {
    // C `handle_x_event_autohide` runs before any other handler and discards
    // every event for a hidden panel except an XdndPosition.
    if handle_autohide_event(x11, config, panels, autohide, &event)? {
        return Ok(None);
    }
    match screen.handle_event(x11, &event) {
        ScreenEvent::None => {}
        ScreenEvent::Wallpaper => {
            for panel in panels.iter_mut() {
                panel.mark_dirty();
            }
        }
        ScreenEvent::Restart(reason) => return Ok(Some(reason.message())),
    }

    if let Some(change) = settings_client.handle_event(x11, &event) {
        log_settings_change(&change);
        let dispatched = settings_state.apply_changes(&change, icon_theme_override_active(config));
        // The theme subscriber stores any applied theme; the main loop
        // rebuilds the wrapper and reloads panel icons. The font subscriber
        // cannot rebuild widget font descriptions in place, so a live default
        // font change reinitializes the session (same PID, same connection).
        if dispatched.font {
            return Ok(Some("XSETTINGS font changed"));
        }
    }
    // C `tooltip_trigger_hide` for a desktop switch; the taskbar runtime below
    // updates the active backgrounds and sticky task visibility.
    if let Event::PropertyNotify(property) = &event
        && property.window == x11.root
        && property.atom == x11.atoms.net_current_desktop
    {
        tooltip.trigger_hide(Instant::now(), config.tooltip.hide_timeout_ms);
    }
    // C `handle_event_property_notify` checks `systray_find_icon` before the
    // task list and returns after routing to the tray manager. A docked icon's
    // `_NET_WM_STATE` must never reach the taskbar's untracked-window branch,
    // which would add the icon as a task and write `_NET_WM_ICON_GEOMETRY`.
    let tray_window = event_window(&event).is_some_and(|window| {
        systray
            .as_ref()
            .is_some_and(|runtime| runtime.owns_window(window))
    });
    if let Some(runtime) = systray.as_mut()
        && runtime.handle_event(x11, &event)
    {
        sync_systray(x11, config, panels, runtime)?;
    }
    if !tray_window {
        // Task 24/25: root task properties, tracked-window properties,
        // configure notifications and destroyed windows feed the shared
        // model; every change is copied into the panel taskbar areas.
        let taskbar_change = taskbar_runtime.handle_event(x11, &event);
        if taskbar_change.list {
            let live: Vec<u32> = taskbar_runtime
                .model
                .tasks
                .iter()
                .map(|task| task.win)
                .collect();
            let _removed = thumbnails.retain_windows(&live);
            tooltip.hide_if_task_not_live(x11, &live)?;
        }
        if taskbar_change.changed() {
            apply_taskbar_panels(x11, config, panels, taskbar_runtime)?;
            // C `set_task_state` arms the active recapture only on an active
            // state change. Content/property updates must not postpone it.
            if should_schedule_active_thumbnails(taskbar_change) {
                schedule_active_thumbnails(thumbnails, config, panels, Instant::now());
            }
            if taskbar_change.content {
                tooltip.refresh_for_content_change(
                    x11,
                    config,
                    panels,
                    execps,
                    thumbnails,
                    Instant::now(),
                )?;
            }
        }
    }
    match event {
        Event::Expose(event) => {
            for panel in panels.iter_mut() {
                if event.window == panel.window.window {
                    panel.mark_dirty();
                }
            }
        }
        Event::ButtonPress(event) => {
            // C `handle_x_event` hides the tooltip before dispatching any
            // button action; a click never waits for the hide timer.
            tooltip.hide_now(x11)?;
            let Some(index) = panels
                .iter()
                .position(|panel| event.event == panel.window.window)
            else {
                return Ok(None);
            };
            let x = i32::from(event.event_x);
            let y = i32::from(event.event_y);
            if config.panel.wm_menu
                && !panel_handles_click(config, &panels[index], x, y, event.detail)
            {
                // C forwards the click to the desktop and returns before
                // lowering the panel or starting a task drag.
                if debug_actions_enabled() {
                    tint2_log!(
                        "action forward press panel={} button={} root=({},{})",
                        index,
                        event.detail,
                        event.root_x,
                        event.root_y
                    );
                }
                actions::forward_click(x11, &event)?;
                return Ok(None);
            }
            match task_window_at(config, &panels[index], x, y) {
                Some(window) => {
                    let desktop = taskbar_desktop_at(config, &panels[index], x, y).unwrap_or(0);
                    drag.begin(taskbar_runtime, window, index, desktop);
                }
                None => drag.reset(),
            }
            lower_bottom_panel(x11, config, panels, event.event)?;
            let panel = &mut panels[index];
            panel.set_task_mouse(config, x, y, MouseState::Down);
            if event.detail == 1 {
                panel.set_launcher_mouse(config, x, y, MouseState::Down);
            }
        }
        Event::MotionNotify(event) => {
            let mut hovered = None;
            let buttons_held = motion_mouse_state(event.state) == MouseState::Down;
            for (index, panel) in panels.iter_mut().enumerate() {
                if event.event == panel.window.window {
                    let x = i32::from(event.event_x);
                    let y = i32::from(event.event_y);
                    panel.set_task_mouse(config, x, y, motion_mouse_state(event.state));
                    let changed =
                        panel.set_launcher_mouse(config, x, y, motion_mouse_state(event.state));
                    if changed {
                        log_launcher_hover(config, panel, x, y);
                    }
                    hovered = Some((index, x, y));
                }
            }
            if let Some((index, event_x, event_y)) = hovered {
                if buttons_held && drag.task.is_some() {
                    handle_task_drag(
                        x11,
                        config,
                        panels,
                        taskbar_runtime,
                        drag,
                        index,
                        event_x,
                        event_y,
                    )?;
                }
                handle_tooltip_motion(
                    config,
                    &panels[index],
                    execps,
                    tooltip,
                    index,
                    event_x,
                    event_y,
                    i32::from(event.root_x),
                    i32::from(event.root_y),
                );
            }
        }
        Event::LeaveNotify(event) => {
            // C `tooltip_trigger_hide`: clear the contents now and unmap
            // after `tooltip_hide_timeout`. Moving to another panel's
            // MotionNotify cancels the pending hide.
            tooltip.trigger_hide(Instant::now(), config.tooltip.hide_timeout_ms);
            for panel in panels.iter_mut() {
                if event.event == panel.window.window {
                    panel.set_task_mouse(config, 0, 0, MouseState::Normal);
                    panel.set_launcher_mouse(config, 0, 0, MouseState::Normal);
                }
            }
        }
        Event::ButtonRelease(event) => {
            let button = event.detail;
            let Some(index) = panels
                .iter()
                .position(|panel| event.event == panel.window.window)
            else {
                return Ok(None);
            };
            let x = i32::from(event.event_x);
            let y = i32::from(event.event_y);
            if config.panel.wm_menu && !panel_handles_click(config, &panels[index], x, y, button) {
                if debug_actions_enabled() {
                    tint2_log!(
                        "action forward release panel={} button={} root=({},{})",
                        index,
                        button,
                        event.root_x,
                        event.root_y
                    );
                }
                actions::forward_release(x11, &event)?;
                lower_bottom_panel(x11, config, panels, event.event)?;
                drag.reset();
                return Ok(None);
            }
            handle_button_release(
                x11,
                config,
                panels,
                execps,
                executor,
                theme,
                taskbar_runtime,
                drag,
                index,
                x,
                y,
                button,
            )?;
            let panel = &mut panels[index];
            panel.set_task_mouse(config, x, y, MouseState::Over);
            panel.set_launcher_mouse(config, x, y, MouseState::Over);
        }
        Event::PropertyNotify(_) => {
            // Root wallpaper and compositor properties are classified by
            // `ScreenRuntime`; task/desktop properties by the taskbar
            // runtime before this match.
        }
        Event::ClientMessage(event) if event.format == 32 => match event.type_ {
            atom if atom == x11.atoms.xdnd_enter => xdnd.enter(x11, &event),
            atom if atom == x11.atoms.xdnd_position => {
                xdnd.position(x11, config, panels, &event)?;
            }
            atom if atom == x11.atoms.xdnd_leave => xdnd.leave(x11, &event),
            atom if atom == x11.atoms.xdnd_drop => {
                xdnd.drop(x11, &event, Instant::now())?;
            }
            _ => {
                handle_refresh_message(
                    execps,
                    event.format,
                    event.type_,
                    x11.atoms.tint2_refresh_execp,
                    &event.data.as_data8(),
                );
            }
        },
        Event::ClientMessage(event) => {
            handle_refresh_message(
                execps,
                event.format,
                event.type_,
                x11.atoms.tint2_refresh_execp,
                &event.data.as_data8(),
            );
        }
        Event::SelectionNotify(event) => {
            xdnd.selection_notify(x11, &event, executor, Instant::now())?;
        }
        _ => {}
    }
    // C `add_urgent` shows a hidden autohide panel; the runtime may have
    // added an urgent task while handling this event.
    show_urgent_panel(x11, panels, taskbar_runtime, autohide)?;
    Ok(None)
}

/// C `handle_x_event_autohide`. Returns true when the event must be discarded
/// because its panel is hidden.
#[allow(clippy::too_many_arguments)]
fn handle_autohide_event(
    x11: &Rc<X11>,
    config: &Config,
    panels: &mut [PanelRuntime],
    autohide: &mut AutohideRuntime,
    event: &Event,
) -> Result<bool, AppError> {
    let Some(window) = event_window(event) else {
        return Ok(false);
    };
    let Some(index) = panels
        .iter()
        .position(|panel| panel.window.window == window && panel.placement.autohide)
    else {
        return Ok(false);
    };
    let now = Instant::now();
    match event {
        Event::EnterNotify(enter) => autohide.trigger(
            index,
            AutohideAction::Show,
            is_synthetic(enter.response_type),
            config.panel.autohide_show_ms,
            now,
        ),
        Event::LeaveNotify(leave) => {
            // C ignores the hide while the pointer is over a tray icon,
            // unless a synthetic (forced) Leave requested it explicitly.
            let forced = is_synthetic(leave.response_type);
            if forced || !autohide::pointer_over_child(x11, panels[index].window.window) {
                autohide.trigger(
                    index,
                    AutohideAction::Hide,
                    forced,
                    config.panel.autohide_hide_ms,
                    now,
                );
            }
        }
        _ => {}
    }
    if panels[index].is_hidden() {
        let is_xdnd = match event {
            Event::ClientMessage(message) => [
                x11.atoms.xdnd_enter,
                x11.atoms.xdnd_position,
                x11.atoms.xdnd_leave,
                x11.atoms.xdnd_drop,
            ]
            .contains(&message.type_),
            _ => false,
        };
        if is_xdnd {
            if let Event::ClientMessage(message) = event
                && message.type_ == x11.atoms.xdnd_position
            {
                // C `hidden_panel_shown_for_dnd = TRUE; autohide_show(panel);`
                autohide.mark_shown_for_dnd(index);
                show_panel(x11, panels, autohide, index)?;
            }
            // XDND events are the only ones not discarded while hidden: Enter
            // records the source/type and Position shows the panel.
            return Ok(false);
        }
        // Discard every other event until the panel is visible.
        return Ok(true);
    }
    if let Event::ClientMessage(message) = event
        && message.type_ == x11.atoms.xdnd_leave
    {
        // The drag may have shown several hidden panels; hide every one that
        // only became visible for this drag. AutohideRuntime is the single
        // source of truth (XdndRuntime no longer tracks panels).
        for shown in autohide.take_shown_for_dnd() {
            hide_panel(x11, config, panels, autohide, shown)?;
        }
    }
    Ok(false)
}

/// The X protocol stores the `send_event` flag in the high bit of
/// `response_type`; x11rb exposes the raw byte but not a helper field.
fn is_synthetic(response_type: u8) -> bool {
    response_type & 0x80 != 0
}

fn event_window(event: &Event) -> Option<u32> {
    use x11rb::protocol::Event as E;
    Some(match event {
        E::Expose(event) => event.window,
        E::ButtonPress(event) => event.event,
        E::ButtonRelease(event) => event.event,
        E::MotionNotify(event) => event.event,
        E::EnterNotify(event) => event.event,
        E::LeaveNotify(event) => event.event,
        E::PropertyNotify(event) => event.window,
        E::ClientMessage(event) => event.window,
        E::SelectionNotify(event) => event.requestor,
        E::DestroyNotify(event) => event.window,
        E::ConfigureNotify(event) => event.window,
        E::ReparentNotify(event) => event.window,
        _ => return None,
    })
}

/// C `autohide_show`: unmap state off, map tray subwindows, restore geometry,
/// raise to TOP and repaint.
fn show_panel(
    x11: &X11,
    panels: &mut [PanelRuntime],
    autohide: &mut AutohideRuntime,
    index: usize,
) -> Result<(), AppError> {
    let Some(panel) = panels.get_mut(index) else {
        return Ok(());
    };
    // C `autohide_show` starts with `stop_autohide_timer`.
    autohide.cancel(index);
    panel.set_hidden(x11, false)?;
    x11.conn.map_subwindows(panel.window.window)?.check()?;
    set_panel_layer(x11, panel.window.window, Layer::Top)?;
    panel.mark_dirty();
    Ok(())
}

/// C `autohide_hide`: restore the configured layer, mark hidden, unmap tray
/// subwindows, resize to the strip and repaint.
fn hide_panel(
    x11: &X11,
    config: &Config,
    panels: &mut [PanelRuntime],
    autohide: &mut AutohideRuntime,
    index: usize,
) -> Result<(), AppError> {
    let Some(panel) = panels.get_mut(index) else {
        return Ok(());
    };
    // C `autohide_hide` also stops the timer.
    autohide.cancel(index);
    set_panel_layer(
        x11,
        panel.window.window,
        x11_panel_layer(config.panel.layer),
    )?;
    panel.set_hidden(x11, true)?;
    x11.conn.unmap_subwindows(panel.window.window)?.check()?;
    panel.mark_dirty();
    Ok(())
}

fn x11_panel_layer(layer: tint2_config::Layer) -> Layer {
    match layer {
        tint2_config::Layer::Bottom => Layer::Bottom,
        tint2_config::Layer::Normal => Layer::Normal,
        tint2_config::Layer::Top => Layer::Top,
    }
}

/// C `handle_x_event`'s MotionNotify tooltip branch: find the deepest area
/// under the pointer, start/refresh the tooltip for a provider, or hide it.
#[allow(clippy::too_many_arguments)]
fn handle_tooltip_motion(
    config: &Config,
    panel: &PanelRuntime,
    execps: &[ExecpRuntime],
    tooltip: &mut TooltipRuntime,
    panel_index: usize,
    event_x: i32,
    event_y: i32,
    root_x: i32,
    root_y: i32,
) {
    let layout = LayoutCtx::with_backgrounds(panel.horizontal, &config.backgrounds);
    let area_id = find_area_under_mouse(&panel.area, panel.panel_area, event_x, event_y, &layout);
    let now = Instant::now();
    let provider = TooltipProviderContext::for_panel(config, panel, execps, now);
    let Some(content) = provider.tooltip(area_id, &panel.area[area_id]) else {
        tooltip.trigger_hide(now, config.tooltip.hide_timeout_ms);
        return;
    };
    let area = &panel.area[area_id];
    // C: x = area->posx + MIN(area->width / 3, 22) + e->xmotion.x_root -
    // e->xmotion.x; the root-minus-window term is the panel origin.
    let trigger_x = area
        .x
        .saturating_add((area.width / 3).min(22))
        .saturating_add(root_x)
        .saturating_sub(event_x);
    let trigger_y = area
        .y
        .saturating_add(area.height / 2)
        .saturating_add(root_y)
        .saturating_sub(event_y);
    tooltip.trigger_show(
        panel_index,
        area_id,
        content,
        trigger_x,
        trigger_y,
        now,
        config.tooltip.show_timeout_ms,
    );
}

/// C `clock_action`: consume the clock area and run its button command.
fn click_clock(
    config: &Config,
    panel: &PanelRuntime,
    executor: &mut Executor,
    x: i32,
    y: i32,
    button: u8,
) -> bool {
    let Some(id) = panel.objects.clock else {
        return false;
    };
    let ctx = LayoutCtx::with_backgrounds(panel.horizontal, &config.backgrounds);
    if !area_is_under_mouse(&panel.area, id, x, y, &ctx) {
        return false;
    }
    let Some(command) = actions::clock_command(&config.clock, button)
        .map(String::as_str)
        .filter(|command| !command.is_empty())
    else {
        return true;
    };
    let area = &panel.area[id];
    let context = area_context(
        &panel.area,
        panel.panel_area,
        id,
        &panel.placement,
        panel.horizontal,
        x - area.x,
        y - area.y,
    );
    if let Err(error) = executor.spawn(command, None, None, Some(&context), false, true, None) {
        tint2_log!("clock: failed to execute {command:?}: {error}");
    }
    true
}

/// C `button_action`: consume the configured button area and run its command.
fn click_button(
    config: &Config,
    panel: &PanelRuntime,
    executor: &mut Executor,
    x: i32,
    y: i32,
    button: u8,
) -> bool {
    let ctx = LayoutCtx::with_backgrounds(panel.horizontal, &config.backgrounds);
    let Some((index, id)) = panel
        .objects
        .buttons
        .iter()
        .copied()
        .enumerate()
        .find(|(_, id)| area_is_under_mouse(&panel.area, *id, x, y, &ctx))
    else {
        return false;
    };
    let Some(button_config) = config.buttons.get(index) else {
        return true;
    };
    let Some(command) = actions::button_command(button_config, button)
        .map(String::as_str)
        .filter(|command| !command.is_empty())
    else {
        return true;
    };
    let area = &panel.area[id];
    let context = area_context(
        &panel.area,
        panel.panel_area,
        id,
        &panel.placement,
        panel.horizontal,
        x - area.x,
        y - area.y,
    );
    if let Err(error) = executor.spawn(command, None, None, Some(&context), false, true, None) {
        tint2_log!("button: failed to execute {command:?}: {error}");
    }
    true
}

/// C `handle_mouse_release_event` after the `wm_menu` forward check.
///
/// Dispatch order is clock, battery, execp, button, launcher (button 1 only),
/// then taskbar/task. A click that ended a drag performs no task action.
#[allow(clippy::too_many_arguments)]
fn handle_button_release(
    x11: &Rc<X11>,
    config: &Config,
    panels: &mut [PanelRuntime],
    execps: &mut [ExecpRuntime],
    executor: &mut Executor,
    theme: Option<&IconTheme>,
    runtime: &mut TaskbarRuntime,
    drag: &mut DragSession,
    panel_index: usize,
    x: i32,
    y: i32,
    button: u8,
) -> Result<(), AppError> {
    let panel_window = panels[panel_index].window.window;
    if debug_actions_enabled() {
        tint2_log!(
            "action click panel={} button={} x={} y={} kind={:?}",
            panel_index,
            button,
            x,
            y,
            click_kind_at(config, &panels[panel_index], x, y)
        );
    }

    if click_clock(config, &panels[panel_index], executor, x, y, button) {
        lower_bottom_panel(x11, config, panels, panel_window)?;
        drag.reset();
        return Ok(());
    }
    if (1..=5).contains(&button)
        && click_battery(
            config,
            &panels[panel_index],
            executor,
            x,
            y,
            usize::from(button),
        )
    {
        lower_bottom_panel(x11, config, panels, panel_window)?;
        drag.reset();
        return Ok(());
    }
    if (1..=5).contains(&button)
        && click_execp(
            config,
            &panels[panel_index],
            execps,
            executor,
            x,
            y,
            usize::from(button),
        )
    {
        lower_bottom_panel(x11, config, panels, panel_window)?;
        drag.reset();
        return Ok(());
    }
    if click_button(config, &panels[panel_index], executor, x, y, button) {
        lower_bottom_panel(x11, config, panels, panel_window)?;
        drag.reset();
        return Ok(());
    }
    if button == 1
        && click_launcher(
            config,
            &mut panels[panel_index],
            executor,
            theme,
            x,
            y,
            usize::from(button),
        )
    {
        drag.reset();
        return Ok(());
    }

    let Some(taskbar_desktop) = taskbar_desktop_at(config, &panels[panel_index], x, y) else {
        lower_bottom_panel(x11, config, panels, panel_window)?;
        drag.reset();
        return Ok(());
    };

    if drag.dragged || drag.cancelled {
        drag.reset();
        lower_bottom_panel(x11, config, panels, panel_window)?;
        return Ok(());
    }

    let action = mouse_action_for_button(&config.mouse, button);
    let current_desktop = runtime.model.desktops.current;
    let click_plan = actions::plan_taskbar_click(
        config.taskbar.mode,
        taskbar_desktop,
        current_desktop,
        action,
        drag.dragged || drag.cancelled,
    );
    if let Some(target) = click_plan.switch_desktop {
        if debug_actions_enabled() {
            tint2_log!("action switch desktop={target} before task action");
        }
        change_desktop(x11, target)?;
    }

    if let Some(window) = task_window_at(config, &panels[panel_index], x, y) {
        if click_plan.activate_only {
            // After the desktop switch C only activates a non-active task; it
            // must not immediately minimize the task that is already active.
            if get_active_window(x11) != Some(window) {
                activate_window(x11, window)?;
            }
        } else if click_plan.perform_action {
            let task = runtime.model.get_task(window);
            let instance = runtime
                .model
                .task_instance(window, panel_index, taskbar_desktop);
            let task_desktop = instance
                .and_then(|id| runtime.model.tasks.get(id))
                .map_or_else(
                    || task.map_or(taskbar_desktop as u32, |task| task.desktop),
                    |task| task.desktop,
                );
            let context = TaskActionContext {
                window,
                desktop: task_desktop,
                current_desktop,
                num_desktops: runtime.model.num_desktops() as u32,
                active_window: runtime
                    .model
                    .active_window()
                    .or_else(|| get_active_window(x11)),
                next_window: runtime.neighbor_task(
                    panel_index,
                    taskbar_desktop,
                    Some(window),
                    true,
                ),
                prev_window: runtime.neighbor_task(
                    panel_index,
                    taskbar_desktop,
                    Some(window),
                    false,
                ),
            };
            if debug_actions_enabled() {
                tint2_log!(
                    "action task window=0x{:x} action={action:?} desktop={} taskbar={}",
                    window,
                    task_desktop,
                    taskbar_desktop
                );
            }
            actions::dispatch_task_action_with_context(x11, action, &context)?;
        }
    }

    lower_bottom_panel(x11, config, panels, panel_window)?;
    drag.reset();
    Ok(())
}

/// C `handle_mouse_move_event` with a pressed task.
#[allow(clippy::too_many_arguments)]
fn handle_task_drag(
    x11: &Rc<X11>,
    config: &Config,
    panels: &mut [PanelRuntime],
    runtime: &mut TaskbarRuntime,
    drag: &mut DragSession,
    panel_index: usize,
    x: i32,
    y: i32,
) -> Result<(), AppError> {
    let Some(source) = drag.task else {
        return Ok(());
    };
    if runtime.model.get_task(source.window).is_none() {
        drag.reset();
        return Ok(());
    }
    let Some(target_desktop) = taskbar_desktop_at(config, &panels[panel_index], x, y) else {
        return Ok(());
    };
    let hovered = task_window_at(config, &panels[panel_index], x, y);

    let same_taskbar = panel_index == source.panel && target_desktop == source.desktop;
    if same_taskbar {
        if dnd::same_taskbar_drag(config.taskbar.sort) == dnd::SameTaskbarDrag::Sort {
            // C sorts the taskbar instead of swapping children and does not
            // set task_dragged, so the release still runs the click action.
            apply_taskbar_panels(x11, config, panels, runtime)?;
            return Ok(());
        }
        let Some(target) = hovered else {
            return Ok(());
        };
        if dnd::swap_same_taskbar(runtime, &source, target) {
            drag.dragged = true;
            if debug_actions_enabled() {
                tint2_log!(
                    "action drag reorder window=0x{:x} target=0x{:x} desktop={}",
                    source.window,
                    target,
                    target_desktop
                );
            }
            apply_taskbar_panels(x11, config, panels, runtime)?;
        }
        return Ok(());
    }

    // Cross-panel drops are only C-consistent when the target panel belongs
    // to the window's real monitor; otherwise the monitor visibility filter
    // would immediately hide the reparented task.
    if panel_index != source.panel {
        let target_monitor = panels[panel_index].placement.monitor;
        let window_monitor = runtime
            .model
            .get_task(source.window)
            .map(|task| task.window_monitor);
        if window_monitor != Some(target_monitor) {
            if debug_actions_enabled() {
                tint2_log!(
                    "action drag reject window=0x{:x} monitor={:?} target_panel={} target_monitor={}",
                    source.window,
                    window_monitor,
                    panel_index,
                    target_monitor
                );
            }
            drag.cancelled = true;
            return Ok(());
        }
    }

    // A same-panel desktop move needs multi-desktop taskbars; a cross-panel
    // move is valid in either mode because each panel has a taskbar for the
    // current desktop.
    if panel_index == source.panel && config.taskbar.mode != tint2_config::TaskbarMode::MultiDesktop
    {
        return Ok(());
    }
    let insert_front = {
        let target_panel = &panels[panel_index];
        let Some(target_bars) = target_panel.taskbars.as_ref() else {
            return Ok(());
        };
        let Some(target_bar) = target_bars.taskbars.get(target_desktop) else {
            return Ok(());
        };
        let target_area = &target_panel.area[target_bar.area];
        let target = (
            target_panel.placement.x + target_area.x,
            target_panel.placement.y + target_area.y,
        );
        let source_bar = panels.get(source.panel).and_then(|panel| {
            let bar = panel.taskbars.as_ref()?.taskbars.get(source.desktop)?;
            Some((panel, bar))
        });
        match source_bar {
            Some((source_panel, bar)) => {
                let source_area = &source_panel.area[bar.area];
                let source = (
                    source_panel.placement.x + source_area.x,
                    source_panel.placement.y + source_area.y,
                );
                target.0 > source.0 || target.1 > source.1
            }
            None => false,
        }
    };
    let drop_target = dnd::TaskDropTarget {
        panel: panel_index,
        desktop: target_desktop,
    };
    if dnd::move_to_taskbar(runtime, &source, drop_target, insert_front) {
        let requests = dnd::drag_requests(config.taskbar.hide_different_desktop, target_desktop);
        change_window_desktop(x11, source.window, requests.window_desktop)?;
        if let Some(target) = requests.switch_desktop {
            if debug_actions_enabled() {
                tint2_log!("action drag hide_different_desktop switch={target}");
            }
            change_desktop(x11, target)?;
        }
        if let Some(task) = drag.task.as_mut() {
            task.panel = panel_index;
            task.desktop = target_desktop;
        }
        drag.dragged = true;
        if debug_actions_enabled() {
            tint2_log!(
                "action drag cross_taskbar window=0x{:x} from_panel={} to_panel={} from={} to={} front={}",
                source.window,
                source.panel,
                panel_index,
                source.desktop,
                target_desktop,
                insert_front
            );
        }
        apply_taskbar_panels(x11, config, panels, runtime)?;
    }
    Ok(())
}

/// Shows every panel requested by newly added urgent tasks, C `add_urgent`'s
/// `if (panel->is_hidden) autohide_show(panel)`.
fn show_urgent_panel(
    x11: &X11,
    panels: &mut [PanelRuntime],
    runtime: &mut TaskbarRuntime,
    autohide: &mut AutohideRuntime,
) -> Result<(), AppError> {
    for index in runtime.take_urgent_show() {
        if panels.get(index).is_some_and(PanelRuntime::is_hidden) {
            // C `add_urgent` calls the full `autohide_show`: cancel the timer,
            // map tray subwindows, restore the visible rectangle, raise to the
            // TOP layer and repaint.
            show_panel(x11, panels, autohide, index)?;
        }
    }
    Ok(())
}

/// C `battery_action` dispatch: the battery area consumes the click when the
/// full-width main-axis test matches, then runs the configured button command.
fn click_battery(
    config: &Config,
    panel: &PanelRuntime,
    executor: &mut Executor,
    x: i32,
    y: i32,
    button: usize,
) -> bool {
    let Some(id) = panel.objects.battery else {
        return false;
    };
    let ctx = LayoutCtx::with_backgrounds(panel.horizontal, &config.backgrounds);
    if !full_width_area_is_under_mouse(&panel.area, id, x, y, &ctx) {
        return false;
    }
    let area = &panel.area[id];
    let command = match button {
        1 => config.battery.lclick_command.as_ref(),
        2 => config.battery.mclick_command.as_ref(),
        3 => config.battery.rclick_command.as_ref(),
        4 => config.battery.uwheel_command.as_ref(),
        5 => config.battery.dwheel_command.as_ref(),
        _ => None,
    };
    let Some(command) = command.filter(|command| !command.is_empty()) else {
        return true;
    };
    let local_x = x - area.x;
    let local_y = y - area.y;
    let context = area_context(
        &panel.area,
        panel.panel_area,
        id,
        &panel.placement,
        panel.horizontal,
        local_x,
        local_y,
    );
    if let Err(error) = executor.spawn(command, None, None, Some(&context), false, true, None) {
        tint2_log!("battery: failed to execute {command:?}: {error}");
    }
    true
}

/// C `execp_action` dispatch for a panel click: find the executor under
/// `(x, y)` and run its button command with area-relative `EXECP_*`.
///
/// C checks clock/battery before execp; clock actions land in a later task.
fn click_execp(
    config: &Config,
    panel: &PanelRuntime,
    execps: &mut [ExecpRuntime],
    executor: &mut Executor,
    x: i32,
    y: i32,
    button: usize,
) -> bool {
    let Some(id) = execp_at(
        &panel.area,
        &panel.objects.execps,
        panel.horizontal,
        &config.backgrounds,
        x,
        y,
    ) else {
        return false;
    };
    let AreaKind::Execp { index } = panel.area[id].kind else {
        return false;
    };
    let area = &panel.area[id];
    let local_x = x - area.x;
    let local_y = y - area.y;
    let context = area_context(
        &panel.area,
        panel.panel_area,
        id,
        &panel.placement,
        panel.horizontal,
        local_x,
        local_y,
    );
    if let Some(runtime) = execps.iter_mut().find(|runtime| runtime.index == index) {
        // C returns after the first matching object in the action order; a
        // spawn failure is logged by `click_or_log` and never aborts the
        // panel.
        runtime.click_or_log(
            executor,
            button,
            local_x,
            local_y,
            area.width,
            area.height,
            Some(&context),
        );
    }
    true
}

/// C `launcher_action`: reload the clicked desktop file and every hidden
/// entry, remove `%f`/`%F` and execute with the icon area's environment.
fn click_launcher(
    config: &Config,
    panel: &mut PanelRuntime,
    executor: &mut Executor,
    theme: Option<&IconTheme>,
    x: i32,
    y: i32,
    button: usize,
) -> bool {
    if button != 1 {
        return false;
    }
    let Some(index) = panel.launcher_icon_at(config, x, y) else {
        return false;
    };
    let Some((path, source_path, area_id)) = panel
        .launcher
        .as_ref()
        .and_then(|launcher| launcher.icons.get(index))
        .map(|icon| {
            (
                icon.config_path.clone(),
                icon.source_path.clone(),
                icon.area_id,
            )
        })
    else {
        return true;
    };
    // C `launcher_action` captures the click-relative coordinates before it
    // reloads the desktop file; the reload must not move the reported area.
    let area = &panel.area[area_id];
    let local_x = x - area.x;
    let local_y = y - area.y;
    let context = area_context(
        &panel.area,
        panel.panel_area,
        area_id,
        &panel.placement,
        panel.horizontal,
        local_x,
        local_y,
    );

    let locations = desktop::app_locations();
    let languages = desktop::language_names_from_env();
    reload_launcher_entry(
        config,
        panel,
        theme,
        index,
        &path,
        &source_path,
        &locations,
        &languages,
    );

    // C `launcher_reload_hidden_icons`: failed entries get another chance
    // before the clicked command runs.
    let hidden: Vec<(usize, String, PathBuf)> = panel
        .launcher
        .as_ref()
        .map(|launcher| {
            launcher
                .icons
                .iter()
                .enumerate()
                .filter(|(_, icon)| !icon.on_screen)
                .map(|(index, icon)| (index, icon.config_path.clone(), icon.source_path.clone()))
                .collect()
        })
        .unwrap_or_default();
    for (hidden_index, hidden_path, hidden_source) in hidden {
        reload_launcher_entry(
            config,
            panel,
            theme,
            hidden_index,
            &hidden_path,
            &hidden_source,
            &locations,
            &languages,
        );
    }

    let Some(icon) = panel
        .launcher
        .as_ref()
        .and_then(|launcher| launcher.icons.get(index))
    else {
        return true;
    };
    let command = icon.click_command();
    let cwd = icon.cwd.clone();
    let tooltip = icon.tooltip.clone();
    let terminal = icon.start_in_terminal;
    let startup_notification = icon.startup_notification;
    if let Err(error) = executor.spawn(
        &command,
        cwd.as_deref(),
        Some(&tooltip),
        Some(&context),
        terminal,
        startup_notification,
        None,
    ) {
        tint2_log!("launcher: failed to execute {command:?}: {error}");
    }
    dump_launcher_geometry(config, std::slice::from_ref(panel));
    true
}

/// Re-reads one desktop file and applies it to the launcher icon. A failed
/// parse hides the icon but leaves its stale command, matching the click path
/// in C `launcher_action`.
#[allow(clippy::too_many_arguments)]
fn reload_launcher_entry(
    config: &Config,
    panel: &mut PanelRuntime,
    theme: Option<&IconTheme>,
    index: usize,
    path: &str,
    source_path: &Path,
    locations: &[PathBuf],
    languages: &[String],
) {
    match desktop::read_launcher_spec_path(source_path, path, locations, languages) {
        Some(spec) => panel.update_launcher_icon(config, index, &spec, theme),
        None => panel.hide_launcher_icon(config, index),
    }
}

/// Loads a theme stored by [`ThemeSubscriber`] and reloads every panel icon.
fn apply_pending_theme(
    config: &Config,
    panels: &mut [PanelRuntime],
    theme: &mut Option<IconTheme>,
    pending: &Rc<RefCell<Option<String>>>,
) -> bool {
    let Some(requested) = pending.borrow_mut().take() else {
        return false;
    };
    let name = normalized_theme_name(&requested).to_owned();
    tint2_log!("applying XSETTINGS icon theme {name}");
    *theme = IconTheme::load_system(&name, 96);
    if theme.is_none() {
        tint2_log!("no icon theme {name:?} found; icons will not be drawn");
    }
    let locations = desktop::app_locations();
    let languages = desktop::language_names_from_env();
    for panel in panels.iter_mut() {
        let paths: Vec<PathBuf> = panel
            .launcher
            .as_ref()
            .map(|launcher| {
                launcher
                    .icons
                    .iter()
                    .map(|icon| icon.source_path.clone())
                    .collect()
            })
            .unwrap_or_default();
        let entries = desktop::reload_launcher_specs(&paths, &locations, &languages);
        panel.reload_launcher_icons(config, &entries, theme.as_ref());
        panel.reload_button_icons(config, theme.as_ref());
    }
    true
}

/// `DEBUG_LAUNCHER=1` hover log used by the smoke script's tooltip assertion.
fn log_launcher_hover(config: &Config, panel: &PanelRuntime, x: i32, y: i32) {
    if std::env::var_os("DEBUG_LAUNCHER").is_none() {
        return;
    }
    let Some(index) = panel.launcher_icon_at(config, x, y) else {
        return;
    };
    if let Some(icon) = panel
        .launcher
        .as_ref()
        .and_then(|launcher| launcher.icons.get(index))
    {
        tint2_log!(
            "launcher hover icon={} tooltip={:?}",
            index,
            icon.tooltip_text(&config.launcher)
        );
    }
}

/// `DEBUG_LAUNCHER=1` geometry/tooltip dump used by the smoke script.
fn dump_launcher_geometry(config: &Config, panels: &[PanelRuntime]) {
    if std::env::var_os("DEBUG_LAUNCHER").is_none() {
        return;
    }
    if !config.panel.items.contains('L') {
        return;
    }
    for panel in panels {
        let Some(widget) = panel.launcher.as_ref() else {
            tint2_log!("launcher monitor={} absent", panel.placement.monitor);
            continue;
        };
        let Some(area) = panel.area.get(widget.area_id) else {
            continue;
        };
        let borders =
            LayoutCtx::with_backgrounds(panel.horizontal, &config.backgrounds).border_widths(area);
        let geometry = widget.geometry(area, panel.scale, panel.horizontal, borders);
        tint2_log!(
            "launcher monitor={} visible={} x={} y={} w={} h={} icon_size={} \
             columns={} rows={} margin={} count={}",
            panel.placement.monitor,
            area.on_screen,
            area.x,
            area.y,
            area.width,
            area.height,
            geometry.icon_size,
            geometry.icons_per_column,
            geometry.icons_per_row,
            geometry.margin,
            widget.visible_count(),
        );
        for (index, icon) in widget.icons.iter().enumerate() {
            let Some(icon_area) = panel.area.get(icon.area_id) else {
                continue;
            };
            tint2_log!(
                "launcher icon={} path={:?} visible={} x={} y={} w={} h={} icon={:?} \
                 icon_path={:?} tooltip={:?} cmd={:?}",
                index,
                icon.config_path,
                icon_area.on_screen,
                icon_area.x,
                icon_area.y,
                icon_area.width,
                icon_area.height,
                icon.icon_name,
                icon.icon_path,
                icon.tooltip_text(&config.launcher),
                icon.cmd,
            );
        }
    }
}

/// First executor area under the pointer, in `panel_items` order.
fn execp_at(
    tree: &AreaTree,
    execps: &[AreaId],
    horizontal: bool,
    backgrounds: &[Background],
    x: i32,
    y: i32,
) -> Option<AreaId> {
    let ctx = LayoutCtx::with_backgrounds(horizontal, backgrounds);
    execps
        .iter()
        .copied()
        .find(|&id| full_width_area_is_under_mouse(tree, id, x, y, &ctx))
}

fn area_visible(tree: &AreaTree, id: AreaId) -> bool {
    let area = &tree[id];
    area.on_screen && area.width > 0 && area.height > 0
}

/// C `area_is_first`: `id` is the first visible child chain from the panel.
fn area_is_first(tree: &AreaTree, panel: AreaId, id: AreaId) -> bool {
    if !area_visible(tree, id) {
        return false;
    }
    let mut node = panel;
    loop {
        if !area_visible(tree, node) {
            return false;
        }
        if node == id {
            return true;
        }
        let Some(next) = tree.children(node).find(|&child| area_visible(tree, child)) else {
            return false;
        };
        node = next;
    }
}

/// C `area_is_last`: `id` is the last visible child chain from the panel.
fn area_is_last(tree: &AreaTree, panel: AreaId, id: AreaId) -> bool {
    if !area_visible(tree, id) {
        return false;
    }
    let mut node = panel;
    loop {
        if !area_visible(tree, node) {
            return false;
        }
        if node == id {
            return true;
        }
        let Some(next) = tree
            .children(node)
            .filter(|&child| area_visible(tree, child))
            .last()
        else {
            return false;
        };
        node = next;
    }
}

/// C `tint_exec`'s `AreaContext` for an executor area.
fn area_context(
    tree: &AreaTree,
    panel_area: AreaId,
    area_id: AreaId,
    placement: &PanelPlacement,
    horizontal: bool,
    x: i32,
    y: i32,
) -> AreaContext {
    let area = &tree[area_id];
    let panel = &tree[panel_area];
    let first = area_is_first(tree, panel_area, area_id);
    let last = area_is_last(tree, panel_area, area_id);
    let mut context = AreaContext {
        x,
        y,
        w: area.width,
        h: area.height,
        ..AreaContext::default()
    };
    if horizontal {
        context.aligned_x1 = if first {
            placement.x
        } else {
            placement.x + area.x
        };
        context.aligned_x2 = if last {
            placement.x + panel.width
        } else {
            placement.x + area.x + area.width
        };
        context.aligned_x = if first {
            context.aligned_x1
        } else if last {
            context.aligned_x2
        } else {
            context.aligned_x1
        };
        context.aligned_y = if placement.position.contains(PanelPosition::BOTTOM) {
            placement.y
        } else {
            placement.y + panel.height
        };
        context.aligned_y1 = context.aligned_y;
        context.aligned_y2 = context.aligned_y;
        context.panel_x1 = placement.x;
        context.panel_x2 = placement.x + panel.width;
        context.panel_y1 = context.aligned_y;
        context.panel_y2 = context.aligned_y;
    } else {
        context.aligned_y1 = if first {
            placement.y
        } else {
            placement.y + area.y
        };
        context.aligned_y2 = if last {
            placement.y + panel.height
        } else {
            placement.y + area.y + area.height
        };
        context.aligned_y = if first {
            context.aligned_y1
        } else if last {
            context.aligned_y2
        } else {
            context.aligned_y1
        };
        context.aligned_x = if placement.position.contains(PanelPosition::RIGHT) {
            placement.x
        } else {
            placement.x + panel.width
        };
        context.aligned_x1 = context.aligned_x;
        context.aligned_x2 = context.aligned_x;
        context.panel_x1 = context.aligned_x;
        context.panel_x2 = context.aligned_x;
        context.panel_y1 = placement.y;
        context.panel_y2 = placement.y + panel.height;
    }
    context
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::rc::Rc;
    use tint2_config::Config;

    fn monitors() -> Vec<Monitor> {
        vec![
            Monitor::new(0, 0, 800, 300, true),
            Monitor::new(800, 0, 800, 300, false),
        ]
    }

    fn desktops(count: usize) -> Desktops {
        Desktops {
            count,
            current: 0,
            names: (0..count).map(|index| (index + 1).to_string()).collect(),
            viewports: None,
        }
    }

    #[test]
    fn panel_desktop_count_uses_the_server_count_and_minimum_one() {
        assert_eq!(panel_desktop_count(&desktops(4)), 4);
        assert_eq!(panel_desktop_count(&desktops(1)), 1);
        assert_eq!(panel_desktop_count(&desktops(0)), 1);
    }

    #[test]
    fn systray_panel_index_selects_the_configured_monitor_panel() {
        let mut config = Config::default_tint2();
        assert_eq!(systray_panel_index(&config, &monitors(), 2), 0);

        config.systray.monitor = MonitorSelection::Index(1);
        assert_eq!(systray_panel_index(&config, &monitors(), 2), 1);
        // Out-of-range panel indices fall back to panel 0, like C
        // `systray_on_monitor`.
        assert_eq!(systray_panel_index(&config, &monitors(), 1), 0);

        config.systray.monitor = MonitorSelection::Index(2);
        assert_eq!(systray_panel_index(&config, &monitors(), 2), 0);

        let mut named = monitors();
        named[1].names = vec!["HDMI-1".to_owned()];
        config.systray.monitor = MonitorSelection::Name("HDMI-1".to_owned());
        assert_eq!(systray_panel_index(&config, &named, 2), 1);

        config.systray.monitor = MonitorSelection::All;
        assert_eq!(systray_panel_index(&config, &monitors(), 2), 0);
    }

    #[test]
    fn production_desktop_count_drives_taskbar_assemble() {
        let mut config = Config::default_tint2();
        config.panel.items = "T".to_owned();
        config.panel.items_set = true;
        config.panel.width = 600;
        config.panel.height = 40;
        config.panel.fractional_width = false;
        config.panel.fractional_height = false;
        let count = panel_desktop_count(&desktops(4));
        let placement = tint2_ui::panel_placement(&config, &monitors()[0], 0);
        let (_, _, objects) = tint2_ui::assemble_panel_area(&config, &placement, count);
        assert_eq!(objects.taskbars.len(), 4);
    }

    #[test]
    fn panel_monitor_all_builds_one_panel_per_monitor() {
        let mut config = Config::default_tint2();
        config.panel.monitor = MonitorSelection::All;
        assert_eq!(selected_monitors(&config, &monitors()), vec![0, 1]);
    }

    #[test]
    fn panel_monitor_primary_uses_the_primary_index() {
        let mut config = Config::default_tint2();
        config.panel.monitor = MonitorSelection::Primary;
        assert_eq!(selected_monitors(&config, &monitors()), vec![0]);
    }

    #[test]
    fn panel_monitor_out_of_range_falls_back_to_the_first() {
        let mut config = Config::default_tint2();
        config.panel.monitor = MonitorSelection::Index(9);
        assert_eq!(selected_monitors(&config, &monitors()), vec![0]);
    }

    #[test]
    fn panel_monitor_name_matches_and_unmatched_falls_back_to_all() {
        let mut list = monitors();
        list[1].names.push("HDMI-1".to_owned());
        let mut config = Config::default_tint2();
        config.panel.monitor = MonitorSelection::Name("HDMI-1".to_owned());
        assert_eq!(selected_monitors(&config, &list), vec![1]);

        config.panel.monitor = MonitorSelection::Name("missing".to_owned());
        assert_eq!(selected_monitors(&config, &list), vec![0, 1]);
    }

    fn execp_panel(
        horizontal: bool,
        position: tint2_config::Position,
        sizes: &[i32],
    ) -> (
        tint2_ui::area::AreaTree,
        usize,
        Vec<usize>,
        PanelPlacement,
        Config,
    ) {
        let mut config = Config::default_tint2();
        config.panel.items = "E".repeat(sizes.len());
        config.panel.width = 520;
        config.panel.height = 40;
        config.panel.fractional_width = false;
        config.panel.fractional_height = false;
        config.panel.horizontal = horizontal;
        config.panel.position = position;
        config.execps = vec![tint2_config::ExecpConfig::default(); sizes.len()];
        let monitor = Monitor::new(0, 0, 800, 600, true);
        let placement = tint2_ui::panel_placement(&config, &monitor, 0);
        let (mut tree, panel, objects) = tint2_ui::assemble_panel_area(&config, &placement, 1);
        let mut offset = 0;
        for (index, &id) in objects.execps.iter().enumerate() {
            tree[id].on_screen = true;
            if horizontal {
                tree[id].x = offset;
                tree[id].width = sizes[index];
                tree[id].height = tree[panel].height;
            } else {
                tree[id].y = offset;
                tree[id].height = sizes[index];
                tree[id].width = tree[panel].width;
            }
            offset += sizes[index];
        }
        (tree, panel, objects.execps, placement, config)
    }

    #[test]
    fn battery_click_area_context_uses_edges_and_full_width() {
        let mut config = Config::default_tint2();
        config.panel.items = "B".to_owned();
        config.panel.items_set = true;
        config.panel.width = 200;
        config.panel.height = 30;
        config.panel.fractional_width = false;
        config.panel.fractional_height = false;
        config.panel.horizontal = true;
        config.panel.position = tint2_config::Position::TOP | tint2_config::Position::CENTER;
        let monitor = Monitor::new(0, 0, 800, 600, true);
        let placement = tint2_ui::panel_placement(&config, &monitor, 0);
        let (mut tree, panel, objects) = tint2_ui::assemble_panel_area(&config, &placement, 1);
        let id = objects.battery.expect("battery area");
        tree[id].on_screen = true;
        tree[id].x = 0;
        tree[id].y = 0;
        tree[id].width = 47;
        tree[id].height = 30;

        // Click on the inclusive right edge: area-local x equals the width.
        let context = area_context(&tree, panel, id, &placement, true, 47, 29);
        assert_eq!(
            (context.x, context.y, context.w, context.h),
            (47, 29, 47, 30)
        );
        assert_eq!(context.aligned_x1, placement.x);
        assert_eq!(
            context.aligned_x2,
            placement.x + tree[panel].width,
            "a lone battery is also the last area"
        );
        assert_eq!(
            context.aligned_x, context.aligned_x1,
            "C's first-area branch wins for a lone battery"
        );
        assert_eq!(context.panel_x1, placement.x);
        assert_eq!(context.panel_x2, placement.x + tree[panel].width);

        let layout = LayoutCtx::with_backgrounds(true, &config.backgrounds);
        assert!(full_width_area_is_under_mouse(&tree, id, 10, 100, &layout));
        assert!(tint2_ui::layout::area_is_under_mouse(
            &tree, id, 10, 100, &layout
        ));
        assert!(!full_width_area_is_under_mouse(&tree, id, 100, 10, &layout));
    }

    #[test]
    fn area_context_matches_c_horizontal_first_middle_last() {
        let (tree, panel, ids, placement, config) = execp_panel(
            true,
            tint2_config::Position::TOP | tint2_config::Position::CENTER,
            &[72, 68, 98],
        );
        let first = area_context(&tree, panel, ids[0], &placement, true, 5, 7);
        assert_eq!((first.x, first.y, first.w, first.h), (5, 7, 72, 40));
        assert_eq!(first.aligned_x1, placement.x);
        assert_eq!(first.aligned_x2, placement.x + 72);
        assert_eq!(first.aligned_x, first.aligned_x1);
        assert_eq!(first.aligned_y, placement.y + tree[panel].height);
        assert_eq!(first.panel_x1, placement.x);
        assert_eq!(first.panel_x2, placement.x + tree[panel].width);

        let middle = area_context(&tree, panel, ids[1], &placement, true, 1, 2);
        assert_eq!(middle.aligned_x1, placement.x + 72);
        assert_eq!(middle.aligned_x2, placement.x + 72 + 68);
        assert_eq!(middle.aligned_x, middle.aligned_x1);

        let last = area_context(&tree, panel, ids[2], &placement, true, 1, 2);
        assert_eq!(last.aligned_x1, placement.x + 72 + 68);
        assert_eq!(last.aligned_x2, placement.x + tree[panel].width);
        assert_eq!(last.aligned_x, last.aligned_x2);

        // Bottom panels align buttons to the panel's top edge.
        let mut bottom = config;
        bottom.panel.position = tint2_config::Position::BOTTOM | tint2_config::Position::CENTER;
        let placement = tint2_ui::panel_placement(&bottom, &Monitor::new(0, 0, 800, 600, true), 0);
        let ctx = area_context(&tree, panel, ids[0], &placement, true, 0, 0);
        assert_eq!(ctx.aligned_y, placement.y);
    }

    #[test]
    fn area_context_matches_c_vertical_first_last() {
        let (tree, panel, ids, placement, _config) = execp_panel(
            false,
            tint2_config::Position::TOP | tint2_config::Position::RIGHT,
            &[35, 60],
        );
        let first = area_context(&tree, panel, ids[0], &placement, false, 1, 2);
        assert_eq!(first.aligned_y1, placement.y);
        assert_eq!(first.aligned_y2, placement.y + 35);
        assert_eq!(first.aligned_y, first.aligned_y1);
        assert_eq!(first.aligned_x, placement.x);
        assert_eq!(first.panel_x1, placement.x);
        assert_eq!(first.panel_y2, placement.y + tree[panel].height);

        let last = area_context(&tree, panel, ids[1], &placement, false, 1, 2);
        assert_eq!(last.aligned_y1, placement.y + 35);
        assert_eq!(last.aligned_y2, placement.y + tree[panel].height);
        assert_eq!(last.aligned_y, last.aligned_y2);
    }

    #[test]
    fn execp_hit_test_ignores_outside_and_hidden_areas() {
        let (mut tree, _panel, ids, _placement, config) = execp_panel(
            true,
            tint2_config::Position::TOP | tint2_config::Position::CENTER,
            &[72, 68],
        );
        // XButtonEvent coordinates are panel-window relative.
        assert_eq!(
            execp_at(&tree, &ids, true, &config.backgrounds, 5, 1),
            Some(ids[0])
        );
        assert_eq!(
            execp_at(&tree, &ids, true, &config.backgrounds, -1, 1),
            None,
            "left of the panel is not an execp"
        );
        assert_eq!(
            execp_at(
                &tree,
                &ids,
                true,
                &config.backgrounds,
                tree[ids[0]].width + 1,
                1
            ),
            Some(ids[1])
        );
        tree[ids[0]].on_screen = false;
        assert_eq!(
            execp_at(&tree, &ids, true, &config.backgrounds, 5, 1),
            None,
            "hidden executors are not clickable"
        );
    }

    struct RecordingSubscriber {
        events: Rc<RefCell<Vec<String>>>,
    }

    impl SettingsSubscriber for RecordingSubscriber {
        fn icon_theme_changed(&mut self, theme: &str) {
            self.events.borrow_mut().push(format!("icon:{theme}"));
        }

        fn font_changed(&mut self, font: &str) {
            self.events.borrow_mut().push(format!("font:{font}"));
        }
    }

    fn recording_subscriber(events: &Rc<RefCell<Vec<String>>>) -> Box<dyn SettingsSubscriber> {
        Box::new(RecordingSubscriber {
            events: Rc::clone(events),
        })
    }

    #[test]
    fn signal_received_during_cleanup_overrides_the_session_outcome() {
        let _guard = crate::signals::test_lock();
        let mut signals = Signals::install().unwrap();
        fn inject(signals: &Signals, signal: i32) {
            let byte = signal as u8;
            // SAFETY: direct write to this test's live pipe write end; no
            // handler or async-signal context is involved.
            assert_eq!(
                unsafe { libc::write(signals.write_fd(), (&byte as *const u8).cast(), 1) },
                1
            );
        }
        inject(&signals, libc::SIGTERM);
        assert_eq!(
            resolve_outcome_after_cleanup(SessionOutcome::Restart("internal"), &mut signals)
                .unwrap(),
            SessionOutcome::Exit,
            "SIGTERM during cleanup must exit immediately"
        );
        signals.clear_pending();
        inject(&signals, libc::SIGUSR2);
        assert_eq!(
            resolve_outcome_after_cleanup(SessionOutcome::Restart("internal"), &mut signals)
                .unwrap(),
            SessionOutcome::Reexec,
            "SIGUSR2 during cleanup must re-exec immediately"
        );
        signals.clear_pending();
        assert_eq!(
            resolve_outcome_after_cleanup(SessionOutcome::Restart("internal"), &mut signals)
                .unwrap(),
            SessionOutcome::Restart("internal"),
            "no new signal keeps the internal restart reason"
        );
    }

    #[test]
    fn default_font_applies_only_to_widgets_without_an_explicit_font() {
        let mut config = Config::default_tint2();
        config.finalize(1280, 800);
        config.task.has_font = false;
        config.taskbar.name.has_font = false;
        config.clock.time1_has_font = false;
        config.clock.time2_has_font = true;
        config.clock.time2_font = Some("Explicit 9".to_owned());
        if config.buttons.is_empty() {
            config.buttons.push(Default::default());
        }
        config.buttons[0].has_font = true;
        config.buttons[0].font = Some("Button 8".to_owned());
        if config.execps.is_empty() {
            config.execps.push(Default::default());
        }
        if let Some(execp) = config.execps.first_mut() {
            execp.has_font = true;
            execp.font = Some("Execp 8".to_owned());
        }

        apply_default_font(&mut config, "Xsettings 11");

        assert_eq!(config.task.font.as_deref(), Some("Xsettings 11"));
        assert_eq!(config.taskbar.name.font.as_deref(), Some("Xsettings 11"));
        assert_eq!(config.clock.time1_font.as_deref(), Some("Xsettings 11"));
        assert_eq!(config.clock.time2_font.as_deref(), Some("Explicit 9"));
        assert_eq!(config.buttons[0].font.as_deref(), Some("Button 8"));
        if let Some(execp) = config.execps.first() {
            assert_eq!(execp.font.as_deref(), Some("Execp 8"));
        }
    }

    #[test]
    fn startup_settings_are_desired_but_not_dispatched_without_subscribers() {
        let mut state = SettingsState::new(Some("hicolor"));
        let startup = XSettingsChange {
            icon_theme: Some("Adwaita".to_owned()),
            font: Some("Sans 12".to_owned()),
        };
        let dispatched = state.apply_changes(&startup, false);
        assert!(
            !dispatched.icon_theme && !dispatched.font,
            "no subscriber received anything"
        );
        assert_eq!(state.loaded_icon_theme.as_deref(), Some("hicolor"));
        assert_eq!(state.desired_icon_theme.as_deref(), Some("Adwaita"));
        assert_eq!(state.dispatched_icon_theme, None);
        assert_eq!(state.desired_font.as_deref(), Some("Sans 12"));
        assert_eq!(state.dispatched_font, None);

        let failed = SettingsState::new(None);
        assert_eq!(
            failed.loaded_icon_theme, None,
            "a failed startup theme load must stay unloaded"
        );
    }

    #[test]
    fn two_subscribers_get_startup_replay_and_later_changes() {
        let mut state = SettingsState::new(Some("hicolor"));
        let startup = XSettingsChange {
            icon_theme: Some("Adwaita".to_owned()),
            font: Some("Sans 12".to_owned()),
        };
        assert!(!state.apply_changes(&startup, false).font);

        let first_events = Rc::new(RefCell::new(Vec::new()));
        let second_events = Rc::new(RefCell::new(Vec::new()));
        let first = state.register_subscriber(recording_subscriber(&first_events));
        let second = state.register_subscriber(recording_subscriber(&second_events));
        assert!(first.icon_theme && first.font);
        assert!(
            second.icon_theme && second.font,
            "the second subscriber must replay the retained desired values"
        );
        for events in [&first_events, &second_events] {
            assert_eq!(
                *events.borrow(),
                ["icon:Adwaita".to_owned(), "font:Sans 12".to_owned()]
            );
        }
        assert_eq!(state.desired_icon_theme.as_deref(), Some("Adwaita"));
        assert_eq!(state.desired_font.as_deref(), Some("Sans 12"));

        // Duplicate raw updates do not dispatch again.
        let duplicate = state.apply_changes(&startup, false);
        assert!(!duplicate.icon_theme && !duplicate.font);

        // A later change reaches both subscribers.
        let later = XSettingsChange {
            icon_theme: Some("Adwaita-Dark".to_owned()),
            font: Some("Sans 14".to_owned()),
        };
        let dispatched = state.apply_changes(&later, false);
        assert!(dispatched.icon_theme && dispatched.font);
        for events in [&first_events, &second_events] {
            assert_eq!(
                *events.borrow(),
                [
                    "icon:Adwaita".to_owned(),
                    "font:Sans 12".to_owned(),
                    "icon:Adwaita-Dark".to_owned(),
                    "font:Sans 14".to_owned()
                ]
            );
        }

        // Override suppresses the theme callback for every subscriber.
        let overridden = XSettingsChange {
            icon_theme: Some("Other".to_owned()),
            font: Some("Sans 16".to_owned()),
        };
        let dispatched = state.apply_changes(&overridden, true);
        assert!(!dispatched.icon_theme);
        assert!(dispatched.font);
        for events in [&first_events, &second_events] {
            assert_eq!(
                *events.borrow(),
                [
                    "icon:Adwaita".to_owned(),
                    "font:Sans 12".to_owned(),
                    "icon:Adwaita-Dark".to_owned(),
                    "font:Sans 14".to_owned(),
                    "font:Sans 16".to_owned()
                ]
            );
        }
        assert_eq!(state.loaded_icon_theme.as_deref(), Some("hicolor"));
        assert_eq!(state.desired_icon_theme.as_deref(), Some("Adwaita-Dark"));
        assert_eq!(state.dispatched_icon_theme.as_deref(), Some("Adwaita-Dark"));
    }

    #[test]
    fn startup_theme_equal_to_loaded_is_not_replayed() {
        let mut state = SettingsState::new(Some("Adwaita"));
        let startup = XSettingsChange {
            icon_theme: Some("Adwaita".to_owned()),
            font: Some("Sans 12".to_owned()),
        };
        assert!(!state.apply_changes(&startup, false).font);

        let events = Rc::new(RefCell::new(Vec::new()));
        let replayed = state.register_subscriber(recording_subscriber(&events));
        assert!(!replayed.icon_theme, "the startup theme is already loaded");
        assert!(replayed.font);
        assert_eq!(*events.borrow(), ["font:Sans 12".to_owned()]);
        assert_eq!(state.desired_icon_theme.as_deref(), Some("Adwaita"));
        assert_eq!(state.dispatched_icon_theme, None);

        // A real theme change after registration is still dispatched.
        let dispatched = state.apply_changes(
            &XSettingsChange {
                icon_theme: Some("Adwaita-Dark".to_owned()),
                font: None,
            },
            false,
        );
        assert!(dispatched.icon_theme);
        assert_eq!(
            *events.borrow(),
            ["font:Sans 12".to_owned(), "icon:Adwaita-Dark".to_owned()]
        );
    }

    #[test]
    fn settings_override_suppresses_only_icon_theme_application() {
        let mut state = SettingsState::new(Some("hicolor"));
        let events = Rc::new(RefCell::new(Vec::new()));
        state.register_subscriber(recording_subscriber(&events));

        let dispatched = state.apply_changes(
            &XSettingsChange {
                icon_theme: Some("Adwaita".to_owned()),
                font: Some("Sans 12".to_owned()),
            },
            true,
        );
        assert!(!dispatched.icon_theme, "launcher_icon_theme_override wins");
        assert!(dispatched.font, "the font is never overridden");
        assert_eq!(state.loaded_icon_theme.as_deref(), Some("hicolor"));
        assert_eq!(state.desired_icon_theme, None);
        assert_eq!(state.dispatched_icon_theme, None);
        assert_eq!(state.desired_font.as_deref(), Some("Sans 12"));
        assert_eq!(*events.borrow(), ["font:Sans 12".to_owned()]);

        let dispatched = state.apply_changes(
            &XSettingsChange {
                icon_theme: Some("Other".to_owned()),
                font: None,
            },
            true,
        );
        assert!(!dispatched.icon_theme);
        assert_eq!(state.desired_icon_theme, None);
        assert_eq!(state.dispatched_icon_theme, None);
        assert_eq!(events.borrow().len(), 1);

        // The override must not suppress a normal theme change later.
        let dispatched = state.apply_changes(
            &XSettingsChange {
                icon_theme: Some("Adwaita".to_owned()),
                font: None,
            },
            false,
        );
        assert!(dispatched.icon_theme);
        assert_eq!(state.dispatched_icon_theme.as_deref(), Some("Adwaita"));
    }

    #[test]
    fn override_without_a_configured_theme_follows_xsettings() {
        let mut config = Config::default_tint2();
        config.launcher.icon_theme_override = true;
        let mut state = SettingsState::new(Some("hicolor"));
        let events = Rc::new(RefCell::new(Vec::new()));
        state.register_subscriber(recording_subscriber(&events));

        let dispatched = state.apply_changes(
            &XSettingsChange {
                icon_theme: Some("Adwaita".to_owned()),
                font: None,
            },
            icon_theme_override_active(&config),
        );
        assert!(dispatched.icon_theme);
        assert_eq!(*events.borrow(), ["icon:Adwaita".to_owned()]);
    }

    #[test]
    fn empty_xsettings_theme_is_hicolor_and_not_reloaded() {
        let mut state = SettingsState::new(Some("hicolor"));
        let pending = Rc::new(RefCell::new(None));
        state.register_subscriber(Box::new(ThemeSubscriber {
            pending: Rc::clone(&pending),
        }));
        let dispatched = state.apply_changes(
            &XSettingsChange {
                icon_theme: Some(String::new()),
                font: None,
            },
            false,
        );
        assert!(!dispatched.icon_theme, "hicolor is already loaded");
        assert_eq!(state.desired_icon_theme.as_deref(), Some("hicolor"));
        assert_eq!(state.seen_icon_theme.as_deref(), Some("hicolor"));
        assert_eq!(pending.borrow().as_deref(), None);
    }

    #[test]
    fn effective_theme_follows_c_override_precedence() {
        let mut config = Config::default_tint2();
        assert_eq!(effective_icon_theme(&config, None), "hicolor");
        assert_eq!(effective_icon_theme(&config, Some("Adwaita")), "Adwaita");

        config.launcher.icon_theme = Some("Configured".to_owned());
        assert_eq!(
            effective_icon_theme(&config, Some("Adwaita")),
            "Adwaita",
            "without an override XSETTINGS wins over the configured theme"
        );
        assert_eq!(
            effective_icon_theme(&config, None),
            "Configured",
            "the configured theme is the fallback"
        );

        config.launcher.icon_theme_override = true;
        assert_eq!(
            effective_icon_theme(&config, Some("Adwaita")),
            "Configured",
            "launcher_icon_theme_override prefers the configured theme"
        );
        config.launcher.icon_theme = None;
        assert_eq!(effective_icon_theme(&config, Some("Adwaita")), "Adwaita");
        assert_eq!(effective_icon_theme(&config, None), "hicolor");
        assert_eq!(
            effective_icon_theme(&config, Some("")),
            "hicolor",
            "an empty XSETTINGS theme means hicolor"
        );
        assert_eq!(normalized_theme_name(""), "hicolor");
        assert_eq!(normalized_theme_name("Adwaita"), "Adwaita");

        config.launcher.icon_theme = Some(String::new());
        config.launcher.icon_theme_override = false;
        assert_eq!(
            effective_icon_theme(&config, None),
            "hicolor",
            "an empty configured theme means hicolor"
        );
        config.launcher.icon_theme_override = true;
        assert_eq!(
            effective_icon_theme(&config, Some("Adwaita")),
            "hicolor",
            "an empty configured theme selected by the override means hicolor"
        );
    }

    #[test]
    fn override_is_active_only_with_a_configured_theme() {
        let mut config = Config::default_tint2();
        assert!(!icon_theme_override_active(&config));

        config.launcher.icon_theme_override = true;
        assert!(
            !icon_theme_override_active(&config),
            "override without a configured theme still follows XSETTINGS"
        );

        config.launcher.icon_theme = Some(String::new());
        assert!(
            icon_theme_override_active(&config),
            "Some(\"\") is still a configured theme for the override gate"
        );

        config.launcher.icon_theme_override = false;
        assert!(!icon_theme_override_active(&config));
    }

    #[test]
    fn theme_subscriber_queues_the_dispatched_theme() {
        let mut state = SettingsState::new(Some("hicolor"));
        let pending = Rc::new(RefCell::new(None));
        state.register_subscriber(Box::new(ThemeSubscriber {
            pending: Rc::clone(&pending),
        }));
        let dispatched = state.apply_changes(
            &XSettingsChange {
                icon_theme: Some("Adwaita".to_owned()),
                font: None,
            },
            false,
        );
        assert!(dispatched.icon_theme);
        assert_eq!(pending.borrow().as_deref(), Some("Adwaita"));

        *pending.borrow_mut() = None;
        let dispatched = state.apply_changes(
            &XSettingsChange {
                icon_theme: Some("Other".to_owned()),
                font: None,
            },
            true,
        );
        assert!(!dispatched.icon_theme);
        assert_eq!(pending.borrow().as_deref(), None);
    }

    #[test]
    fn motion_with_a_held_button_keeps_the_pressed_state() {
        assert_eq!(motion_mouse_state(KeyButMask::default()), MouseState::Over);
        for button in [
            KeyButMask::BUTTON1,
            KeyButMask::BUTTON2,
            KeyButMask::BUTTON3,
            KeyButMask::BUTTON4,
            KeyButMask::BUTTON5,
        ] {
            assert_eq!(motion_mouse_state(button), MouseState::Down);
        }
        assert_eq!(
            motion_mouse_state(KeyButMask::BUTTON1 | KeyButMask::SHIFT),
            MouseState::Down
        );
    }

    fn x11_test_display() -> Option<String> {
        let display = std::env::var("TINT2_TEST_DISPLAY").ok()?;
        if display.is_empty() || tint2_x11::is_live_display(&display) {
            eprintln!("skipping app X11 test: refusing display {display:?}");
            return None;
        }
        Some(display)
    }

    struct ActionTestPanel {
        x11: Rc<X11>,
        config: Config,
        panel: PanelRuntime,
        runtime: TaskbarRuntime,
        _lock: std::sync::MutexGuard<'static, ()>,
    }

    impl Drop for ActionTestPanel {
        fn drop(&mut self) {
            self.panel.close();
        }
    }

    impl ActionTestPanel {
        fn target_xy(&self, window: u32) -> Option<(i32, i32)> {
            let state = self.panel.taskbars.as_ref()?;
            let (_, area_id) = state.task_areas.iter().find(|(id, _)| {
                state
                    .tasks
                    .get(id)
                    .is_some_and(|info| info.window == window)
            })?;
            let area = self.panel.area.get(*area_id)?;
            Some((area.x + area.width / 2, area.y + area.height / 2))
        }

        fn taskbar_xy(&self, desktop: usize) -> Option<(i32, i32)> {
            let state = self.panel.taskbars.as_ref()?;
            let taskbar = state.taskbars.get(desktop)?;
            let area = self.panel.area.get(taskbar.area)?;
            Some((area.x + area.width / 2, area.y + area.height / 2))
        }

        fn queue(&self) -> Vec<u32> {
            self.runtime
                .taskbar(0, 0)
                .iter()
                .filter_map(|id| self.runtime.model.tasks.get(*id).map(|task| task.win))
                .collect()
        }
    }

    static APP_X_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

    fn action_test_panel(
        sort: tint2_config::TaskbarSort,
        mode: tint2_config::TaskbarMode,
        desktops: usize,
        hide_different_desktop: bool,
    ) -> Option<ActionTestPanel> {
        let display = x11_test_display()?;
        let lock = APP_X_TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let x11 = Rc::new(
            X11::connect_to_display(&display)
                .unwrap_or_else(|error| panic!("cannot connect to {display}: {error}")),
        );
        let mut config = Config::default_tint2();
        config.panel.items = "T".to_owned();
        config.panel.items_set = true;
        config.panel.width = 800;
        config.panel.height = 40;
        config.panel.fractional_width = false;
        config.panel.fractional_height = false;
        config.taskbar.mode = mode;
        config.taskbar.sort = sort;
        config.taskbar.hide_different_desktop = hide_different_desktop;
        config.finalize(1280, 800);

        let monitors = vec![Monitor::new(0, 0, 1280, 800, true)];
        let mut panel = PanelRuntime::build(&x11, &config, 0, &monitors, desktops, None, true)
            .expect("panel build");
        let desktops = Desktops {
            count: desktops,
            current: 0,
            names: (0..desktops).map(|index| (index + 1).to_string()).collect(),
            viewports: None,
        };
        let model = TaskModel::new(desktops, monitors, vec![0], vec![panel.window.window], 32);
        let mut runtime = TaskbarRuntime::new(model);
        let windows = [(0xabc1, "Mike"), (0xabc2, "Alpha"), (0xabc3, "Zulu")];
        let mut active = None;
        for (window, title) in windows {
            let id = runtime.model.tasks.len();
            runtime.model.tasks.push(crate::task_model::Task {
                win: window,
                title: title.to_owned(),
                application: "test".to_owned(),
                desktop: 0,
                taskbar_desktop: 0,
                monitor: 0,
                window_monitor: 0,
                panel_override: None,
                state: tint2_config::TaskState::Normal,
                urgent_tick: 0,
                last_activation: None,
                icon: None,
                icon_sizes: Vec::new(),
                mean_color: tint2_config::Color::TRANSPARENT,
                cached_rect: tint2_core::geometry::Rect::default(),
                thumbnail: None,
            });
            runtime.model.by_window.entry(window).or_default().push(id);
            if title == "Alpha" {
                active = Some(id);
            }
        }
        runtime.regroup();
        runtime.model.active = active;
        if let Some(id) = active {
            runtime.model.tasks[id].state = tint2_config::TaskState::Active;
        }
        apply_taskbar_panels(
            &x11,
            &config,
            std::slice::from_mut(&mut panel),
            &mut runtime,
        )
        .expect("apply taskbars");
        Some(ActionTestPanel {
            x11,
            config,
            panel,
            runtime,
            _lock: lock,
        })
    }

    struct TwoPanelTest {
        x11: Rc<X11>,
        config: Config,
        panels: Vec<PanelRuntime>,
        runtime: TaskbarRuntime,
        _lock: std::sync::MutexGuard<'static, ()>,
    }

    impl Drop for TwoPanelTest {
        fn drop(&mut self) {
            for panel in &mut self.panels {
                panel.close();
            }
        }
    }

    impl TwoPanelTest {
        fn taskbar_xy(&self, panel: usize, desktop: usize) -> Option<(i32, i32)> {
            let state = self.panels.get(panel)?.taskbars.as_ref()?;
            let taskbar = state.taskbars.get(desktop)?;
            let area = self.panels[panel].area.get(taskbar.area)?;
            Some((area.x + area.width / 2, area.y + area.height / 2))
        }

        fn ui_windows(&self, panel: usize, desktop: usize) -> Vec<u32> {
            let Some(state) = self
                .panels
                .get(panel)
                .and_then(|panel| panel.taskbars.as_ref())
            else {
                return Vec::new();
            };
            let Some(taskbar) = state.taskbars.get(desktop) else {
                return Vec::new();
            };
            taskbar
                .tasks
                .iter()
                .filter_map(|id| state.tasks.get(id).map(|info| info.window))
                .collect()
        }

        fn ui_visible(&self, panel: usize, window: u32) -> Option<bool> {
            let state = self.panels.get(panel)?.taskbars.as_ref()?;
            let id = state
                .tasks
                .iter()
                .find(|(_, info)| info.window == window)
                .map(|(id, _)| *id)?;
            state.visible.get(&id).copied()
        }
    }

    fn two_panel_test(panel_monitors: Vec<usize>) -> Option<TwoPanelTest> {
        two_panel_test_with(panel_monitors, false, false)
    }

    fn two_panel_test_with(
        panel_monitors: Vec<usize>,
        autohide: bool,
        bottom_layer: bool,
    ) -> Option<TwoPanelTest> {
        let display = x11_test_display()?;
        let lock = APP_X_TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let x11 = Rc::new(
            X11::connect_to_display(&display)
                .unwrap_or_else(|error| panic!("cannot connect to {display}: {error}")),
        );
        let monitor_count = panel_monitors.iter().copied().max().unwrap_or(0) + 1;
        let monitors: Vec<Monitor> = (0..monitor_count)
            .map(|index| Monitor::new((index * 1280) as i32, 0, 1280, 800, index == 0))
            .collect();
        let mut config = Config::default_tint2();
        config.panel.items = "T".to_owned();
        config.panel.items_set = true;
        config.panel.width = 500;
        config.panel.height = 40;
        config.panel.fractional_width = false;
        config.panel.fractional_height = false;
        config.taskbar.mode = tint2_config::TaskbarMode::SingleDesktop;
        config.taskbar.sort = tint2_config::TaskbarSort::NoSort;
        config.panel.autohide = autohide;
        if bottom_layer {
            config.panel.layer = tint2_config::Layer::Bottom;
        }
        config.finalize((monitor_count * 1280) as i32, 800);

        let mut panels = Vec::with_capacity(panel_monitors.len());
        for &monitor in &panel_monitors {
            panels.push(
                PanelRuntime::build(&x11, &config, monitor, &monitors, 1, None, true)
                    .expect("panel build"),
            );
        }
        let panel_windows = panels.iter().map(|panel| panel.window.window).collect();
        let desktops = Desktops {
            count: 1,
            current: 0,
            names: vec!["1".to_owned()],
            viewports: None,
        };
        let model = TaskModel::new(desktops, monitors, panel_monitors, panel_windows, 32);
        let mut runtime = TaskbarRuntime::new(model);
        let id = runtime.model.tasks.len();
        runtime.model.tasks.push(crate::task_model::Task {
            win: 0xabc1,
            title: "CrossPanel".to_owned(),
            application: "test".to_owned(),
            desktop: 0,
            taskbar_desktop: 0,
            monitor: 0,
            window_monitor: 0,
            panel_override: None,
            state: tint2_config::TaskState::Normal,
            urgent_tick: 0,
            last_activation: None,
            icon: None,
            icon_sizes: Vec::new(),
            mean_color: tint2_config::Color::TRANSPARENT,
            cached_rect: tint2_core::geometry::Rect::default(),
            thumbnail: None,
        });
        runtime.model.by_window.entry(0xabc1).or_default().push(id);
        runtime.regroup();
        apply_taskbar_panels(&x11, &config, &mut panels, &mut runtime).expect("apply taskbars");
        Some(TwoPanelTest {
            x11,
            config,
            panels,
            runtime,
            _lock: lock,
        })
    }

    #[test]
    fn active_thumbnail_timers_are_armed_for_each_panel_scale() {
        let Some(display) = x11_test_display() else {
            return;
        };
        let lock = APP_X_TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let x11 = Rc::new(
            X11::connect_to_display(&display)
                .unwrap_or_else(|error| panic!("cannot connect to {display}: {error}")),
        );
        let mut config = Config::default_tint2();
        config.panel.items = "T".to_owned();
        config.panel.items_set = true;
        config.panel.width = 500;
        config.panel.height = 40;
        config.panel.fractional_width = false;
        config.panel.fractional_height = false;
        config.ui_scale_dpi_ref = 96.0;
        config.task.thumbnail = true;
        config.task.thumbnail_width = 210;
        config.finalize(2560, 800);
        let monitors = vec![
            Monitor::new(0, 0, 1280, 800, true),
            Monitor {
                dpi: 192,
                ..Monitor::new(1280, 0, 1280, 800, false)
            },
        ];
        let mut panels = vec![
            PanelRuntime::build(&x11, &config, 0, &monitors, 1, None, true).expect("panel 0"),
            PanelRuntime::build(&x11, &config, 1, &monitors, 1, None, true).expect("panel 1"),
        ];
        let model = TaskModel::new(
            Desktops {
                count: 1,
                current: 0,
                names: vec!["1".to_owned()],
                viewports: None,
            },
            monitors,
            vec![0, 1],
            panels.iter().map(|panel| panel.window.window).collect(),
            32,
        );
        let mut runtime = TaskbarRuntime::new(model);
        for (index, (window, monitor)) in [(0xabc1, 0), (0xabc2, 1)].into_iter().enumerate() {
            let id = runtime.model.tasks.len();
            runtime.model.tasks.push(crate::task_model::Task {
                win: window,
                title: format!("Active {index}"),
                application: "test".to_owned(),
                desktop: 0,
                taskbar_desktop: 0,
                monitor,
                window_monitor: monitor,
                panel_override: None,
                state: tint2_config::TaskState::Active,
                urgent_tick: 0,
                last_activation: None,
                icon: None,
                icon_sizes: Vec::new(),
                mean_color: tint2_config::Color::TRANSPARENT,
                cached_rect: tint2_core::geometry::Rect::default(),
                thumbnail: None,
            });
            runtime.model.by_window.entry(window).or_default().push(id);
        }
        runtime.regroup();
        apply_taskbar_panels(&x11, &config, &mut panels, &mut runtime).expect("taskbars");
        let mut thumbnails = ThumbnailRuntime::new();
        schedule_active_thumbnails(&mut thumbnails, &config, &panels, Instant::now());
        let armed = thumbnails.active_schedule();
        assert!(
            armed.contains(&(0xabc1, 210)) && armed.contains(&(0xabc2, 420)),
            "both panel scales must arm their own active capture: {armed:?}"
        );
        drop(lock);
        for panel in &mut panels {
            panel.close();
        }
    }

    #[test]
    fn mapped_task_tooltip_refreshes_a_changed_title() {
        let Some(mut h) = action_test_panel(
            tint2_config::TaskbarSort::NoSort,
            tint2_config::TaskbarMode::SingleDesktop,
            1,
            false,
        ) else {
            return;
        };
        h.config.task.tooltip = true;
        let state = h.panel.taskbars.as_ref().expect("taskbars");
        let area_id = state
            .views
            .iter()
            .find(|(_, view)| view.window == 0xabc1)
            .map(|(id, _)| *id)
            .expect("task view");
        let area = &h.panel.area[area_id];
        let root_x = h.panel.placement.x + area.x + area.width / 2;
        let root_y = h.panel.placement.y + area.y + area.height / 2;
        let now = Instant::now();
        let mut tooltip = TooltipRuntime::new();
        let mut thumbnails = ThumbnailRuntime::new();
        tooltip.trigger_show(
            0,
            area_id,
            crate::runtime::tooltip::TooltipContent::Text("stale".to_owned()),
            root_x,
            root_y,
            now,
            0,
        );
        tooltip
            .process_due(
                &h.x11,
                &h.config,
                std::slice::from_ref(&h.panel),
                &[],
                &mut thumbnails,
                now,
            )
            .expect("show task tooltip");
        assert_eq!(
            tooltip.content().map(|content| content.text()),
            Some("Mike")
        );
        let before_width = tooltip.geometry().expect("tooltip geometry").width;
        h.panel
            .taskbars
            .as_mut()
            .expect("taskbars")
            .views
            .get_mut(&area_id)
            .expect("task view")
            .title = "Renamed while mapped".to_owned();
        tooltip
            .refresh_for_content_change(
                &h.x11,
                &h.config,
                std::slice::from_ref(&h.panel),
                &[],
                &mut thumbnails,
                now,
            )
            .expect("refresh mapped task tooltip");
        assert_eq!(
            tooltip.content().map(|content| content.text()),
            Some("Renamed while mapped")
        );
        assert!(tooltip.is_mapped());
        assert!(
            tooltip.geometry().expect("tooltip geometry").width > before_width,
            "text-only task tooltip must redraw after its title changed"
        );
        assert!(
            tooltip
                .hide_if_task_not_live(&h.x11, &[])
                .expect("hide destroyed task")
        );
        assert!(!tooltip.is_mapped(), "a destroyed task hides its tooltip");
        tooltip.close();
    }

    #[test]
    fn only_an_active_change_arms_the_thumbnail_recapture() {
        let content = crate::runtime::taskbar::TaskbarChange {
            content: true,
            ..crate::runtime::taskbar::TaskbarChange::default()
        };
        let active = crate::runtime::taskbar::TaskbarChange {
            active: true,
            ..crate::runtime::taskbar::TaskbarChange::default()
        };
        assert!(!should_schedule_active_thumbnails(content));
        assert!(should_schedule_active_thumbnails(active));
    }

    #[test]
    fn compositor_snapshot_prevents_mixed_panel_depths() {
        use x11rb::protocol::xproto::{CreateWindowAux, WindowClass};

        let Some(display) = x11_test_display() else {
            return;
        };
        let _lock = APP_X_TEST_LOCK
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let x11 = Rc::new(
            X11::connect_to_display(&display)
                .unwrap_or_else(|error| panic!("cannot connect to {display}: {error}")),
        );
        if x11.compositor_owner().is_some() {
            eprintln!("skipping mixed-depth test: the lab already has a compositor");
            return;
        }

        // Snapshot the (absent) compositor before building any panel.
        let mut screen = ScreenRuntime::new(&x11, false);
        assert!(screen.compositor().is_none());
        assert_eq!(
            screen.timeout_ms(Instant::now()),
            0,
            "compositor detection must be armed when no owner exists"
        );
        let real_transparency = screen.real_transparency(&x11, false);
        assert!(
            !real_transparency,
            "the pre-build snapshot had no compositor"
        );

        // A compositor appears between the snapshot and the panel builds.
        let compositor = x11.conn.generate_id().expect("compositor id");
        x11.conn
            .create_window(
                x11rb::COPY_DEPTH_FROM_PARENT,
                compositor,
                x11.root,
                0,
                0,
                1,
                1,
                0,
                WindowClass::INPUT_OUTPUT,
                x11rb::COPY_FROM_PARENT,
                &CreateWindowAux::new(),
            )
            .expect("create compositor window")
            .check()
            .expect("create compositor window");
        x11.conn
            .set_selection_owner(compositor, x11.atoms.net_wm_cm_s0, x11rb::CURRENT_TIME)
            .expect("own compositor selection")
            .check()
            .expect("own compositor selection");
        x11.flush().expect("flush compositor");
        assert_eq!(
            screen.tick(&x11, Instant::now()),
            Some(crate::runtime::screen::RestartReason::CompositorDetected),
            "the detection timer must find a compositor that appeared after the snapshot"
        );

        let mut config = Config::default_tint2();
        config.panel.items = "T".to_owned();
        config.panel.items_set = true;
        config.panel.width = 500;
        config.panel.height = 40;
        config.panel.fractional_width = false;
        config.panel.fractional_height = false;
        config.finalize(2560, 800);
        let monitors = vec![
            Monitor::new(0, 0, 1280, 800, true),
            Monitor::new(1280, 0, 1280, 800, false),
        ];
        // The app uses ScreenRuntime's pre-build decision for every panel.
        let mut panels = Vec::new();
        for monitor in [0, 1] {
            panels.push(
                PanelRuntime::build_with_real_transparency(
                    &x11,
                    &config,
                    monitor,
                    &monitors,
                    1,
                    None,
                    false,
                    real_transparency,
                )
                .expect("panel build"),
            );
        }
        for panel in &panels {
            assert!(!panel.real_transparency);
            let geometry = x11
                .conn
                .get_geometry(panel.window.window)
                .expect("geometry")
                .reply()
                .expect("geometry reply");
            assert_eq!(
                geometry.depth, x11.screen_depth,
                "panel built with a mixed compositor depth"
            );
        }
        for panel in &mut panels {
            panel.close();
        }
        let _ =
            x11.conn
                .set_selection_owner(x11rb::NONE, x11.atoms.net_wm_cm_s0, x11rb::CURRENT_TIME);
        let _ = x11.conn.destroy_window(compositor);
        let _ = x11.flush();
    }

    #[test]
    fn xdnd_leave_hides_every_autohide_panel_shown_for_the_drag() {
        let Some(mut h) = two_panel_test_with(vec![0, 1], true, false) else {
            return;
        };
        let mut autohide = AutohideRuntime::new(h.panels.len());
        let now = Instant::now();
        for (index, panel) in h.panels.iter_mut().enumerate() {
            panel.set_hidden(&h.x11, true).expect("hide autohide panel");
            assert!(panel.is_hidden());
            // A pending hide must be canceled by the DND show.
            autohide.trigger(index, AutohideAction::Hide, false, 5000, now);
        }
        let window0 = h.panels[0].window.window;
        let window1 = h.panels[1].window.window;
        for window in [window0, window1] {
            let event = x11rb::protocol::xproto::ClientMessageEvent::new(
                32,
                window,
                h.x11.atoms.xdnd_position,
                [0, 0, 0, 0, 0],
            );
            let discard = handle_autohide_event(
                &h.x11,
                &h.config,
                &mut h.panels,
                &mut autohide,
                &Event::ClientMessage(event),
            )
            .expect("XdndPosition");
            assert!(!discard, "XDND Position must not be discarded");
        }
        assert!(!h.panels[0].is_hidden(), "first panel shown for DND");
        assert!(!h.panels[1].is_hidden(), "second panel shown for DND");
        assert!(autohide.is_shown_for_dnd(0) && autohide.is_shown_for_dnd(1));
        assert_eq!(
            autohide.take_expired(now + std::time::Duration::from_secs(10)),
            [],
            "show_panel must cancel the pending hide timer"
        );

        let leave = x11rb::protocol::xproto::ClientMessageEvent::new(
            32,
            window0,
            h.x11.atoms.xdnd_leave,
            [0, 0, 0, 0, 0],
        );
        let discard = handle_autohide_event(
            &h.x11,
            &h.config,
            &mut h.panels,
            &mut autohide,
            &Event::ClientMessage(leave),
        )
        .expect("XdndLeave");
        assert!(!discard);
        assert!(
            h.panels[0].is_hidden() && h.panels[1].is_hidden(),
            "XdndLeave must hide every panel shown for the drag"
        );
        assert!(autohide.take_shown_for_dnd().is_empty());
    }

    #[test]
    fn urgent_hidden_panel_uses_the_full_autohide_show() {
        let Some(mut h) = two_panel_test_with(vec![0], true, true) else {
            return;
        };
        let panel_window = h.panels[0].window.window;
        h.panels[0]
            .set_hidden(&h.x11, true)
            .expect("hide autohide panel");
        let mut autohide = AutohideRuntime::new(1);
        let now = Instant::now();
        autohide.trigger(0, AutohideAction::Hide, false, 5000, now);
        assert!(
            h.runtime.add_urgent(0xabc1),
            "urgent window was not tracked"
        );

        show_urgent_panel(&h.x11, &mut h.panels, &mut h.runtime, &mut autohide)
            .expect("show urgent panel");

        assert!(!h.panels[0].is_hidden(), "urgent panel stayed hidden");
        h.x11.sync().expect("sync");
        std::thread::sleep(std::time::Duration::from_millis(20));
        h.x11.sync().expect("sync2");
        let geometry = h
            .x11
            .conn
            .get_geometry(panel_window)
            .expect("geometry")
            .reply()
            .expect("geometry reply");
        assert_eq!(
            (geometry.width, geometry.height),
            (500, 40),
            "hidden={} placement={}x{} hidden_placement={}x{} urgent_show={:?}",
            h.panels[0].is_hidden(),
            h.panels[0].placement.width,
            h.panels[0].placement.height,
            h.panels[0].placement.hidden_width,
            h.panels[0].placement.hidden_height,
            h.runtime.take_urgent_show(),
        );
        let state = h
            .x11
            .get_property_u32(
                panel_window,
                h.x11.atoms.net_wm_state,
                x11rb::protocol::xproto::AtomEnum::ATOM.into(),
            )
            .expect("_NET_WM_STATE");
        assert!(
            state.contains(&h.x11.atoms.net_wm_state_above),
            "urgent show must raise the panel to the TOP layer, state={state:?}"
        );
        assert_eq!(
            autohide.take_expired(now + std::time::Duration::from_secs(10)),
            [],
            "urgent show must cancel the pending autohide timer"
        );
    }

    #[test]
    fn hidden_strip_discards_button_and_property_events() {
        use x11rb::protocol::xproto::{
            ButtonPressEvent, KeyButMask, Property, PropertyNotifyEvent,
        };

        let Some(mut h) = two_panel_test_with(vec![0], true, false) else {
            return;
        };
        let window = h.panels[0].window.window;
        h.panels[0]
            .set_hidden(&h.x11, true)
            .expect("hide autohide panel");
        let mut autohide = AutohideRuntime::new(1);
        let press = Event::ButtonPress(ButtonPressEvent {
            response_type: x11rb::protocol::xproto::BUTTON_PRESS_EVENT,
            detail: 1,
            sequence: 0,
            time: 0,
            root: h.x11.root,
            event: window,
            child: 0,
            root_x: 1,
            root_y: 1,
            event_x: 1,
            event_y: 1,
            state: KeyButMask::default(),
            same_screen: true,
        });
        assert!(
            handle_autohide_event(&h.x11, &h.config, &mut h.panels, &mut autohide, &press)
                .expect("button press"),
            "ButtonPress on a hidden panel must be discarded"
        );
        let property = Event::PropertyNotify(PropertyNotifyEvent {
            response_type: x11rb::protocol::xproto::PROPERTY_NOTIFY_EVENT,
            sequence: 0,
            window,
            atom: h.x11.atoms.wm_name,
            time: 0,
            state: Property::NEW_VALUE,
        });
        assert!(
            handle_autohide_event(&h.x11, &h.config, &mut h.panels, &mut autohide, &property,)
                .expect("property notify"),
            "PropertyNotify on a hidden panel must be discarded"
        );
        assert!(h.panels[0].is_hidden());

        // XDND Position is the one event family that must pass and show.
        let position = Event::ClientMessage(x11rb::protocol::xproto::ClientMessageEvent::new(
            32,
            window,
            h.x11.atoms.xdnd_position,
            [0, 0, 0, 0, 0],
        ));
        assert!(
            !handle_autohide_event(&h.x11, &h.config, &mut h.panels, &mut autohide, &position,)
                .expect("xdnd position")
        );
        assert!(!h.panels[0].is_hidden());
    }

    #[test]
    fn apply_taskbars_publishes_title_sorted_visible_order() {
        let Some(h) = action_test_panel(
            tint2_config::TaskbarSort::Title,
            tint2_config::TaskbarMode::SingleDesktop,
            1,
            false,
        ) else {
            return;
        };
        // Title order is Alpha, Mike, Zulu. Model order is Mike, Alpha, Zulu;
        // without apply_taskbar_panels publishing the widget order this would
        // return Zulu instead of Mike.
        assert_eq!(
            h.runtime.neighbor_task(0, 0, None, true),
            Some(0xabc1),
            "app-level apply must publish the sorted visible order"
        );
    }

    #[test]
    fn sort_mode_drag_resorts_without_swapping_or_suppressing_release() {
        let Some(mut h) = action_test_panel(
            tint2_config::TaskbarSort::Title,
            tint2_config::TaskbarMode::SingleDesktop,
            1,
            false,
        ) else {
            return;
        };
        let (x, y) = h.target_xy(0xabc3).expect("Zulu task area");
        let mut drag = DragSession::default();
        assert!(drag.begin(&h.runtime, 0xabc1, 0, 0));
        let before = h.queue();
        handle_task_drag(
            &h.x11,
            &h.config,
            std::slice::from_mut(&mut h.panel),
            &mut h.runtime,
            &mut drag,
            0,
            x,
            y,
        )
        .expect("sort-mode drag");
        assert!(!drag.dragged, "sort branch must not set task_dragged");
        assert_eq!(h.queue(), before, "sort branch must not manually swap");
    }

    #[test]
    fn cross_panel_drag_same_monitor_moves_and_stays_visible_app_level() {
        let Some(mut h) = two_panel_test(vec![0, 0]) else {
            return;
        };
        let (x, y) = h.taskbar_xy(1, 0).expect("target taskbar area");
        let mut drag = DragSession::default();
        assert!(drag.begin(&h.runtime, 0xabc1, 0, 0));
        handle_task_drag(
            &h.x11,
            &h.config,
            &mut h.panels,
            &mut h.runtime,
            &mut drag,
            1,
            x,
            y,
        )
        .expect("same-monitor cross-panel drag");
        assert!(drag.dragged);
        let task = h.runtime.model.get_task(0xabc1).expect("moved task");
        assert_eq!(task.monitor, 1);
        assert_eq!(task.window_monitor, 0);
        assert_eq!(task.panel_override, Some(1));
        assert_eq!(h.ui_windows(1, 0), vec![0xabc1]);
        assert_eq!(h.ui_visible(1, 0xabc1), Some(true));
    }

    #[test]
    fn cross_panel_drag_different_monitor_is_rejected_without_disappearing_app_level() {
        let Some(mut h) = two_panel_test(vec![0, 1]) else {
            return;
        };
        let (x, y) = h.taskbar_xy(1, 0).expect("target taskbar area");
        let mut drag = DragSession::default();
        assert!(drag.begin(&h.runtime, 0xabc1, 0, 0));
        handle_task_drag(
            &h.x11,
            &h.config,
            &mut h.panels,
            &mut h.runtime,
            &mut drag,
            1,
            x,
            y,
        )
        .expect("mismatched-monitor drag");
        assert!(!drag.dragged, "mismatched monitor must not move");
        assert!(
            drag.cancelled,
            "rejected cross-panel drags suppress the release action"
        );
        let task = h.runtime.model.get_task(0xabc1).expect("source task");
        assert_eq!(task.monitor, 0);
        assert_eq!(task.window_monitor, 0);
        assert_eq!(task.panel_override, None);
        assert_eq!(h.ui_windows(0, 0), vec![0xabc1]);
        assert_eq!(h.ui_visible(0, 0xabc1), Some(true));
        assert!(h.ui_windows(1, 0).is_empty());
    }

    #[test]
    fn hide_different_desktop_drag_switches_the_current_desktop() {
        let Some(mut h) = action_test_panel(
            tint2_config::TaskbarSort::NoSort,
            tint2_config::TaskbarMode::MultiDesktop,
            2,
            true,
        ) else {
            return;
        };
        let (x, y) = h.taskbar_xy(1).expect("desktop 1 taskbar area");
        let mut drag = DragSession::default();
        assert!(drag.begin(&h.runtime, 0xabc1, 0, 0));
        handle_task_drag(
            &h.x11,
            &h.config,
            std::slice::from_mut(&mut h.panel),
            &mut h.runtime,
            &mut drag,
            0,
            x,
            y,
        )
        .expect("cross-desktop drag");
        assert!(drag.dragged);
        let task = h.runtime.model.get_task(0xabc1).expect("moved task");
        assert_eq!(task.taskbar_desktop, 1);
        assert_eq!(task.desktop, 1);

        h.x11.sync().expect("sync desktop switch");
        let mut switched = false;
        for _ in 0..100 {
            let current = h
                .x11
                .get_property_u32(
                    h.x11.root,
                    h.x11.atoms.net_current_desktop,
                    x11rb::protocol::xproto::AtomEnum::CARDINAL.into(),
                )
                .unwrap_or_default();
            if current.first() == Some(&1) {
                switched = true;
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(10));
        }
        let _ = change_desktop(&h.x11, 0);
        let _ = h.x11.sync();
        assert!(
            switched,
            "taskbar_hide_different_desktop must switch after the drop"
        );
    }
}
