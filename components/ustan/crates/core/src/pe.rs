//! Windows PE icon extraction.
//!
//! A `.exe` keeps its icons in the resource directory: `RT_GROUP_ICON` describes the sizes and
//! names of the images, and each image lives in its own `RT_ICON` leaf. This module rebuilds a
//! plain `.ico` file out of the first group, which the `image` crate can then turn into a PNG.
//!
//! It is pure header arithmetic over a byte slice: a 200 MB game executable costs only the pages
//! the resource directory points at.

use crate::{Error, Result};

const RT_ICON: u32 = 3;
const RT_GROUP_ICON: u32 = 14;

fn u16(d: &[u8], at: usize) -> Option<u16> {
    d.get(at..at + 2).map(|b| u16::from_le_bytes([b[0], b[1]]))
}

fn u32(d: &[u8], at: usize) -> Option<u32> {
    d.get(at..at + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn corrupt() -> Error {
    Error::Format("corrupt PE resources".into())
}

struct Section {
    va: u32,
    vsize: u32,
    raw: u32,
    rawsize: u32,
}

struct Pe<'a> {
    d: &'a [u8],
    secs: Vec<Section>,
    /// File offset of the resource directory (0 when the image has none).
    res_off: usize,
    res_rva: u32,
}

impl<'a> Pe<'a> {
    fn parse(d: &'a [u8]) -> Option<Pe<'a>> {
        if d.len() < 0x40 || d[0] != b'M' || d[1] != b'Z' {
            return None;
        }
        let lfanew = u32(d, 0x3C)? as usize;
        if lfanew.checked_add(24)? > d.len() || &d[lfanew..lfanew + 4] != b"PE\0\0" {
            return None;
        }
        let nsec = u16(d, lfanew + 6)? as usize;
        let optsize = u16(d, lfanew + 20)? as usize;
        let opt = lfanew.checked_add(24)?;
        let magic = u16(d, opt)?;
        // Data directories start after the fixed part of the optional header.
        let dd = match magic {
            0x20b => opt + 112,
            0x10b => opt + 96,
            _ => return None,
        };
        let rsrc_rva = u32(d, dd + 16)?;
        if nsec > 96 {
            return None;
        }
        let st = opt.checked_add(optsize)?;
        let mut secs = Vec::with_capacity(nsec);
        for i in 0..nsec {
            let s = st.checked_add(i.checked_mul(40)?)?;
            secs.push(Section {
                vsize: u32(d, s + 8)?,
                va: u32(d, s + 12)?,
                rawsize: u32(d, s + 16)?,
                raw: u32(d, s + 20)?,
            });
        }
        let mut pe = Pe { d, secs, res_off: 0, res_rva: rsrc_rva };
        if rsrc_rva != 0 {
            pe.res_off = pe.rva_to_off(rsrc_rva)?;
        }
        Some(pe)
    }

    fn rva_to_off(&self, rva: u32) -> Option<usize> {
        for s in &self.secs {
            let span = s.vsize.max(s.rawsize);
            if rva >= s.va && rva - s.va < span {
                return Some(s.raw as usize + (rva - s.va) as usize);
            }
        }
        None
    }

    /// Entry of the resource directory at `dir` (relative to the resource root) with integer id;
    /// returns the raw offset field (the high bit says "another directory").
    fn entry(&self, dir: u32, id: Option<u32>) -> Option<u32> {
        let base = self.res_off.checked_add(dir as usize)?;
        let named = u16(self.d, base.checked_add(12)?)? as usize;
        let ids = u16(self.d, base.checked_add(14)?)? as usize;
        for i in named..named.checked_add(ids)? {
            let e = base.checked_add(16)?.checked_add(i.checked_mul(8)?)?;
            let name = u32(self.d, e)?;
            let off = u32(self.d, e.checked_add(4)?)?;
            if id.is_none() || Some(name) == id {
                return Some(off);
            }
        }
        None
    }

    /// Follow type -> name -> language and return the (file offset, size) of the leaf.
    fn leaf(&self, rtype: u32, id: Option<u32>) -> Option<(usize, usize)> {
        let t = self.entry(0, Some(rtype))?;
        if t & 0x8000_0000 == 0 {
            return None;
        }
        let n = self.entry(t & 0x7fff_ffff, id)?;
        if n & 0x8000_0000 == 0 {
            return None;
        }
        let l = self.entry(n & 0x7fff_ffff, None)?;
        if l & 0x8000_0000 != 0 {
            return None;
        }
        let de = self.res_off.checked_add(l as usize)?;
        let rva = u32(self.d, de)?;
        let size = u32(self.d, de.checked_add(4)?)? as usize;
        let off = self.rva_to_off(rva)?;
        (off.checked_add(size)? <= self.d.len()).then_some((off, size))
    }
}

/// The executable's first icon group as `.ico` bytes (`None` if it has no icon).
pub fn icon_ico(data: &[u8]) -> Result<Option<Vec<u8>>> {
    let pe = Pe::parse(data).ok_or_else(|| Error::Format("not a PE executable".into()))?;
    if pe.res_rva == 0 {
        return Ok(None);
    }
    let Some((grp_off, grp_size)) = pe.leaf(RT_GROUP_ICON, None) else { return Ok(None) };
    if grp_size < 6 {
        return Err(corrupt());
    }
    let g = &pe.d[grp_off..grp_off + grp_size];
    let count = u16(g, 4).ok_or_else(corrupt)? as usize;
    if count == 0 || 6 + count * 14 > g.len() {
        return Err(corrupt());
    }

    // Resolve every image first: the header needs the sizes before the data can follow.
    let mut images = Vec::with_capacity(count);
    for i in 0..count {
        let e = &g[6 + i * 14..][..14];
        let id = u16(e, 12).ok_or_else(corrupt)? as u32;
        let (off, size) = pe.leaf(RT_ICON, Some(id)).ok_or_else(corrupt)?;
        images.push((e, off, size));
    }

    let mut out = Vec::new();
    out.extend_from_slice(&0u16.to_le_bytes()); // reserved
    out.extend_from_slice(&1u16.to_le_bytes()); // type: icon
    out.extend_from_slice(&(count as u16).to_le_bytes());
    let mut data_off = 6 + count * 16;
    for (e, _, size) in &images {
        let size = u32::try_from(*size).map_err(|_| corrupt())?;
        let at = u32::try_from(data_off).map_err(|_| corrupt())?;
        out.extend_from_slice(&e[..4]); // width, height, colours, reserved
        out.extend_from_slice(&e[4..8]); // planes, bit count
        out.extend_from_slice(&size.to_le_bytes());
        out.extend_from_slice(&at.to_le_bytes());
        data_off += size as usize;
    }
    for (_, off, size) in &images {
        let end = off.checked_add(*size).ok_or_else(corrupt)?;
        out.extend_from_slice(pe.d.get(*off..end).ok_or_else(corrupt)?);
    }
    Ok(Some(out))
}

#[cfg(test)]
mod tests {
    #[test]
    fn rejects_non_pe_and_pe_without_resources() {
        assert!(super::icon_ico(b"hello").is_err());
        let mut h = [0u8; 0x200];
        h[0] = b'M';
        h[1] = b'Z';
        h[0x3C..0x40].copy_from_slice(&0x80u32.to_le_bytes());
        h[0x80..0x84].copy_from_slice(b"PE\0\0");
        h[0x80 + 20..0x80 + 22].copy_from_slice(&0xF0u16.to_le_bytes());
        h[0x98..0x9A].copy_from_slice(&0x20bu16.to_le_bytes());
        assert_eq!(super::icon_ico(&h).unwrap(), None);
    }

    /// A 32x32 icon behind the full type -> name -> language tree.
    #[test]
    fn rebuilds_an_ico_from_the_resource_tree() {
        let mut f = vec![0u8; 0x420];
        f[0] = b'M';
        f[1] = b'Z';
        f[0x3C..0x40].copy_from_slice(&0x80u32.to_le_bytes());
        f[0x80..0x84].copy_from_slice(b"PE\0\0");
        f[0x86..0x88].copy_from_slice(&1u16.to_le_bytes()); // one section
        f[0x94..0x96].copy_from_slice(&0xF0u16.to_le_bytes()); // optional header size
        f[0x98..0x9A].copy_from_slice(&0x10bu16.to_le_bytes()); // PE32
        f[0x108..0x10C].copy_from_slice(&0x1000u32.to_le_bytes()); // resource RVA
        // Section: RVA 0x1000 -> file 0x200, 0x400 bytes.
        let s = 0x98 + 0xF0;
        f[s + 8..s + 12].copy_from_slice(&0x400u32.to_le_bytes());
        f[s + 12..s + 16].copy_from_slice(&0x1000u32.to_le_bytes());
        f[s + 16..s + 20].copy_from_slice(&0x400u32.to_le_bytes());
        f[s + 20..s + 24].copy_from_slice(&0x200u32.to_le_bytes());

        fn w16(f: &mut [u8], at: usize, v: u16) {
            f[at..at + 2].copy_from_slice(&v.to_le_bytes());
        }
        fn w32(f: &mut [u8], at: usize, v: u32) {
            f[at..at + 4].copy_from_slice(&v.to_le_bytes());
        }

        // Root: two types (14 = group icon, 3 = icon).
        w16(&mut f, 0x20C, 0);
        w16(&mut f, 0x20E, 2);
        w32(&mut f, 0x210, 14);
        w32(&mut f, 0x214, 0x8000_0020);
        w32(&mut f, 0x218, 3);
        w32(&mut f, 0x21C, 0x8000_0060);
        // 14 -> id 1 -> language 0x409 -> data entry at 0x258.
        w16(&mut f, 0x22C, 0);
        w16(&mut f, 0x22E, 1);
        w32(&mut f, 0x230, 1);
        w32(&mut f, 0x234, 0x8000_0040);
        w16(&mut f, 0x24C, 0);
        w16(&mut f, 0x24E, 1);
        w32(&mut f, 0x250, 0x409);
        w32(&mut f, 0x254, 0x58);
        w32(&mut f, 0x258, 0x1200); // RVA of the group
        w32(&mut f, 0x25C, 20);
        // 3 -> id 2 -> language 0x409 -> data entry at 0x298.
        w16(&mut f, 0x26C, 0);
        w16(&mut f, 0x26E, 1);
        w32(&mut f, 0x270, 2);
        w32(&mut f, 0x274, 0x8000_0080);
        w16(&mut f, 0x28C, 0);
        w16(&mut f, 0x28E, 1);
        w32(&mut f, 0x290, 0x409);
        w32(&mut f, 0x294, 0x98);
        w32(&mut f, 0x298, 0x1214); // RVA of the image
        w32(&mut f, 0x29C, 8);

        // GRPICONDIR: one 32x32 32-bit image, id 2.
        w16(&mut f, 0x400, 0);
        w16(&mut f, 0x402, 1);
        w16(&mut f, 0x404, 1);
        f[0x406] = 32;
        f[0x407] = 32;
        f[0x408] = 0;
        f[0x409] = 0;
        w16(&mut f, 0x40A, 1); // planes
        w16(&mut f, 0x40C, 32); // bit count
        w32(&mut f, 0x40E, 8); // bytes
        w16(&mut f, 0x412, 2); // icon id
        f[0x414..0x41C].copy_from_slice(b"\x89PNG\r\n\x1a\n");

        let ico = super::icon_ico(&f).unwrap().expect("one icon group");
        assert_eq!(&ico[..6], &[0, 0, 1, 0, 1, 0]);
        assert_eq!(&ico[6..10], &[32, 32, 0, 0]);
        assert_eq!(&ico[10..12], &1u16.to_le_bytes()); // planes
        assert_eq!(&ico[12..14], &32u16.to_le_bytes()); // bit count
        assert_eq!(&ico[14..18], &8u32.to_le_bytes()); // size
        assert_eq!(&ico[18..22], &22u32.to_le_bytes()); // data offset
        assert_eq!(&ico[22..], b"\x89PNG\r\n\x1a\n");
    }
}
