//! Cross-platform on-disk layout.
//!
//! Mirrors milim's `~/.milim` root (config, agents, providers, cache,
//! runtime) and a separate models directory. Honors the same environment
//! overrides where it makes sense:
//!   - `MILIM_HOME`     — override the root (default `~/.milim`)
//!   - `MILIM_MODELS_DIR`   — override the model store (default `<root>/models`)

use std::path::{Path, PathBuf};

/// Resolves and lazily creates the directories milim reads and writes.
#[derive(Debug, Clone)]
pub struct Paths {
    root: PathBuf,
    models: PathBuf,
}

impl Paths {
    /// Build the path set from environment overrides and platform home dir.
    pub fn resolve() -> Self {
        let root = non_empty_env_os("MILIM_HOME")
            .map(PathBuf::from)
            .unwrap_or_else(|| home_dir().join(".milim"));

        let models = non_empty_env_os("MILIM_MODELS_DIR")
            .map(PathBuf::from)
            .unwrap_or_else(|| root.join("models"));

        Self { root, models }
    }

    /// The `~/.milim` root.
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// `<root>/config` — JSON configuration stores.
    pub fn config_dir(&self) -> PathBuf {
        self.root.join("config")
    }

    /// `<root>/config/server.json` — the [`crate::config::ServerConfiguration`].
    pub fn server_config_file(&self) -> PathBuf {
        self.config_dir().join("server.json")
    }

    /// `<root>/settings.json` - user settings for hooks and language servers.
    pub fn settings_file(&self) -> PathBuf {
        self.root.join("settings.json")
    }

    /// `<root>/milim.db` - canonical user state database for syncable profile data.
    pub fn user_db_file(&self) -> PathBuf {
        self.root.join("milim.db")
    }

    /// `<root>/runtime/locks` — coordinator lock files (CLI ↔ daemon).
    pub fn locks_dir(&self) -> PathBuf {
        self.root.join("runtime").join("locks")
    }

    /// `<root>/cache` — disk caches (KV cache, downloads-in-progress).
    pub fn cache_dir(&self) -> PathBuf {
        self.root.join("cache")
    }

    /// The local downloaded model asset store, `<root>/models` unless overridden.
    pub fn models_dir(&self) -> &Path {
        &self.models
    }

    /// Create the root so that only its owner can enter it, and close a root
    /// that an earlier version left open to the group or to other accounts.
    ///
    /// Everything milim stores sits under the root (chats, settings, logs,
    /// encrypted credentials), so on Unix it is created with mode `0700` and
    /// an existing root loses its group and other bits. Windows keeps the
    /// per-user ACL the profile folder already provides.
    pub fn ensure_private_root(&self) -> std::io::Result<()> {
        #[cfg(unix)]
        {
            use std::os::unix::fs::{DirBuilderExt, PermissionsExt};
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(&self.root)?;
            let mode = std::fs::metadata(&self.root)?.permissions().mode();
            if mode & 0o077 != 0 {
                // A root this account does not own (a shared volume, say)
                // cannot be tightened; keep running and say so.
                if let Err(error) = std::fs::set_permissions(
                    &self.root,
                    std::fs::Permissions::from_mode(mode & 0o700),
                ) {
                    eprintln!(
                        "warning: could not restrict {} to its owner: {error}",
                        self.root.display()
                    );
                }
            }
        }
        #[cfg(not(unix))]
        std::fs::create_dir_all(&self.root)?;
        Ok(())
    }

    /// Create the root, config, runtime, cache and models directories. The
    /// root is private to its owner (see [`Paths::ensure_private_root`]).
    pub fn ensure(&self) -> std::io::Result<()> {
        self.ensure_private_root()?;
        for dir in [
            self.config_dir(),
            self.locks_dir(),
            self.cache_dir(),
            self.models.clone(),
        ] {
            std::fs::create_dir_all(dir)?;
        }
        Ok(())
    }
}

fn non_empty_env_os(key: &str) -> Option<std::ffi::OsString> {
    std::env::var_os(key).filter(|v| !v.is_empty())
}

impl Default for Paths {
    fn default() -> Self {
        Self::resolve()
    }
}

/// Best-effort home directory, cross-platform.
fn home_dir() -> PathBuf {
    if let Some(base) = directories::BaseDirs::new() {
        return base.home_dir().to_path_buf();
    }
    // Last-resort fallbacks if no home is configured.
    if let Some(p) = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")) {
        return PathBuf::from(p);
    }
    PathBuf::from(".")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn models_dir_defaults_under_root() {
        // With no env overrides the models dir sits under the root.
        let p = Paths {
            root: PathBuf::from("/tmp/osa"),
            models: PathBuf::from("/tmp/osa/models"),
        };
        assert!(p.models_dir().starts_with(p.root()));
        assert_eq!(
            p.server_config_file(),
            PathBuf::from("/tmp/osa/config/server.json")
        );
    }

    #[cfg(unix)]
    #[test]
    fn data_root_is_created_private_and_a_looser_root_is_tightened() {
        use std::os::unix::fs::PermissionsExt;
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        let base = std::env::temp_dir().join(format!(
            "milim-paths-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let paths = |name: &str| Paths {
            root: base.join(name),
            models: base.join(name).join("models"),
        };

        // A first run creates the root owner-only, subdirectories included.
        let fresh = paths("fresh");
        fresh.ensure().unwrap();
        assert_eq!(mode(fresh.root()), 0o700);
        assert!(fresh.config_dir().is_dir());

        // A root left world-readable by an earlier version is closed on the
        // next start, and its contents are untouched.
        let legacy = paths("legacy");
        std::fs::create_dir_all(legacy.root()).unwrap();
        std::fs::write(legacy.user_db_file(), b"chats").unwrap();
        std::fs::set_permissions(legacy.root(), std::fs::Permissions::from_mode(0o755)).unwrap();
        legacy.ensure_private_root().unwrap();
        assert_eq!(mode(legacy.root()), 0o700);
        assert_eq!(std::fs::read(legacy.user_db_file()).unwrap(), b"chats");

        // An owner's stricter choice is kept.
        std::fs::set_permissions(legacy.root(), std::fs::Permissions::from_mode(0o500)).unwrap();
        legacy.ensure_private_root().unwrap();
        assert_eq!(mode(legacy.root()), 0o500);
        std::fs::set_permissions(legacy.root(), std::fs::Permissions::from_mode(0o700)).unwrap();
        let _ = std::fs::remove_dir_all(base);
    }

    #[test]
    fn user_db_file_defaults_under_root() {
        let p = Paths {
            root: PathBuf::from("/tmp/milim"),
            models: PathBuf::from("/tmp/milim/models"),
        };
        assert_eq!(p.user_db_file(), PathBuf::from("/tmp/milim/milim.db"));
    }
}
