//! What the component registry says about an Audio Unit, and its id.

use serde::{Deserialize, Serialize};

/// The three codes that identify a component: type, subtype, manufacturer.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct AuCodes {
    pub kind: u32,
    pub subtype: u32,
    pub manufacturer: u32,
}

/// `aufx`: an effect.
pub const TYPE_EFFECT: u32 = u32::from_be_bytes(*b"aufx");
/// `aumu`: an instrument.
pub const TYPE_INSTRUMENT: u32 = u32::from_be_bytes(*b"aumu");
/// `aumf`: an effect that also takes notes.
pub const TYPE_MUSIC_EFFECT: u32 = u32::from_be_bytes(*b"aumf");
/// `appl`: Apple's own units.
pub const MANUFACTURER_APPLE: u32 = u32::from_be_bytes(*b"appl");

/// One code as text: its four characters when they are printable and
/// unambiguous, otherwise `0x` and eight hex digits.
fn code_text(code: u32) -> String {
    let bytes = code.to_be_bytes();
    if bytes.iter().all(|b| (0x20..0x7f).contains(b) && *b != b'/') && !bytes.starts_with(b"0x") {
        bytes.iter().map(|b| *b as char).collect()
    } else {
        format!("0x{code:08x}")
    }
}

fn parse_code(text: &str) -> Option<u32> {
    if let Some(hex) = text.strip_prefix("0x")
        && hex.len() == 8
    {
        return u32::from_str_radix(hex, 16).ok();
    }
    let bytes: [u8; 4] = text.as_bytes().try_into().ok()?;
    bytes
        .iter()
        .all(|b| (0x20..0x7f).contains(b))
        .then(|| u32::from_be_bytes(bytes))
}

impl AuCodes {
    /// The id after `au:` in a device type id, such as `aufx/dely/appl`.
    /// Codes are case-sensitive.
    pub fn id(&self) -> String {
        format!(
            "{}/{}/{}",
            code_text(self.kind),
            code_text(self.subtype),
            code_text(self.manufacturer)
        )
    }

    pub fn parse(id: &str) -> Option<AuCodes> {
        let mut parts = id.split('/');
        let codes = AuCodes {
            kind: parse_code(parts.next()?)?,
            subtype: parse_code(parts.next()?)?,
            manufacturer: parse_code(parts.next()?)?,
        };
        parts.next().is_none().then_some(codes)
    }
}

/// An installed Audio Unit, as listed without creating one.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct AuPluginInfo {
    pub codes: AuCodes,
    /// `aufx/dely/appl` and the like; see [`AuCodes::id`].
    pub id: String,
    pub name: String,
    pub vendor: String,
    /// The component's version, `0xMMMMmmbb`.
    pub version: u32,
}

impl AuPluginInfo {
    /// Builds the info from the registry's "Vendor: Name" text.
    pub fn new(codes: AuCodes, full_name: &str, version: u32) -> AuPluginInfo {
        let (vendor, name) = match full_name.split_once(':') {
            Some((v, n)) if !n.trim().is_empty() => (v.trim(), n.trim()),
            _ => ("", full_name.trim()),
        };
        AuPluginInfo {
            codes,
            id: codes.id(),
            name: name.to_string(),
            vendor: vendor.to_string(),
            version,
        }
    }

    pub fn is_instrument(&self) -> bool {
        self.codes.kind == TYPE_INSTRUMENT
    }

    /// Effects, including music effects, which take notes as well.
    pub fn is_effect(&self) -> bool {
        matches!(self.codes.kind, TYPE_EFFECT | TYPE_MUSIC_EFFECT)
    }

    /// The version as text: `1.6.0`.
    pub fn version_text(&self) -> String {
        let v = self.version;
        format!("{}.{}.{}", v >> 16, (v >> 8) & 0xff, v & 0xff)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_round_trip_and_keep_case() {
        let delay = AuCodes {
            kind: TYPE_EFFECT,
            subtype: u32::from_be_bytes(*b"dely"),
            manufacturer: MANUFACTURER_APPLE,
        };
        assert_eq!(delay.id(), "aufx/dely/appl");
        assert_eq!(AuCodes::parse("aufx/dely/appl"), Some(delay));
        assert_ne!(AuCodes::parse("aufx/DELY/appl"), Some(delay));
        // Spaces are part of a code; slashes and control bytes are not.
        let dls = AuCodes {
            kind: TYPE_INSTRUMENT,
            subtype: u32::from_be_bytes(*b"dls "),
            manufacturer: MANUFACTURER_APPLE,
        };
        assert_eq!(AuCodes::parse(&dls.id()), Some(dls));
        let odd = AuCodes {
            kind: TYPE_EFFECT,
            subtype: u32::from_be_bytes(*b"a/b\x01"),
            manufacturer: u32::from_be_bytes(*b"0x12"),
        };
        assert_eq!(odd.id(), "aufx/0x612f6201/0x30783132");
        assert_eq!(AuCodes::parse(&odd.id()), Some(odd));
        assert_eq!(AuCodes::parse("aufx/dely"), None);
        assert_eq!(AuCodes::parse("aufx/dely/appl/x"), None);
    }

    #[test]
    fn the_registry_name_splits_into_vendor_and_name() {
        let codes = AuCodes::parse("aufx/dely/appl").unwrap();
        let info = AuPluginInfo::new(codes, "Apple: AUDelay", 0x0001_0600);
        assert_eq!(
            (info.vendor.as_str(), info.name.as_str()),
            ("Apple", "AUDelay")
        );
        assert_eq!(info.version_text(), "1.6.0");
        assert!(info.is_effect() && !info.is_instrument());
        let bare = AuPluginInfo::new(codes, "Plain", 0);
        assert_eq!((bare.vendor.as_str(), bare.name.as_str()), ("", "Plain"));
    }
}

/// An open editor's size, in points.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AuEditorSize {
    pub width: u32,
    pub height: u32,
    /// The user may resize it (Apple's generic view; a unit's own view
    /// keeps its size).
    pub resizable: bool,
}

/// What a loaded unit reported in one [`idle`](crate::AuHandle::idle).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct AuIdle {
    /// A parameter changed from outside the host (its editor, say).
    pub params_changed: bool,
    /// The open editor changed its own size to this.
    pub gui_resize: Option<(u32, u32)>,
}
