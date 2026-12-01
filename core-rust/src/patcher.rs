//! Regex patch verification and application engine.
//!
//! Implements the ENGINE CONTRACT documented at the top of signatures.toml:
//!   1. expand file_glob in assets/, keep files containing file_hint,
//!      exactly one file must remain or the rule is skipped;
//!   2. marker regex match -> skip ("already");
//!   3. pattern matches exactly once -> replace with rendered template;
//!      zero or multiple matches -> skip with a warning, never guess;
//!   4. template rendering substitutes ${group} from the match captures and
//!      the special ${plugin_types} placeholder from the plugins on disk.
//!
//! TEXT-MODE COMPATIBILITY WITH THE PYTHON REFERENCE:
//! the reference patcher (core/patch.py) reads and writes files in Python
//! text mode on Windows, which transparently normalized \r\n -> \n on read
//! and re-emitted every \n as \r\n on write. The golden byte-for-byte test
//! compares against files produced by that patcher, so the same convention
//! is reproduced here exactly (read_universal / write_text_mode).

use crate::backup;
use crate::bundle;
use crate::signatures::Rule;
use regex::Regex;
use std::collections::HashMap;
use std::fmt;
use std::fs;
use std::path::{Path, PathBuf};

/// Read a file the way Python text mode does on Windows: UTF-8 with
/// replacement of invalid sequences, then universal-newline translation
/// (\r\n and lone \r both become \n).
pub fn read_universal(path: &Path) -> std::io::Result<String> {
    let bytes = fs::read(path)?;
    let text = String::from_utf8_lossy(&bytes);
    Ok(text.replace("\r\n", "\n").replace('\r', "\n"))
}

/// Write a file the way Python text mode does on Windows: every \n becomes
/// \r\n. Reproduces the byte layout of the reference patcher's output.
pub fn write_text_mode(path: &Path, text: &str) -> std::io::Result<()> {
    let crlf = text.replace('\n', "\r\n");
    fs::write(path, crlf.as_bytes())
}

/// Expand a single-`*` glob against the asset directory file names.
/// Returns sorted matching file names (never `.bak`: backups end in
/// `.js.bak` and cannot match a pattern ending in `.js`).
fn expand_glob(assets: &Path, glob: &str) -> Vec<String> {
    let mut out = Vec::new();
    let (prefix, suffix) = match glob.split_once('*') {
        Some((prefix, suffix)) => (prefix, suffix),
        None => (glob.as_ref(), ""),
    };

    let entries = match fs::read_dir(assets) {
        Ok(entries) => entries,
        Err(_) => return out,
    };

    for entry in entries.flatten() {
        let name = entry.file_name().to_string_lossy().to_string();
        if name.len() >= prefix.len() + suffix.len()
            && name.starts_with(prefix)
            && name.ends_with(suffix)
        {
            out.push(name);
        }
    }
    out.sort();
    out
}

/// Outcome of resolving one rule's target file inside the assets directory.
#[derive(Debug, Clone)]
pub enum FileResolution {
    Found(PathBuf),
    NoMatch,
    Ambiguous(usize),
}

/// Resolve a rule to exactly one file per the ENGINE CONTRACT. Results are
/// memoized in the returned cache so multi-rule globs (the 137-file
/// chunk-app-initial family) are scanned once per run.
pub fn resolve_rule_file(
    rule: &Rule,
    assets: &Path,
    cache: &mut HashMap<String, FileResolution>,
) -> FileResolution {
    let key = format!("{}|{}", rule.file_glob, rule.file_hint.as_deref().unwrap_or(""));
    if let Some(cached) = cache.get(&key) {
        return cached.clone();
    }

    let resolution = resolve_rule_file_uncached(rule, assets);
    cache.insert(key, resolution.clone());
    resolution
}

fn resolve_rule_file_uncached(rule: &Rule, assets: &Path) -> FileResolution {
    let mut names = expand_glob(assets, &rule.file_glob);

    if let Some(hint) = &rule.file_hint {
        names.retain(|name| {
            let path = assets.join(name);
            match read_universal(&path) {
                Ok(contents) => contents.contains(hint.as_str()),
                Err(_) => false,
            }
        });
    }

    match names.len() {
        1 => FileResolution::Found(assets.join(&names[0])),
        0 => FileResolution::NoMatch,
        n => FileResolution::Ambiguous(n),
    }
}

/// Render a replacement template using the originating regex for group names.
/// ${group} substitutions are plain string replacements from the named match
/// captures (exactly like render() in crosscheck.py), then the special
/// ${plugin_types} placeholder is substituted. No regex replacement syntax
/// is involved, so `$` in plugin code can never corrupt the render.
pub fn render_with_regex(
    regex: &Regex,
    template: &str,
    captures: &regex::Captures,
    plugin_types: &str,
) -> String {
    let mut out = template.to_string();
    for name in regex.capture_names().flatten() {
        if let Some(value) = captures.name(name) {
            out = out.replace(&format!("${{{}}}", name), value.as_str());
        }
    }
    out = out.replace("${plugin_types}", plugin_types);
    out
}

/// Verification state of one rule against one asset file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RuleStatus {
    Found,
    CountZero,
    CountMultiple(usize),
    FileMissing,
    FileUnresolved,
    FileAmbiguous(usize),
    AlreadyPatched,
    InvalidRegex,
    InvalidMarker,
    ReadError,
    Disabled,
}

impl fmt::Display for RuleStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Found => write!(f, "Found"),
            Self::CountZero => write!(f, "CountZero"),
            Self::CountMultiple(count) => write!(f, "CountMultiple({count})"),
            Self::FileMissing => write!(f, "FileMissing"),
            Self::FileUnresolved => write!(f, "FileUnresolved"),
            Self::FileAmbiguous(count) => write!(f, "FileAmbiguous({count})"),
            Self::AlreadyPatched => write!(f, "AlreadyPatched"),
            Self::InvalidRegex => write!(f, "InvalidRegex"),
            Self::InvalidMarker => write!(f, "InvalidMarker"),
            Self::ReadError => write!(f, "ReadError"),
            Self::Disabled => write!(f, "Disabled"),
        }
    }
}

/// Per-rule verification report entry.
#[derive(Debug, Clone)]
pub struct RuleReport {
    pub rule_id: String,
    #[allow(dead_code)]
    pub file: String,
    pub status: RuleStatus,
    pub detail: Option<String>,
}

impl RuleReport {
    fn new(rule: &Rule, status: RuleStatus) -> Self {
        Self {
            rule_id: rule.id.clone(),
            file: rule.file_glob.clone(),
            status,
            detail: None,
        }
    }

    fn with_detail(rule: &Rule, status: RuleStatus, detail: impl Into<String>) -> Self {
        let mut report = Self::new(rule, status);
        report.detail = Some(detail.into());
        report
    }

    /// A rule is healthy when its pattern is found exactly once on a pristine
    /// file OR its marker is already present (a patched file is a recognized,
    /// fully-described state — not a signature failure).
    pub fn is_failure(&self) -> bool {
        !matches!(
            self.status,
            RuleStatus::Found | RuleStatus::AlreadyPatched | RuleStatus::Disabled
        )
    }
}

/// Application outcome for one rule.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ApplyStatus {
    Applied,
    Already,
    Skipped(String),
}

impl fmt::Display for ApplyStatus {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Applied => write!(f, "PATCHED"),
            Self::Already => write!(f, "already (skip)"),
            Self::Skipped(reason) => write!(f, "!! SKIP: {reason}"),
        }
    }
}

/// Per-rule application report entry.
#[derive(Debug, Clone)]
pub struct ApplyReport {
    pub rule_id: String,
    pub status: ApplyStatus,
}

/// Full application report: string rules plus the bundle injection step.
#[derive(Debug)]
pub struct Report {
    pub rules: Vec<ApplyReport>,
    pub bundle: Option<ApplyReport>,
    pub changed_files: Vec<PathBuf>,
}

/// Stateless patch engine facade.
pub struct PatchEngine;

impl PatchEngine {
    /// Verify every rule against the assets directory without modifying files.
    pub fn verify(rules: &[Rule], assets: &Path) -> Vec<RuleReport> {
        let mut cache = HashMap::new();
        rules
            .iter()
            .map(|rule| Self::verify_rule(rule, assets, &mut cache))
            .collect()
    }

    fn verify_rule(
        rule: &Rule,
        assets: &Path,
        cache: &mut HashMap<String, FileResolution>,
    ) -> RuleReport {
        if !rule.enabled {
            return RuleReport::new(rule, RuleStatus::Disabled);
        }

        let path = match resolve_rule_file(rule, assets, cache) {
            FileResolution::Found(path) => path,
            FileResolution::NoMatch => return RuleReport::new(rule, RuleStatus::FileUnresolved),
            FileResolution::Ambiguous(n) => {
                return RuleReport::new(rule, RuleStatus::FileAmbiguous(n))
            }
        };

        if !path.is_file() {
            return RuleReport::new(rule, RuleStatus::FileMissing);
        }

        let contents = match read_universal(&path) {
            Ok(contents) => contents,
            Err(error) => {
                return RuleReport::with_detail(rule, RuleStatus::ReadError, error.to_string())
            }
        };

        // Marker is a regex by contract, checked BEFORE the pattern.
        if !rule.marker.is_empty() {
            match Regex::new(&rule.marker) {
                Ok(marker) => {
                    if marker.is_match(&contents) {
                        return RuleReport::new(rule, RuleStatus::AlreadyPatched);
                    }
                }
                Err(error) => {
                    return RuleReport::with_detail(
                        rule,
                        RuleStatus::InvalidMarker,
                        error.to_string(),
                    )
                }
            }
        }

        let regex = match Regex::new(&rule.pattern) {
            Ok(regex) => regex,
            Err(error) => {
                return RuleReport::with_detail(rule, RuleStatus::InvalidRegex, error.to_string())
            }
        };

        let count = regex.captures_iter(&contents).count();
        let status = match count {
            0 => RuleStatus::CountZero,
            1 => RuleStatus::Found,
            n => RuleStatus::CountMultiple(n),
        };
        RuleReport::new(rule, status)
    }

    /// Apply all enabled rules sequentially in file order, then report.
    /// `project_root` locates plugins/ for the ${plugin_types} placeholder.
    /// Never aborts on a single-rule failure: every skip is diagnosed and the
    /// remaining rules still run.
    pub fn apply(rules: &[Rule], assets: &Path, project_root: &Path) -> Report {
        let mut cache = HashMap::new();
        let mut reports = Vec::new();
        let mut changed_files: Vec<PathBuf> = Vec::new();
        let plugin_types = bundle::plugin_types_render(project_root);

        for rule in rules {
            let report = Self::apply_rule(rule, assets, &mut cache, &plugin_types, &mut changed_files);
            reports.push(report);
        }

        Report {
            rules: reports,
            bundle: None,
            changed_files,
        }
    }

    fn apply_rule(
        rule: &Rule,
        assets: &Path,
        cache: &mut HashMap<String, FileResolution>,
        plugin_types: &str,
        changed_files: &mut Vec<PathBuf>,
    ) -> ApplyReport {
        let skip = |reason: String| ApplyReport {
            rule_id: rule.id.clone(),
            status: ApplyStatus::Skipped(reason),
        };

        if !rule.enabled {
            return skip("disabled".to_string());
        }

        let path = match resolve_rule_file(rule, assets, cache) {
            FileResolution::Found(path) => path,
            FileResolution::NoMatch => {
                return skip(format!(
                    "no file matching glob '{}'{}",
                    rule.file_glob,
                    rule.file_hint
                        .as_ref()
                        .map(|h| format!(" + hint '{h}'"))
                        .unwrap_or_default()
                ))
            }
            FileResolution::Ambiguous(n) => {
                return skip(format!("glob+hint resolved to {n} files, need exactly 1"))
            }
        };

        let contents = match read_universal(&path) {
            Ok(contents) => contents,
            Err(error) => return skip(format!("read error: {error}")),
        };

        // 1. marker check — already patched?
        if !rule.marker.is_empty() {
            match Regex::new(&rule.marker) {
                Ok(marker) => {
                    if marker.is_match(&contents) {
                        return ApplyReport {
                            rule_id: rule.id.clone(),
                            status: ApplyStatus::Already,
                        };
                    }
                }
                Err(error) => return skip(format!("invalid marker regex: {error}")),
            }
        }

        // 2. pattern must match exactly once — never guess.
        let regex = match Regex::new(&rule.pattern) {
            Ok(regex) => regex,
            Err(error) => return skip(format!("invalid pattern regex: {error}")),
        };

        let matches: Vec<_> = regex.captures_iter(&contents).collect();
        match matches.len() {
            0 => return skip("pattern not found (0 matches)".to_string()),
            1 => {}
            n => return skip(format!("pattern not unique ({n} matches)")),
        }
        let captures = &matches[0];
        let whole = match captures.get(0) {
            Some(whole) => whole,
            None => return skip("internal error: no whole match".to_string()),
        };

        // 3. render and splice.
        let rendered = render_with_regex(&regex, &rule.replacement_template, captures, plugin_types);
        let mut new_contents = String::with_capacity(contents.len() + rendered.len());
        new_contents.push_str(&contents[..whole.start()]);
        new_contents.push_str(&rendered);
        new_contents.push_str(&contents[whole.end()..]);

        // 4. backup once, then write in python-text-mode compatible CRLF form.
        if let Err(error) = backup::backup_once(&path) {
            return skip(format!("backup failed: {error}"));
        }
        match write_text_mode(&path, &new_contents) {
            Ok(()) => {
                if !changed_files.contains(&path) {
                    changed_files.push(path);
                }
                ApplyReport {
                    rule_id: rule.id.clone(),
                    status: ApplyStatus::Applied,
                }
            }
            Err(error) => skip(format!("write error: {error}")),
        }
    }
}
