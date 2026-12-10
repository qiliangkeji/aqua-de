//! The three things ustan needs to know about ELF64 little-endian files:
//! where the file's own contents end (AppImage appends a squashfs there), where a named section
//! is (AppImage's `.upd_info`), and which shared libraries the program needs (`DT_NEEDED`).
//!
//! All of it is header arithmetic: no allocation is done per section and only the bytes that
//! are actually pointed at are touched.

use crate::{Error, Result};
use std::ops::Range;

const EHDR: usize = 64;

fn u16(data: &[u8], at: usize) -> Option<u16> {
    data.get(at..at + 2).map(|b| u16::from_le_bytes([b[0], b[1]]))
}

fn u32(data: &[u8], at: usize) -> Option<u32> {
    data.get(at..at + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn u64(data: &[u8], at: usize) -> Option<u64> {
    data.get(at..at + 8).map(|b| u64::from_le_bytes(b.try_into().unwrap()))
}

fn i64(data: &[u8], at: usize) -> Option<i64> {
    u64(data, at).map(|v| v as i64)
}

/// `\x7fELF`, 64-bit, little-endian — the only flavour every desktop runs.
fn header(data: &[u8]) -> Result<()> {
    if data.len() < EHDR || &data[..4] != b"\x7fELF" {
        return Err(Error::Format("not an ELF file".into()));
    }
    if data[4] != 2 || data[5] != 1 {
        return Err(Error::Format("only ELF64 little-endian is supported".into()));
    }
    Ok(())
}

/// Offset where an ELF64-LE file's own contents end (AppImage squashfs starts here).
pub fn end(data: &[u8]) -> Result<u64> {
    header(data)?;
    let shoff = u64(data, 0x28).ok_or_else(truncated)?;
    let shentsize = u16(data, 0x3A).ok_or_else(truncated)? as u64;
    let shnum = u16(data, 0x3C).ok_or_else(truncated)? as u64;
    let e = shoff.saturating_add(shentsize.saturating_mul(shnum));
    if e > data.len() as u64 {
        return Err(truncated());
    }
    Ok(e)
}

fn truncated() -> Error {
    Error::Format("truncated ELF file".into())
}

/// Byte range of a named section, or `None` when the file has no such section.
pub fn section(data: &[u8], name: &str) -> Option<Range<usize>> {
    if header(data).is_err() {
        return None;
    }
    let shoff = u64(data, 0x28)?;
    let shentsize = u16(data, 0x3A)? as u64;
    let shnum = u16(data, 0x3C)? as u64;
    let shstrndx = u16(data, 0x3E)? as u64;
    if shentsize < 64 || shstrndx >= shnum {
        return None;
    }
    if shoff.checked_add(shentsize.checked_mul(shnum)?)? > data.len() as u64 {
        return None;
    }

    let strhdr = usize::try_from(shoff + shstrndx * shentsize).ok()?;
    let stroff = usize::try_from(u64(data, strhdr + 0x18)?).ok()?;
    let strsize = usize::try_from(u64(data, strhdr + 0x20)?).ok()?;
    let strtab = data.get(stroff..stroff.checked_add(strsize)?)?;

    for i in 0..shnum {
        let h = usize::try_from(shoff + i * shentsize).ok()?;
        let n = u32(data, h)? as usize;
        let tail = strtab.get(n..)?;
        let nm = &tail[..tail.iter().position(|b| *b == 0).unwrap_or(tail.len())];
        if nm == name.as_bytes() {
            let off = usize::try_from(u64(data, h + 0x18)?).ok()?;
            let sz = usize::try_from(u64(data, h + 0x20)?).ok()?;
            return Some(off..off.checked_add(sz)?);
        }
    }
    None
}

/// Shared libraries (`DT_NEEDED`) of an ELF executable held in memory. (`.dynamic` often sits at
/// the *end* of big binaries, so the whole image is needed; use [`crate::elf_file::needed_of_file`]
/// to avoid reading it.)
pub fn needed(data: &[u8]) -> Result<Vec<String>> {
    header(data)?;
    let phoff = u64(data, 0x20).ok_or_else(truncated)?;
    let phentsize = u16(data, 0x36).ok_or_else(truncated)? as u64;
    let phnum = u16(data, 0x38).ok_or_else(truncated)? as u64;
    if phentsize < 56 {
        return Err(truncated());
    }
    if phoff.saturating_add(phentsize.saturating_mul(phnum)) > data.len() as u64 {
        return Err(truncated());
    }

    let mut dyn_seg: Option<(u64, u64)> = None;
    for i in 0..phnum {
        let h = (phoff + i * phentsize) as usize;
        if u32(data, h) == Some(2) {
            // PT_DYNAMIC
            dyn_seg = Some((u64(data, h + 0x08).ok_or_else(truncated)?, u64(data, h + 0x20).ok_or_else(truncated)?));
        }
    }
    // A static executable has no PT_DYNAMIC and needs nothing.
    let Some((dyn_off, dyn_len)) = dyn_seg else { return Ok(Vec::new()) };
    if dyn_off.saturating_add(dyn_len) > data.len() as u64 {
        return Err(truncated());
    }
    let dyn_off = dyn_off as usize;
    let dyn_end = (dyn_off as u64 + dyn_len) as usize;

    // First pass: DT_STRTAB gives the virtual address of the string table.
    let mut strtab_va = 0u64;
    let mut p = dyn_off;
    while p + 16 <= dyn_end {
        let tag = i64(data, p).ok_or_else(truncated)?;
        if tag == 0 {
            break;
        }
        if tag == 5 {
            strtab_va = u64(data, p + 8).ok_or_else(truncated)?;
        }
        p += 16;
    }
    if strtab_va == 0 {
        return Ok(Vec::new());
    }

    // Virtual address -> file offset through the PT_LOAD segments.
    let mut strtab_off: Option<u64> = None;
    for i in 0..phnum {
        let h = (phoff + i * phentsize) as usize;
        if u32(data, h) != Some(1) {
            // PT_LOAD
            continue;
        }
        let off = u64(data, h + 0x08).ok_or_else(truncated)?;
        let va = u64(data, h + 0x10).ok_or_else(truncated)?;
        let fsz = u64(data, h + 0x20).ok_or_else(truncated)?;
        if strtab_va >= va && strtab_va - va < fsz {
            strtab_off = Some(off + (strtab_va - va));
            break;
        }
    }
    let strtab_off = strtab_off.ok_or_else(truncated)?;
    if strtab_off >= data.len() as u64 {
        return Err(truncated());
    }

    let mut libs = Vec::new();
    let mut p = dyn_off;
    while p + 16 <= dyn_end {
        let tag = i64(data, p).ok_or_else(truncated)?;
        if tag == 0 {
            break;
        }
        if tag == 1 {
            // DT_NEEDED
            let name_off = strtab_off + u64(data, p + 8).ok_or_else(truncated)?;
            let start = usize::try_from(name_off).map_err(|_| truncated())?;
            let tail = data.get(start..).ok_or_else(truncated)?;
            let len = tail.iter().position(|b| *b == 0).unwrap_or(tail.len());
            libs.push(String::from_utf8_lossy(&tail[..len]).into_owned());
        }
        p += 16;
    }
    Ok(libs)
}

#[cfg(test)]
mod tests {
    #[test]
    fn end_of_a_minimal_header() {
        let mut h = [0u8; 128];
        h[..4].copy_from_slice(b"\x7fELF");
        h[4] = 2;
        h[5] = 1;
        h[0x28..0x30].copy_from_slice(&64u64.to_le_bytes());
        h[0x3A..0x3C].copy_from_slice(&64u16.to_le_bytes());
        h[0x3C..0x3E].copy_from_slice(&1u16.to_le_bytes());
        assert_eq!(super::end(&h).unwrap(), 128);
        assert!(super::end(b"nope").is_err());
    }

    #[test]
    fn section_lookup_finds_a_named_section() {
        let mut f = [0u8; 512];
        f[..4].copy_from_slice(b"\x7fELF");
        f[4] = 2;
        f[5] = 1;
        // Section headers at 256: [0] null, [1] .shstrtab, [2] .upd_info.
        f[0x28..0x30].copy_from_slice(&256u64.to_le_bytes());
        f[0x3A..0x3C].copy_from_slice(&64u16.to_le_bytes());
        f[0x3C..0x3E].copy_from_slice(&3u16.to_le_bytes());
        f[0x3E..0x40].copy_from_slice(&1u16.to_le_bytes());
        let names: &[u8] = b"\x00.shstrtab\x00.upd_info\x00";
        f[100..100 + names.len()].copy_from_slice(names);
        f[256 + 64..256 + 68].copy_from_slice(&1u32.to_le_bytes()); // name offset of .shstrtab
        f[256 + 64 + 0x18..256 + 64 + 0x20].copy_from_slice(&100u64.to_le_bytes());
        f[256 + 64 + 0x20..256 + 64 + 0x28].copy_from_slice(&(names.len() as u64).to_le_bytes());
        f[256 + 128..256 + 132].copy_from_slice(&11u32.to_le_bytes()); // ".upd_info"
        f[256 + 128 + 0x18..256 + 128 + 0x20].copy_from_slice(&40u64.to_le_bytes());
        f[256 + 128 + 0x20..256 + 128 + 0x28].copy_from_slice(&16u64.to_le_bytes());
        assert_eq!(super::section(&f, ".upd_info"), Some(40..56));
        assert_eq!(super::section(&f, ".nope"), None);
    }

    #[test]
    fn static_elf_needs_nothing() {
        let mut h = [0u8; 128];
        h[..4].copy_from_slice(b"\x7fELF");
        h[4] = 2;
        h[5] = 1;
        h[0x20..0x28].copy_from_slice(&64u64.to_le_bytes()); // phoff
        h[0x36..0x38].copy_from_slice(&56u16.to_le_bytes());
        h[0x38..0x3A].copy_from_slice(&1u16.to_le_bytes());
        assert!(super::needed(&h).unwrap().is_empty());
        assert!(super::needed(b"nope").is_err());
    }

    #[test]
    fn needed_libs_are_resolved_through_pt_load() {
        let mut f = [0u8; 0x400];
        f[..4].copy_from_slice(b"\x7fELF");
        f[4] = 2;
        f[5] = 1;
        f[0x20..0x28].copy_from_slice(&0x40u64.to_le_bytes()); // e_phoff
        f[0x36..0x38].copy_from_slice(&56u16.to_le_bytes()); // e_phentsize
        f[0x38..0x3A].copy_from_slice(&2u16.to_le_bytes()); // e_phnum

        // PT_LOAD: the whole file at virtual address 0.
        let p0 = 0x40;
        f[p0..p0 + 4].copy_from_slice(&1u32.to_le_bytes());
        f[p0 + 0x08..p0 + 0x10].copy_from_slice(&0u64.to_le_bytes()); // offset
        f[p0 + 0x10..p0 + 0x18].copy_from_slice(&0u64.to_le_bytes()); // vaddr
        f[p0 + 0x20..p0 + 0x28].copy_from_slice(&0x400u64.to_le_bytes()); // filesz
        // PT_DYNAMIC at 0x200.
        let p1 = p0 + 56;
        f[p1..p1 + 4].copy_from_slice(&2u32.to_le_bytes());
        f[p1 + 0x08..p1 + 0x10].copy_from_slice(&0x200u64.to_le_bytes());
        f[p1 + 0x20..p1 + 0x28].copy_from_slice(&0x40u64.to_le_bytes());

        let dyn_entries = [(1u64, 0u64), (1u64, 10u64), (5u64, 0x300u64), (0u64, 0u64)];
        for (i, (tag, val)) in dyn_entries.iter().enumerate() {
            let at = 0x200 + i * 16;
            f[at..at + 8].copy_from_slice(&(*tag as i64).to_le_bytes());
            f[at + 8..at + 16].copy_from_slice(&val.to_le_bytes());
        }
        f[0x300..0x300 + 20].copy_from_slice(b"libc.so.6\0libm.so.6\0");
        assert_eq!(super::needed(&f).unwrap(), ["libc.so.6", "libm.so.6"]);
    }
}
