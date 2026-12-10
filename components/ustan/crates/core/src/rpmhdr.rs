//! RPM header parsing: where the payload starts, and the few string tags ustan displays.
//!
//! An RPM is a 96-byte lead, a signature header, an 8-byte aligned main header and then the
//! compressed cpio payload. Both headers use the same layout: a 16-byte intro followed by a
//! 16-byte index entry per tag, then a store that the entries point into.

use crate::{Error, Result};

const LEAD: usize = 96;
const HDR_MAGIC: &[u8; 4] = b"\x8e\xad\xe8\x01";
const LEAD_MAGIC: &[u8; 4] = b"\xed\xab\xee\xdb";

fn u32be(d: &[u8], at: usize) -> Option<u32> {
    d.get(at..at + 4).map(|b| u32::from_be_bytes([b[0], b[1], b[2], b[3]]))
}

struct Header {
    nindex: usize,
    /// File offset of the data store the index entries point into.
    store: usize,
    /// File offset right after the store.
    end: usize,
}

fn header(d: &[u8], at: usize) -> Option<Header> {
    if at.checked_add(16)? > d.len() || d.get(at..at + 4)? != HDR_MAGIC {
        return None;
    }
    let nindex = u32be(d, at + 8)? as usize;
    let hsize = u32be(d, at + 12)? as usize;
    let store = at.checked_add(16)?.checked_add(nindex.checked_mul(16)?)?;
    if nindex > 100_000 || store.checked_add(hsize)? > d.len() {
        return None;
    }
    Some(Header { nindex, store, end: store + hsize })
}

fn main_header_offset(d: &[u8]) -> Option<usize> {
    if d.len() < LEAD || d.get(..4)? != LEAD_MAGIC {
        return None;
    }
    let sig = header(d, LEAD)?;
    // The main header starts right after the signature header, padded to 8 bytes.
    Some((sig.end + 7) & !7)
}

/// Offset of the compressed cpio payload (right after the main header).
pub fn payload_offset(d: &[u8]) -> Result<usize> {
    if d.len() < LEAD || d.get(..4) != Some(LEAD_MAGIC) {
        return Err(Error::Format("not an RPM file".into()));
    }
    let truncated = || Error::Format("truncated RPM header".into());
    let at = main_header_offset(d).ok_or_else(truncated)?;
    let h = header(d, at).ok_or_else(truncated)?;
    Ok(h.end)
}

/// A string tag of the main header (`NAME`, `VERSION`, ...). `None` when absent or unreadable.
pub fn string(d: &[u8], tag: u32) -> Option<String> {
    let at = main_header_offset(d)?;
    let h = header(d, at)?;
    for i in 0..h.nindex {
        let e = at.checked_add(16)?.checked_add(i.checked_mul(16)?)?;
        if u32be(d, e)? != tag {
            continue;
        }
        // STRING, I18NSTRING, or the first element of a STRING_ARRAY.
        let typ = u32be(d, e + 4)?;
        if typ != 6 && typ != 9 && typ != 8 {
            return None;
        }
        let off = u32be(d, e + 8)? as usize;
        let start = h.store.checked_add(off)?;
        if start >= h.end {
            return None;
        }
        let tail = d.get(start..h.end)?;
        let len = tail.iter().position(|b| *b == 0).unwrap_or(tail.len());
        return Some(String::from_utf8_lossy(&tail[..len]).into_owned());
    }
    None
}

#[cfg(test)]
mod tests {
    use super::{HDR_MAGIC, LEAD_MAGIC};

    #[test]
    fn parses_a_tiny_hand_made_rpm() {
        let mut f = [0u8; 512];
        f[..4].copy_from_slice(LEAD_MAGIC);
        // Signature header: no entries, so it ends at 112 (already 8-aligned).
        f[96..100].copy_from_slice(HDR_MAGIC);
        // Main header at 112: one NAME entry, store "hello\0".
        f[112..116].copy_from_slice(HDR_MAGIC);
        f[120..124].copy_from_slice(&1u32.to_be_bytes()); // nindex
        f[124..128].copy_from_slice(&6u32.to_be_bytes()); // store size
        f[128..132].copy_from_slice(&1000u32.to_be_bytes()); // tag NAME
        f[132..136].copy_from_slice(&6u32.to_be_bytes()); // type STRING
        f[136..140].copy_from_slice(&0u32.to_be_bytes()); // offset
        f[140..144].copy_from_slice(&1u32.to_be_bytes()); // count
        f[144..150].copy_from_slice(b"hello\0");

        assert_eq!(super::payload_offset(&f).unwrap(), 150);
        assert_eq!(super::string(&f, 1000).as_deref(), Some("hello"));
        assert_eq!(super::string(&f, 1001), None);
        assert!(super::payload_offset(b"junk").is_err());
    }
}
