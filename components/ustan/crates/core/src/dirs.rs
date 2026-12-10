use std::path::{Path, PathBuf};

/// Where ustan puts things. Everything is per-user, nothing needs root.
#[derive(Debug, Clone)]
pub struct Dirs {
    /// Where apps are unpacked: `~/.local/opt` by default, or a folder the user picked.
    pub opt: PathBuf,
    /// Where command symlinks go: always `~/.local/bin`, so PATH keeps working even when the
    /// payload lives on another disk.
    pub bin: PathBuf,
    pub apps: PathBuf,
    pub state: PathBuf,
}

impl Dirs {
    pub fn under(home: &Path) -> Self {
        Dirs {
            opt: home.join(".local/opt"),
            bin: home.join(".local/bin"),
            apps: home.join(".local/share/applications"),
            state: home.join(".local/share/ustan"),
        }
    }

    pub fn from_env() -> Self {
        let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_else(|| ".".into()));
        let mut d = Self::under(&home);
        // A relative or root path in the config is ignored: apps must land in a real folder.
        if let Some(root) = crate::config::load(&d).install_root {
            let root = expand(root);
            if root.is_absolute() && root != Path::new("/") {
                d.opt = root;
            }
        }
        d
    }

    /// The same menus, manifests and `bin`, but payloads under `root`.
    pub fn with_install_root(&self, root: impl Into<PathBuf>) -> Self {
        let mut d = self.clone();
        d.opt = expand(root.into());
        d
    }

    /// `~/.local/opt` whatever the config says: what the GUI's "reset" goes back to.
    pub fn default_root() -> PathBuf {
        let home = PathBuf::from(std::env::var_os("HOME").unwrap_or_else(|| ".".into()));
        Self::under(&home).opt
    }

    /// The folders an existing app was installed into, even if the default has changed since.
    pub fn for_app(&self, root: Option<&str>) -> Self {
        match root {
            Some(r) if !r.is_empty() => self.with_install_root(r),
            _ => self.clone(),
        }
    }

    /// Creates the payload folder and proves it is writable, so an install fails before anything
    /// is unpacked instead of half-way through.
    pub fn prepare_install_root(&self) -> crate::Result<()> {
        if !self.opt.is_absolute() {
            return Err(crate::Error::Format("the install folder must be an absolute path".into()));
        }
        std::fs::create_dir_all(&self.opt)?;
        let probe = self.opt.join(".ustan-write-test");
        std::fs::write(&probe, b"")?;
        let _ = std::fs::remove_file(&probe);
        Ok(())
    }
}

/// `~/Apps` -> `/home/me/Apps`. Anything else is returned unchanged.
pub fn expand(p: PathBuf) -> PathBuf {
    if let Ok(rest) = p.strip_prefix("~") {
        if let Some(home) = std::env::var_os("HOME") {
            return PathBuf::from(home).join(rest);
        }
    }
    p
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn custom_root_moves_only_the_payload() {
        let d = Dirs::under(Path::new("/home/me"));
        let c = d.with_install_root("/mnt/games");
        assert_eq!(c.opt, PathBuf::from("/mnt/games"));
        assert_eq!(c.bin, PathBuf::from("/home/me/.local/bin"));
        assert_eq!(c.apps, d.apps);
        assert_eq!(c.state, d.state);
        assert_eq!(c.for_app(None).opt, PathBuf::from("/mnt/games"));
        assert_eq!(c.for_app(Some("/opt/old")).opt, PathBuf::from("/opt/old"));
    }
}
