//! Deterministic external XDND source for the Task 30 tests and smoke script.
//!
//! It creates a window advertising `XdndAware=4`, owns `XdndSelection`, sends
//! `XdndEnter`/`XdndPosition`/`XdndDrop` with a URI list and serves the
//! conversion request. It prints the target's `XdndStatus` and `XdndFinished`
//! so the caller can assert acceptance, rejection and the copy action.
//!
//! It is a Cargo bin target (`CARGO_BIN_EXE_xdnd_source`) but lives under
//! `tests/fixtures/` so cargo does not compile it as an integration test.

use std::process::ExitCode;
use std::time::{Duration, Instant};

use x11rb::connection::Connection;
use x11rb::protocol::Event;
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ClientMessageEvent, ConnectionExt as _, CreateWindowAux, EventMask, PropMode,
    SelectionNotifyEvent, SelectionRequestEvent, Window, WindowClass,
};

const CURRENT_TIME: u32 = 0;
const DEFAULT_PAYLOAD: &str = "file:///tmp/a.txt\nfile:///tmp/b.txt\n";

#[derive(Debug, Default)]
struct Options {
    target: Option<Window>,
    root_x: i32,
    root_y: i32,
    types: Vec<String>,
    payload: String,
    timeout: Duration,
    expect_reject: bool,
    no_drop: bool,
    send_leave: bool,
    leave_delay: Duration,
    targets_first: bool,
    targets_then_silent: bool,
    drop_and_exit: bool,
    payload_size: Option<usize>,
    expect_failure: bool,
}

fn usage(program: &str) -> ! {
    eprintln!(
        "usage: {program} [--target WINDOW|auto] [--root-x N] [--root-y N] \
         [--types A,B,...] [--payload TEXT] [--timeout MS] [--expect-reject] \
         [--no-drop] [--send-leave] [--leave-delay MS] [--targets-first] \
         [--drop-and-exit] [--payload-size BYTES] [--expect-failure] \
         [--targets-then-silent]"
    );
    std::process::exit(2);
}

fn parse_window(value: &str) -> u32 {
    if let Some(hex) = value.strip_prefix("0x") {
        u32::from_str_radix(hex, 16).expect("window id is hexadecimal")
    } else {
        value.parse().expect("window id is decimal")
    }
}

fn parse_options() -> Options {
    let mut options = Options {
        types: vec!["text/uri-list".to_owned()],
        payload: DEFAULT_PAYLOAD.to_owned(),
        timeout: Duration::from_secs(5),
        leave_delay: Duration::ZERO,
        ..Options::default()
    };
    let mut args = std::env::args();
    let program = args.next().unwrap_or_else(|| "xdnd_source".to_owned());
    while let Some(argument) = args.next() {
        match argument.as_str() {
            "--target" => {
                let value = args.next().unwrap_or_else(|| usage(&program));
                if value != "auto" {
                    options.target = Some(parse_window(&value));
                }
            }
            "--root-x" => {
                options.root_x = args
                    .next()
                    .unwrap_or_else(|| usage(&program))
                    .parse()
                    .expect("root x");
            }
            "--root-y" => {
                options.root_y = args
                    .next()
                    .unwrap_or_else(|| usage(&program))
                    .parse()
                    .expect("root y");
            }
            "--types" => {
                options.types = args
                    .next()
                    .unwrap_or_else(|| usage(&program))
                    .split(',')
                    .map(str::to_owned)
                    .collect();
            }
            "--payload" => options.payload = args.next().unwrap_or_else(|| usage(&program)),
            "--timeout" => {
                let millis: u64 = args
                    .next()
                    .unwrap_or_else(|| usage(&program))
                    .parse()
                    .expect("timeout");
                options.timeout = Duration::from_millis(millis);
            }
            "--expect-reject" => options.expect_reject = true,
            "--no-drop" => options.no_drop = true,
            "--send-leave" => options.send_leave = true,
            "--targets-first" => options.targets_first = true,
            "--targets-then-silent" => options.targets_then_silent = true,
            "--drop-and-exit" => options.drop_and_exit = true,
            "--expect-failure" => options.expect_failure = true,
            "--payload-size" => {
                options.payload_size = Some(
                    args.next()
                        .unwrap_or_else(|| usage(&program))
                        .parse()
                        .expect("payload size"),
                );
            }
            "--leave-delay" => {
                let millis: u64 = args
                    .next()
                    .unwrap_or_else(|| usage(&program))
                    .parse()
                    .expect("leave delay");
                options.leave_delay = Duration::from_millis(millis);
            }
            "-h" | "--help" => usage(&program),
            other => {
                eprintln!("xdnd_source: unknown argument: {other}");
                usage(&program);
            }
        }
    }
    options
}

fn intern<C: Connection>(conn: &C, name: &str) -> Atom {
    conn.intern_atom(false, name.as_bytes())
        .expect("intern atom")
        .reply()
        .expect("intern reply")
        .atom
}

fn find_panel<C: Connection>(conn: &C, aware: Atom, root: Window) -> Option<Window> {
    let mut stack = vec![(root, 0u32)];
    let mut fallback = None;
    while let Some((parent, depth)) = stack.pop() {
        if depth > 4 {
            continue;
        }
        let Ok(tree) = conn.query_tree(parent).ok()?.reply() else {
            continue;
        };
        for window in tree.children {
            let Ok(cookie) = conn.get_property(false, window, aware, AtomEnum::ATOM, 0, 1) else {
                continue;
            };
            let Ok(property) = cookie.reply() else {
                continue;
            };
            let class = conn
                .get_property(false, window, AtomEnum::WM_CLASS, AtomEnum::STRING, 0, 256)
                .ok()
                .and_then(|cookie| cookie.reply().ok())
                .map(|reply| String::from_utf8_lossy(&reply.value).into_owned())
                .unwrap_or_default();
            if property.format == 32 && !property.value.is_empty() {
                if class.to_ascii_lowercase().contains("tint2") {
                    return Some(window);
                }
                fallback.get_or_insert(window);
            }
            stack.push((window, depth + 1));
        }
    }
    fallback
}

#[allow(clippy::too_many_arguments)]
fn serve_selection<C: Connection>(
    conn: &C,
    request: &SelectionRequestEvent,
    payload: &str,
    string: Atom,
    uri_list: Atom,
    targets: Atom,
    targets_first: &mut bool,
) {
    let property = if request.property == 0 {
        request.target
    } else {
        request.property
    };
    let forced_targets = *targets_first;
    let succeeded = if request.target == targets || forced_targets {
        *targets_first = false;
        let atoms = [string, uri_list];
        let data: Vec<u8> = atoms.iter().flat_map(|atom| atom.to_ne_bytes()).collect();
        conn.change_property(
            PropMode::REPLACE,
            request.requestor,
            property,
            AtomEnum::ATOM,
            32,
            2,
            &data,
        )
        .is_ok()
    } else if request.target == string || request.target == uri_list {
        *targets_first = false;
        conn.change_property(
            PropMode::REPLACE,
            request.requestor,
            property,
            request.target,
            8,
            payload.len() as u32,
            payload.as_bytes(),
        )
        .is_ok()
    } else {
        false
    };
    let notify = SelectionNotifyEvent {
        response_type: x11rb::protocol::xproto::SELECTION_NOTIFY_EVENT,
        sequence: 0,
        time: request.time,
        requestor: request.requestor,
        selection: request.selection,
        target: if forced_targets {
            targets
        } else {
            request.target
        },
        property: if succeeded { property } else { 0 },
    };
    let _ = conn.send_event(false, request.requestor, EventMask::NO_EVENT, notify);
    let _ = conn.flush();
}

fn send_client<C: Connection>(
    conn: &C,
    target: Window,
    atom: Atom,
    data: [u32; 5],
) -> Result<(), Box<dyn std::error::Error>> {
    let event = ClientMessageEvent::new(32, target, atom, data);
    conn.send_event(false, target, EventMask::NO_EVENT, event)?;
    conn.flush()?;
    Ok(())
}

fn run() -> Result<ExitCode, Box<dyn std::error::Error>> {
    let mut options = parse_options();
    if let Some(size) = options.payload_size {
        options.payload = "x".repeat(size);
    }
    let (conn, screen_num) = x11rb::connect(None)?;
    let root = conn.setup().roots[screen_num].root;

    let aware = intern(&conn, "XdndAware");
    let enter = intern(&conn, "XdndEnter");
    let position = intern(&conn, "XdndPosition");
    let drop = intern(&conn, "XdndDrop");
    let leave = intern(&conn, "XdndLeave");
    let status = intern(&conn, "XdndStatus");
    let finished = intern(&conn, "XdndFinished");
    let selection = intern(&conn, "XdndSelection");
    let type_list = intern(&conn, "XdndTypeList");
    let action_copy = intern(&conn, "XdndActionCopy");
    let targets = intern(&conn, "TARGETS");
    let string = intern(&conn, "STRING");
    let uri_list = intern(&conn, "text/uri-list");

    let target = match options.target.or_else(|| find_panel(&conn, aware, root)) {
        Some(target) => target,
        None => {
            eprintln!("xdnd_source: no XdndAware panel window found");
            return Ok(ExitCode::from(1));
        }
    };

    let source = conn.generate_id()?;
    // The source only needs to own the selection and receive the target's
    // answers; NoEventMask delivery is enough for all of them.
    conn.create_window(
        x11rb::COPY_DEPTH_FROM_PARENT,
        source,
        root,
        0,
        0,
        10,
        10,
        0,
        WindowClass::INPUT_OUTPUT,
        x11rb::COPY_FROM_PARENT,
        &CreateWindowAux::new().background_pixel(0),
    )?;
    conn.change_property(
        PropMode::REPLACE,
        source,
        aware,
        AtomEnum::ATOM,
        32,
        1,
        &4u32.to_ne_bytes(),
    )?;
    conn.map_window(source)?;
    conn.set_selection_owner(source, selection, CURRENT_TIME)?;
    conn.flush()?;
    println!("source 0x{source:x} target 0x{target:x}");

    let type_atoms: Vec<Atom> = options
        .types
        .iter()
        .map(|name| intern(&conn, name))
        .collect();
    let more_than_three = type_atoms.len() > 3;
    if more_than_three {
        let data: Vec<u8> = type_atoms
            .iter()
            .flat_map(|atom| atom.to_ne_bytes())
            .collect();
        conn.change_property(
            PropMode::REPLACE,
            source,
            type_list,
            AtomEnum::ATOM,
            32,
            type_atoms.len() as u32,
            &data,
        )?;
    }
    let mut inline = [0u32; 3];
    for (slot, atom) in inline.iter_mut().zip(type_atoms.iter()) {
        *slot = *atom;
    }
    send_client(
        &conn,
        target,
        enter,
        [
            source,
            (4 << 24) | u32::from(more_than_three),
            inline[0],
            inline[1],
            inline[2],
        ],
    )?;
    send_client(
        &conn,
        target,
        position,
        [
            source,
            0,
            ((options.root_x.max(0) as u32) << 16) | (options.root_y.max(0) as u32 & 0xffff),
            CURRENT_TIME,
            action_copy,
        ],
    )?;

    let deadline = Instant::now() + options.timeout;
    let mut accepted = None;
    let mut dropped = false;
    let mut finished_success = None;
    let mut finished_copy = false;
    let mut leave_sent = false;
    let mut targets_first = options.targets_first;
    while Instant::now() < deadline {
        while let Some(event) = conn.poll_for_event()? {
            match event {
                Event::SelectionRequest(request) => {
                    // After serving TARGETS once, ignore the re-requested data
                    // conversion; the panel must fail via its drop timeout.
                    if options.targets_then_silent && !targets_first && request.target != targets {
                        continue;
                    }
                    serve_selection(
                        &conn,
                        &request,
                        &options.payload,
                        string,
                        uri_list,
                        targets,
                        &mut targets_first,
                    );
                }
                Event::ClientMessage(message) if message.type_ == status => {
                    let data = message.data.as_data32();
                    accepted = Some(data[1] & 1 != 0);
                    let rect = data[3];
                    println!(
                        "xdnd_status accept={} rect={},{},{},{} action={}",
                        data[1] & 1,
                        data[2] >> 16,
                        data[2] & 0xffff,
                        rect >> 16,
                        rect & 0xffff,
                        if data[4] == action_copy {
                            "copy"
                        } else {
                            "none"
                        }
                    );
                    if options.send_leave && !leave_sent {
                        if !options.leave_delay.is_zero() {
                            std::thread::sleep(options.leave_delay);
                        }
                        send_client(&conn, target, leave, [source, 0, 0, 0, 0])?;
                        println!("xdnd_leave");
                        leave_sent = true;
                    } else if !dropped && !options.no_drop {
                        send_client(&conn, target, drop, [source, 0, CURRENT_TIME, 0, 0])?;
                        dropped = true;
                        if options.drop_and_exit {
                            // Destroy the selection owner and leave the target
                            // waiting; its selection timeout must fail closed.
                            std::thread::sleep(Duration::from_millis(50));
                            return Ok(ExitCode::SUCCESS);
                        }
                    }
                }
                Event::ClientMessage(message) if message.type_ == finished => {
                    let data = message.data.as_data32();
                    finished_success = Some(data[1] & 1 != 0);
                    finished_copy = data[2] == action_copy;
                    println!(
                        "xdnd_finished success={} action={}",
                        data[1] & 1,
                        if finished_copy { "copy" } else { "none" }
                    );
                }
                _ => {}
            }
        }
        if finished_success.is_some() || leave_sent {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }

    if leave_sent {
        return Ok(ExitCode::SUCCESS);
    }
    let accepted = accepted.unwrap_or(false);
    let success = finished_success.unwrap_or(false);
    if options.expect_failure {
        return Ok(if success {
            eprintln!("xdnd_source: expected failure, got XdndFinished success=1");
            ExitCode::from(1)
        } else {
            ExitCode::SUCCESS
        });
    }
    if options.expect_reject {
        return Ok(if !accepted && !success {
            ExitCode::SUCCESS
        } else {
            eprintln!("xdnd_source: expected rejection, got accept={accepted} success={success}");
            ExitCode::from(1)
        });
    }
    if !accepted {
        eprintln!("xdnd_source: target did not accept the drop");
        return Ok(ExitCode::from(1));
    }
    if !success || !finished_copy {
        eprintln!(
            "xdnd_source: expected a successful copy finish, got success={success} copy={finished_copy}"
        );
        return Ok(ExitCode::from(1));
    }
    Ok(ExitCode::SUCCESS)
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(error) => {
            eprintln!("xdnd_source: {error}");
            ExitCode::from(1)
        }
    }
}
