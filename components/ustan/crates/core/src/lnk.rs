//! Windows `.lnk` shortcuts.
//!
//! ustan creates desktop entries for the shortcuts a Windows installer drops into its Start Menu
//! folder, so it needs the local target path and the arguments out of each `.lnk`. Only the parts
//! that matter are parsed: the LinkInfo local base path (plus its suffix) and the `ARGUMENTS`
//! StringData entry. Network and control-panel shortcuts have no local target and are skipped.

use crate::{Error, Result};

const HEADER: usize = 0x4C;

#[derive(Debug, PartialEq)]
pub struct Shortcut {
    /// Windows path of the target, e.g. `C:\Program Files\App\app.exe`.
    pub target: String,
    pub args: String,
}

/// Shortcut strings may carry NULs or other control characters (NSIS writes a lone NUL as the
/// "arguments"); they must never reach a .desktop file.
fn clean(s: &str) -> String {
    s.chars().filter(|c| !c.is_control()).collect()
}

fn u16(d: &[u8], at: usize) -> Option<u16> {
    d.get(at..at + 2).map(|b| u16::from_le_bytes([b[0], b[1]]))
}

fn u32(d: &[u8], at: usize) -> Option<u32> {
    d.get(at..at + 4).map(|b| u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
}

fn bad() -> Error {
    Error::Format("corrupt shortcut".into())
}

/// Length in code units of the NUL-terminated string at `at` (`wide`: UTF-16LE).
fn cstr(d: &[u8], at: usize, wide: bool) -> Option<usize> {
    let step = if wide { 2 } else { 1 };
    let mut i = at;
    while i + step <= d.len() {
        if wide {
            if d[i] == 0 && d[i + 1] == 0 {
                return Some((i - at) / 2);
            }
        } else if d[i] == 0 {
            return Some(i - at);
        }
        i += step;
    }
    None
}

/// Append `n` code units at `at` to `out`. `wide` means UTF-16LE.
fn text(d: &[u8], at: usize, n: usize, wide: bool, out: &mut String) -> Option<()> {
    if wide {
        let bytes = n.checked_mul(2)?;
        let raw = d.get(at..at.checked_add(bytes)?)?;
        let units: Vec<u16> = raw.chunks_exact(2).map(|c| u16::from_le_bytes([c[0], c[1]])).collect();
        out.push_str(&String::from_utf16_lossy(&units));
    } else {
        let raw = d.get(at..at.checked_add(n)?)?;
        out.push_str(&String::from_utf8_lossy(raw));
    }
    Some(())
}

pub fn parse(d: &[u8]) -> Result<Shortcut> {
    if d.len() < HEADER || u32(d, 0) != Some(HEADER as u32) {
        return Err(Error::Format("not a .lnk file".into()));
    }
    let flags = u32(d, 0x14).ok_or_else(bad)?;
    let unicode = flags & 0x80 != 0;
    let mut pos = HEADER;

    // An IDList (shell items) may precede the LinkInfo.
    if flags & 1 != 0 {
        let n = u16(d, pos).ok_or_else(bad)? as usize;
        pos = pos.checked_add(2).and_then(|p| p.checked_add(n)).ok_or_else(bad)?;
    }

    let mut target = String::new();
    let mut found = false;
    if flags & 2 != 0 {
        let li = d.get(pos..).ok_or_else(bad)?;
        if li.len() < 28 {
            return Err(bad());
        }
        let size = u32(li, 0).ok_or_else(bad)? as usize;
        if size < 28 || pos.checked_add(size).is_none_or(|e| e > d.len()) {
            return Err(bad());
        }
        let hdr = u32(li, 4).ok_or_else(bad)?;
        let lf = u32(li, 8).ok_or_else(bad)?;
        if lf & 1 != 0 {
            // Local base path (+ suffix), 8-bit in old shortcuts, UTF-16LE in Vista-era ones.
            let wide = hdr >= 0x24;
            let base = u32(li, if wide { 28 } else { 16 }).ok_or_else(bad)? as usize;
            let suf = u32(li, if wide { 32 } else { 24 }).ok_or_else(bad)? as usize;
            let link = &li[..size];
            let bn = cstr(link, base, wide).ok_or_else(bad)?;
            text(link, base, bn, wide, &mut target).ok_or_else(bad)?;
            if suf != 0 {
                let sn = cstr(link, suf, wide).ok_or_else(bad)?;
                text(link, suf, sn, wide, &mut target).ok_or_else(bad)?;
            }
            found = true;
        }
        pos += size;
    }
    if !found {
        return Err(Error::Format("shortcut has no local target".into()));
    }

    // StringData: NAME, RELATIVE_PATH, WORKING_DIR, ARGUMENTS, ICON_LOCATION.
    let mut args = String::new();
    for bit in 2..=6u32 {
        if flags & (1 << bit) == 0 {
            continue;
        }
        let Some(n) = u16(d, pos) else { break };
        let n = n as usize;
        pos = pos.checked_add(2).ok_or_else(bad)?;
        let bytes = if unicode { n.checked_mul(2).ok_or_else(bad)? } else { n };
        if bit == 5 && text(d, pos, n, unicode, &mut args).is_none() {
            return Err(bad());
        }
        pos = pos.checked_add(bytes).ok_or_else(bad)?;
    }

    Ok(Shortcut { target: clean(&target), args: clean(&args).trim().to_string() })
}

#[cfg(test)]
mod tests {
    #[test]
    fn rejects_garbage() {
        assert!(super::parse(b"nope").is_err());
    }

    #[test]
    fn control_characters_are_dropped() {
        assert_eq!(super::clean("C:\\App\\a.exe\0"), "C:\\App\\a.exe");
        assert_eq!(super::clean("\0\x01-x\n"), "-x");
    }

    #[test]
    fn ascii_local_path_with_args() {
        let mut f = [0u8; 0x200];
        f[0..4].copy_from_slice(&0x4Cu32.to_le_bytes());
        f[0x14..0x18].copy_from_slice(&(0x2 | 0x20 | 0x80u32).to_le_bytes()); // LinkInfo + args + unicode
        let li = 0x4C;
        let path = b"C:\\App\\a.exe\0";
        f[li..li + 4].copy_from_slice(&((28 + path.len() + 1) as u32).to_le_bytes());
        f[li + 4..li + 8].copy_from_slice(&28u32.to_le_bytes());
        f[li + 8..li + 12].copy_from_slice(&1u32.to_le_bytes());
        f[li + 16..li + 20].copy_from_slice(&28u32.to_le_bytes());
        f[li + 28..li + 28 + path.len()].copy_from_slice(path);
        // Suffix points at the NUL terminator: an empty string.
        f[li + 24..li + 28].copy_from_slice(&((28 + path.len()) as u32).to_le_bytes());
        let sd = li + 28 + path.len() + 1;
        f[sd..sd + 2].copy_from_slice(&2u16.to_le_bytes());
        f[sd + 2] = b'-';
        f[sd + 4] = b'x';

        let sc = super::parse(&f[..sd + 6]).unwrap();
        assert_eq!(sc.target, "C:\\App\\a.exe");
        assert_eq!(sc.args, "-x");
    }
}
