//! Deterministic startup-notification consumer for the Task 38 tests.
//!
//! Connects to `$DISPLAY`, selects `PropertyChangeMask` on the root window
//! (the mask libsn uses for `_NET_STARTUP_INFO`), reassembles 20-byte
//! `_NET_STARTUP_INFO_BEGIN`/`_NET_STARTUP_INFO` chunks and appends each
//! NUL-terminated message to `--out`.

use std::io::Write;
use std::time::Duration;

use x11rb::connection::Connection;
use x11rb::protocol::xproto::{
    Atom, ChangeWindowAttributesAux, ConnectionExt, EventMask, intern_atom,
};

fn intern(conn: &impl Connection, name: &[u8]) -> Atom {
    intern_atom(conn, false, name)
        .expect("intern request")
        .reply()
        .expect("intern reply")
        .atom
}

fn main() {
    let mut out_path = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--out" => out_path = args.next(),
            other => {
                eprintln!("sn_consumer: unknown argument {other:?}");
                std::process::exit(2);
            }
        }
    }
    let Some(out_path) = out_path else {
        eprintln!("usage: sn_consumer --out PATH");
        std::process::exit(2);
    };

    let (conn, screen_num) = x11rb::connect(None).expect("connect to DISPLAY");
    let root = conn.setup().roots[screen_num].root;
    conn.change_window_attributes(
        root,
        &ChangeWindowAttributesAux::new().event_mask(EventMask::PROPERTY_CHANGE),
    )
    .expect("select root PropertyChange")
    .check()
    .expect("select root PropertyChange");
    conn.flush().expect("flush");

    let begin = intern(&conn, b"_NET_STARTUP_INFO_BEGIN");
    let info = intern(&conn, b"_NET_STARTUP_INFO");
    let mut file = std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(&out_path)
        .expect("open output");
    let mut buffer = Vec::new();

    loop {
        while let Some(event) = conn.poll_for_event().expect("poll event") {
            let x11rb::protocol::Event::ClientMessage(message) = event else {
                continue;
            };
            if message.type_ != begin && message.type_ != info {
                continue;
            }
            if message.type_ == begin {
                buffer.clear();
            }
            buffer.extend_from_slice(&message.data.as_data8());
            while let Some(nul) = buffer.iter().position(|byte| *byte == 0) {
                let line = String::from_utf8_lossy(&buffer[..nul]).into_owned();
                buffer.drain(..=nul);
                // The first chunk starts with the spec's NUL sentinel; the
                // empty prefix is not a message.
                if line.is_empty() {
                    continue;
                }
                writeln!(file, "{line}").expect("write message");
                file.flush().expect("flush message");
            }
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}
