//! `ar` archives — the container a `.deb` is packed in.
//!
//! Only what a `.deb` needs: walk the 60-byte member headers and return the byte range of one
//! member. Names are stored space padded and often end in `/`; a trailing `*` in `name` means
//! "prefix match", which is how `data.tar.xz` / `data.tar.zst` are found without knowing the
//! compression up front.

use crate::{Error, Result};
use std::ops::Range;

const MAGIC: &[u8; 8] = b"!<arch>\n";
const HDR: usize = 60;

/// Returns the byte range of member `name` (trailing `*` = prefix match).
pub fn find(data: &[u8], name: &str) -> Result<Range<usize>> {
    if data.len() < MAGIC.len() || &data[..MAGIC.len()] != MAGIC {
        return Err(Error::Format("not an ar archive".into()));
    }
    let (prefix, pat) = match name.strip_suffix('*') {
        Some(p) => (true, p.as_bytes()),
        None => (false, name.as_bytes()),
    };

    let mut pos = MAGIC.len();
    while pos + HDR <= data.len() {
        let h = &data[pos..pos + HDR];
        if h[58] != b'`' || h[59] != b'\n' {
            return Err(Error::Format("truncated ar archive".into()));
        }
        let raw = std::str::from_utf8(&h[..16]).map_err(|_| Error::Format("bad ar member name".into()))?;
        let clean = raw.trim_end_matches(' ').trim_end_matches('/');
        let size: usize = std::str::from_utf8(&h[48..58])
            .map_err(|_| Error::Format("bad ar member size".into()))?
            .trim()
            .parse()
            .map_err(|_| Error::Format("bad ar member size".into()))?;

        let body = pos + HDR;
        let end = body.checked_add(size).ok_or_else(|| Error::Format("bad ar member size".into()))?;
        if end > data.len() {
            return Err(Error::Format("truncated ar archive".into()));
        }
        let hit = if prefix { clean.as_bytes().starts_with(pat) } else { clean.as_bytes() == pat };
        if hit {
            return Ok(body..end);
        }
        // Members are 2-byte aligned; the padding byte is not part of the member.
        pos = end + (size & 1);
    }
    Err(Error::Format(format!("member `{name}` not found")))
}

#[cfg(test)]
mod tests {
    #[test]
    fn finds_member() {
        let a = b"!<arch>\ndebian-binary   0           0     0     100644  4         `\n2.0\n";
        let r = super::find(a, "debian-binary").unwrap();
        assert_eq!(&a[r], b"2.0\n");
        assert!(super::find(a, "x").is_err());
    }

    #[test]
    fn prefix_match_and_alignment() {
        let mut a = Vec::from(&b"!<arch>\n"[..]);
        let mut member = |name: &str, body: &[u8]| {
            let hdr = format!("{name:<16}0           0     0     100644  {:<10}`\n", body.len());
            a.extend_from_slice(hdr.as_bytes());
            a.extend_from_slice(body);
            if body.len() % 2 == 1 {
                a.push(b'\n');
            }
        };
        member("debian-binary", b"2.0\n");
        member("data.tar.gz/", b"xyz");
        let r = super::find(&a, "data.tar*").unwrap();
        assert_eq!(&a[r], b"xyz");
        assert!(super::find(&a, "control.tar*").is_err());
        assert!(super::find(b"not an archive", "x").is_err());
    }
}
