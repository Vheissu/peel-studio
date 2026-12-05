//! Class ids as text.
//!
//! A VST3 class id is 16 bytes, but Windows builds lay them out as a COM
//! GUID (the first three fields little-endian) while other platforms keep
//! them in order. Ids are written as the 32 hex digits of the four 32-bit
//! words the SDK's `INLINE_UID` takes, which name the same plugin on every
//! platform, so a project saved on one opens on another.

use vst3::Steinberg::TUID;

/// The four words of `tuid`, as passed to `INLINE_UID`.
fn words(t: &TUID) -> [u32; 4] {
    let b: [u8; 16] = t.map(|c| c as u8);
    let be = |i: usize| u32::from_be_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
    if cfg!(target_os = "windows") {
        [
            u32::from_le_bytes([b[0], b[1], b[2], b[3]]),
            (u32::from(u16::from_le_bytes([b[4], b[5]])) << 16)
                | u32::from(u16::from_le_bytes([b[6], b[7]])),
            be(8),
            be(12),
        ]
    } else {
        [be(0), be(4), be(8), be(12)]
    }
}

/// The id of class `tuid`: 32 upper-case hex digits.
pub fn id_of(tuid: &TUID) -> String {
    words(tuid).iter().map(|w| format!("{w:08X}")).collect()
}

/// The class id written as `id`, if it is 32 hex digits.
pub fn tuid_of(id: &str) -> Option<TUID> {
    if id.len() != 32 || !id.is_ascii() {
        return None;
    }
    let mut w = [0u32; 4];
    for (i, w) in w.iter_mut().enumerate() {
        *w = u32::from_str_radix(&id[i * 8..i * 8 + 8], 16).ok()?;
    }
    Some(vst3::uid(w[0], w[1], w[2], w[3]))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ids_round_trip_through_the_sdk_layout() {
        let t = vst3::uid(0x6E332252, 0x54224A00, 0xAA69301A, 0xF318797D);
        assert_eq!(id_of(&t), "6E33225254224A00AA69301AF318797D");
        assert_eq!(tuid_of(&id_of(&t)), Some(t));
        assert_eq!(tuid_of("not an id"), None);
        assert_eq!(tuid_of("6e33225254224a00aa69301af318797d"), Some(t));
    }
}
