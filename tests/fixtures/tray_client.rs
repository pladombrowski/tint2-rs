//! Minimal system tray dock client for the smoke tests.
//!
//! Creates one 24x24 icon window, sends `_NET_SYSTEM_TRAY_OPCODE`
//! request-dock to the current tray manager, waits for the `_XEMBED`
//! embedded-notify, maps itself and periodically repaints until SIGTERM.
//!
//! It is a Cargo bin target (`CARGO_BIN_EXE_tray_client`) but lives under
//! `tests/fixtures/` so cargo does not treat it as an integration test.

use std::process::ExitCode;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ChangeGCAux, ClientMessageEvent, ConnectionExt as _, CreateGCAux,
    CreateWindowAux, EventMask, PropMode, Rectangle, WindowClass,
};
use x11rb::xcb_ffi::XCBConnection;

static TERMINATE: AtomicBool = AtomicBool::new(false);

extern "C" fn handle_signal(_signal: libc::c_int) {
    TERMINATE.store(true, Ordering::Relaxed);
}

#[derive(Debug)]
struct Options {
    name: String,
    color: u32,
    size: u16,
    interval_ms: u64,
    damage_ms: u64,
    damage_size: u16,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            name: "tray-client".to_owned(),
            color: 0x33aa55,
            size: 24,
            interval_ms: 500,
            damage_ms: 0,
            damage_size: 4,
        }
    }
}

fn usage(program: &str) -> ! {
    eprintln!(
        "usage: {program} [--name NAME] [--color RRGGBB] [--size N] [--interval MS] \
         [--damage-ms MS] [--damage-size N]"
    );
    std::process::exit(2);
}

fn parse_color(value: &str) -> u32 {
    let value = value.strip_prefix('#').unwrap_or(value);
    u32::from_str_radix(value, 16).expect("color is RRGGBB")
}

fn parse_options() -> Options {
    let mut options = Options::default();
    let mut args = std::env::args();
    let program = args.next().unwrap_or_else(|| "tray_client".to_owned());
    while let Some(argument) = args.next() {
        match argument.as_str() {
            "--name" => options.name = args.next().unwrap_or_else(|| usage(&program)),
            "--color" => {
                let value = args.next().unwrap_or_else(|| usage(&program));
                options.color = parse_color(&value);
            }
            "--size" => {
                let value = args.next().unwrap_or_else(|| usage(&program));
                options.size = value.parse().expect("size is a number");
            }
            "--interval" => {
                let value = args.next().unwrap_or_else(|| usage(&program));
                options.interval_ms = value.parse().expect("interval is milliseconds");
            }
            "--damage-ms" => {
                let value = args.next().unwrap_or_else(|| usage(&program));
                options.damage_ms = value.parse().expect("damage interval is milliseconds");
            }
            "--damage-size" => {
                let value = args.next().unwrap_or_else(|| usage(&program));
                options.damage_size = value.parse().expect("damage size is pixels");
            }
            "-h" | "--help" => usage(&program),
            other => {
                eprintln!("tray_client: unknown argument: {other}");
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

/// Paints a mask-colored border with the requested color in the center.
///
/// Depth-24 tray icons are heuristic-masked against their corner color, so a
/// solid fill would make the whole icon transparent in composited rendering.
fn paint_icon<C: Connection>(
    conn: &C,
    icon: u32,
    gc: u32,
    size: u16,
    color: u32,
) -> Result<(), Box<dyn std::error::Error>> {
    conn.change_gc(gc, &ChangeGCAux::new().foreground(0))?;
    conn.poly_fill_rectangle(
        icon,
        gc,
        &[Rectangle {
            x: 0,
            y: 0,
            width: size,
            height: size,
        }],
    )?;
    conn.change_gc(gc, &ChangeGCAux::new().foreground(color))?;
    let inset = (size / 6).max(2);
    conn.poly_fill_rectangle(
        icon,
        gc,
        &[Rectangle {
            x: inset as i16,
            y: inset as i16,
            width: size.saturating_sub(inset * 2),
            height: size.saturating_sub(inset * 2),
        }],
    )?;
    Ok(())
}

fn damage_icon<C: Connection>(
    conn: &C,
    icon: u32,
    gc: u32,
    size: u16,
    damage_size: u16,
    color: u32,
    alternate: bool,
) -> Result<(), Box<dyn std::error::Error>> {
    let color = if alternate {
        color ^ 0x00ff_ffff
    } else {
        color
    };
    conn.change_gc(gc, &ChangeGCAux::new().foreground(color))?;
    let damage_size = damage_size.min(size).max(1);
    conn.poly_fill_rectangle(
        icon,
        gc,
        &[Rectangle {
            x: ((size - damage_size) / 2) as i16,
            y: ((size - damage_size) / 2) as i16,
            width: damage_size,
            height: damage_size,
        }],
    )?;
    Ok(())
}

fn run() -> Result<i32, Box<dyn std::error::Error>> {
    let options = parse_options();
    let (conn, screen_num) = XCBConnection::connect(None)?;
    let screen = &conn.setup().roots[screen_num];
    let root = screen.root;

    let selection = intern(&conn, &format!("_NET_SYSTEM_TRAY_S{screen_num}"));
    let opcode = intern(&conn, "_NET_SYSTEM_TRAY_OPCODE");
    let xembed = intern(&conn, "_XEMBED");
    let wm_name = intern(&conn, "WM_NAME");
    let net_wm_pid = intern(&conn, "_NET_WM_PID");

    let owner = conn.get_selection_owner(selection)?.reply()?.owner;
    if owner == 0 {
        eprintln!("tray_client: no system tray manager on screen {screen_num}");
        return Ok(2);
    }

    let icon = conn.generate_id()?;
    let aux = CreateWindowAux::new()
        .background_pixel(0)
        .event_mask(EventMask::EXPOSURE | EventMask::STRUCTURE_NOTIFY | EventMask::PROPERTY_CHANGE);
    conn.create_window(
        screen.root_depth,
        icon,
        root,
        10,
        10,
        options.size,
        options.size,
        0,
        WindowClass::INPUT_OUTPUT,
        screen.root_visual,
        &aux,
    )?;
    set_bytes(
        &conn,
        icon,
        wm_name,
        AtomEnum::STRING.into(),
        options.name.as_bytes(),
    )?;
    set_u32(
        &conn,
        icon,
        net_wm_pid,
        AtomEnum::CARDINAL.into(),
        &[std::process::id()],
    )?;
    let gc = conn.generate_id()?;
    conn.create_gc(gc, icon, &CreateGCAux::new().foreground(options.color))?;

    // SAFETY: `handle_signal` only stores into an atomic, which is
    // async-signal-safe.
    unsafe {
        libc::signal(
            libc::SIGTERM,
            handle_signal as *const () as libc::sighandler_t,
        );
        libc::signal(
            libc::SIGINT,
            handle_signal as *const () as libc::sighandler_t,
        );
    }

    let event = ClientMessageEvent::new(32, owner, opcode, [0, 0, icon, 0, 0]);
    conn.send_event(false, owner, EventMask::NO_EVENT, event)?;
    conn.flush()?;
    println!("{icon}");
    use std::io::Write as _;
    let _ = std::io::stdout().flush();

    let deadline = Instant::now() + Duration::from_secs(5);
    let mut embedded = false;
    let mut last_paint = Instant::now();
    let mut last_damage = Instant::now();
    let mut toggle = false;
    while !TERMINATE.load(Ordering::Relaxed) {
        while let Some(event) = conn.poll_for_event()? {
            match event {
                Event::ClientMessage(message)
                    if message.type_ == xembed && message.window == icon =>
                {
                    if message.data.as_data32()[1] == 0 {
                        embedded = true;
                        conn.map_window(icon)?;
                        conn.flush()?;
                    }
                }
                Event::Expose(expose) if expose.window == icon && expose.count == 0 => {
                    paint_icon(&conn, icon, gc, options.size, options.color)?;
                    conn.flush()?;
                }
                Event::DestroyNotify(destroy) if destroy.window == icon => return Ok(0),
                _ => {}
            }
        }
        if !embedded && Instant::now() > deadline {
            eprintln!("tray_client: no XEMBED embedded-notify after 5 s");
            return Ok(3);
        }
        if embedded && last_paint.elapsed() >= Duration::from_millis(options.interval_ms) {
            paint_icon(&conn, icon, gc, options.size, options.color)?;
            conn.flush()?;
            last_paint = Instant::now();
        }
        if embedded
            && options.damage_ms > 0
            && last_damage.elapsed() >= Duration::from_millis(options.damage_ms)
        {
            toggle = !toggle;
            damage_icon(
                &conn,
                icon,
                gc,
                options.size,
                options.damage_size,
                options.color,
                toggle,
            )?;
            conn.flush()?;
            last_damage = Instant::now();
        }
        std::thread::sleep(Duration::from_millis(20));
    }
    let _ = conn.destroy_window(icon);
    let _ = conn.free_gc(gc);
    let _ = conn.flush();
    Ok(0)
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => ExitCode::from(code as u8),
        Err(error) => {
            eprintln!("tray_client: {error}");
            ExitCode::FAILURE
        }
    }
}
