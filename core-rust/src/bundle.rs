//! Runtime/plugin bundle injection — a port of core/patch.py.
//!
//! The bundle (runtime + every plugin, each wrapped in literal ASCII marker
//! lines) is injected once into the WorkspaceTabPanel chunk immediately
//! BEFORE the last occurrence of `export{` (rfind semantics). Injected blocks
//! are wrapped in DTA markers so they can be stripped and refreshed later.
//!
//! NOTE ON REFRESH SEMANTICS: like the python reference, every apply strips
//! the previous injection and re-injects fresh runtime+plugin code, so
//! iterations propagate without a manual restore. Unlike the python
//! reference — which leaked one separator newline per cycle, growing the
//! file — strip_injected() consumes the newline runs surrounding the
//! markers, making repeat applies byte-idempotent: same inputs in, same
//! bytes out.

use crate::backup;
use crate::patcher::{read_universal, write_text_mode};
use std::fs;
use std::path::{Path, PathBuf};

pub const RUNTIME_BEGIN: &str = ";// ==== DTA-RUNTIME-BEGIN ====";
pub const RUNTIME_END: &str = ";// ==== DTA-RUNTIME-END ====";
pub const PLUGIN_BEGIN_PREFIX: &str = ";// ==== DTA-PLUGIN-BEGIN ";
pub const PLUGIN_END_PREFIX: &str = ";// ==== DTA-PLUGIN-END ";
pub const MARKER_SUFFIX: &str = " ====";

/// Scan `<project>/plugins/*/`, reading the entry filename from each plugin's
/// `devin-tab.json` manifest (`entry` field, fallback `plugin.js`), in
/// directory-name order — exactly like collect_plugins() in core/patch.py.
/// Plugin code is trimmed.
pub fn collect_plugins(project_root: &Path) -> Vec<(String, String)> {
    let mut out = Vec::new();
    let plugins_dir = project_root.join("plugins");
    let entries = match fs::read_dir(&plugins_dir) {
        Ok(entries) => entries,
        Err(_) => return out,
    };

    let mut names: Vec<String> = entries
        .flatten()
        .filter(|entry| entry.path().is_dir())
        .map(|entry| entry.file_name().to_string_lossy().to_string())
        .collect();
    names.sort();

    for name in names {
        let plugin_dir = plugins_dir.join(&name);
        let mut entry = "plugin.js".to_string();
        let manifest = plugin_dir.join("devin-tab.json");
        if manifest.is_file() {
            if let Ok(text) = read_universal(&manifest) {
                if let Ok(value) = serde_json::from_str::<serde_json::Value>(&text) {
                    if let Some(e) = value.get("entry").and_then(|v| v.as_str()) {
                        if !e.is_empty() {
                            entry = e.to_string();
                        }
                    }
                }
            }
        }
        let plugin_file = plugin_dir.join(&entry);
        if plugin_file.is_file() {
            if let Ok(code) = read_universal(&plugin_file) {
                out.push((name, code.trim().to_string()));
            }
        }
    }
    out
}

/// Render the ${plugin_types} placeholder: concatenation of `,\`dta_xxx\``
/// fragments (leading comma, backtick-quoted, no trailing comma). The first
/// `id\s*:\s*['"]([\w-]+)['"]` match of each plugin file is used, prefixed
/// with `dta_` unless already prefixed. Empty list -> empty string.
/// Mirrors plugin_types() + kt_replacement() in core/patch.py.
pub fn plugin_types_render(project_root: &Path) -> String {
    let id_regex = regex::Regex::new(r#"id\s*:\s*['"]([\w-]+)['"]"#)
        .expect("plugin id regex must compile");
    let mut out = String::new();
    for (_name, code) in collect_plugins(project_root) {
        if let Some(captures) = id_regex.captures(&code) {
            let pid = captures.get(1).map(|m| m.as_str()).unwrap_or("");
            if pid.is_empty() {
                continue;
            }
            let prefixed = if pid.starts_with("dta_") {
                pid.to_string()
            } else {
                format!("dta_{pid}")
            };
            out.push_str(&format!(",`{prefixed}`"));
        }
    }
    out
}

/// Build the runtime+plugins bundle, ready for injection.
/// Layout (LF in memory; CRLF conversion happens at file-write time):
///   \n;// ==== DTA-RUNTIME-BEGIN ====\n<runtime>\n;// ==== DTA-RUNTIME-END ====\n
///   \n;// ==== DTA-PLUGIN-BEGIN <name> ====\n<code>\n;// ==== DTA-PLUGIN-END <name> ====\n
pub fn plugin_bundle(project_root: &Path) -> Result<String, String> {
    let runtime_file = project_root.join("core").join("runtime-inject.js");
    let runtime = match read_universal(&runtime_file) {
        Ok(contents) => contents.trim().to_string(),
        Err(_) => return Err("runtime-inject.js not found".to_string()),
    };
    if runtime.is_empty() {
        return Err("runtime-inject.js not found".to_string());
    }

    let mut bundle = String::new();
    bundle.push_str(&format!(
        "\n{RUNTIME_BEGIN}\n{runtime}\n{RUNTIME_END}\n"
    ));
    for (name, code) in collect_plugins(project_root) {
        bundle.push_str(&format!(
            "\n{PLUGIN_BEGIN_PREFIX}{name}{MARKER_SUFFIX}\n{code}\n{PLUGIN_END_PREFIX}{name}{MARKER_SUFFIX}\n"
        ));
    }
    Ok(bundle)
}

/// Remove everything between DTA marker pairs (runtime + plugins).
/// Byte-exact port of strip_injected() in core/patch.py.
pub fn strip_injected(contents: &str) -> String {
    let mut data = contents.to_string();

    // Newline hygiene: the injection layout contributes its own separator
    // newlines around markers. Consuming the surrounding \n runs here makes
    // strip+reinject byte-idempotent — repeat applies neither grow the file
    // (the python reference accumulated one newline per cycle) nor go stale.
    loop {
        let Some(begin) = data.find(RUNTIME_BEGIN) else { break };
        let Some(end) = data.find(RUNTIME_END) else { break };
        let mut start = begin;
        while start > 0 && data.as_bytes()[start - 1] == b'\n' {
            start -= 1;
        }
        let mut end = end + RUNTIME_END.len();
        while end < data.len() && data.as_bytes()[end] == b'\n' {
            end += 1;
        }
        data = format!("{}{}", &data[..start], &data[end..]);
    }

    loop {
        let Some(begin) = data.find(PLUGIN_BEGIN_PREFIX) else { break };
        let search_from = begin + PLUGIN_BEGIN_PREFIX.len();
        let Some(relative_name_end) = data[search_from..].find(MARKER_SUFFIX) else {
            break;
        };
        let name_end = search_from + relative_name_end;
        let name = &data[search_from..name_end].to_string();
        let end_marker = format!("{PLUGIN_END_PREFIX}{name}{MARKER_SUFFIX}");
        let Some(relative_end) = data[name_end..].find(&end_marker) else {
            break;
        };
        let mut start = begin;
        while start > 0 && data.as_bytes()[start - 1] == b'\n' {
            start -= 1;
        }
        let mut end = name_end + relative_end + end_marker.len();
        while end < data.len() && data.as_bytes()[end] == b'\n' {
            end += 1;
        }
        data = format!("{}{}", &data[..start], &data[end..]);
    }

    data
}

/// Outcome of the bundle injection step.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BundleOutcome {
    Injected,
    Skipped(String),
}

/// Inject the runtime+plugins bundle before the last `export{` of the
/// WorkspaceTabPanel chunk. Returns the outcome plus the target file.
pub fn inject_runtime_bundle(
    assets: &Path,
    project_root: &Path,
) -> (BundleOutcome, Option<PathBuf>) {
    // Resolve the WorkspaceTabPanel chunk by glob — exactly one per build.
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(entries) = fs::read_dir(assets) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with("chunk-WorkspaceTabPanel-") && name.ends_with(".js") {
                candidates.push(entry.path());
            }
        }
    }
    candidates.sort();

    let path = match candidates.len() {
        1 => candidates.into_iter().next().unwrap(),
        0 => {
            return (
                BundleOutcome::Skipped("WorkspaceTabPanel chunk not found".to_string()),
                None,
            )
        }
        n => {
            return (
                BundleOutcome::Skipped(format!("{n} WorkspaceTabPanel chunks, need exactly 1")),
                None,
            )
        }
    };

    let bundle = match plugin_bundle(project_root) {
        Ok(bundle) => bundle,
        Err(error) => return (BundleOutcome::Skipped(error), Some(path)),
    };

    let contents = match read_universal(&path) {
        Ok(contents) => contents,
        Err(error) => {
            return (
                BundleOutcome::Skipped(format!("read error: {error}")),
                Some(path),
            )
        }
    };

    // Always strip+reinject: strip_injected consumes the separator newlines
    // around markers, so repeat applies stay byte-stable while refreshed
    // runtime/plugin code always propagates — no manual restore needed.
    let stripped = strip_injected(&contents);
    let Some(index) = stripped.rfind("export{") else {
        return (
            BundleOutcome::Skipped("no export{ found".to_string()),
            Some(path),
        );
    };

    let mut new_contents = String::with_capacity(stripped.len() + bundle.len() + 1);
    new_contents.push_str(&stripped[..index]);
    new_contents.push_str(&bundle);
    new_contents.push('\n');
    new_contents.push_str(&stripped[index..]);

    if let Err(error) = backup::backup_once(&path) {
        return (
            BundleOutcome::Skipped(format!("backup failed: {error}")),
            Some(path),
        );
    }
    match write_text_mode(&path, &new_contents) {
        Ok(()) => (BundleOutcome::Injected, Some(path)),
        Err(error) => (
            BundleOutcome::Skipped(format!("write error: {error}")),
            Some(path),
        ),
    }
}
