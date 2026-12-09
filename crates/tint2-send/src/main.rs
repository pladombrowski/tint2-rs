//! `tint2-send` compatibility helper.
//!
//! Port of `src/tint2-send/tint2-send.c`: walk the X window tree from the
//! root, find every window whose legacy `WM_NAME` (`XA_STRING`) is exactly
//! `tint2`, and send it a synthetic crossing event or the
//! `_TINT2_REFRESH_EXECP` client message.
//!
//! Argument validation for `refresh-execp` happens once up front (the C
//! helper validated inside the per-window callback and always exited 0);
//! the compatibility tests require a non-zero exit for the error cases.

use std::os::unix::ffi::OsStrExt;
use std::process::ExitCode;

use x11rb::connection::Connection as _;
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ClientMessageEvent, ConnectionExt as _, ENTER_NOTIFY_EVENT, EnterNotifyEvent,
    EventMask, KeyButMask, LEAVE_NOTIFY_EVENT, LeaveNotifyEvent, NotifyDetail, NotifyMode, Window,
};
use x11rb::xcb_ffi::XCBConnection;

const MAX_EXECP_NAME: usize = 20;
const TINT2_WINDOW_NAME: &[u8] = b"tint2";

enum Action {
    Show,
    Hide,
    RefreshExecp(Vec<u8>),
    Unknown(Vec<u8>),
}

fn main() -> ExitCode {
    let (conn, screen_num) = match XCBConnection::connect(None) {
        Ok(connection) => connection,
        Err(_) => {
            eprintln!("Failed to open X11 connection");
            return ExitCode::FAILURE;
        }
    };

    let mut arguments = std::env::args_os().skip(1);
    let Some(action) = arguments.next() else {
        eprintln!("Usage: tint2-send [show|hide|refresh-execp]");
        return ExitCode::FAILURE;
    };
    let action = action.as_bytes();

    // Byte-oriented, like C's strcmp: a non-UTF-8 argv value is either a
    // valid execp name or an unknown action, never a panic.
    let action = if action == b"show" {
        Action::Show
    } else if action == b"hide" {
        Action::Hide
    } else if action == b"refresh-execp" {
        let Some(name) = arguments.next() else {
            eprintln!("Error: missing execp name");
            return ExitCode::FAILURE;
        };
        let name = name.as_bytes().to_vec();
        if name.is_empty() {
            eprintln!("Error: empty execp name");
            return ExitCode::FAILURE;
        }
        if name.len() > MAX_EXECP_NAME {
            eprintln!("Error: execp name bigger than {MAX_EXECP_NAME} bytes");
            return ExitCode::FAILURE;
        }
        Action::RefreshExecp(name)
    } else {
        Action::Unknown(action.to_vec())
    };

    let root = conn.setup().roots[screen_num].root;
    let mut success = true;
    walk_windows(&conn, root, &mut |window| {
        if is_tint2_window(&conn, window) && !handle_window(&conn, window, &action) {
            success = false;
        }
    });

    if success {
        ExitCode::SUCCESS
    } else {
        ExitCode::FAILURE
    }
}

fn refresh_execp_atom(conn: &XCBConnection) -> Option<Atom> {
    conn.intern_atom(false, b"_TINT2_REFRESH_EXECP")
        .ok()?
        .reply()
        .ok()
        .map(|reply| reply.atom)
}

/// Pre-order walk: visit a node, then its children in `XQueryTree` order.
/// The explicit worklist keeps arbitrarily deep trees off the call stack.
fn walk_windows(conn: &XCBConnection, root: Window, callback: &mut dyn FnMut(Window)) {
    let mut pending = vec![root];
    while let Some(node) = pending.pop() {
        callback(node);
        let Ok(cookie) = conn.query_tree(node) else {
            continue;
        };
        let Ok(reply) = cookie.reply() else {
            continue;
        };
        pending.extend(reply.children.into_iter().rev());
    }
}

/// Exact C check: the window must still exist (`XGetWindowAttributes`) and
/// `WM_NAME` must be a `STRING` property whose raw bytes are `tint2`.
/// Mapping state, `WM_CLASS` and `_NET_WM_NAME` are deliberately ignored.
fn is_tint2_window(conn: &XCBConnection, window: Window) -> bool {
    let Ok(cookie) = conn.get_window_attributes(window) else {
        return false;
    };
    if cookie.reply().is_err() {
        return false;
    }
    let Ok(cookie) = conn.get_property(false, window, AtomEnum::WM_NAME, AtomEnum::STRING, 0, 1024)
    else {
        return false;
    };
    let Ok(reply) = cookie.reply() else {
        return false;
    };
    reply.type_ == u32::from(AtomEnum::STRING) && reply.value.as_slice() == TINT2_WINDOW_NAME
}

fn handle_window(conn: &XCBConnection, window: Window, action: &Action) -> bool {
    match action {
        Action::Show => {
            eprintln!("Showing tint2 window: {window:x}");
            send_crossing(conn, window, true);
            true
        }
        Action::Hide => {
            eprintln!("Hiding tint2 window: {window:x}");
            send_crossing(conn, window, false);
            true
        }
        Action::RefreshExecp(name) => {
            eprintln!(
                "Refreshing execp '{}' for window: {window:x}",
                String::from_utf8_lossy(name)
            );
            // C interns the atom inside the per-window callback, so an
            // invalid or non-matching invocation never probes the atom.
            let Some(atom) = refresh_execp_atom(conn) else {
                eprintln!("Error: failed to intern _TINT2_REFRESH_EXECP");
                return false;
            };
            let mut data = [0u8; MAX_EXECP_NAME];
            data[..name.len()].copy_from_slice(name);
            let event = ClientMessageEvent::new(8, window, atom, data);
            let _ = conn.send_event(false, window, EventMask::NO_EVENT, event);
            let _ = conn.flush();
            true
        }
        Action::Unknown(action) => {
            eprintln!("Error: unknown action {}", String::from_utf8_lossy(action));
            true
        }
    }
}

/// Synthetic `EnterNotify`/`LeaveNotify` with every field zero except type,
/// window, mode, detail and `same_screen`, like the C `XEvent event = {}`.
fn send_crossing(conn: &XCBConnection, window: Window, enter: bool) {
    if enter {
        let event = EnterNotifyEvent {
            response_type: ENTER_NOTIFY_EVENT,
            detail: NotifyDetail::VIRTUAL,
            sequence: 0,
            time: 0,
            root: 0,
            event: window,
            child: 0,
            root_x: 0,
            root_y: 0,
            event_x: 0,
            event_y: 0,
            state: KeyButMask::default(),
            mode: NotifyMode::NORMAL,
            // Packed wire flags: bit 0 is focus, bit 1 is same_screen.
            same_screen_focus: 2,
        };
        let _ = conn.send_event(false, window, EventMask::NO_EVENT, event);
    } else {
        let event = LeaveNotifyEvent {
            response_type: LEAVE_NOTIFY_EVENT,
            detail: NotifyDetail::VIRTUAL,
            sequence: 0,
            time: 0,
            root: 0,
            event: window,
            child: 0,
            root_x: 0,
            root_y: 0,
            event_x: 0,
            event_y: 0,
            state: KeyButMask::default(),
            mode: NotifyMode::NORMAL,
            // Packed wire flags: bit 0 is focus, bit 1 is same_screen.
            same_screen_focus: 2,
        };
        let _ = conn.send_event(false, window, EventMask::NO_EVENT, event);
    }
    let _ = conn.flush();
}
