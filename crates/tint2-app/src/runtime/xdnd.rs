//! External XDND drops, ported from `tint2/src/drag_and_drop.c`.
//!
//! Panels already advertise `XdndAware=4` (`tint2-x11/src/panel.rs`). This
//! module tracks one source at a time, accepts drops only over launcher icons,
//! converts the `XdndSelection` into `PRIMARY` on the panel window, tokenizes
//! the launcher command and launches it directly with the received URIs as
//! literal argv elements (no shell). There is no XDND drag source and no
//! launcher reordering, matching C.
//!
//! Declared divergence: C calls `task_handle_mouse_event(task, TOGGLE)` on
//! every `XdndPosition` over a task. Repeated position messages would toggle
//! the same task many times during one drag, so this port only performs the
//! autohide show required to expose a hidden panel and rejects non-launcher
//! targets without touching tasks.

use std::time::{Duration, Instant};

use tint2_config::Config;
use tint2_core::tint2_log;
use tint2_ui::panel::PanelRuntime;
use tint2_x11::{CURRENT_TIME, X11, X11Error};
use x11rb::protocol::xproto::{
    Atom, AtomEnum, ClientMessageEvent, ConnectionExt as _, EventMask, SelectionNotifyEvent,
    TranslateCoordinatesReply, Window,
};

use crate::exec::Executor;

/// C reads the whole `XdndTypeList`; a hostile source could advertise millions
/// of atoms. Only the first 64 are relevant to the two accepted text targets.
pub const MAX_XDND_TYPE_ATOMS: usize = 64;

/// Maximum `XdndSelection` payload read from the source. Larger payloads are
/// rejected before parsing; the X request itself is bounded below this value.
pub const MAX_XDND_PAYLOAD: usize = 1024 * 1024;

/// How long an accepted drop waits for `SelectionNotify` before answering the
/// source with a failed `XdndFinished`.
pub const DROP_SELECTION_TIMEOUT: Duration = Duration::from_secs(5);

pub fn debug_dnd() -> bool {
    std::env::var_os("DEBUG_DND").is_some()
}

/// C `dnd_pick_target_from_list`: `STRING` wins over `text/uri-list`.
pub fn best_type_name<'a>(names: impl IntoIterator<Item = &'a str>) -> Option<&'a str> {
    let mut uri_list = None;
    for name in names {
        if name.eq_ignore_ascii_case("STRING") {
            return Some(name);
        }
        if uri_list.is_none() && name.eq_ignore_ascii_case("text/uri-list") {
            uri_list = Some(name);
        }
    }
    uri_list
}

/// C's per-line URL preprocessing for a `text/uri-list`/`STRING` payload.
///
/// Percent escapes are decoded only for `text/uri-list`, `file://` is removed
/// everywhere, `\r` is dropped and consecutive duplicates are collapsed. A
/// trailing line without a newline is accepted (C stops at the last `\n`,
/// which silently drops a final unterminated URI).
pub fn parse_payload(data: &[u8], unescape: bool) -> Vec<String> {
    let text = String::from_utf8_lossy(data);
    let mut result = Vec::new();
    let mut previous: Option<String> = None;
    for line in text.split('\n') {
        let line = line.replace('\r', "");
        if line.is_empty() {
            continue;
        }
        let decoded = if unescape {
            percent_decode(&line)
        } else {
            line
        };
        let url = decoded.replace("file://", "");
        if previous.as_deref() != Some(url.as_str()) {
            result.push(url.clone());
            previous = Some(url);
        }
    }
    result
}

/// Decodes `%XX` escapes, leaving malformed sequences untouched.
fn percent_decode(value: &str) -> String {
    let bytes = value.as_bytes();
    let mut output = Vec::with_capacity(bytes.len());
    let mut index = 0;
    while index < bytes.len() {
        if bytes[index] == b'%'
            && index + 2 < bytes.len()
            && let (Some(high), Some(low)) = (hex(bytes[index + 1]), hex(bytes[index + 2]))
        {
            output.push(high * 16 + low);
            index += 3;
            continue;
        }
        output.push(bytes[index]);
        index += 1;
    }
    String::from_utf8_lossy(&output).into_owned()
}

fn hex(byte: u8) -> Option<u8> {
    match byte {
        b'0'..=b'9' => Some(byte - b'0'),
        b'a'..=b'f' => Some(byte - b'a' + 10),
        b'A'..=b'F' => Some(byte - b'A' + 10),
        _ => None,
    }
}

/// Tokenizes a launcher command and replaces field-code argv elements.
///
/// Only elements exactly equal to `%F` or `%f` are accepted. An element that
/// merely *contains* a field code is rejected: `sh -c 'echo %F'`,
/// `"$(echo %F)"` and `--file=%F` would reintroduce shell parsing and URI
/// injection. Matching is performed on the already-tokenized command, so the
/// URI data is never scanned for field codes.
pub fn command_argv(command: &str, urls: &[String]) -> Result<Vec<String>, String> {
    let words =
        shell_words::split(command).map_err(|error| format!("cannot parse Exec: {error}"))?;
    let mut argv = Vec::with_capacity(words.len() + urls.len());
    let mut found = false;
    for word in words {
        match word.as_str() {
            "%F" | "%f" => {
                found = true;
                if argv.is_empty() {
                    return Err("field code cannot be the program".to_owned());
                }
                if interpreter_code_position(&argv) {
                    return Err(format!(
                        "field code {word} cannot be interpreter code; use -c '... \"$@\"' prog %F"
                    ));
                }
                if word == "%F" {
                    argv.extend(urls.iter().cloned());
                } else if let Some(url) = urls.first() {
                    argv.push(url.clone());
                }
            }
            _ if word.contains("%F") || word.contains("%f") => {
                return Err(format!("embedded field code in argument {word:?}"));
            }
            _ => argv.push(word),
        }
    }
    if argv.is_empty() {
        return Err("empty command".to_owned());
    }
    if !found {
        argv.extend(urls.iter().cloned());
    }
    Ok(argv)
}

/// One launcher icon captured at `XdndPosition` time.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LauncherTarget {
    pub panel: usize,
    pub command: String,
    pub cwd: Option<String>,
    pub terminal: bool,
    pub startup_notification: bool,
}

/// One in-flight external drag.
#[derive(Debug, Default)]
pub struct XdndRuntime {
    source: Window,
    version: u32,
    dnd_type: Atom,
    target_window: Window,
    target: Option<LauncherTarget>,
    /// C `dnd_sent_request`: guard the `TARGETS` re-request loop.
    sent_request: bool,
    /// Accepted drop waiting for the selection conversion.
    drop_deadline: Option<Instant>,
}

impl XdndRuntime {
    pub fn new() -> Self {
        Self::default()
    }

    /// C `handle_dnd_enter`: remember source, version and the best offered type.
    ///
    /// With more than three types the source's `XdndTypeList` property is read,
    /// like C; otherwise the three inline atoms are used.
    pub fn enter(&mut self, x11: &X11, message: &ClientMessageEvent) {
        let data = message.data.as_data32();
        self.source = data[0];
        self.version = data[1] >> 24;
        self.target = None;
        self.sent_request = false;
        self.drop_deadline = None;
        let atoms: Vec<Atom> = if data[1] & 1 != 0 {
            read_type_list(x11, self.source)
        } else {
            data[2..5]
                .iter()
                .copied()
                .filter(|atom| *atom != 0)
                .collect()
        };
        self.dnd_type = best_type_atom(x11, &atoms).unwrap_or(0);
        if debug_dnd() {
            tint2_log!(
                "DnDEnter source=0x{:x} version={} type={} ({} offered)",
                self.source,
                self.version,
                atom_name(x11, self.dnd_type),
                atoms.len()
            );
        }
    }

    /// C `handle_dnd_position`: show a hidden autohide panel, find the launcher
    /// icon under the pointer and send `XdndStatus`.
    pub fn position(
        &mut self,
        x11: &X11,
        config: &Config,
        panels: &[PanelRuntime],
        message: &ClientMessageEvent,
    ) -> Result<(), X11Error> {
        let data = message.data.as_data32();
        self.target_window = message.window;
        self.target = None;
        let Some(panel_index) = panels
            .iter()
            .position(|panel| panel.window.window == message.window)
        else {
            return self.send_status(x11, false);
        };
        let x = ((data[2] >> 16) & 0xffff) as i32;
        let y = (data[2] & 0xffff) as i32;
        let (local_x, local_y) = translate_root_to_window(x11, message.window, x, y).map_or_else(
            || {
                (
                    x.saturating_sub(panels[panel_index].placement.x),
                    y.saturating_sub(panels[panel_index].placement.y),
                )
            },
            |reply| (i32::from(reply.dst_x), i32::from(reply.dst_y)),
        );
        let panel = &panels[panel_index];
        if let Some(index) = panel.launcher_icon_at(config, local_x, local_y)
            && let Some(icon) = panel
                .launcher
                .as_ref()
                .and_then(|launcher| launcher.icons.get(index))
        {
            self.target = Some(LauncherTarget {
                panel: panel_index,
                command: icon.cmd.clone(),
                cwd: icon.cwd.clone(),
                terminal: icon.start_in_terminal,
                startup_notification: icon.startup_notification,
            });
        }
        let accepted = self.target.is_some() && self.dnd_type != 0;
        if debug_dnd() {
            tint2_log!(
                "DnDPosition panel={} local=({local_x},{local_y}) accept={accepted}",
                panel_index
            );
        }
        self.send_status(x11, accepted)
    }

    /// Clears the drag target. Autohide panels are hidden by
    /// `handle_autohide_event`, which owns the `hidden_panel_shown_for_dnd`
    /// set; XdndRuntime must not duplicate that state.
    pub fn leave(&mut self, _x11: &X11, _message: &ClientMessageEvent) {
        self.target = None;
        self.drop_deadline = None;
    }

    /// C `handle_dnd_drop`: request the selection for an accepted drop, or
    /// answer with a failed `XdndFinished`.
    pub fn drop(
        &mut self,
        x11: &X11,
        message: &ClientMessageEvent,
        now: Instant,
    ) -> Result<(), X11Error> {
        let data = message.data.as_data32();
        let accepted =
            self.target.is_some() && self.dnd_type != 0 && message.window == self.target_window;
        if debug_dnd() {
            tint2_log!(
                "DnDDrop target=0x{:x} accepted={accepted} type={}",
                self.target_window,
                atom_name(x11, self.dnd_type)
            );
        }
        if accepted {
            let time = if self.version >= 1 {
                data[2]
            } else {
                CURRENT_TIME
            };
            x11.conn.convert_selection(
                message.window,
                x11.atoms.xdnd_selection,
                self.dnd_type,
                u32::from(AtomEnum::PRIMARY),
                time,
            )?;
            self.sent_request = false;
            self.drop_deadline = Some(now + DROP_SELECTION_TIMEOUT);
            x11.flush()
        } else {
            self.target = None;
            self.drop_deadline = None;
            self.send_finished(x11, false)
        }
    }

    /// C `handle_dnd_selection_notify`: serve a `TARGETS` re-request or execute
    /// the launcher command with the received URI list.
    pub fn selection_notify(
        &mut self,
        x11: &X11,
        event: &SelectionNotifyEvent,
        executor: &mut Executor,
        now: Instant,
    ) -> Result<(), X11Error> {
        if event.selection != x11.atoms.xdnd_selection {
            return Ok(());
        }
        // Only a SelectionNotify that answers our pending XdndDrop and comes
        // from the panel window we requested is trusted. Notifications before
        // a drop, from another requestor, or after the deadline are rejected.
        let Some(deadline) = self.drop_deadline else {
            return Ok(());
        };
        if event.requestor != self.target_window {
            return Ok(());
        }
        if now > deadline {
            self.target = None;
            self.drop_deadline = None;
            if debug_dnd() {
                tint2_log!("DnD SelectionNotify arrived after the drop deadline");
            }
            return self.send_finished(x11, false);
        }
        if event.property == 0 {
            self.target = None;
            self.drop_deadline = None;
            return self.send_finished(x11, false);
        }
        let Some(target) = self.target.clone() else {
            return Ok(());
        };
        let long_length = u32::try_from(MAX_XDND_PAYLOAD / 4 + 1).unwrap_or(u32::MAX);
        let reply = x11
            .conn
            .get_property(
                false,
                event.requestor,
                event.property,
                u32::from(AtomEnum::ANY),
                0,
                long_length,
            )?
            .reply()?;
        if reply.type_ == 0 || reply.format == 0 {
            self.target = None;
            self.drop_deadline = None;
            return self.send_finished(x11, false);
        }
        // A `format == 8` payload larger than 1 MiB is rejected. TARGETS is a
        // 32-bit atom list; only its first 64 entries matter and are decoded
        // below, so its wire size is naturally small.
        if reply.format == 8 && (reply.bytes_after != 0 || reply.value.len() > MAX_XDND_PAYLOAD) {
            if debug_dnd() {
                tint2_log!(
                    "DnD payload rejected: {} bytes plus {} trailing",
                    reply.value.len(),
                    reply.bytes_after
                );
            }
            self.target = None;
            self.drop_deadline = None;
            return self.send_finished(x11, false);
        }
        let selected_name = atom_name(x11, self.dnd_type);
        let reply_name = atom_name(x11, reply.type_);
        // C's TARGETS branch: choose the best offered conversion and request it
        // once more, guarded by `dnd_sent_request`.
        if (event.target == x11.atoms.targets || reply.type_ == x11.atoms.targets)
            && !self.sent_request
            && reply.format == 32
        {
            let atoms = decode_atoms(&reply.value, MAX_XDND_TYPE_ATOMS);
            let Some(chosen) = best_type_atom(x11, &atoms) else {
                self.target = None;
                self.drop_deadline = None;
                return self.send_finished(x11, false);
            };
            self.dnd_type = chosen;
            self.sent_request = true;
            x11.conn.convert_selection(
                event.requestor,
                x11.atoms.xdnd_selection,
                chosen,
                u32::from(AtomEnum::PRIMARY),
                CURRENT_TIME,
            )?;
            return x11.flush();
        }
        let matches = event.target == self.dnd_type
            || reply.type_ == self.dnd_type
            || reply_name.eq_ignore_ascii_case(&selected_name);
        if !matches || reply.format != 8 {
            self.target = None;
            self.drop_deadline = None;
            return self.send_finished(x11, false);
        }
        let unescape = reply_name.eq_ignore_ascii_case("text/uri-list")
            || selected_name.eq_ignore_ascii_case("text/uri-list");
        let urls = parse_payload(&reply.value, unescape);
        let argv = match command_argv(&target.command, &urls) {
            Ok(argv) => argv,
            Err(reason) => {
                if debug_dnd() {
                    tint2_log!("DnD rejected command {:?}: {reason}", target.command);
                }
                self.target = None;
                self.drop_deadline = None;
                return self.send_finished(x11, false);
            }
        };
        if debug_dnd() {
            tint2_log!(
                "DnDSelection bytes={} urls={} argv={:?}",
                reply.value.len(),
                urls.len(),
                argv
            );
        }
        let started = executor.spawn_argv(
            &argv,
            target.cwd.as_deref(),
            target.terminal,
            target.startup_notification,
            None,
        );
        if let Err(error) = started {
            tint2_log!("xdnd: failed to execute {argv:?}: {error}");
            self.target = None;
            self.drop_deadline = None;
            return self.send_finished(x11, false);
        }
        self.send_finished(x11, true)?;
        self.target = None;
        self.drop_deadline = None;
        Ok(())
    }

    /// Fails an accepted drop when the selection conversion never arrives.
    /// Returns true when a timeout was handled.
    pub fn process_timeout(&mut self, x11: &X11, now: Instant) -> Result<bool, X11Error> {
        let Some(deadline) = self.drop_deadline else {
            return Ok(false);
        };
        if now < deadline {
            return Ok(false);
        }
        self.drop_deadline = None;
        if self.target.is_some() {
            self.target = None;
            if debug_dnd() {
                tint2_log!(
                    "DnD selection timed out for target 0x{:x}",
                    self.target_window
                );
            }
            self.send_finished(x11, false)?;
        }
        Ok(true)
    }

    /// Milliseconds until the selection timeout, or `u16::MAX`.
    pub fn poll_timeout_ms(&self, now: Instant) -> u16 {
        self.drop_deadline.map_or(u16::MAX, |deadline| {
            deadline
                .saturating_duration_since(now)
                .as_millis()
                .saturating_add(1)
                .min(u128::from(u16::MAX)) as u16
        })
    }

    fn send_status(&self, x11: &X11, accepted: bool) -> Result<(), X11Error> {
        self.send_message(
            x11,
            self.source,
            x11.atoms.xdnd_status,
            [
                self.target_window,
                u32::from(accepted),
                0,
                (1 << 16) | 1,
                if accepted {
                    x11.atoms.xdnd_action_copy
                } else {
                    0
                },
            ],
        )
    }

    fn send_finished(&self, x11: &X11, success: bool) -> Result<(), X11Error> {
        self.send_message(
            x11,
            self.source,
            x11.atoms.xdnd_finished,
            [
                self.target_window,
                u32::from(success),
                if success {
                    x11.atoms.xdnd_action_copy
                } else {
                    0
                },
                0,
                0,
            ],
        )
    }

    fn send_message(
        &self,
        x11: &X11,
        destination: Window,
        atom: Atom,
        data: [u32; 5],
    ) -> Result<(), X11Error> {
        if destination == 0 {
            return Ok(());
        }
        let event = ClientMessageEvent::new(32, destination, atom, data);
        x11.conn
            .send_event(false, destination, EventMask::NO_EVENT, event)?;
        x11.flush()
    }
}

/// Translates root coordinates to a panel-window origin, C
/// `XTranslateCoordinates(server.root_win, e->window, x, y, ...)`.
fn translate_root_to_window(
    x11: &X11,
    window: Window,
    x: i32,
    y: i32,
) -> Option<TranslateCoordinatesReply> {
    x11.conn
        .translate_coordinates(
            x11.root,
            window,
            i16::try_from(x).ok()?,
            i16::try_from(y).ok()?,
        )
        .ok()?
        .reply()
        .ok()
}

fn read_type_list(x11: &X11, source: Window) -> Vec<Atom> {
    let request_length = u32::try_from(MAX_XDND_TYPE_ATOMS).unwrap_or(u32::MAX);
    let Ok(cookie) = x11.conn.get_property(
        false,
        source,
        x11.atoms.xdnd_type_list,
        u32::from(AtomEnum::ATOM),
        0,
        request_length,
    ) else {
        return Vec::new();
    };
    let Ok(reply) = cookie.reply() else {
        return Vec::new();
    };
    if reply.format != 32 {
        return Vec::new();
    }
    let truncated = reply.bytes_after != 0 || reply.value.len() / 4 > MAX_XDND_TYPE_ATOMS;
    if truncated && debug_dnd() {
        tint2_log!(
            "DnD XdndTypeList truncated to {} atoms ({} trailing bytes)",
            MAX_XDND_TYPE_ATOMS,
            reply.bytes_after
        );
    }
    decode_atoms(&reply.value, MAX_XDND_TYPE_ATOMS)
}

fn decode_atoms(value: &[u8], limit: usize) -> Vec<Atom> {
    value
        .chunks_exact(4)
        .take(limit)
        .map(|chunk| u32::from_ne_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]))
        .collect()
}

/// True when the next token would be the code argument of an interpreter.
///
/// The analysis covers the whole prefix before the field code, unwraps common
/// command wrappers (`env`, `sudo`, `nice`, `timeout`, `busybox`), expands
/// `env -S/--split-string`, and walks interpreter options. This blocks the
/// obvious bypasses such as `sh -x -c %F`, `bash --norc -c %F` and
/// `node --inspect -e %F`. It is deliberately best-effort: a renamed or
/// symlinked interpreter is outside what a config-local launcher can know.
fn interpreter_code_position(prefix: &[String]) -> bool {
    analyze_tokens(prefix, 0)
}

/// Analyze the effective command and then every interpreter token anywhere in
/// the prefix. The second pass is deliberately conservative: `find -exec sh -c`
/// and similar commands put the interpreter behind another program.
fn analyze_tokens(tokens: &[String], depth: u32) -> bool {
    if depth > 16 {
        // Refuse pathological nested `env -S` expansion rather than risk a
        // stack overflow or a missed code position.
        return true;
    }
    analyze_command_prefix(tokens, depth) || scan_interpreter_occurrences(tokens, depth)
}

fn scan_interpreter_occurrences(tokens: &[String], depth: u32) -> bool {
    for index in 0..tokens.len() {
        let name = command_name(&tokens[index]);
        if name == "env" || name == "busybox" {
            if analyze_command_prefix(&tokens[index..], depth) {
                return true;
            }
            continue;
        }
        if is_known_interpreter(&name) && analyze_interpreter_options(tokens, index, &name, depth) {
            return true;
        }
    }
    false
}

fn is_known_interpreter(name: &str) -> bool {
    matches!(
        name,
        "sh" | "ash"
            | "bash"
            | "dash"
            | "zsh"
            | "ksh"
            | "mksh"
            | "perl"
            | "ruby"
            | "node"
            | "nodejs"
            | "php"
    ) || name.starts_with("python")
        || name.starts_with("perl")
        || name.starts_with("ruby")
        || name.starts_with("node")
        || name.starts_with("php")
}

fn split_and_analyze(split: &str, rest: &[String], depth: u32) -> bool {
    let Ok(mut parts) = shell_words::split(split) else {
        return true;
    };
    parts.extend_from_slice(rest);
    // An empty split-string leaves the field as the command itself.
    parts.is_empty() || analyze_tokens(&parts, depth + 1)
}

fn analyze_command_prefix(tokens: &[String], depth: u32) -> bool {
    let mut index = 0;
    while index < tokens.len() && is_assignment(&tokens[index]) {
        index += 1;
    }
    if index >= tokens.len() {
        return false;
    }
    let name = command_name(&tokens[index]);
    match name.as_str() {
        "env" => {
            let mut next = index + 1;
            while next < tokens.len() {
                let token = &tokens[next];
                if token == "--" {
                    next += 1;
                    break;
                }
                if token == "-S" || token == "--split-string" {
                    let Some(split) = tokens.get(next + 1) else {
                        // The field itself would be the split-string command.
                        return true;
                    };
                    return split_and_analyze(split, &tokens[next + 2..], depth);
                }
                if let Some(split) = token.strip_prefix("--split-string=") {
                    return split_and_analyze(split, &tokens[next + 1..], depth);
                }
                if token.starts_with('-') && !token.starts_with("--") {
                    let cluster = &token[1..];
                    if let Some(position) = cluster.find('S') {
                        let attached = &cluster[position + 1..];
                        if !attached.is_empty() {
                            return split_and_analyze(attached, &tokens[next + 1..], depth);
                        }
                        let Some(split) = tokens.get(next + 1) else {
                            return true;
                        };
                        return split_and_analyze(split, &tokens[next + 2..], depth);
                    }
                }
                if token.starts_with("--") {
                    if !token.contains('=') && matches!(token.as_str(), "--unset" | "--chdir") {
                        next += 2;
                    } else {
                        next += 1;
                    }
                } else if token.starts_with('-') && token != "-" {
                    let cluster = &token[1..];
                    if cluster.contains('u') || cluster.contains('C') {
                        next += 2;
                    } else {
                        next += 1;
                    }
                } else {
                    break;
                }
            }
            while next < tokens.len() && is_assignment(&tokens[next]) {
                next += 1;
            }
            return next >= tokens.len() || analyze_command_prefix(&tokens[next..], depth);
        }
        "sudo" => {
            let mut next = index + 1;
            while next < tokens.len() {
                let token = &tokens[next];
                if token == "--" {
                    next += 1;
                    break;
                }
                if is_assignment(token) {
                    next += 1;
                } else if token.starts_with("--") {
                    if !token.contains('=')
                        && matches!(
                            token.as_str(),
                            "--user"
                                | "--group"
                                | "--chdir"
                                | "--prompt"
                                | "--role"
                                | "--type"
                                | "--host"
                                | "--other-user"
                                | "--close-from"
                        )
                    {
                        next += 2;
                    } else {
                        next += 1;
                    }
                } else if token.starts_with('-') && token != "-" {
                    let cluster = &token[1..];
                    if cluster.starts_with('u')
                        || cluster.starts_with('g')
                        || cluster.starts_with('C')
                        || cluster.starts_with('D')
                        || cluster.starts_with('p')
                        || cluster.starts_with('r')
                        || cluster.starts_with('t')
                        || cluster.starts_with('U')
                        || cluster.starts_with('T')
                    {
                        next += 2;
                    } else {
                        next += 1;
                    }
                } else {
                    break;
                }
            }
            return next >= tokens.len() || analyze_command_prefix(&tokens[next..], depth);
        }
        "nice" => {
            let mut next = index + 1;
            while next < tokens.len() {
                let token = &tokens[next];
                if token == "--" {
                    next += 1;
                    break;
                }
                if token == "-n" || token == "--adjustment" {
                    next += 2;
                } else if token.starts_with("--adjustment=")
                    || (token.starts_with('-') && token != "-")
                {
                    next += 1;
                } else {
                    break;
                }
            }
            return next >= tokens.len() || analyze_command_prefix(&tokens[next..], depth);
        }
        "timeout" => {
            let mut next = index + 1;
            while next < tokens.len() {
                let token = &tokens[next];
                if token == "--" {
                    next += 1;
                    break;
                }
                if token == "-s" || token == "--signal" || token == "-k" || token == "--kill-after"
                {
                    next += 2;
                } else if token.starts_with("--signal=")
                    || token.starts_with("--kill-after=")
                    || (token.starts_with('-') && token != "-")
                {
                    next += 1;
                } else {
                    break;
                }
            }
            // The first positional is the duration.
            if next < tokens.len() {
                next += 1;
            }
            return next >= tokens.len() || analyze_command_prefix(&tokens[next..], depth);
        }
        "busybox" => {
            let mut next = index + 1;
            while next < tokens.len() {
                let token = &tokens[next];
                if token == "--" {
                    next += 1;
                    break;
                }
                if token.starts_with('-') && token != "-" {
                    next += 1;
                } else {
                    break;
                }
            }
            return next >= tokens.len() || analyze_command_prefix(&tokens[next..], depth);
        }
        _ => {}
    }
    analyze_interpreter_options(tokens, index, &name, depth)
}

fn is_long_code_option(name: &str, option: &str) -> bool {
    if name.starts_with("node") {
        matches!(option, "--eval" | "--print")
    } else if name.starts_with("php") {
        option == "--run"
    } else {
        false
    }
}

fn analyze_interpreter_options(tokens: &[String], program: usize, name: &str, depth: u32) -> bool {
    let _ = depth;
    let shell = matches!(
        name,
        "sh" | "ash" | "bash" | "dash" | "zsh" | "ksh" | "mksh"
    );
    if !is_known_interpreter(name) {
        return false;
    }
    let code_chars = if shell || name.starts_with("python") {
        "c"
    } else if name.starts_with("perl") {
        "eE"
    } else if name.starts_with("ruby") {
        "e"
    } else if name.starts_with("node") {
        "ep"
    } else if name.starts_with("php") {
        "rRBE"
    } else {
        ""
    };
    let short_arguments = if shell {
        "oO"
    } else if name.starts_with("python") {
        "WXQ"
    } else if name.starts_with("perl") {
        "IMmCDF"
    } else if name.starts_with("ruby") {
        "IrCEF0"
    } else if name.starts_with("php") {
        "cdzStF"
    } else {
        "rpC"
    };
    let long_arguments: &[&str] = if shell {
        &["--rcfile", "--init-file"]
    } else if name.starts_with("node") {
        &[
            "--require",
            "--loader",
            "--experimental-loader",
            "--import",
            "--conditions",
            "--input-type",
            "--env-file",
            "--icu-data-dir",
            "--openssl-config",
            "--experimental-policy",
            "--policy-integrity",
            "--snapshot-blob",
            "--title",
            "--redirect-warnings",
            "--diagnostic-dir",
            "--report-directory",
            "--report-filename",
            "--eval",
            "--print",
        ]
    } else if name.starts_with("php") {
        &["--define", "--php-ini", "--file", "--run"]
    } else {
        &[]
    };

    let mut index = program + 1;
    while index < tokens.len() {
        let token = &tokens[index];
        if token == "--" {
            return false;
        }
        if token == "-" || token.is_empty() {
            index += 1;
            continue;
        }
        if token.starts_with("--") {
            let (option, attached) = token
                .split_once('=')
                .map_or((token.as_str(), false), |(option, _)| (option, true));
            if long_arguments.contains(&option) {
                if attached {
                    index += 1;
                } else if index + 1 < tokens.len() {
                    // An option argument, not the code slot; the field is later.
                    index += 2;
                } else {
                    // The field would be this option's argument.
                    return is_long_code_option(name, option);
                }
                continue;
            }
            index += 1;
            continue;
        }
        if token.starts_with(['-', '+']) {
            let cluster = &token[1..];
            let mut consumed_argument = false;
            for (position, character) in cluster.char_indices() {
                if code_chars.contains(character) {
                    if shell {
                        // Shells always take the next argv element as the
                        // command, even in a cluster such as -ce/-ec/-xce.
                        return index + 1 >= tokens.len();
                    }
                    let is_last = position + character.len_utf8() == cluster.len();
                    if !is_last {
                        // Attached code: the rest of this token is the program.
                        return false;
                    }
                    if index + 1 < tokens.len() {
                        // The next prefix token is the script/code string;
                        // everything after it is positional data.
                        return false;
                    }
                    // The field is the code string.
                    return true;
                }
                if short_arguments.contains(character) {
                    let rest = &cluster[position + character.len_utf8()..];
                    if rest.is_empty() {
                        if index + 1 < tokens.len() {
                            index += 2;
                        } else {
                            // The field is this option's argument, not code.
                            return false;
                        }
                    } else {
                        index += 1;
                    }
                    consumed_argument = true;
                    break;
                }
            }
            if !consumed_argument {
                index += 1;
            }
            continue;
        }
        // First positional ends option parsing.
        return false;
    }
    false
}

fn command_name(token: &str) -> String {
    std::path::Path::new(token)
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("")
        .to_ascii_lowercase()
}

fn is_assignment(token: &str) -> bool {
    token
        .split_once('=')
        .is_some_and(|(name, _)| !name.is_empty() && !name.contains('/'))
}

fn best_type_atom(x11: &X11, atoms: &[Atom]) -> Option<Atom> {
    let names: Vec<String> = atoms.iter().map(|atom| atom_name(x11, *atom)).collect();
    let best = best_type_name(names.iter().map(String::as_str))?;
    atoms
        .iter()
        .copied()
        .find(|atom| atom_name(x11, *atom) == best)
}

fn atom_name(x11: &X11, atom: Atom) -> String {
    if atom == 0 {
        return String::new();
    }
    x11.conn
        .get_atom_name(atom)
        .ok()
        .and_then(|cookie| cookie.reply().ok())
        .map(|reply| String::from_utf8_lossy(&reply.name).into_owned())
        .unwrap_or_default()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn type_lists_are_decoded_up_to_the_cap() {
        let value: Vec<u8> = (0..100u32).flat_map(|atom| atom.to_ne_bytes()).collect();
        let atoms = decode_atoms(&value, MAX_XDND_TYPE_ATOMS);
        assert_eq!(atoms.len(), MAX_XDND_TYPE_ATOMS);
        assert_eq!(atoms[0], 0);
        assert_eq!(atoms[MAX_XDND_TYPE_ATOMS - 1], 63);
        assert_eq!(MAX_XDND_PAYLOAD, 1024 * 1024);
    }

    fn test_x11() -> Option<X11> {
        let display = std::env::var("TINT2_TEST_DISPLAY")
            .ok()
            .or_else(|| std::env::var("DISPLAY").ok())?;
        if display.is_empty() || tint2_x11::is_live_display(&display) {
            return None;
        }
        let explicit = std::env::var_os("TINT2_TEST_DISPLAY").is_some();
        match X11::connect_to_display(&display) {
            Ok(x11) => Some(x11),
            Err(error) if explicit => {
                panic!("TINT2_TEST_DISPLAY={display} failed: {error}")
            }
            Err(_) => None,
        }
    }

    fn notification(selection: Atom, requestor: Window, property: Atom) -> SelectionNotifyEvent {
        SelectionNotifyEvent {
            response_type: x11rb::protocol::xproto::SELECTION_NOTIFY_EVENT,
            sequence: 0,
            time: CURRENT_TIME,
            requestor,
            selection,
            target: 0,
            property,
        }
    }

    #[test]
    fn selection_notify_before_drop_or_from_another_requestor_is_ignored() {
        let Some(x11) = test_x11() else {
            return;
        };
        let mut executor = Executor::new("");
        let mut runtime = XdndRuntime::new();
        let before = notification(x11.atoms.xdnd_selection, 0x11, 0x22);
        runtime
            .selection_notify(&x11, &before, &mut executor, Instant::now())
            .expect("notify before drop");
        assert!(runtime.drop_deadline.is_none());
        assert!(runtime.target.is_none());

        runtime.source = 0;
        runtime.target_window = 0x100;
        runtime.drop_deadline = Some(Instant::now() + DROP_SELECTION_TIMEOUT);
        runtime.target = Some(LauncherTarget {
            panel: 0,
            command: "/bin/true".to_owned(),
            cwd: None,
            terminal: false,
            startup_notification: false,
        });
        let wrong = notification(x11.atoms.xdnd_selection, 0x99, 0x22);
        runtime
            .selection_notify(&x11, &wrong, &mut executor, Instant::now())
            .expect("wrong requestor");
        assert!(runtime.target.is_some(), "wrong requestor must be ignored");
        assert!(runtime.drop_deadline.is_some());
    }

    #[test]
    fn expired_selection_notify_is_rejected() {
        let Some(x11) = test_x11() else {
            return;
        };
        let mut executor = Executor::new("");
        let mut runtime = XdndRuntime::new();
        runtime.source = 0;
        runtime.target_window = 0x100;
        runtime.target = Some(LauncherTarget {
            panel: 0,
            command: "/bin/true".to_owned(),
            cwd: None,
            terminal: false,
            startup_notification: false,
        });
        let now = Instant::now();
        runtime.drop_deadline = Some(now - Duration::from_millis(1));
        let event = notification(x11.atoms.xdnd_selection, 0x100, 0x22);
        runtime
            .selection_notify(&x11, &event, &mut executor, now)
            .expect("expired notify");
        assert!(runtime.target.is_none());
        assert!(runtime.drop_deadline.is_none());
    }

    #[test]
    fn pending_targets_that_go_silent_times_out() {
        let Some(x11) = test_x11() else {
            return;
        };
        let mut runtime = XdndRuntime::new();
        runtime.source = 0;
        runtime.target_window = 0x100;
        runtime.target = Some(LauncherTarget {
            panel: 0,
            command: "/bin/true".to_owned(),
            cwd: None,
            terminal: false,
            startup_notification: false,
        });
        let now = Instant::now();
        runtime.drop_deadline = Some(now - Duration::from_millis(1));
        assert!(
            runtime
                .process_timeout(&x11, now)
                .expect("selection timeout")
        );
        assert!(runtime.target.is_none());
        assert!(runtime.drop_deadline.is_none());
        assert!(!runtime.process_timeout(&x11, now).expect("idle"));
    }

    #[test]
    fn field_codes_are_replaced_only_as_exact_argv_elements() {
        let urls = vec!["/tmp/%F".to_owned()];
        assert_eq!(
            command_argv("app %F", &urls).expect("exact"),
            vec!["app", "/tmp/%F"]
        );
        assert_eq!(
            command_argv("app %f", &urls).expect("exact first"),
            vec!["app", "/tmp/%F"]
        );
        assert_eq!(
            command_argv("app \"%F\"", &urls).expect("tokenized exact"),
            vec!["app", "/tmp/%F"]
        );
        for command in [
            "app --file=%F",
            "sh -c 'echo %F'",
            "%F",
            "sh -c %F",
            "/bin/bash -c %f",
            "python3 -c %F",
            "perl -e %F",
            "node -e %F",
            "env sh -c %F",
            "sh -x -c %F",
            "bash --norc -c %F",
            "python3 -u -c %F",
            "node --inspect -e %F",
            "node -p %F",
            "perl -E %F",
            "env -S 'sh -c' %F",
            "env --split-string='sh -c' %F",
            "env -S'sh -c' %F",
            "env -S '' %F",
            "env %F",
            "sudo %F",
            "busybox %F",
            "bash -lc %F",
            "sh -ce %F",
            "bash -ce %F",
            "env -S 'sh -ce' %F",
            "timeout 5 sh -ce %F",
            "node --input-type module -e %F",
            "busybox -- sh -c %F",
            "busybox -q sh -c %F",
            "find . -exec sh -c %F \\;",
            "php -r %F",
            "php --run %F",
            "php -B %F",
            "php -E %F",
            "php -R %F",
            "php -r%F",
            "php --run=%F",
            "find . -exec php --run %F \\;",
        ] {
            assert!(
                command_argv(command, &urls).is_err(),
                "unsafe field code accepted: {command}"
            );
        }
        assert_eq!(
            command_argv("sh -c 'app \"$@\"' sh %F", &urls).expect("safe positional"),
            vec!["sh", "-c", "app \"$@\"", "sh", "/tmp/%F"]
        );
        assert_eq!(
            command_argv("app %F", &urls).expect("ordinary app"),
            vec!["app", "/tmp/%F"]
        );
        assert_eq!(
            command_argv("env app %F", &urls).expect("wrapped app"),
            vec!["env", "app", "/tmp/%F"]
        );
        assert_eq!(
            command_argv("timeout 5 app %F", &urls).expect("timeout app"),
            vec!["timeout", "5", "app", "/tmp/%F"]
        );
        assert_eq!(
            command_argv("app -c %F", &urls).expect("app c flag"),
            vec!["app", "-c", "/tmp/%F"]
        );
        assert_eq!(
            command_argv("app -c foo %F", &urls).expect("app c foo"),
            vec!["app", "-c", "foo", "/tmp/%F"]
        );
        assert_eq!(
            command_argv("env app -c %F", &urls).expect("env app c"),
            vec!["env", "app", "-c", "/tmp/%F"]
        );
        assert_eq!(
            command_argv("sh -c 'code' sh %F", &urls).expect("safe sh code"),
            vec!["sh", "-c", "code", "sh", "/tmp/%F"]
        );
        assert_eq!(
            command_argv("find . -exec sh -c 'code' sh %F \\;", &urls).expect("safe find exec"),
            vec![
                "find", ".", "-exec", "sh", "-c", "code", "sh", "/tmp/%F", ";"
            ]
        );
    }
}
