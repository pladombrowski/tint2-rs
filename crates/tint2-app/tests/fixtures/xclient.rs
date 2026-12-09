//! Minimal EWMH fixture client for the X11-gated task tracking tests.
//!
//! The task tests need deterministic windows with exact titles, classes,
//! desktops, types and states; `xterm`/`xmessage` cannot provide those. This
//! binary creates one top-level window, publishes the requested properties,
//! maps it, prints the window id on stdout and then stays alive until killed.
//!
//! It is a Cargo bin target (`CARGO_BIN_EXE_xclient`) but lives under
//! `tests/fixtures/` so cargo does not treat it as an integration test.

use std::process::ExitCode;

use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ChangeGCAux, ClientMessageEvent, ConnectionExt as _, CreateGCAux,
    CreateWindowAux, EventMask, PropMode, Rectangle, WindowClass,
};

const DEFAULT_TITLE: &str = "xclient";
const DEFAULT_WIDTH: u16 = 200;
const DEFAULT_HEIGHT: u16 = 120;
const DEFAULT_X: i16 = 40;
const DEFAULT_Y: i16 = 40;

#[derive(Debug)]
struct Options {
    title: String,
    class: Option<String>,
    desktop: Option<u32>,
    window_type: Option<String>,
    transient_for: Option<u32>,
    geometry: (i16, i16, u16, u16),
    sticky: bool,
    skip_taskbar: bool,
    urgent: bool,
    iconified: bool,
    hidden: bool,
    icon: bool,
    icon_pixmap: bool,
    icon_pixmap_depth: Option<u8>,
    icon_mask: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            title: DEFAULT_TITLE.to_string(),
            class: None,
            desktop: None,
            window_type: None,
            transient_for: None,
            geometry: (DEFAULT_X, DEFAULT_Y, DEFAULT_WIDTH, DEFAULT_HEIGHT),
            sticky: false,
            skip_taskbar: false,
            urgent: false,
            iconified: false,
            hidden: false,
            icon: false,
            icon_pixmap: false,
            icon_pixmap_depth: None,
            icon_mask: false,
        }
    }
}

fn usage(program: &str) -> ! {
    eprintln!(
        "usage: {program} [--title TEXT] [--class CLASS] [--desktop N|all] [--sticky] \
         [--skip-taskbar] [--urgent] [--iconified] [--hidden] \
         [--type dock|desktop|toolbar|menu|splash|dialog|normal] \
         [--transient-for WINDOW] [--geometry WxH+X+Y] [--icon] [--icon-pixmap] \
         [--icon-pixmap-depth 1|24|32] [--icon-mask]"
    );
    std::process::exit(2);
}

fn parse_window(value: &str) -> u32 {
    let value = value.trim();
    if let Some(hex) = value.strip_prefix("0x") {
        u32::from_str_radix(hex, 16).expect("window id is hexadecimal")
    } else {
        value.parse().expect("window id is decimal")
    }
}

fn parse_geometry(value: &str) -> (i16, i16, u16, u16) {
    let (size, position) = value.split_once('+').unwrap_or((value, "0+0"));
    let (width, height) = size.split_once('x').expect("geometry size is WxH");
    let (x, y) = position.split_once('+').expect("geometry position is +X+Y");
    (
        x.parse().expect("geometry x"),
        y.parse().expect("geometry y"),
        width.parse().expect("geometry width"),
        height.parse().expect("geometry height"),
    )
}

fn parse_options() -> Options {
    let mut options = Options::default();
    let mut args = std::env::args();
    let program = args.next().unwrap_or_else(|| "xclient".to_string());
    while let Some(argument) = args.next() {
        match argument.as_str() {
            "--title" => options.title = args.next().unwrap_or_else(|| usage(&program)),
            "--class" => options.class = Some(args.next().unwrap_or_else(|| usage(&program))),
            "--desktop" => {
                let value = args.next().unwrap_or_else(|| usage(&program));
                options.desktop = Some(if value == "all" {
                    u32::MAX
                } else {
                    value.parse().expect("desktop is a number or 'all'")
                });
            }
            "--type" => options.window_type = Some(args.next().unwrap_or_else(|| usage(&program))),
            "--transient-for" => {
                let value = args.next().unwrap_or_else(|| usage(&program));
                options.transient_for = Some(parse_window(&value));
            }
            "--geometry" => {
                let value = args.next().unwrap_or_else(|| usage(&program));
                options.geometry = parse_geometry(&value);
            }
            "--sticky" => options.sticky = true,
            "--skip-taskbar" => options.skip_taskbar = true,
            "--urgent" => options.urgent = true,
            "--iconified" => options.iconified = true,
            "--hidden" => options.hidden = true,
            "--icon" => options.icon = true,
            "--icon-pixmap" => options.icon_pixmap = true,
            "--icon-pixmap-depth" => {
                let value = args.next().unwrap_or_else(|| usage(&program));
                options.icon_pixmap_depth = Some(value.parse().expect("icon pixmap depth"));
                options.icon_pixmap = true;
            }
            "--icon-mask" => {
                options.icon_mask = true;
                options.icon_pixmap = true;
            }
            "-h" | "--help" => usage(&program),
            other => {
                eprintln!("xclient: unknown argument: {other}");
                usage(&program);
            }
        }
    }
    options
}

fn intern<C: Connection>(conn: &C, name: &str) -> Atom {
    conn.intern_atom(false, name.as_bytes())
        .expect("send InternAtom")
        .reply()
        .expect("InternAtom reply")
        .atom
}

fn set_u32<C: Connection>(
    conn: &C,
    window: u32,
    property: Atom,
    ty: Atom,
    values: &[u32],
) -> Result<(), Box<dyn std::error::Error>> {
    let mut bytes = Vec::with_capacity(values.len() * 4);
    for value in values {
        bytes.extend_from_slice(&value.to_ne_bytes());
    }
    conn.change_property(
        PropMode::REPLACE,
        window,
        property,
        ty,
        32,
        u32::try_from(values.len())?,
        &bytes,
    )?;
    Ok(())
}

fn set_bytes<C: Connection>(
    conn: &C,
    window: u32,
    property: Atom,
    ty: Atom,
    values: &[u8],
) -> Result<(), Box<dyn std::error::Error>> {
    conn.change_property(
        PropMode::REPLACE,
        window,
        property,
        ty,
        8,
        u32::try_from(values.len())?,
        values,
    )?;
    Ok(())
}

/// Deterministic `_NET_WM_ICON`: 16x16 red, 32x32 green and 48x48 blue.
fn icon_data() -> Vec<u32> {
    let mut data = Vec::new();
    for (size, pixel) in [
        (16u32, 0xffff_0000u32),
        (32, 0xff00_ff00),
        (48, 0xff00_00ff),
    ] {
        data.push(size);
        data.push(size);
        data.extend(std::iter::repeat_n(pixel, (size * size) as usize));
    }
    data
}

fn create_icon_pixmap<C: Connection>(conn: &C, root: u32, depth: u8) -> u32 {
    let pixmap = conn.generate_id().expect("generate pixmap id");
    conn.create_pixmap(depth, pixmap, root, 8, 8)
        .expect("create icon pixmap");
    let gc = conn.generate_id().expect("generate gc id");
    if depth == 1 {
        // Start from a fully zeroed bitmap (create_pixmap contents are
        // undefined) and then set only the leftmost pixel of the top row.
        // X ZPixmap depth-1 rows put that pixel in bit 0 of the first byte.
        conn.create_gc(gc, pixmap, &CreateGCAux::new().foreground(0))
            .expect("create icon gc");
        conn.poly_fill_rectangle(
            pixmap,
            gc,
            &[Rectangle {
                x: 0,
                y: 0,
                width: 8,
                height: 8,
            }],
        )
        .expect("clear icon bitmap");
        conn.change_gc(gc, &ChangeGCAux::new().foreground(1))
            .expect("set bitmap foreground");
        conn.poly_fill_rectangle(
            pixmap,
            gc,
            &[Rectangle {
                x: 0,
                y: 0,
                width: 1,
                height: 1,
            }],
        )
        .expect("fill icon bitmap bit");
    } else {
        // White works in any TrueColor layout; the tests only require a
        // decodable 8x8 image from WM_HINTS.
        conn.create_gc(gc, pixmap, &CreateGCAux::new().foreground(0x00ff_ffff))
            .expect("create icon gc");
        conn.poly_fill_rectangle(
            pixmap,
            gc,
            &[Rectangle {
                x: 0,
                y: 0,
                width: 8,
                height: 8,
            }],
        )
        .expect("fill icon pixmap");
    }
    conn.free_gc(gc).expect("free icon gc");
    pixmap
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let options = parse_options();
    let (conn, screen_num) = x11rb::connect(None)?;
    let screen = &conn.setup().roots[screen_num];
    let root = screen.root;

    let window = conn.generate_id()?;
    let (x, y, width, height) = options.geometry;
    let aux = CreateWindowAux::new()
        .background_pixel(screen.white_pixel)
        .event_mask(EventMask::STRUCTURE_NOTIFY | EventMask::PROPERTY_CHANGE);
    conn.create_window(
        x11rb::COPY_DEPTH_FROM_PARENT,
        window,
        root,
        x,
        y,
        width,
        height,
        0,
        WindowClass::INPUT_OUTPUT,
        x11rb::COPY_FROM_PARENT,
        &aux,
    )?;

    let utf8 = intern(&conn, "UTF8_STRING");
    let net_wm_name = intern(&conn, "_NET_WM_NAME");
    let net_wm_visible_name = intern(&conn, "_NET_WM_VISIBLE_NAME");
    let net_wm_window_type = intern(&conn, "_NET_WM_WINDOW_TYPE");
    let net_wm_state = intern(&conn, "_NET_WM_STATE");
    let net_wm_desktop = intern(&conn, "_NET_WM_DESKTOP");
    let net_wm_icon = intern(&conn, "_NET_WM_ICON");
    let net_wm_pid = intern(&conn, "_NET_WM_PID");
    let wm_protocols = intern(&conn, "WM_PROTOCOLS");
    let wm_delete = intern(&conn, "WM_DELETE_WINDOW");
    let wm_change_state = intern(&conn, "WM_CHANGE_STATE");

    if !options.title.is_empty() {
        set_bytes(
            &conn,
            window,
            AtomEnum::WM_NAME.into(),
            AtomEnum::STRING.into(),
            options.title.as_bytes(),
        )?;
        set_bytes(&conn, window, net_wm_name, utf8, options.title.as_bytes())?;
        set_bytes(
            &conn,
            window,
            net_wm_visible_name,
            utf8,
            options.title.as_bytes(),
        )?;
    }
    if let Some(class) = &options.class {
        let mut values = Vec::with_capacity(class.len() * 2 + 2);
        values.extend_from_slice(class.as_bytes());
        values.push(0);
        values.extend_from_slice(class.as_bytes());
        values.push(0);
        set_bytes(
            &conn,
            window,
            AtomEnum::WM_CLASS.into(),
            AtomEnum::STRING.into(),
            &values,
        )?;
    }
    set_u32(
        &conn,
        window,
        net_wm_pid,
        AtomEnum::CARDINAL.into(),
        &[std::process::id()],
    )?;
    // USPosition | USSize: without these Openbox's smart placement ignores
    // the create-window coordinates, and the monitor/viewport tests need an
    // exact root position.
    set_u32(
        &conn,
        window,
        AtomEnum::WM_NORMAL_HINTS.into(),
        AtomEnum::WM_SIZE_HINTS.into(),
        &[
            3,
            (x as i32) as u32,
            (y as i32) as u32,
            u32::from(width),
            u32::from(height),
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
            0,
        ],
    )?;
    set_u32(
        &conn,
        window,
        wm_protocols,
        AtomEnum::ATOM.into(),
        &[wm_delete],
    )?;

    if let Some(window_type) = &options.window_type {
        let atom = match window_type.as_str() {
            "dock" => intern(&conn, "_NET_WM_WINDOW_TYPE_DOCK"),
            "desktop" => intern(&conn, "_NET_WM_WINDOW_TYPE_DESKTOP"),
            "toolbar" => intern(&conn, "_NET_WM_WINDOW_TYPE_TOOLBAR"),
            "menu" => intern(&conn, "_NET_WM_WINDOW_TYPE_MENU"),
            "splash" => intern(&conn, "_NET_WM_WINDOW_TYPE_SPLASH"),
            "dialog" => intern(&conn, "_NET_WM_WINDOW_TYPE_DIALOG"),
            "normal" => intern(&conn, "_NET_WM_WINDOW_TYPE_NORMAL"),
            other => {
                return Err(format!("unknown window type: {other}").into());
            }
        };
        set_u32(
            &conn,
            window,
            net_wm_window_type,
            AtomEnum::ATOM.into(),
            &[atom],
        )?;
    }

    let mut states = Vec::new();
    if options.sticky {
        states.push(intern(&conn, "_NET_WM_STATE_STICKY"));
    }
    if options.skip_taskbar {
        states.push(intern(&conn, "_NET_WM_STATE_SKIP_TASKBAR"));
    }
    if options.urgent {
        states.push(intern(&conn, "_NET_WM_STATE_DEMANDS_ATTENTION"));
    }
    if options.hidden {
        states.push(intern(&conn, "_NET_WM_STATE_HIDDEN"));
    }
    if !states.is_empty() {
        set_u32(&conn, window, net_wm_state, AtomEnum::ATOM.into(), &states)?;
    }

    if let Some(desktop) = options.desktop {
        set_u32(
            &conn,
            window,
            net_wm_desktop,
            AtomEnum::CARDINAL.into(),
            &[desktop],
        )?;
    }
    if let Some(transient) = options.transient_for {
        set_u32(
            &conn,
            window,
            AtomEnum::WM_TRANSIENT_FOR.into(),
            AtomEnum::WINDOW.into(),
            &[transient],
        )?;
    }
    if options.icon {
        set_u32(
            &conn,
            window,
            net_wm_icon,
            AtomEnum::CARDINAL.into(),
            &icon_data(),
        )?;
    }
    if options.icon_pixmap {
        let depth = options.icon_pixmap_depth.unwrap_or(screen.root_depth);
        let pixmap = create_icon_pixmap(&conn, root, depth);
        // XWMHints: flags, input, initial_state, icon_pixmap, icon_window,
        // icon_x, icon_y, icon_mask, window_group. IconPixmapHint = 1 << 2,
        // IconMaskHint = 1 << 5.
        let mut hints = [1 << 2, 0, 1, pixmap, 0, 0, 0, 0, 0];
        if options.icon_mask {
            let mask = create_icon_pixmap(&conn, root, 1);
            hints[0] |= 1 << 5;
            hints[7] = mask;
        }
        set_u32(
            &conn,
            window,
            AtomEnum::WM_HINTS.into(),
            AtomEnum::WM_HINTS.into(),
            &hints,
        )?;
    }

    conn.map_window(window)?;
    conn.flush()?;

    // Openbox normalizes state/desktop while managing the new window. Let it
    // finish, then re-publish the requested values so the fixture is stable
    // by the time the window id is printed.
    std::thread::sleep(std::time::Duration::from_millis(150));
    if !states.is_empty() {
        set_u32(&conn, window, net_wm_state, AtomEnum::ATOM.into(), &states)?;
    }
    if let Some(desktop) = options.desktop
        && desktop != u32::MAX
    {
        set_u32(
            &conn,
            window,
            net_wm_desktop,
            AtomEnum::CARDINAL.into(),
            &[desktop],
        )?;
    }
    if options.sticky {
        // Openbox turns a window omnipresent on the EWMH request, and rewrites
        // _NET_WM_DESKTOP to ALL_DESKTOPS; the direct property alone is
        // normalized back to the current desktop.
        let event = ClientMessageEvent::new(32, window, net_wm_desktop, [u32::MAX, 2, 0, 0, 0]);
        conn.send_event(
            false,
            root,
            EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY,
            event,
        )?;
    }
    if options.iconified {
        let event = ClientMessageEvent::new(32, window, wm_change_state, [3, 0, 0, 0, 0]);
        conn.send_event(
            false,
            root,
            EventMask::SUBSTRUCTURE_REDIRECT | EventMask::SUBSTRUCTURE_NOTIFY,
            event,
        )?;
    }
    conn.flush()?;

    println!("{window}");
    // The fixture is also launched by shell smoke tests with stdout redirected
    // to a file; flush so the parent can read the id without a pty.
    use std::io::Write as _;
    let _ = std::io::stdout().flush();

    // Stay alive until killed or until a WM sends the ICCCM WM_DELETE_WINDOW
    // message advertised above. The close smoke test needs a client that
    // actually exits on close, like a real application.
    loop {
        match conn.wait_for_event() {
            Ok(Event::ClientMessage(event))
                if event.type_ == wm_protocols
                    && event.format == 32
                    && event.data.as_data32()[0] == wm_delete =>
            {
                return Ok(());
            }
            Ok(_) => {}
            Err(_) => return Ok(()),
        }
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(error) => {
            eprintln!("xclient: {error}");
            ExitCode::FAILURE
        }
    }
}
