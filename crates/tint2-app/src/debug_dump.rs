//! Hidden acceptance dumps and the `--dump-image-data` developer utility.
//!
//! These CLI flags are additions: they never change a normal run. Geometry is
//! printed on stderr in C `area_dump_geometry` format; the other dumps write
//! plain records on stdout so scripts can consume them without stripping the
//! `tint2: ` prefix.

use std::io::{BufWriter, Write};
use std::path::Path;
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Instant;

use tint2_config::{Config, write_config};
use tint2_core::log::{
    DEBUG_FPS, DEBUG_FRAMES, DEBUG_GEOMETRY, DEBUG_GRADIENTS, DEBUG_ICONS, DEBUG_TIMERS,
};
use tint2_core::tint2_log;
use tint2_render::IconImage;
use tint2_ui::area::{AreaId, AreaTree};
use tint2_ui::layout::{LayoutCtx, WidgetCtx, compute_desired_size};
use tint2_ui::panel::PanelRuntime;
use tint2_x11::X11;

use crate::args::{Args, DumpKind};
use crate::runtime::execp::ExecpRuntime;
use crate::runtime::thumbnail::ThumbnailRuntime;
use crate::runtime::tooltip::{TooltipProvider, TooltipProviderContext, TooltipRuntime};
use crate::task_model::TaskModel;

pub type DumpResult = Result<(), Box<dyn std::error::Error>>;

/// Dispatches one hidden dump mode.
pub fn run(args: &Args, kind: DumpKind) -> DumpResult {
    match kind {
        DumpKind::Config => dump_config(args),
        DumpKind::Monitors => dump_monitors(),
        DumpKind::Geometry | DumpKind::Tasks | DumpKind::Tooltip => {
            crate::app::run_dump(args, kind)
        }
    }
}

/// `--dump-config`: canonical Task 10 writer output without touching X11.
pub fn dump_config(args: &Args) -> DumpResult {
    let (config, _) = crate::app::read_config(args)?;
    print!("{}", write_config(&config));
    Ok(())
}

/// `--dump-monitors`: the same monitor list and fallbacks the panel uses.
pub fn dump_monitors() -> DumpResult {
    let x11 = X11::connect()?;
    let monitors = crate::app::read_monitors(&x11);
    for (index, monitor) in monitors.iter().enumerate() {
        println!(
            "monitor {} x={} y={} w={} h={} dpi={} primary={} names={}",
            index,
            monitor.x,
            monitor.y,
            monitor.width,
            monitor.height,
            monitor.dpi,
            u8::from(monitor.primary),
            monitor.names.join(","),
        );
    }
    Ok(())
}

/// C `area_dump_geometry` over every panel, including the `desired size`.
///
/// Called directly by `--dump-geometry` and also when `DEBUG_GEOMETRY` is set,
/// so the environment switch produces the same C-like tree it does in C.
pub fn dump_geometry(config: &Config, panels: &[PanelRuntime]) {
    for (index, panel) in panels.iter().enumerate() {
        for line in panel_geometry_lines(config, panel, index) {
            eprintln!("{line}");
        }
    }
}

/// C `area_dump_geometry` lines for one panel, using its real panel index.
///
/// `after_render` passes the index of the panel in the application's panel
/// vector; C names areas `Panel <i>` where `i` is that index, even when the
/// panel renders on a non-zero monitor.
pub fn panel_geometry_lines(
    config: &Config,
    panel: &PanelRuntime,
    panel_index: usize,
) -> Vec<String> {
    let widgets = WidgetCtx {
        scale: panel.scale,
        panel_width: panel.area[panel.panel_area].width,
        panel_height: panel.area[panel.panel_area].height,
        panel_shrink: config.panel.shrink,
        buttons: &config.buttons,
        separators: &config.separators,
        metrics: &panel.metrics,
    };
    let ctx = LayoutCtx::with_widgets(panel.horizontal, &config.backgrounds, &widgets)
        .with_clock(panel.clock.as_ref())
        .with_execps(&panel.execps)
        .with_battery(panel.battery.as_ref())
        .with_launcher(panel.launcher.as_ref())
        .with_taskbars(panel.taskbars.as_ref())
        .with_systray(panel.systray.as_ref())
        .with_panel_padding_y(config.panel.padding_y);
    let mut lines = Vec::new();
    // C names the root after the panel index (`Panel %d`), not the absolute
    // monitor number the area name currently carries.
    dump_area(
        config,
        panel,
        &panel.area,
        panel.panel_area,
        0,
        &ctx,
        Some(&format!("Panel {panel_index}")),
        &mut lines,
    );
    lines
}

/// True when `DEBUG_GEOMETRY` should also emit the C tree.
pub fn geometry_enabled() -> bool {
    DEBUG_GEOMETRY.load(Ordering::Relaxed)
}

pub fn gradients_enabled() -> bool {
    DEBUG_GRADIENTS.load(Ordering::Relaxed)
}

pub fn icons_enabled() -> bool {
    DEBUG_ICONS.load(Ordering::Relaxed)
}

pub fn timers_enabled() -> bool {
    DEBUG_TIMERS.load(Ordering::Relaxed)
}

pub fn frames_enabled() -> bool {
    DEBUG_FRAMES.load(Ordering::Relaxed)
}

pub fn fps_enabled() -> bool {
    DEBUG_FPS.load(Ordering::Relaxed)
}

static NEXT_FRAME: AtomicU32 = AtomicU32::new(0);

/// C's static `frame` counter: shared by every panel in one render pass.
pub fn current_frame() -> u32 {
    NEXT_FRAME.load(Ordering::Relaxed)
}

/// Advances the frame counter once after a complete render pass.
pub fn advance_frame() {
    NEXT_FRAME.fetch_add(1, Ordering::Relaxed);
}

/// C panel.c `render_panel` diagnostics: area tree and debug frame capture.
///
/// `rendered` is false when `PanelRuntime::render` returned early because the
/// panel was clean; C only dumps the area tree for a real paint. `frame` is
/// `Some` only for event-loop render passes, so `-s` and other one-shot modes
/// never write frame PNGs. Every panel in a pass receives the same frame
/// number; [`advance_frame`] runs once after the pass.
pub fn after_render(
    x11: &X11,
    config: &Config,
    panel: &PanelRuntime,
    panel_index: usize,
    rendered: bool,
    frame: Option<u32>,
) {
    if rendered && geometry_enabled() {
        for line in panel_geometry_lines(config, panel, panel_index) {
            eprintln!("{line}");
        }
    }
    if rendered && let Some(frame) = frame {
        let name = format!(
            "tint2-{}-panel-{}-frame-{}.png",
            std::process::id(),
            panel_index,
            frame
        );
        if let Err(error) = crate::snapshot::save(x11, panel, Path::new(&name)) {
            tint2_log!("debug frames: could not save {name}: {error}");
        }
    }
}

/// C `instantiate_area_gradients` diagnostic, once per area at panel build.
pub fn log_gradients(panels: &[PanelRuntime]) {
    if !gradients_enabled() {
        return;
    }
    for panel in panels {
        for id in 0..panel.area.len() {
            tint2_log!("Initializing gradients for area {}", panel.area[id].name);
        }
    }
}

const TIMER_NAMES: [&str; 7] = [
    "clock",
    "autohide",
    "execp",
    "battery",
    "urgency",
    "thumbnail",
    "screen",
];

/// C `init_timer` / `change_timer` diagnostics for the runtime timers.
pub fn log_timer_setup(
    config: &Config,
    panels: &[PanelRuntime],
    has_battery: bool,
    has_execp: bool,
) {
    if !timers_enabled() {
        return;
    }
    let active = [
        panels.iter().any(|panel| panel.clock.is_some()),
        config.panel.autohide,
        has_execp,
        has_battery,
        config.panel.items.contains('T'),
        config.task.thumbnail,
        true,
    ];
    for (name, active) in TIMER_NAMES.iter().zip(active) {
        timer_init(name);
        timer_change(name, active);
    }
}

pub fn log_timer_shutdown() {
    if !timers_enabled() {
        return;
    }
    for name in TIMER_NAMES {
        timer_change(name, false);
    }
}

pub fn timer_init(name: &str) {
    if timers_enabled() {
        tint2_log!("timers: init: {name}");
    }
}

pub fn timer_change(name: &str, enabled: bool) {
    if timers_enabled() {
        tint2_log!(
            "timers: change: {name}: {}",
            if enabled { "on" } else { "off" }
        );
    }
}

pub fn timer_fire(name: &str) {
    if timers_enabled() {
        tint2_log!("timers: fire: {name}");
    }
}

/// `DEBUG_FPS` one-second frame statistics.
pub struct FpsCounter {
    window_started: Instant,
    paints_in_window: u32,
    total_paints: u64,
    /// Recent once-per-second FPS samples for low/median/high.
    samples: Vec<f64>,
}

const FPS_SAMPLE_WINDOW: usize = 60;

impl Default for FpsCounter {
    fn default() -> Self {
        Self::new()
    }
}

impl FpsCounter {
    pub fn new() -> Self {
        Self {
            window_started: Instant::now(),
            paints_in_window: 0,
            total_paints: 0,
            samples: Vec::new(),
        }
    }

    /// Records one actually painted render pass and returns its stats line.
    ///
    /// The frame number is the cumulative painted-pass count. FPS samples use
    /// a real one-second window; low/median/high are computed over the recent
    /// sample window. No fabricated processing/render/flush percentages.
    pub fn painted(&mut self, now: Instant) -> Option<String> {
        self.paints_in_window += 1;
        self.total_paints += 1;
        let elapsed = now.saturating_duration_since(self.window_started);
        let mut current_fps = self.samples.last().copied().unwrap_or(0.0);
        if elapsed.as_millis() >= 1_000 {
            let fps = f64::from(self.paints_in_window) / elapsed.as_secs_f64();
            self.samples.push(fps);
            if self.samples.len() > FPS_SAMPLE_WINDOW {
                self.samples.remove(0);
            }
            current_fps = fps;
            self.window_started = now;
            self.paints_in_window = 0;
        }
        let mut sorted = self.samples.clone();
        sorted.sort_by(f64::total_cmp);
        let low = sorted.first().copied().unwrap_or(current_fps);
        let high = sorted.last().copied().unwrap_or(current_fps);
        let median = sorted.get(sorted.len() / 2).copied().unwrap_or(current_fps);
        Some(format!(
            "frame {}: fps = {current_fps:.0} (low {low:.0}, med {median:.0}, high {high:.0}, samples {})",
            self.total_paints,
            sorted.len(),
        ))
    }
}

#[allow(clippy::too_many_arguments)]
fn dump_area(
    config: &Config,
    panel: &PanelRuntime,
    tree: &AreaTree,
    id: AreaId,
    indent: usize,
    ctx: &LayoutCtx<'_>,
    label: Option<&str>,
    lines: &mut Vec<String>,
) {
    let area = &tree[id];
    let name = label.unwrap_or(&area.name);
    lines.push(format!("tint2: {:indent$}{name}:", ""));
    let indent = indent + 2;
    if !area.on_screen {
        lines.push(format!("tint2: {:indent$}hidden", ""));
        return;
    }
    lines.push(format!(
        "tint2: {:indent$}Box: x = {}, y = {}, w = {}, h = {}, desired size = {}",
        "",
        area.x,
        area.y,
        area.width,
        area.height,
        compute_desired_size(tree, id, ctx),
    ));
    let borders = ctx.border_widths(area);
    lines.push(format!(
        "tint2: {:indent$}Border: left = {}, right = {}, top = {}, bottom = {}",
        "", borders.left, borders.right, borders.top, borders.bottom,
    ));
    lines.push(format!(
        "tint2: {:indent$}Padding: left = right = {}, top = bottom = {}, spacing = {}",
        "", area.padding_xlr, area.padding_y, area.padding_x,
    ));
    dump_widget(config, panel, id, indent, lines);
    if !area.children.is_empty() {
        lines.push(format!("tint2: {:indent$}Children:", ""));
        for child in tree.children(id) {
            dump_area(config, panel, tree, child, indent + 2, ctx, None, lines);
        }
    }
}

/// C `Area::_dump_geometry` equivalents, printed under the area at the same
/// indent as the Box/Border/Padding lines.
fn dump_widget(
    config: &Config,
    panel: &PanelRuntime,
    id: AreaId,
    indent: usize,
    lines: &mut Vec<String>,
) {
    use tint2_ui::kind::AreaKind;

    macro_rules! push_line {
        ($($arg:tt)*) => {
            lines.push(format!($($arg)*))
        };
    }

    match panel.area[id].kind {
        AreaKind::Button { index } => {
            let layout = panel
                .objects
                .button_layouts
                .get(index)
                .copied()
                .unwrap_or_default();
            if let Some(image) = panel.icons.get(index).and_then(Option::as_ref) {
                push_line!(
                    "tint2: {:indent$}Icon: x = {}, y = {}, w = {}, h = {}",
                    "",
                    layout.icon_x,
                    layout.icon_y,
                    image.width,
                    image.height,
                );
            }
            let text = config
                .buttons
                .get(index)
                .and_then(|button| button.text.as_deref())
                .unwrap_or("");
            let align = if config
                .buttons
                .get(index)
                .is_some_and(|button| button.centered)
            {
                "center"
            } else {
                "left"
            };
            push_line!(
                "tint2: {:indent$}Text: x = {}, y = {}, w = {}, align = {align}, text = {text}",
                "",
                layout.text_x,
                layout.text_y,
                layout.text_w,
            );
        }
        AreaKind::Clock => {
            let Some(clock) = panel.clock.as_ref().filter(|clock| clock.area_id == id) else {
                return;
            };
            push_line!(
                "tint2: {:indent$}Text 1: y = {}, text = {}",
                "",
                clock.time1_posy,
                clock.buf_time,
            );
            if clock.has_line2() {
                push_line!(
                    "tint2: {:indent$}Text 2: y = {}, text = {}",
                    "",
                    clock.time2_posy,
                    clock.buf_date,
                );
            }
        }
        AreaKind::Battery => {
            let Some(battery) = panel
                .battery
                .as_ref()
                .filter(|battery| battery.area_id == id)
            else {
                return;
            };
            push_line!(
                "tint2: {:indent$}Text 1: y = {}, text = {}",
                "",
                battery.bat1_posy,
                battery.buf_bat_line1,
            );
            push_line!(
                "tint2: {:indent$}Text 2: y = {}, text = {}",
                "",
                battery.bat2_posy,
                battery.buf_bat_line2,
            );
        }
        AreaKind::Task { .. } => {
            let Some(taskbars) = panel.taskbars.as_ref() else {
                return;
            };
            let Some(view) = taskbars.views.get(&id) else {
                return;
            };
            let align = if taskbars.task_centered {
                "center"
            } else {
                "left"
            };
            push_line!(
                "tint2: {:indent$}Text: x = {}, y = {}, w = {}, h = {}, align = {align}, text = {}",
                "",
                view.text_x,
                view.text_y,
                view.text_width,
                view.text_height,
                view.title,
            );
            push_line!(
                "tint2: {:indent$}Icon: x = {}, y = {}, w = h = {}",
                "",
                view.icon_x,
                view.icon_y,
                taskbars.task_icon_size,
            );
        }
        AreaKind::LauncherIcon { index } => {
            let Some(launcher) = panel.launcher.as_ref() else {
                return;
            };
            let Some(icon) = launcher.icons.get(index) else {
                return;
            };
            push_line!(
                "tint2: {:indent$}Icon: w = h = {}, name = {}",
                "",
                launcher.icon_size,
                icon.icon_name,
            );
        }
        AreaKind::Systray => {
            let Some(systray) = panel
                .systray
                .as_ref()
                .filter(|systray| systray.area_id == id)
            else {
                return;
            };
            push_line!("tint2: {:indent$}Icons:", "");
            for index in 0..systray.positioned_icon_count() {
                let Some(icon) = systray.icon(index) else {
                    continue;
                };
                let name = systray.icon_name(index).unwrap_or_default();
                push_line!(
                    "tint2: {:indent$}  Icon: x = {}, y = {}, w = {}, h = {}, name = {name}",
                    "",
                    icon.x,
                    icon.y,
                    icon.width,
                    icon.height,
                );
            }
        }
        AreaKind::Execp { index } => {
            let Some(execp) = panel.execps.get(index) else {
                return;
            };
            if execp.has_icon
                && let Some(icon) = execp.icon.as_ref()
            {
                push_line!(
                    "tint2: {:indent$}Icon: x = {}, y = {}, w = {}, h = {}",
                    "",
                    execp.layout.icon_x,
                    execp.layout.icon_y,
                    icon.width,
                    icon.height,
                );
            }
            let align = if execp.centered { "center" } else { "left" };
            push_line!(
                "tint2: {:indent$}Text: x = {}, y = {}, w = {}, h = {}, align = {align}, text = {}",
                "",
                execp.layout.text_x,
                execp.layout.text_y,
                execp.layout.text_w,
                execp.layout.text_h,
                execp.text,
            );
        }
        _ => {}
    }
}

/// `--dump-tasks`: one tab-separated record per task instance.
///
/// Columns: window, title, application, desktop, monitor, state, x,y,w,h. Tabs
/// and newlines in titles are replaced with spaces, like `DEBUG_TASKS`.
pub fn dump_tasks(model: &TaskModel) {
    for task in &model.tasks {
        println!(
            "0x{:x}\t{}\t{}\t{}\t{}\t{:?}\t{},{},{},{}",
            task.win,
            sanitize(&task.title),
            sanitize(&task.application),
            task.desktop,
            task.monitor,
            task.state,
            task.cached_rect.x,
            task.cached_rect.y,
            task.cached_rect.width,
            task.cached_rect.height,
        );
    }
}

fn sanitize(value: &str) -> String {
    value.replace(['\t', '\n', '\r'], " ")
}

/// `--dump-tooltip`: synthesize the first provider tooltip, show it through
/// the real tooltip state machine, print the mapped text/window geometry, then
/// hide and destroy it.
pub fn dump_tooltip_live(
    x11: &std::rc::Rc<X11>,
    config: &Config,
    panels: &[PanelRuntime],
    execps: &[ExecpRuntime],
) -> DumpResult {
    let now = Instant::now();
    for (panel_index, panel) in panels.iter().enumerate() {
        let provider = TooltipProviderContext::for_panel(config, panel, execps, now);
        for id in 0..panel.area.len() {
            let area = &panel.area[id];
            if !area.on_screen {
                continue;
            }
            let Some(content) = provider.tooltip(id, area) else {
                continue;
            };
            if content.is_empty() {
                continue;
            }
            let mut tooltip = TooltipRuntime::new();
            let mut thumbnails = ThumbnailRuntime::new();
            let root_x = panel
                .placement
                .x
                .saturating_add(area.x)
                .saturating_add(area.width / 2);
            let root_y = panel
                .placement
                .y
                .saturating_add(area.y)
                .saturating_add(area.height / 2);
            tooltip.trigger_show(panel_index, id, content, root_x, root_y, now, 0);
            tooltip.process_due(x11, config, panels, execps, &mut thumbnails, now)?;
            if tooltip.is_mapped()
                && let (Some(text), Some(geometry)) = (tooltip.text(), tooltip.geometry())
            {
                println!(
                    "tooltip text={text:?} window=0x{:x} x={} y={} w={} h={}",
                    tooltip.window_id().unwrap_or(0),
                    geometry.x,
                    geometry.y,
                    geometry.width,
                    geometry.height,
                );
                tooltip.hide_now(x11)?;
                tooltip.close();
                return Ok(());
            }
            tooltip.close();
        }
    }
    println!("tooltip: none");
    Ok(())
}

/// `--dump-image-data FILE NAME`, ported from C `util/common.c`.
///
/// The image is loaded with tint2's natural-size icon loader (PNG/JPEG/SVG/
/// XPM), then `<NAME>.h` and `<NAME>.c` are written in the C project's format.
/// Pixels are `0xAARRGGBB` decimal values, matching Imlib2 `DATA32`.
pub fn dump_image_data(file: &str, name: &str) -> DumpResult {
    if name.is_empty() || name.bytes().any(|byte| byte == 0) {
        return Err(boxed_io(
            "--dump-image-data NAME must not be empty".to_owned(),
        ));
    }
    if name.contains(['/', '\\']) || name == "." || name == ".." {
        return Err(boxed_io(
            "--dump-image-data NAME must not contain path separators".to_owned(),
        ));
    }
    let Some(image) = IconImage::load_natural(Path::new(file)) else {
        // C `dump_image_data` prints this exact line and returns; the CLI
        // handler then exits successfully.
        tint2_log!("Could not load image from file");
        return Ok(());
    };

    let guard = format!("{name}_h");
    let header = format!(
        "#ifndef {guard}\n\
         #define {guard}\n\
         \n\
         #include <Imlib2.h>\n\
         \n\
         extern int {name}_width;\n\
         extern int {name}_height;\n\
         extern DATA32 {name}_data[];\n\
         \n\
         #endif\n"
    );

    let header_path = format!("{name}.h");
    let source_path = format!("{name}.c");
    std::fs::write(&header_path, header)
        .map_err(|error| boxed_io(format!("could not write {header_path}: {error}")))?;
    if let Err(error) = write_image_source(&source_path, name, &image) {
        let _ = std::fs::remove_file(&header_path);
        let _ = std::fs::remove_file(&source_path);
        return Err(error);
    }
    Ok(())
}

/// Streams the C pixel array so a large icon never builds one huge String.
fn write_image_source(path: &str, name: &str, image: &IconImage) -> DumpResult {
    let file = std::fs::File::create(path)
        .map_err(|error| boxed_io(format!("could not write {path}: {error}")))?;
    let mut source = BufWriter::new(file);
    write!(
        source,
        "#include <{name}.h>\n\nint {name}_width = {};\nint {name}_height = {};\n\
         DATA32 {name}_data[] = {{",
        image.width, image.height
    )
    .map_err(|error| boxed_io(format!("could not write {path}: {error}")))?;
    for (index, pixel) in image.pixels.chunks_exact(4).enumerate() {
        let argb = (u32::from(pixel[3]) << 24)
            | (u32::from(pixel[0]) << 16)
            | (u32::from(pixel[1]) << 8)
            | u32::from(pixel[2]);
        if index > 0 {
            write!(source, ", {argb}")
        } else {
            write!(source, "{argb}")
        }
        .map_err(|error| boxed_io(format!("could not write {path}: {error}")))?;
    }
    source
        .write_all(b"};\n")
        .and_then(|_| source.flush())
        .map_err(|error| boxed_io(format!("could not write {path}: {error}")))?;
    Ok(())
}

fn boxed_io(message: String) -> Box<dyn std::error::Error> {
    Box::new(std::io::Error::other(message))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn fps_counter_counts_only_painted_passes_and_samples_real_intervals() {
        let start = Instant::now();
        let mut fps = FpsCounter::new();
        let first = fps
            .painted(start + Duration::from_millis(200))
            .expect("every painted pass reports its frame");
        assert!(first.starts_with("frame 1: fps = "), "got: {first}");
        assert!(!first.contains("processing"), "no fabricated percentages");

        let second = fps
            .painted(start + Duration::from_millis(600))
            .expect("frame 2");
        assert!(second.starts_with("frame 2: fps = "), "got: {second}");

        let third = fps
            .painted(start + Duration::from_millis(1_100))
            .expect("frame 3");
        assert!(third.starts_with("frame 3: fps = "), "got: {third}");
        assert!(third.contains("samples 1"), "got: {third}");

        let fourth = fps
            .painted(start + Duration::from_millis(2_100))
            .expect("frame 4");
        assert!(fourth.starts_with("frame 4: fps = "), "got: {fourth}");
        assert!(fourth.contains("samples 2"), "got: {fourth}");
    }
}
