//! Backup and restore helpers for patched asset files.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// Create `path.bak` once. Existing backups are never overwritten.
pub fn backup_once(path: &Path) -> io::Result<bool> {
    let backup_path = backup_path(path);
    if backup_path.exists() {
        return Ok(false);
    }

    fs::copy(path, backup_path)?;
    Ok(true)
}

/// Outcome of restoring one file from its backup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RestoreOutcome {
    Restored,
    BackupMissing,
    Failed(String),
}

/// Restore result for one asset file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RestoreResult {
    pub file: PathBuf,
    pub outcome: RestoreOutcome,
}

/// Restore each file by copying its `.bak` sibling back over the original.
pub fn restore(files: &[PathBuf]) -> Vec<RestoreResult> {
    files
        .iter()
        .map(|file| {
            let backup = backup_path(file);
            let outcome = if !backup.exists() {
                RestoreOutcome::BackupMissing
            } else {
                match fs::copy(&backup, file) {
                    Ok(_) => RestoreOutcome::Restored,
                    Err(error) => RestoreOutcome::Failed(error.to_string()),
                }
            };

            RestoreResult {
                file: file.clone(),
                outcome,
            }
        })
        .collect()
}

fn backup_path(path: &Path) -> PathBuf {
    let mut backup = path.as_os_str().to_os_string();
    backup.push(".bak");
    PathBuf::from(backup)
}
