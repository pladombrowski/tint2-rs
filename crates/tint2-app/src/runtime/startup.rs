//! Minimal startup-notification sender (Task 38), replacing the libsn calls in
//! C `util/common.c::tint_exec`.
//!
//! The protocol is the freedesktop startup-notification message stream:
//! `new:` / `remove:` messages contain space-separated `key=value` fields and
//! one final NUL, sent to the root window as format-8 ClientMessages, first via
//! `_NET_STARTUP_INFO_BEGIN` and then via `_NET_STARTUP_INFO` in 20-byte
//! chunks. The child receives `DESKTOP_STARTUP_ID` in its environment.
//!
//! This is intentionally smaller than libsn: there is no event-time
//! synchronization and no `completed` message. Pending IDs are cleared when a
//! window publishes a matching `_NET_STARTUP_ID`, when the launched child
//! exits, or after [`STARTUP_TIMEOUT`]; each path sends `remove`. Standard
//! launchers (Openbox, snixembed) consume these messages.

use std::collections::HashMap;
use std::rc::Rc;
use std::sync::LazyLock;
use std::time::{Duration, Instant};

use tint2_core::tint2_log;
use tint2_x11::{X11, X11Error};
use x11rb::connection::Connection as _;
use x11rb::protocol::xproto::{
    ClientMessageEvent, ConnectionExt as _, CreateWindowAux, EventMask, WindowClass,
};
use x11rb::{COPY_DEPTH_FROM_PARENT, COPY_FROM_PARENT};

/// C/libsn's pending-launch lifetime.
pub const STARTUP_TIMEOUT: Duration = Duration::from_secs(30);

/// A `new:` message and the ID it advertises.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Launch {
    pub id: String,
    pub message: String,
}

#[derive(Debug)]
struct Pending {
    pid: Option<u32>,
    deadline: Instant,
}
/// Pure bookkeeping for pending launches, separated from X11 for unit tests.
#[derive(Debug, Default)]
pub struct StartupTracker {
    pending: HashMap<String, Pending>,
    sequence: u64,
}

impl StartupTracker {
    pub fn new() -> Self {
        Self::default()
    }

    /// Registers a launch and returns its `new:` message.
    #[allow(clippy::too_many_arguments)]
    pub fn begin(
        &mut self,
        now: Instant,
        pid: Option<u32>,
        name: &str,
        binary: &str,
        icon: Option<&str>,
        desktop: Option<&str>,
        screen: usize,
    ) -> Launch {
        self.sequence = self.sequence.wrapping_add(1);
        let id = new_id(self.sequence);
        let message = new_message(&id, name, binary, icon, desktop, screen);
        self.pending.insert(
            id.clone(),
            Pending {
                pid,
                deadline: now + STARTUP_TIMEOUT,
            },
        );
        Launch { id, message }
    }

    /// Records the child pid once `spawn` returned it.
    pub fn attach_pid(&mut self, id: &str, pid: u32) {
        if let Some(pending) = self.pending.get_mut(id) {
            pending.pid = Some(pid);
        }
    }

    /// Removes and reports one ID.
    pub fn complete(&mut self, id: &str) -> bool {
        self.pending.remove(id).is_some()
    }

    /// Removes every launch owned by `pid` and returns their IDs.
    pub fn complete_pid(&mut self, pid: u32) -> Vec<String> {
        let ids: Vec<String> = self
            .pending
            .iter()
            .filter(|(_, pending)| pending.pid == Some(pid))
            .map(|(id, _)| id.clone())
            .collect();
        for id in &ids {
            self.pending.remove(id);
        }
        ids
    }

    /// Removes expired IDs and returns them.
    pub fn take_expired(&mut self, now: Instant) -> Vec<String> {
        let ids: Vec<String> = self
            .pending
            .iter()
            .filter(|(_, pending)| pending.deadline <= now)
            .map(|(id, _)| id.clone())
            .collect();
        for id in &ids {
            self.pending.remove(id);
        }
        ids
    }

    pub fn is_pending(&self, id: &str) -> bool {
        self.pending.contains_key(id)
    }

    pub fn next_deadline(&self) -> Option<Instant> {
        self.pending.values().map(|pending| pending.deadline).min()
    }

    pub fn len(&self) -> usize {
        self.pending.len()
    }

    pub fn is_empty(&self) -> bool {
        self.pending.is_empty()
    }
}

/// X11 half: sends messages and tracks pending launches for one panel session.
pub struct StartupRuntime {
    x11: Rc<X11>,
    tracker: StartupTracker,
    enabled: bool,
    send_error_logged: bool,
}

impl StartupRuntime {
    pub fn new(x11: Rc<X11>, enabled: bool) -> Self {
        Self {
            x11,
            tracker: StartupTracker::new(),
            enabled,
            send_error_logged: false,
        }
    }

    /// Starts one launch when the global `startup_notifications` flag and the
    /// per-action flag are both set. `None` means "no env var, no message".
    #[allow(clippy::too_many_arguments)]
    pub fn begin(
        &mut self,
        now: Instant,
        pid: Option<u32>,
        name: &str,
        binary: &str,
        icon: Option<&str>,
        desktop: Option<&str>,
    ) -> Option<String> {
        if !self.enabled {
            return None;
        }
        let launch = self
            .tracker
            .begin(now, pid, name, binary, icon, desktop, self.x11.screen_num);
        self.send(&launch.message);
        Some(launch.id)
    }

    pub fn attach_pid(&mut self, id: &str, pid: u32) {
        self.tracker.attach_pid(id, pid);
    }

    /// Completes one launch, sending `remove` when it was still pending.
    pub fn complete(&mut self, id: &str) -> bool {
        if !self.tracker.complete(id) {
            return false;
        }
        self.send(&remove_message(id));
        true
    }

    /// Completes every launch owned by the exiting child.
    pub fn complete_pid(&mut self, pid: u32) {
        for id in self.tracker.complete_pid(pid) {
            self.send(&remove_message(&id));
        }
    }

    /// Completes a launch when `window` published a matching
    /// `_NET_STARTUP_ID`. Called for MapNotify/PropertyNotify events.
    pub fn complete_for_window(&mut self, window: u32) -> bool {
        if self.tracker.is_empty() {
            return false;
        }
        let Some(id) = read_startup_id(&self.x11, window) else {
            return false;
        };
        let id = id.trim_matches(char::from(0)).trim().to_owned();
        self.complete(&id)
    }

    /// Sends `remove` for every launch older than [`STARTUP_TIMEOUT`].
    pub fn expire(&mut self, now: Instant) -> usize {
        let expired = self.tracker.take_expired(now);
        for id in &expired {
            self.send(&remove_message(id));
            tint2_log!("startup notification timed out: {id}");
        }
        expired.len()
    }

    pub fn next_deadline(&self) -> Option<Instant> {
        self.tracker.next_deadline()
    }

    pub fn pending_len(&self) -> usize {
        self.tracker.len()
    }

    fn send(&mut self, message: &str) {
        if let Err(error) = send_message(&self.x11, message)
            && !self.send_error_logged
        {
            tint2_log!("cannot send startup notification: {error}");
            self.send_error_logged = true;
        }
    }
}

static START: LazyLock<Instant> = LazyLock::new(Instant::now);

/// `tint2-<pid>-<monotonic_us>-<sequence>`; the sequence makes two launches in
/// the same microsecond distinct.
fn new_id(sequence: u64) -> String {
    format!(
        "tint2-{}-{}-{sequence}",
        std::process::id(),
        START.elapsed().as_micros()
    )
}

fn push_field(message: &mut String, key: &str, value: &str) {
    if value.is_empty() {
        return;
    }
    message.push_str(key);
    message.push('=');
    // The startup-notification value grammar ends an unquoted value at a
    // space; quotes and backslashes escape inside quotes. Values without
    // those bytes are written verbatim.
    let quote = value
        .chars()
        .any(|character| character == ' ' || character == '"' || character == '\\');
    if quote {
        message.push('"');
    }
    for character in value.chars() {
        if character == '\0' {
            // A NUL would terminate the whole message; libsn strings cannot
            // contain one either.
            message.push(' ');
            continue;
        }
        if quote && (character == '"' || character == '\\') {
            message.push('\\');
        }
        message.push(character);
    }
    if quote {
        message.push('"');
    }
    message.push(' ');
}

fn new_message(
    id: &str,
    name: &str,
    binary: &str,
    icon: Option<&str>,
    desktop: Option<&str>,
    screen: usize,
) -> String {
    let mut message = String::from("new: ");
    push_field(&mut message, "ID", id);
    push_field(&mut message, "NAME", name);
    push_field(&mut message, "BIN", binary);
    if let Some(icon) = icon {
        push_field(&mut message, "ICON", icon);
    }
    if let Some(desktop) = desktop {
        push_field(&mut message, "DESKTOP", desktop);
    }
    push_field(&mut message, "APPLICATION", "tint2");
    push_field(&mut message, "SCREEN", &screen.to_string());
    // The trailing space is harmless; the wire terminator is the final NUL.
    message.pop();
    message
}

fn remove_message(id: &str) -> String {
    let mut message = String::from("remove: ");
    push_field(&mut message, "ID", id);
    message.pop();
    message
}

/// Sends one NUL-terminated startup message in 20-byte ClientMessage chunks.
pub fn send_message(x11: &X11, message: &str) -> Result<(), X11Error> {
    // The spec's message source is a dedicated, unmapped window whose id is
    // carried in every chunk. Using the root window as the source makes
    // libsn/Openbox correlate chunks with the root and crash.
    let window = x11.conn.generate_id()?;
    x11.conn
        .create_window(
            COPY_DEPTH_FROM_PARENT,
            window,
            x11.root,
            0,
            0,
            1,
            1,
            0,
            WindowClass::INPUT_OUTPUT,
            COPY_FROM_PARENT,
            &CreateWindowAux::new().override_redirect(1),
        )?
        .check()?;

    // First chunk data starts with a NUL sentinel, then the message bytes;
    // the wire string ends with NUL. There are no intermediate NULs.
    let mut bytes = Vec::with_capacity(message.len() + 2);
    bytes.push(0);
    bytes.extend_from_slice(message.as_bytes());
    bytes.push(0);

    let mut offset = 0;
    let mut first = true;
    while offset < bytes.len() {
        let end = (offset + 20).min(bytes.len());
        let mut data = [0u8; 20];
        data[..end - offset].copy_from_slice(&bytes[offset..end]);
        let atom = if first {
            x11.atoms.net_startup_info_begin
        } else {
            x11.atoms.net_startup_info
        };
        let event = ClientMessageEvent::new(8, window, atom, data);
        x11.conn
            .send_event(false, x11.root, EventMask::PROPERTY_CHANGE, event)?
            .check()?;
        first = false;
        offset = end;
    }
    x11.conn.destroy_window(window)?.check()?;
    x11.flush()?;
    Ok(())
}

/// Reads `_NET_STARTUP_ID` (UTF8_STRING) from `window`.
pub fn read_startup_id(x11: &X11, window: u32) -> Option<String> {
    let reply = x11
        .conn
        .get_property(
            false,
            window,
            x11.atoms.net_startup_id,
            x11.atoms.utf8_string,
            0,
            1024,
        )
        .ok()?
        .reply()
        .ok()?;
    if reply.format != 8 || reply.value.is_empty() {
        return None;
    }
    let end = reply
        .value
        .iter()
        .position(|byte| *byte == 0)
        .unwrap_or(reply.value.len());
    String::from_utf8(reply.value[..end].to_vec()).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn new_message_has_the_spec_fields() {
        let message = new_message(
            "tint2-1-2-3",
            "My App",
            "myapp --flag",
            Some("myapp"),
            Some("/usr/share/applications/myapp.desktop"),
            0,
        );
        assert!(message.starts_with("new: "), "{message:?}");
        for expected in [
            "ID=tint2-1-2-3",
            "NAME=\"My App\"",
            "BIN=\"myapp --flag\"",
            "ICON=myapp",
            "DESKTOP=/usr/share/applications/myapp.desktop",
            "APPLICATION=tint2",
            "SCREEN=0",
        ] {
            assert!(
                message.contains(expected),
                "missing {expected:?} in {message:?}"
            );
        }
        assert!(!message.contains('\0'));
        assert!(!message.contains("TIMESTAMP="));
    }

    #[test]
    fn optional_icon_and_desktop_are_omitted() {
        let message = new_message("id", "name", "bin", None, None, 1);
        assert!(!message.contains("ICON="), "{message:?}");
        assert!(!message.contains("DESKTOP="), "{message:?}");
        assert!(message.contains("SCREEN=1"), "{message:?}");
    }

    #[test]
    fn values_with_quotes_and_backslashes_are_escaped() {
        let message = new_message("id", "a \"b\" \\ c", "bin", None, None, 0);
        assert!(
            message.contains("NAME=\"a \\\"b\\\" \\\\ c\""),
            "{message:?}"
        );
    }

    #[test]
    fn remove_message_names_the_id() {
        assert_eq!(remove_message("abc"), "remove: ID=abc");
    }

    #[test]
    fn tracker_expires_attaches_and_completes() {
        let now = Instant::now();
        let mut tracker = StartupTracker::new();
        let launch = tracker.begin(now, None, "name", "bin", None, None, 0);
        assert!(tracker.is_pending(&launch.id));
        tracker.attach_pid(&launch.id, 4242);
        assert_eq!(tracker.take_expired(now), Vec::<String>::new());
        assert_eq!(tracker.complete_pid(4242), vec![launch.id.clone()]);
        assert!(!tracker.is_pending(&launch.id));
        assert!(tracker.is_empty());
    }

    #[test]
    fn tracker_timeout_returns_the_id_once() {
        let now = Instant::now();
        let mut tracker = StartupTracker::new();
        let launch = tracker.begin(now, Some(7), "name", "bin", None, None, 0);
        assert_eq!(
            tracker.take_expired(now + STARTUP_TIMEOUT - Duration::from_millis(1)),
            Vec::<String>::new()
        );
        assert_eq!(tracker.take_expired(now + STARTUP_TIMEOUT), vec![launch.id]);
        assert!(tracker.take_expired(now + STARTUP_TIMEOUT * 2).is_empty());
    }

    #[test]
    fn ids_are_unique_across_fast_launches() {
        let mut tracker = StartupTracker::new();
        let now = Instant::now();
        let first = tracker.begin(now, None, "a", "a", None, None, 0).id;
        let second = tracker.begin(now, None, "b", "b", None, None, 0).id;
        assert_ne!(first, second);
        assert!(first.starts_with(&format!("tint2-{}-", std::process::id())));
    }
}
