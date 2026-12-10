//! [`crate::elf::needed`] for a file on disk.
//!
//! `.dynamic` often sits at the very end of a large executable, so reading "just the headers"
//! would still miss it. Mapping the file lets the kernel page in only the sections that are
//! actually touched — a 500 MB program costs a few hundred KB of resident memory here.

use crate::Result;
use std::path::Path;

pub fn needed_of_file(path: &Path) -> Result<Vec<String>> {
    let f = std::fs::File::open(path)?;
    // SAFETY: read-only mapping. A concurrent truncation could fault; these are local,
    // user-installed files, which is the same trade-off `file(1)` and friends make.
    let map = unsafe { memmap2::Mmap::map(&f)? };
    crate::elf::needed(&map)
}

#[cfg(test)]
mod tests {
    #[test]
    fn needed_libs_of_a_real_executable() {
        // the test binary is a dynamically linked ELF: it must at least need libc
        let libs = super::needed_of_file(&std::env::current_exe().unwrap()).unwrap();
        assert!(libs.iter().any(|l| l.starts_with("libc.so")), "{libs:?}");
    }
}
