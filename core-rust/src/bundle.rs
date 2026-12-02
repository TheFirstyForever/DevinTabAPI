//! Runtime/plugin bundle injection — a port of core/patch.py.
//!
//! The bundle (runtime + every plugin, each wrapped in literal ASCII marker
//! lines) is injected once into the chunk that owns the workspace tab render
//! dispatcher, immediately BEFORE the last occurrence of `export{` (rfind
//! semantics). Injected blocks are wrapped in DTA markers so they can be
//! stripped and refreshed later.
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

/// Stable rendered-string anchor owned by the workspace tab render dispatcher.
/// In 1.141.x this lives in a large `chunk-app-initial-*` module; older builds
/// kept the same host logic in WorkspaceTabPanel-adjacent chunks.
pub const RENDER_DISPATCHER_HINT: &str = "sessionTabs.childComputerNotRunning";

fn is_legacy_tab_host_name(name: &str) -> bool {
    name.starts_with("chunk-WorkspaceTabPanel-") || name.starts_with("chunk-WorkspaceTabRoot-")
}

fn is_runtime_target_candidate_name(name: &str) -> bool {
    name.starts_with("chunk-app-initial-") || is_legacy_tab_host_name(name)
}

/// Locate the chunk that owns the workspace render dispatcher. The filename
/// hash changes every client build, while the dispatcher's localized fallback
/// string is a stable content anchor.
pub fn find_runtime_target(assets: &Path) -> Result<PathBuf, String> {
    let mut candidates: Vec<PathBuf> = Vec::new();
    if let Ok(entries) = fs::read_dir(assets) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if !name.ends_with(".js") || !is_runtime_target_candidate_name(&name) {
                continue;
            }
            let path = entry.path();
            if let Ok(contents) = read_universal(&path) {
                if contents.contains(RENDER_DISPATCHER_HINT) {
                    candidates.push(path);
                }
            }
        }
    }
    candidates.sort();

    match candidates.len() {
        1 => Ok(candidates.into_iter().next().unwrap()),
        0 => Err("render dispatcher chunk not found".to_string()),
        n => Err(format!("{n} render dispatcher chunks, need exactly 1")),
    }
}

pub fn runtime_bundle_injected(assets: &Path) -> bool {
    match find_runtime_target(assets) {
        Ok(path) => read_universal(&path)
            .map(|contents| contents.contains(RUNTIME_BEGIN))
            .unwrap_or(false),
        Err(_) => false,
    }
}

/// Remove stale runtime copies from the old WorkspaceTabPanel/Root targets.
/// This is especially important after a target migration: without the sweep,
/// an unused legacy chunk can retain a full second copy of runtime+plugins.
fn strip_legacy_runtime_copies(assets: &Path) -> Result<(), String> {
    let entries = match fs::read_dir(assets) {
        Ok(entries) => entries,
        Err(error) => return Err(format!("assets read error: {error}")),
    };

    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if !name.ends_with(".js") || !is_legacy_tab_host_name(&name) {
            continue;
        }
        let path = entry.path();
        let contents = match read_universal(&path) {
            Ok(contents) => contents,
            Err(error) => return Err(format!("read error in {name}: {error}")),
        };
        let stripped = strip_injected(&contents);
        if stripped == contents {
            continue;
        }
        if let Err(error) = backup::backup_once(&path) {
            return Err(format!("backup failed in {name}: {error}"));
        }
        if let Err(error) = write_text_mode(&path, &stripped) {
            return Err(format!("write error in {name}: {error}"));
        }
    }
    Ok(())
}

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
fn plugin_bundle_with_runtime(project_root: &Path, runtime: String) -> Result<String, String> {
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

pub fn plugin_bundle(project_root: &Path) -> Result<String, String> {
    let runtime_file = project_root.join("core").join("runtime-inject.js");
    let runtime = match read_universal(&runtime_file) {
        Ok(contents) => contents.trim().to_string(),
        Err(_) => return Err("runtime-inject.js not found".to_string()),
    };
    plugin_bundle_with_runtime(project_root, runtime)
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

/// Inject the runtime+plugins bundle before the last `export{` of the chunk
/// that owns the workspace render dispatcher. Returns the outcome plus the
/// target file.
pub fn inject_runtime_bundle(
    assets: &Path,
    project_root: &Path,
) -> (BundleOutcome, Option<PathBuf>) {
    if let Err(error) = strip_legacy_runtime_copies(assets) {
        return (BundleOutcome::Skipped(error), None);
    }

    let path = match find_runtime_target(assets) {
        Ok(path) => path,
        Err(error) => return (BundleOutcome::Skipped(error), None),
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

    // The runtime is bundled independently of the client and historically used
    // the old chunk's `OR` jsx namespace. The patched dispatcher already knows
    // the real namespace of this build, so reuse that instead of hardcoding a
    // minified identifier. If rule 04 was not applied, there is no safe way to
    // render the host — fail closed instead of injecting a broken runtime.
    let jsx_regex = regex::Regex::new(
        r"\(0,([A-Za-z_$][A-Za-z0-9_$]{0,3})\.jsx\)\(window\.__DTA_HOST",
    )
    .expect("dispatcher jsx namespace regex must compile");
    let jsx_namespace = match jsx_regex
        .captures(&contents)
        .and_then(|captures| captures.get(1))
        .map(|capture| capture.as_str().to_string())
    {
        Some(namespace) => namespace,
        None => {
            return (
                BundleOutcome::Skipped(
                    "render dispatcher jsx namespace not found (rule 04 not applied?)".to_string(),
                ),
                Some(path),
            )
        }
    };

    let runtime_file = project_root.join("core").join("runtime-inject.js");
    let runtime = match read_universal(&runtime_file) {
        Ok(contents) => contents
            .trim()
            .replace("OR.jsx", &format!("{jsx_namespace}.jsx")),
        Err(_) => {
            return (
                BundleOutcome::Skipped("runtime-inject.js not found".to_string()),
                Some(path),
            )
        }
    };
    let bundle = match plugin_bundle_with_runtime(project_root, runtime) {
        Ok(bundle) => bundle,
        Err(error) => return (BundleOutcome::Skipped(error), Some(path)),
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
