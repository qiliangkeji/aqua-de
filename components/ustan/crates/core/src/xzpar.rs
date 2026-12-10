//! Parallel `.xz` reading.
//!
//! xz's threaded decoder has no binding in the `liblzma` crate (only the sequential one is
//! exposed), so a multi-Block file is streamed through `xz -dc -T0`: it decodes Blocks on
//! several threads and quietly falls back to one thread when memory is tight, instead of
//! failing. When `xz` is missing — or the file is small enough that a process would cost more
//! than it saves — [`XzPar::open`] returns `None` and the caller uses the in-process
//! sequential decoder.

use std::io::{self, Read};
use std::path::Path;
use std::process::{Child, ChildStdout, Command, Stdio};

/// Below this, spawning a process costs more than the threads save.
const MIN: u64 = 4 << 20;

pub struct XzPar {
    child: Child,
    out: ChildStdout,
}

impl XzPar {
    /// `None` when the file is not worth (or cannot be) decoded out of process.
    pub fn open(path: &Path) -> Option<XzPar> {
        let len = std::fs::metadata(path).ok()?.len();
        if len < MIN {
            return None;
        }
        let mut child = Command::new("xz")
            .args(["-d", "-c", "-T0", "--"])
            .arg(path)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .ok()?;
        let out = child.stdout.take()?;
        Some(XzPar { child, out })
    }
}

impl Read for XzPar {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.out.read(buf)
    }
}

impl Drop for XzPar {
    fn drop(&mut self) {
        // Closing the read end would make xz die of SIGPIPE on its own, but a killed child is
        // reaped here so no zombie is left behind when the user cancels an install.
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn multi_block(data: &[u8], block: u64) -> Vec<u8> {
        let mut b = liblzma::stream::MtStreamBuilder::new();
        b.threads(2).block_size(block).preset(1);
        let s = b.encoder().unwrap();
        let mut w = liblzma::write::XzEncoder::new_stream(Vec::new(), s);
        w.write_all(data).unwrap();
        w.finish().unwrap()
    }

    fn have_xz() -> bool {
        Command::new("xz").arg("--version").stdout(Stdio::null()).stderr(Stdio::null()).status().is_ok_and(|s| s.success())
    }

    #[test]
    fn small_or_missing_files_are_left_to_the_sequential_decoder() {
        let dir = std::env::temp_dir().join(format!("ustan-xzpar-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let one = dir.join("small.xz");
        std::fs::write(&one, multi_block(&[7u8; 5000], 1 << 20)).unwrap();
        assert!(XzPar::open(&one).is_none());
        assert!(XzPar::open(&dir.join("missing.xz")).is_none());
        let _ = std::fs::remove_dir_all(dir);
    }

    #[test]
    fn parallel_read_equals_the_original() {
        if !have_xz() {
            return; // no `xz` here: the sequential fallback is what would be used
        }
        let data: Vec<u8> = (0..8_000_000u32).map(|i| (i.wrapping_mul(2654435761) >> 13) as u8 ^ (i / 1000) as u8).collect();
        let dir = std::env::temp_dir().join(format!("ustan-xzpar-big-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let f = dir.join("a.xz");
        std::fs::write(&f, multi_block(&data, 200_000)).unwrap();
        let mut got = Vec::new();
        XzPar::open(&f).expect("multi-block xz").read_to_end(&mut got).unwrap();
        assert!(got == data);
        let _ = std::fs::remove_dir_all(dir);
    }
}
