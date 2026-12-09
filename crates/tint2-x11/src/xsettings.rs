//! XSETTINGS client, ported from `tint2/src/launcher/xsettings-common.c` and
//! `xsettings-client.c`.
//!
//! The XSETTINGS manager owns the `_XSETTINGS_S<screen>` selection and stores a
//! serialized `_XSETTINGS_SETTINGS` property on its window. This module parses
//! that buffer and re-reads it when the manager changes it, reporting the two
//! values tint2 consumes: the icon theme name and the default font.

use std::collections::BTreeMap;
use std::fmt;

use x11rb::protocol::Event;
use x11rb::protocol::xproto::{ChangeWindowAttributesAux, ConnectionExt as _, EventMask, Window};

use crate::{X11, X11Error};

/// The setting tint2 uses for launcher/button icons.
pub const ICON_THEME_SETTING: &str = "Net/IconThemeName";
/// The setting tint2 uses as the default widget font.
pub const FONT_SETTING: &str = "Gtk/FontName";

/// Maximum string value accepted from an XSETTINGS entry (1 MiB).
const MAX_FIELD_LEN: usize = 1024 * 1024;

/// Maximum `_XSETTINGS_SETTINGS` property size read from the server (2 MiB).
///
/// This is the whole-property cap; [`MAX_FIELD_LEN`] caps one string value.
/// The extra MiB leaves room for the header, names, serials and padding of a
/// property that carries one maximum-sized string.
const MAX_PROPERTY_BYTES: usize = 2 * 1024 * 1024;

/// An XSETTINGS colour: four 16-bit channels.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub struct XSettingsColor {
    pub red: u16,
    pub green: u16,
    pub blue: u16,
    pub alpha: u16,
}

/// One typed XSETTINGS value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SettingValue {
    /// Type 0, a signed 32-bit integer.
    Int(i32),
    /// Type 1, a NUL-free UTF-8 string (stored without the protocol's padding).
    String(String),
    /// Type 2, four 16-bit channels.
    Color(XSettingsColor),
}

/// A parsed `_XSETTINGS_SETTINGS` property.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct XSettings {
    values: BTreeMap<String, SettingValue>,
}

impl XSettings {
    /// Parses a serialized `_XSETTINGS_SETTINGS` property.
    ///
    /// The header is byte order (0 = LSB, 1 = MSB), three padding bytes, a
    /// serial and an entry count. Every entry has a type, one padding byte, a
    /// 16-bit name length, the 4-byte-padded name, a serial and the value.
    /// Strings are 4-byte-padded too. Duplicate names keep the first value
    /// (Task 21 requires first-wins; C instead rejects the whole property on a
    /// duplicate).
    ///
    /// Name lengths are inherently bounded to 64 KiB by the protocol's u16
    /// length, so no extra name cap is needed. String values are capped at
    /// 1 MiB; [`XSettingsClient::read`] additionally caps the entire property
    /// at 2 MiB.
    ///
    /// The serial fields are read and discarded; only values matter to tint2.
    pub fn parse(data: &[u8]) -> Result<Self, XSettingsError> {
        let mut reader = Reader::new(data)?;
        let _serial = reader.u32()?;
        let count = reader.u32()?;
        let mut values = BTreeMap::new();
        for _ in 0..count {
            let entry_type = reader.u8()?;
            reader.skip(1)?;
            let name_len = usize::from(reader.u16()?);
            let name_bytes = reader.bytes(padded_len(name_len))?;
            let name = String::from_utf8_lossy(&name_bytes[..name_len]).into_owned();
            let _entry_serial = reader.u32()?;
            let value = match entry_type {
                0 => SettingValue::Int(reader.u32()? as i32),
                1 => {
                    let length = reader.u32()? as usize;
                    if length > MAX_FIELD_LEN {
                        return Err(XSettingsError::ValueTooLarge(length));
                    }
                    let value_bytes = reader.bytes(padded_len(length))?;
                    SettingValue::String(
                        String::from_utf8_lossy(&value_bytes[..length]).into_owned(),
                    )
                }
                2 => SettingValue::Color(XSettingsColor {
                    red: reader.u16()?,
                    green: reader.u16()?,
                    blue: reader.u16()?,
                    alpha: reader.u16()?,
                }),
                other => return Err(XSettingsError::UnsupportedType(other)),
            };
            values.entry(name).or_insert(value);
        }
        Ok(Self { values })
    }

    /// The string value for `name`, if it exists and is a string.
    pub fn string(&self, name: &str) -> Option<&str> {
        match self.values.get(name) {
            Some(SettingValue::String(value)) => Some(value),
            _ => None,
        }
    }

    /// The integer value for `name`, if it exists and is an integer.
    pub fn int(&self, name: &str) -> Option<i32> {
        match self.values.get(name) {
            Some(SettingValue::Int(value)) => Some(*value),
            _ => None,
        }
    }

    /// The colour value for `name`, if it exists and is a colour.
    pub fn color(&self, name: &str) -> Option<XSettingsColor> {
        match self.values.get(name) {
            Some(SettingValue::Color(value)) => Some(*value),
            _ => None,
        }
    }

    /// The raw value for `name`, regardless of its type.
    pub fn get(&self, name: &str) -> Option<&SettingValue> {
        self.values.get(name)
    }

    /// Every setting in deterministic name order.
    pub fn entries(&self) -> impl Iterator<Item = (&str, &SettingValue)> {
        self.values
            .iter()
            .map(|(name, value)| (name.as_str(), value))
    }

    /// Number of settings.
    pub fn len(&self) -> usize {
        self.values.len()
    }

    /// True when the manager published no settings.
    pub fn is_empty(&self) -> bool {
        self.values.is_empty()
    }
}

fn padded_len(length: usize) -> usize {
    length.saturating_add(3) & !3
}

/// Byte order declared by the property, independent of the host.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ByteOrder {
    Lsb,
    Msb,
}

struct Reader<'a> {
    data: &'a [u8],
    position: usize,
    order: ByteOrder,
}

impl<'a> Reader<'a> {
    fn new(data: &'a [u8]) -> Result<Self, XSettingsError> {
        let order = match data.first() {
            Some(0) => ByteOrder::Lsb,
            Some(1) => ByteOrder::Msb,
            Some(other) => return Err(XSettingsError::InvalidByteOrder(*other)),
            None => {
                return Err(XSettingsError::Truncated {
                    needed: 1,
                    remaining: 0,
                });
            }
        };
        let mut reader = Self {
            data,
            position: 0,
            order,
        };
        reader.skip(4)?; // byte order + three padding bytes
        Ok(reader)
    }

    fn bytes(&mut self, length: usize) -> Result<&'a [u8], XSettingsError> {
        let end = self
            .position
            .checked_add(length)
            .filter(|&end| end <= self.data.len())
            .ok_or(XSettingsError::Truncated {
                needed: length,
                remaining: self.data.len().saturating_sub(self.position),
            })?;
        let bytes = &self.data[self.position..end];
        self.position = end;
        Ok(bytes)
    }

    fn skip(&mut self, length: usize) -> Result<(), XSettingsError> {
        self.bytes(length).map(|_| ())
    }

    fn u8(&mut self) -> Result<u8, XSettingsError> {
        Ok(self.bytes(1)?[0])
    }

    fn u16(&mut self) -> Result<u16, XSettingsError> {
        let bytes = self.bytes(2)?;
        let pair = [bytes[0], bytes[1]];
        Ok(match self.order {
            ByteOrder::Lsb => u16::from_le_bytes(pair),
            ByteOrder::Msb => u16::from_be_bytes(pair),
        })
    }

    fn u32(&mut self) -> Result<u32, XSettingsError> {
        let bytes = self.bytes(4)?;
        let word = [bytes[0], bytes[1], bytes[2], bytes[3]];
        Ok(match self.order {
            ByteOrder::Lsb => u32::from_le_bytes(word),
            ByteOrder::Msb => u32::from_be_bytes(word),
        })
    }
}

/// Everything that can go wrong while reading XSETTINGS.
#[derive(Debug)]
pub enum XSettingsError {
    /// Byte 0 was neither LSBFirst (0) nor MSBFirst (1).
    InvalidByteOrder(u8),
    /// The property ended before the layout said it would.
    Truncated { needed: usize, remaining: usize },
    /// A string value exceeded the 1 MiB allocation cap.
    ValueTooLarge(usize),
    /// The whole property exceeded the 2 MiB read cap.
    PropertyTooLarge(usize),
    /// An entry type other than INT (0), STRING (1) or COLOR (2).
    UnsupportedType(u8),
    /// The X server request failed.
    X11(X11Error),
}

impl fmt::Display for XSettingsError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::InvalidByteOrder(order) => {
                write!(f, "invalid XSETTINGS byte order {order:#x}")
            }
            Self::Truncated { needed, remaining } => write!(
                f,
                "truncated XSETTINGS property: needed {needed} bytes, {remaining} left"
            ),
            Self::ValueTooLarge(length) => {
                write!(f, "XSETTINGS string length {length} exceeds 1 MiB")
            }
            Self::PropertyTooLarge(limit) => {
                write!(f, "XSETTINGS property exceeds the {limit}-byte read cap")
            }
            Self::UnsupportedType(value) => {
                write!(f, "unsupported XSETTINGS value type {value}")
            }
            Self::X11(error) => write!(f, "cannot read XSETTINGS: {error}"),
        }
    }
}

impl std::error::Error for XSettingsError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::X11(error) => Some(error),
            _ => None,
        }
    }
}

impl From<X11Error> for XSettingsError {
    fn from(error: X11Error) -> Self {
        Self::X11(error)
    }
}

/// The settings changes tint2 consumes, reported only when a value differs.
///
/// `None` means "unchanged" and also stands for a value removed by the
/// manager, which has no distinct representation in this shape.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct XSettingsChange {
    pub icon_theme: Option<String>,
    pub font: Option<String>,
}

/// A client for the `_XSETTINGS_S<screen>` selection owner.
pub struct XSettingsClient {
    owner: Option<Window>,
    settings: XSettings,
}

impl XSettingsClient {
    /// Finds the manager, watches its window and reads the initial settings.
    ///
    /// If the manager window disappears between the selection query and the
    /// watch, the selection owner is re-queried and watched once more; a dead
    /// owner is never stored.
    ///
    /// The caller must already have selected `StructureNotify` on the root
    /// (the app's `watch_root` does this before calling), otherwise MANAGER
    /// messages announcing a new or restarted manager are not delivered.
    ///
    /// Logs `tint2: No XSETTINGS manager, using defaults` once when no manager
    /// owns the selection. Otherwise selects `PropertyChangeMask |
    /// StructureNotifyMask` on the owner, the C
    /// `xsettings_client_new`/`check_manager_window` behaviour.
    pub fn attach(x11: &X11) -> Self {
        let owner = match x11.selection_owner(x11.atoms.xsettings_screen) {
            Ok(owner) => owner,
            Err(error) => {
                tint2_core::tint2_log!("cannot query the XSETTINGS selection: {error}");
                return Self {
                    owner: None,
                    settings: XSettings::default(),
                };
            }
        };
        if owner == 0 {
            tint2_core::tint2_log!("No XSETTINGS manager, using defaults");
            return Self {
                owner: None,
                settings: XSettings::default(),
            };
        }
        let Some(owner) = watch_owner(x11, owner) else {
            return Self {
                owner: None,
                settings: XSettings::default(),
            };
        };
        let settings = match read_owner(x11, owner) {
            Ok(settings) => settings.unwrap_or_default(),
            Err(error) => {
                tint2_core::tint2_log!("cannot read the XSETTINGS property: {error}");
                XSettings::default()
            }
        };
        Self {
            owner: Some(owner),
            settings,
        }
    }

    /// Reads the current selection owner's settings, without watching.
    ///
    /// Returns `Ok(None)` when no manager owns the selection or the property
    /// is absent. The property read is capped at 2 MiB.
    pub fn read(x11: &X11) -> Result<Option<XSettings>, XSettingsError> {
        let owner = x11.selection_owner(x11.atoms.xsettings_screen)?;
        if owner == 0 {
            return Ok(None);
        }
        read_owner(x11, owner)
    }

    /// The current manager window, or `None` when unowned.
    pub fn owner(&self) -> Option<Window> {
        self.owner
    }

    /// The latest parsed settings (empty when there is no manager).
    pub fn settings(&self) -> &XSettings {
        &self.settings
    }

    /// Handles a property/destroy notification from the manager or a root
    /// `MANAGER` client message for the XSETTINGS selection.
    ///
    /// The caller must have selected `StructureNotify` on the root for MANAGER
    /// messages to reach this function (the app's `watch_root` does so before
    /// attach). Returns the icon theme/font values that changed, if any. The
    /// caller keeps receiving its other events: this only reads and reports.
    pub fn handle_event(&mut self, x11: &X11, event: &Event) -> Option<XSettingsChange> {
        match event {
            Event::PropertyNotify(notify)
                if Some(notify.window) == self.owner
                    && notify.atom == x11.atoms.xsettings_settings =>
            {
                self.reload(x11)
            }
            Event::DestroyNotify(destroy) if Some(destroy.window) == self.owner => self.rescan(x11),
            Event::ClientMessage(message)
                if message.window == x11.root
                    && message.format == 32
                    && message.type_ == x11.atoms.manager
                    // ICCCM MANAGER: l[0] is the timestamp, l[1] the selection
                    // atom and l[2] the new owner. C ignores the payload and
                    // rescans on any MANAGER message; checking l[1] keeps that
                    // behaviour for the XSETTINGS selection specifically.
                    && message.data.as_data32()[1] == x11.atoms.xsettings_screen =>
            {
                self.rescan(x11)
            }
            _ => None,
        }
    }

    fn reload(&mut self, x11: &X11) -> Option<XSettingsChange> {
        let owner = self.owner?;
        match read_owner(x11, owner) {
            Ok(settings) => {
                let settings = settings.unwrap_or_default();
                let change = diff(&self.settings, &settings);
                self.settings = settings;
                change
            }
            Err(error) => {
                tint2_core::tint2_log!("invalid XSETTINGS property: {error}");
                self.settings = XSettings::default();
                None
            }
        }
    }

    fn rescan(&mut self, x11: &X11) -> Option<XSettingsChange> {
        let owner = match x11.selection_owner(x11.atoms.xsettings_screen) {
            Ok(owner) => owner,
            Err(error) => {
                tint2_core::tint2_log!("cannot query the XSETTINGS selection: {error}");
                self.owner = None;
                self.settings = XSettings::default();
                return None;
            }
        };
        let Some(owner) = watch_owner(x11, owner) else {
            self.owner = None;
            self.settings = XSettings::default();
            return None;
        };
        let settings = match read_owner(x11, owner) {
            Ok(settings) => settings.unwrap_or_default(),
            Err(error) => {
                tint2_core::tint2_log!("invalid XSETTINGS property: {error}");
                XSettings::default()
            }
        };
        let change = diff(&self.settings, &settings);
        self.owner = Some(owner);
        self.settings = settings;
        change
    }
}

fn read_owner(x11: &X11, owner: Window) -> Result<Option<XSettings>, XSettingsError> {
    // `long_length` is in 32-bit units. Asking for the full cap and rejecting
    // a truncated reply keeps a hostile property from allocating without
    // bound while still allowing one 1 MiB value plus headers and padding.
    let long_length = u32::try_from(MAX_PROPERTY_BYTES / 4).unwrap_or(u32::MAX);
    let reply = x11
        .conn
        .get_property(
            false,
            owner,
            x11.atoms.xsettings_settings,
            x11.atoms.xsettings_settings,
            0,
            long_length,
        )
        .map_err(X11Error::from)?
        .reply()
        .map_err(X11Error::from)?;
    if reply.format == 0 {
        return Ok(None);
    }
    if reply.format != 8 {
        return Err(X11Error::UnexpectedFormat {
            expected: 8,
            got: reply.format,
        }
        .into());
    }
    if reply.bytes_after != 0 {
        return Err(XSettingsError::PropertyTooLarge(MAX_PROPERTY_BYTES));
    }
    if reply.value.is_empty() {
        return Ok(None);
    }
    Ok(Some(XSettings::parse(&reply.value)?))
}

fn watch_window(x11: &X11, owner: Window) -> Result<(), X11Error> {
    let attributes = ChangeWindowAttributesAux::new()
        .event_mask(EventMask::PROPERTY_CHANGE | EventMask::STRUCTURE_NOTIFY);
    // Check the reply: a manager can disappear between GetSelectionOwner and
    // ChangeWindowAttributes, which would otherwise hide a BadWindow.
    x11.conn
        .change_window_attributes(owner, &attributes)?
        .check()?;
    Ok(())
}

/// Watches `candidate`, or the current selection owner once if it is already
/// gone. Returns the owner that was actually watched, never a dead window.
fn watch_owner(x11: &X11, candidate: Window) -> Option<Window> {
    if candidate != 0 {
        match watch_window(x11, candidate) {
            Ok(()) => return Some(candidate),
            Err(error) => {
                tint2_core::tint2_log!(
                    "cannot watch XSETTINGS manager 0x{candidate:x}: {error}; \
                     re-querying the selection"
                );
            }
        }
    }
    let owner = match x11.selection_owner(x11.atoms.xsettings_screen) {
        Ok(owner) => owner,
        Err(error) => {
            tint2_core::tint2_log!("cannot query the XSETTINGS selection: {error}");
            return None;
        }
    };
    if owner == 0 || owner == candidate {
        return None;
    }
    match watch_window(x11, owner) {
        Ok(()) => Some(owner),
        Err(error) => {
            tint2_core::tint2_log!("cannot watch XSETTINGS manager 0x{owner:x}: {error}");
            None
        }
    }
}

fn diff(old: &XSettings, new: &XSettings) -> Option<XSettingsChange> {
    let icon_theme = changed_string(
        old.string(ICON_THEME_SETTING),
        new.string(ICON_THEME_SETTING),
    );
    let font = changed_string(old.string(FONT_SETTING), new.string(FONT_SETTING));
    if icon_theme.is_none() && font.is_none() {
        return None;
    }
    Some(XSettingsChange { icon_theme, font })
}

fn changed_string(old: Option<&str>, new: Option<&str>) -> Option<String> {
    match new {
        Some(value) if old != Some(value) => Some(value.to_owned()),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_support::test_display_required;
    use x11rb::CURRENT_TIME;
    use x11rb::connection::Connection as _;
    use x11rb::protocol::xproto::{CreateWindowAux, WindowClass};

    fn create_window(x11: &X11) -> Window {
        let window = x11.conn.generate_id().expect("generate a test window");
        x11.conn
            .create_window(
                0,
                window,
                x11.root,
                0,
                0,
                1,
                1,
                0,
                WindowClass::INPUT_OUTPUT,
                0,
                &CreateWindowAux::new(),
            )
            .expect("create a test window");
        window
    }

    #[test]
    fn stale_watch_candidate_requeries_and_returns_the_live_owner() {
        let Some(x11) = test_display_required() else {
            return;
        };
        let previous = x11
            .selection_owner(x11.atoms.xsettings_screen)
            .expect("query the previous XSETTINGS owner");
        let owner = create_window(&x11);
        let stale = create_window(&x11);
        x11.conn
            .destroy_window(stale)
            .expect("destroy the stale candidate");
        x11.conn
            .set_selection_owner(owner, x11.atoms.xsettings_screen, CURRENT_TIME)
            .expect("own the XSETTINGS selection");
        x11.sync().expect("flush the selection setup");

        assert!(
            watch_window(&x11, stale).is_err(),
            "a destroyed window must fail the checked watch"
        );
        assert_eq!(
            watch_owner(&x11, stale),
            Some(owner),
            "the failed candidate must be replaced by the live selection owner"
        );

        let _ = x11.conn.destroy_window(owner);
        let _ = x11
            .conn
            .set_selection_owner(previous, x11.atoms.xsettings_screen, CURRENT_TIME);
        let _ = x11.flush();
    }
}
