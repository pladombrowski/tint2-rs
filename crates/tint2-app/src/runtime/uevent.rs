//! Kernel `power_supply` uevent listener (Task 37), ported from C
//! `battery/uevent.c` as used by `battery/linux.c`.
//!
//! A nonblocking `NETLINK_KOBJECT_UEVENT` socket is added to the event loop's
//! poll set (`crate::event::wait`'s `extra_fd`). `change` refreshes the current
//! battery state; `add`/`remove` forces a sysfs rescan. When the socket cannot
//! be created, startup continues on the 30 s battery timer.

use std::io;
use std::os::fd::{AsRawFd, FromRawFd, OwnedFd, RawFd};
use std::sync::atomic::{AtomicBool, Ordering};

use tint2_core::tint2_log;

/// What one `power_supply` uevent asks the battery runtime to do.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Uevent {
    /// `ACTION=change`: reread the current batteries.
    Change,
    /// `ACTION=add`: a power supply appeared; rescale the entry list.
    Add,
    /// `ACTION=remove`: a power supply disappeared; rescale the entry list.
    Remove,
}

/// Owned netlink socket. Dropping it removes the fd from the next poll set.
#[derive(Debug)]
pub struct UeventSocket {
    fd: OwnedFd,
}

impl UeventSocket {
    /// Opens and binds the kernel uevent multicast group 1
    /// (`NETLINK_KOBJECT_UEVENT`).
    pub fn open() -> io::Result<Self> {
        // SAFETY: socket(2) returns a fresh descriptor or -1.
        let raw = unsafe {
            libc::socket(
                libc::AF_NETLINK,
                libc::SOCK_RAW | libc::SOCK_CLOEXEC | libc::SOCK_NONBLOCK,
                libc::NETLINK_KOBJECT_UEVENT,
            )
        };
        if raw < 0 {
            return Err(io::Error::last_os_error());
        }
        // SAFETY: `raw` is a fresh owned descriptor.
        let fd = unsafe { OwnedFd::from_raw_fd(raw) };
        // SAFETY: an all-zero sockaddr_nl is the documented "kernel, group 0"
        // starting point; the family and multicast group are filled below.
        let mut address: libc::sockaddr_nl = unsafe { std::mem::zeroed() };
        address.nl_family = libc::AF_NETLINK as libc::sa_family_t;
        address.nl_groups = 1;
        // SAFETY: `address` is a valid sockaddr_nl and the length matches.
        let rc = unsafe {
            libc::bind(
                fd.as_raw_fd(),
                (&address as *const libc::sockaddr_nl).cast(),
                std::mem::size_of::<libc::sockaddr_nl>() as libc::socklen_t,
            )
        };
        if rc < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(Self { fd })
    }

    /// Raw descriptor for `poll(2)`.
    pub fn fd(&self) -> RawFd {
        self.fd.as_raw_fd()
    }

    /// Drains every queued datagram. `EAGAIN` means the queue is empty.
    pub fn drain(&self) -> io::Result<Vec<Uevent>> {
        let mut events = Vec::new();
        let mut buffer = [0u8; 8192];
        loop {
            // SAFETY: the buffer is valid for its full length.
            let count = unsafe {
                libc::read(
                    self.fd.as_raw_fd(),
                    buffer.as_mut_ptr().cast(),
                    buffer.len(),
                )
            };
            if count < 0 {
                let error = io::Error::last_os_error();
                return match error.raw_os_error() {
                    Some(libc::EAGAIN) => Ok(events),
                    Some(libc::EINTR) => continue,
                    _ => Err(error),
                };
            }
            if count == 0 {
                return Ok(events);
            }
            let len = usize::try_from(count).map_err(|_| io::Error::other("uevent length"))?;
            if let Some(event) = parse_message(&buffer[..len.min(buffer.len())]) {
                events.push(event);
            }
        }
    }
}

/// Parses one NUL-separated kernel uevent message.
///
/// Only `SUBSYSTEM=power_supply` and `ACTION=change|add|remove` produce a
/// [`Uevent`]; other subsystems and actions are ignored.
pub fn parse_message(bytes: &[u8]) -> Option<Uevent> {
    let mut subsystem = None;
    let mut action = None;
    for field in bytes.split(|byte| *byte == 0) {
        if field.is_empty() {
            continue;
        }
        let Some(equals) = field.iter().position(|byte| *byte == b'=') else {
            continue;
        };
        match &field[..equals] {
            b"SUBSYSTEM" => subsystem = Some(&field[equals + 1..]),
            b"ACTION" => action = Some(&field[equals + 1..]),
            _ => {}
        }
    }
    if subsystem != Some(b"power_supply".as_slice()) {
        return None;
    }
    match action? {
        b"change" => Some(Uevent::Change),
        b"add" => Some(Uevent::Add),
        b"remove" => Some(Uevent::Remove),
        _ => None,
    }
}

/// Logs one failure per process; a missing netlink socket must not spam the
/// event loop or fail startup.
pub fn log_open_failure(error: &io::Error) {
    static LOGGED: AtomicBool = AtomicBool::new(false);
    if !LOGGED.swap(true, Ordering::Relaxed) {
        tint2_log!(
            "power_supply uevent socket unavailable ({error}); battery stays on the 30 s timer"
        );
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn message(fields: &[&str]) -> Vec<u8> {
        let mut bytes = Vec::new();
        for field in fields {
            bytes.extend_from_slice(field.as_bytes());
            bytes.push(0);
        }
        bytes
    }

    #[test]
    fn parses_battery_change_add_and_remove() {
        let change = message(&[
            "ACTION=change",
            "DEVPATH=/devices/LNXSYSTM:00/BAT0",
            "SUBSYSTEM=power_supply",
            "POWER_SUPPLY_CAPACITY=77",
            "SEQNUM=42",
        ]);
        assert_eq!(parse_message(&change), Some(Uevent::Change));
        let add = message(&["ACTION=add", "SUBSYSTEM=power_supply"]);
        assert_eq!(parse_message(&add), Some(Uevent::Add));
        let remove = message(&["ACTION=remove", "SUBSYSTEM=power_supply"]);
        assert_eq!(parse_message(&remove), Some(Uevent::Remove));
    }

    #[test]
    fn ignores_other_subsystems_actions_and_malformed_fields() {
        assert_eq!(
            parse_message(&message(&["ACTION=change", "SUBSYSTEM=usb"])),
            None
        );
        assert_eq!(
            parse_message(&message(&["ACTION=bind", "SUBSYSTEM=power_supply"])),
            None
        );
        assert_eq!(parse_message(&message(&["SUBSYSTEM=power_supply"])), None);
        assert_eq!(parse_message(b"\0\0garbage\0"), None);
        assert_eq!(parse_message(b""), None);
    }

    #[test]
    fn values_may_contain_equals_and_fields_may_be_unordered() {
        let bytes = message(&["SUBSYSTEM=power_supply", "ACTION=change", "KEY=a=b=c"]);
        assert_eq!(parse_message(&bytes), Some(Uevent::Change));
    }
}
