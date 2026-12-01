//! Signature file loading and deserialization.

use anyhow::{Context, Result};
use serde::Deserialize;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

/// One regex-based patch rule from signatures.toml.
///
/// Mirrors the FINAL toml format documented at the top of signatures.toml:
/// files are resolved dynamically by `file_glob` (one `*` wildcard) inside the
/// assets directory, optionally discriminated by the `file_hint` substring.
#[derive(Debug, Clone, Deserialize)]
#[allow(dead_code)]
pub struct Rule {
    pub id: String,
    pub description: String,
    pub file_glob: String,
    #[serde(default)]
    pub file_hint: Option<String>,
    pub pattern: String,
    pub replacement_template: String,
    /// Rust regex (never a plain string by contract) detecting the
    /// already-patched state. Checked BEFORE `pattern`.
    pub marker: String,
    #[serde(default = "default_enabled")]
    pub enabled: bool,
}

#[derive(Debug, Deserialize)]
struct SignatureDocument {
    #[serde(default)]
    rule: Vec<Rule>,
}

fn default_enabled() -> bool {
    true
}

/// Load patch rules using override → user file → embedded default priority.
pub fn load_signatures(path_override: Option<&Path>) -> Result<Vec<Rule>> {
    if let Some(path) = path_override {
        let text = read_signature_file(path)?;
        return parse_signatures(&text, &path.display().to_string());
    }

    if let Some(path) = user_signatures_path() {
        if path.is_file() {
            let text = read_signature_file(&path)?;
            return parse_signatures(&text, &path.display().to_string());
        }
    }

    parse_signatures(include_str!("../signatures.toml"), "embedded signatures.toml")
}

fn user_signatures_path() -> Option<PathBuf> {
    env::var_os("USERPROFILE")
        .or_else(|| env::var_os("HOME"))
        .map(PathBuf::from)
        .map(|home| home.join(".devin").join("signatures.toml"))
}

fn read_signature_file(path: &Path) -> Result<String> {
    fs::read_to_string(path)
        .with_context(|| format!("failed to read signatures file: {}", path.display()))
}

fn parse_signatures(text: &str, source: &str) -> Result<Vec<Rule>> {
    let document: SignatureDocument =
        toml::from_str(text).with_context(|| format!("failed to parse signatures from {source}"))?;
    Ok(document.rule)
}
