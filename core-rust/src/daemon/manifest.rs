//! Scanning and parsing of `~/.devin/tabs/*/devin-tab.json` manifests.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use serde::Deserialize;

use super::dlog;

/// One tab backend the daemon is responsible for.
pub struct BackendTarget {
    /// Tab id from the manifest (`id` field).
    pub id: String,
    /// Fully resolved program path (manifest dir joined with `backend.command`).
    pub program: PathBuf,
    /// Verbatim `backend.args` from the manifest.
    pub args: Vec<String>,
    /// Directory holding the manifest; used as the child's working directory.
    pub workdir: PathBuf,
}

#[derive(Debug, Deserialize)]
struct ManifestFile {
    id: String,
    backend: Option<ManifestBackend>,
}

#[derive(Debug, Deserialize)]
struct ManifestBackend {
    command: String,
    #[serde(default)]
    args: Vec<String>,
}

/// Scan `tabs_dir` for tab subdirectories with valid manifests declaring a backend.
///
/// Every problem (unreadable dir, missing/invalid manifest, malformed backend
/// section, duplicate tab id) is logged and the offending entry skipped — the
/// daemon must start no matter how broken individual tabs are.
pub fn scan(tabs_dir: &Path) -> Vec<BackendTarget> {
    let mut targets = Vec::new();
    let mut seen_ids = HashSet::new();

    let entries = match std::fs::read_dir(tabs_dir) {
        Ok(entries) => entries,
        Err(error) => {
            dlog!("[scan] cannot read {}: {error} — no backends will run", tabs_dir.display());
            return targets;
        }
    };

    for entry in entries.flatten() {
        let dir = entry.path();
        if !dir.is_dir() {
            continue;
        }
        let dir_name = entry.file_name().to_string_lossy().to_string();
        let manifest_path = dir.join("devin-tab.json");
        if !manifest_path.is_file() {
            dlog!("[scan] skipping {dir_name}: no devin-tab.json");
            continue;
        }

        let manifest = match parse_manifest(&manifest_path) {
            Ok(manifest) => manifest,
            Err(error) => {
                dlog!("[scan] skipping {dir_name}: invalid manifest: {error}");
                continue;
            }
        };

        if manifest.id.is_empty() {
            dlog!("[scan] skipping {dir_name}: manifest id is empty");
            continue;
        }

        let Some(backend) = manifest.backend else {
            dlog!("[scan] {} ({}): no backend section — no process", manifest.id, dir_name);
            continue;
        };

        if backend.command.trim().is_empty() {
            dlog!("[scan] {} ({}): backend.command is empty — no process", manifest.id, dir_name);
            continue;
        }

        if !seen_ids.insert(manifest.id.clone()) {
            dlog!("[scan] skipping {dir_name}: duplicate tab id '{}'", manifest.id);
            continue;
        }

        // backend.command resolves relative to the manifest directory.
        // An absolute path is kept as-is by PathBuf::join.
        let program = dir.join(&backend.command);
        dlog!(
            "[scan] tab '{}': backend {} ({} args)",
            manifest.id,
            program.display(),
            backend.args.len()
        );
        targets.push(BackendTarget {
            id: manifest.id,
            program,
            args: backend.args,
            workdir: dir,
        });
    }

    targets
}

fn parse_manifest(path: &Path) -> Result<ManifestFile, String> {
    let raw = std::fs::read_to_string(path).map_err(|error| format!("read failed: {error}"))?;
    serde_json::from_str(&raw).map_err(|error| format!("JSON parse failed: {error}"))
}
