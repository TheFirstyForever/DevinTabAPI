//! Client installation discovery and process detection.

use anyhow::{anyhow, Result};
use std::env;
use std::path::{Path, PathBuf};
use sysinfo::System;

/// Find the webapp assets directory inside a Devin Desktop installation.
///
/// `override_path` is the client's `resources/app` directory. Without an
/// override, the standard Windows installation path is used.
pub fn find_assets_dir(override_path: Option<&Path>) -> Result<PathBuf> {
    let app_root = match override_path {
        Some(path) => path.to_path_buf(),
        None => default_app_root()?,
    };

    let assets = app_root
        .join("out")
        .join("vs")
        .join("workbench")
        .join("devin-webapp-host")
        .join("assets");

    if !assets.is_dir() {
        return Err(anyhow!(
            "assets directory not found: {} (expected under resources\\app)",
            assets.display()
        ));
    }

    Ok(assets)
}

fn default_app_root() -> Result<PathBuf> {
    let local_app_data = env::var_os("LOCALAPPDATA")
        .ok_or_else(|| anyhow!("LOCALAPPDATA is not set; pass --path manually"))?;

    Ok(PathBuf::from(local_app_data)
        .join("Programs")
        .join("Devin")
        .join("resources")
        .join("app"))
}

/// Return true when at least one running process looks like Devin Desktop.
pub fn is_client_running() -> bool {
    let mut system = System::new();
    system.refresh_processes();

    system.processes().values().any(|process| {
        process.name().to_lowercase().contains("devin")
    })
}

/// Locate the devin-toolkit project root (the directory holding `core/` and
/// `plugins/`). Priority:
///   1. the explicit `--project` flag;
///   2. walk up from the running executable: the parent of the first
///      directory named `core-rust` (covers target/debug/devin-tab-cli.exe);
///   3. walk up from the current directory with the same rule;
///   4. fall back to the current directory (plugin scan will yield empty,
///      runtime lookup will fail with a clear skip diagnostic).
pub fn find_project_root(flag: Option<&Path>) -> PathBuf {
    if let Some(path) = flag {
        return path.to_path_buf();
    }

    if let Ok(exe) = env::current_exe() {
        if let Some(root) = project_root_above(&exe) {
            return root;
        }
    }

    if let Ok(cwd) = env::current_dir() {
        if let Some(root) = project_root_above(&cwd) {
            return root;
        }
        return cwd;
    }

    PathBuf::from(".")
}

fn project_root_above(start: &Path) -> Option<PathBuf> {
    let mut current = if start.is_file() {
        start.parent()?.to_path_buf()
    } else {
        start.to_path_buf()
    };

    loop {
        if current.file_name().map(|n| n == "core-rust").unwrap_or(false) {
            return current.parent().map(|p| p.to_path_buf());
        }
        if !current.pop() {
            return None;
        }
    }
}
