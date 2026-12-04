use std::fs::OpenOptions;
use std::io::Write;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use milim_core::{Error, Result};

static PRIVATE_FILE_COUNTER: AtomicU64 = AtomicU64::new(0);

/// Atomically create a file containing secret material.
///
/// The destination must not already exist. Unix files are private from their
/// first write; Windows inherits the ACL of Milim's per-user app-data folder.
pub fn create_private_file(path: &Path, content: &[u8]) -> Result<()> {
    let parent = path
        .parent()
        .ok_or_else(|| Error::InvalidRequest("private file path has no parent directory".into()))?;
    std::fs::create_dir_all(parent)?;
    let file_name = path
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("secret");
    let temp_path = parent.join(format!(
        ".{file_name}.milim-{}-{}.tmp",
        std::process::id(),
        PRIVATE_FILE_COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let mut options = OpenOptions::new();
    options.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(&temp_path)?;
    let result = (|| -> std::io::Result<()> {
        file.write_all(content)?;
        file.sync_all()?;
        drop(file);
        std::fs::hard_link(&temp_path, path)?;
        std::fs::remove_file(&temp_path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&temp_path);
    }
    result.map_err(Into::into)
}

/// Make sure `path` exists as a file only its owner can read or write: create
/// it empty with mode `0600`, or tighten an existing file. Existing content is
/// kept. Windows relies on the ACL of Milim's per-user app-data folder.
pub(crate) fn ensure_owner_only_file(path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        match OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(path)
        {
            Ok(_) => {}
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {
                restrict_to_owner(path)?;
            }
            Err(error) => return Err(error.into()),
        }
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

/// Remove group and other access from an existing file. A missing file is
/// not an error, and neither is a file this account does not own (it cannot
/// change that file's mode, and refusing to open the data would not protect
/// it). Windows: no change.
pub(crate) fn restrict_to_owner(path: &Path) -> Result<()> {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let metadata = match std::fs::metadata(path) {
            Ok(metadata) => metadata,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(error) => return Err(error.into()),
        };
        let mode = metadata.permissions().mode();
        if metadata.is_file() && mode & 0o077 != 0 {
            match std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode & 0o700)) {
                Err(error) if error.kind() != std::io::ErrorKind::PermissionDenied => {
                    return Err(error.into())
                }
                _ => {}
            }
        }
    }
    #[cfg(not(unix))]
    let _ = path;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn owner_only_files_are_created_private_and_existing_ones_are_tightened() {
        use std::os::unix::fs::PermissionsExt;
        let mode = |path: &Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
        let root = std::env::temp_dir().join(format!(
            "milim-owner-only-test-{}-{}",
            std::process::id(),
            PRIVATE_FILE_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir_all(&root).unwrap();

        let fresh = root.join("fresh.db");
        ensure_owner_only_file(&fresh).unwrap();
        assert_eq!(mode(&fresh), 0o600);

        let existing = root.join("existing.db");
        std::fs::write(&existing, b"content").unwrap();
        std::fs::set_permissions(&existing, std::fs::Permissions::from_mode(0o644)).unwrap();
        ensure_owner_only_file(&existing).unwrap();
        assert_eq!(mode(&existing), 0o600);
        assert_eq!(std::fs::read(&existing).unwrap(), b"content");

        // An owner's read-only choice is kept; a missing file is fine.
        std::fs::set_permissions(&existing, std::fs::Permissions::from_mode(0o444)).unwrap();
        restrict_to_owner(&existing).unwrap();
        assert_eq!(mode(&existing), 0o400);
        restrict_to_owner(&root.join("missing.db-wal")).unwrap();
        let _ = std::fs::remove_dir_all(root);
    }

    #[test]
    fn creates_without_overwriting() {
        let root = std::env::temp_dir().join(format!(
            "milim-private-file-test-{}-{}",
            std::process::id(),
            PRIVATE_FILE_COUNTER.fetch_add(1, Ordering::Relaxed)
        ));
        let path = root.join("secret.key");
        create_private_file(&path, b"first").unwrap();
        assert!(create_private_file(&path, b"second").is_err());
        assert_eq!(std::fs::read(&path).unwrap(), b"first");
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            assert_eq!(
                std::fs::metadata(&path).unwrap().permissions().mode() & 0o777,
                0o600
            );
        }
        let _ = std::fs::remove_dir_all(root);
    }
}
