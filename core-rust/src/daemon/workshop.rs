//! Tabs Workshop daemon RPC: installation inventory, dynamic plugin loading,
//! and hot lifecycle management (install/toggle/uninstall) for tab plugins.
//!
//! Enabled state is a sidecar file named `disabled.marker` inside the tab
//! directory. The author's `devin-tab.json` is never mutated by the daemon.

use std::cmp::Ordering;
use std::io::Cursor;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering as AtomicOrdering};
use std::sync::Arc;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use serde_json::{json, Value};
use zip::read::{root_dir_common_filter, ExtractOptions, SymlinkExtractAction};
use zip::ZipArchive;

use super::backend;
use super::manifest::BackendTarget;
use super::router::Router;
use super::{dlog, error_message, tabs_dir, DISABLED_MARKER_FILE};

const WORKSHOP_ERROR: i64 = -32010;
const NOT_FOUND_ERROR: i64 = -32004;
const DOWNLOAD_TIMEOUT: Duration = Duration::from_secs(60);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const STOP_TIMEOUT: Duration = Duration::from_secs(6);
const STARTUP_GRACE: Duration = Duration::from_millis(1800);
const FILE_OP_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_ARCHIVE_BYTES: u64 = 128 * 1024 * 1024;
const MAX_EXTRACTED_BYTES: u64 = 256 * 1024 * 1024;

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

struct WorkshopError {
    code: i64,
    message: String,
}

fn workshop_error(message: impl Into<String>) -> WorkshopError {
    WorkshopError {
        code: WORKSHOP_ERROR,
        message: message.into(),
    }
}

fn invalid_params(message: impl Into<String>) -> WorkshopError {
    WorkshopError {
        code: -32602,
        message: format!("invalid params: {}", message.into()),
    }
}

fn not_found(message: impl Into<String>) -> WorkshopError {
    WorkshopError {
        code: NOT_FOUND_ERROR,
        message: message.into(),
    }
}

#[derive(Clone, Debug)]
struct PluginManifest {
    raw: Value,
    id: String,
    name: String,
    version: Option<String>,
    entry: String,
    backend_command: Option<String>,
    backend_args: Vec<String>,
}

struct InstalledPlugin {
    dir: PathBuf,
    enabled: bool,
    manifest: PluginManifest,
}

/// True for daemon-level RPC methods implemented by this module.
pub fn is_workshop_method(method: &str) -> bool {
    matches!(
        method,
        "workshop.listInstalled"
            | "workshop.install"
            | "workshop.toggle"
            | "workshop.uninstall"
            | "workshop.logs"
            | "plugins.listDynamic"
    )
}

/// Handle one daemon-level request. These methods can download, extract and
/// wait for process state, so the work always runs in its own tokio task and
/// never blocks the WebSocket connection loop.
pub fn handle_rpc(conn_id: u64, id: Value, method: &str, params: Option<&Value>, router: &Arc<Router>) {
    let method = method.to_string();
    let params = params.cloned().unwrap_or(Value::Null);
    let router = router.clone();
    tokio::spawn(async move {
        let outcome = match method.as_str() {
            "workshop.listInstalled" => list_installed(&router).await,
            "workshop.install" => install_plugin(&params, router.clone()).await,
            "workshop.toggle" => toggle_plugin(&params, router.clone()).await,
            "workshop.uninstall" => uninstall_plugin(&params, router.clone()).await,
            "workshop.logs" => read_backend_log(&params),
            "plugins.listDynamic" => list_dynamic().await,
            _ => unreachable!("filtered by is_workshop_method"),
        };
        let text = match outcome {
            Ok(result) => json!({
                "jsonrpc": "2.0",
                "id": id,
                "result": result,
            })
            .to_string(),
            Err(error) => error_message(&id, error.code, &error.message),
        };
        router.send_to_conn(conn_id, text);
    });
}

async fn list_installed(router: &Arc<Router>) -> Result<Value, WorkshopError> {
    let statuses = router.backend_statuses();
    let plugins = scan_installed_plugins(&tabs_dir());
    let mut items: Vec<Value> = plugins
        .iter()
        .map(|plugin| installed_plugin_json(plugin, statuses.get(&plugin.manifest.id)))
        .collect();
    items.sort_by(|a, b| {
        a.get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .cmp(b.get("id").and_then(Value::as_str).unwrap_or(""))
    });
    Ok(Value::Array(items))
}

async fn list_dynamic() -> Result<Value, WorkshopError> {
    let mut result = Vec::new();
    for plugin in scan_installed_plugins(&tabs_dir()) {
        if !plugin.enabled {
            continue;
        }
        let entry_path = plugin.dir.join(&plugin.manifest.entry);
        match std::fs::read_to_string(&entry_path) {
            Ok(entry_code) => result.push(json!({
                "id": plugin.manifest.id,
                "entry_code": entry_code,
                "manifest": plugin.manifest.raw,
            })),
            // Tombstone instead of a silent skip: a momentarily unreadable entry
            // (editor mid-write, transient lock) must not look like an uninstall —
            // the frontend would unregister a perfectly alive tab. The error flag
            // tells the runtime "seen, but not evaluable right now".
            Err(error) => {
                dlog!(
                    "[workshop] dynamic tab '{}' unreadable, sending tombstone: {}: {error}",
                    plugin.manifest.id,
                    entry_path.display()
                );
                result.push(json!({
                    "id": plugin.manifest.id,
                    "error": true,
                    "manifest": plugin.manifest.raw,
                }));
            }
        }
    }
    result.sort_by(|a, b| {
        a.get("id")
            .and_then(Value::as_str)
            .unwrap_or("")
            .cmp(b.get("id").and_then(Value::as_str).unwrap_or(""))
    });
    Ok(Value::Array(result))
}

async fn toggle_plugin(params: &Value, router: Arc<Router>) -> Result<Value, WorkshopError> {
    let id = required_string(params, "id")?;
    validate_plugin_id(id).map_err(invalid_params)?;
    let enabled = params
        .get("enabled")
        .and_then(Value::as_bool)
        .ok_or_else(|| invalid_params("missing boolean enabled"))?;

    let tabs_dir = tabs_dir();
    let plugin = load_plugin_by_id(&tabs_dir, id)?
        .ok_or_else(|| not_found(format!("tab '{id}' is not installed")))?;
    let marker = plugin.dir.join(DISABLED_MARKER_FILE);

    if !enabled {
        if !marker.exists() {
            write_disabled_marker(&plugin.dir).map_err(|error| {
                workshop_error(format!("cannot write disabled marker for '{id}': {error}"))
            })?;
        }
        stop_backend_if_needed(id, &router).await?;
    } else {
        if marker.exists() {
            std::fs::remove_file(&marker).map_err(|error| {
                workshop_error(format!("cannot remove disabled marker for '{id}': {error}"))
            })?;
        }
        if plugin.manifest.backend_command.is_some() {
            if let Err(error) = start_plugin_backend(&plugin.manifest, &plugin.dir, &router) {
                let _ = write_disabled_marker(&plugin.dir);
                return Err(error);
            }
            if !wait_for_backend_startup(id, &router, STARTUP_GRACE).await {
                let _ = router.request_backend_stop(id);
                let _ = wait_backend_inactive(id, &router, STOP_TIMEOUT).await;
                let _ = write_disabled_marker(&plugin.dir);
                return Err(workshop_error(format!(
                    "backend for '{id}' exits immediately after start; tab was left disabled"
                )));
            }
        }
    }

    broadcast_plugins_changed(&router, if enabled { "enabled" } else { "disabled" }, id);
    let status = router.backend_status(id);
    Ok(json!({
        "ok": true,
        "id": id,
        "enabled": enabled,
        "backend": backend_status_json(plugin.manifest.backend_command.is_some(), Some(&status)),
    }))
}

async fn uninstall_plugin(params: &Value, router: Arc<Router>) -> Result<Value, WorkshopError> {
    let id = required_string(params, "id")?;
    validate_plugin_id(id).map_err(invalid_params)?;

    let tabs_dir = tabs_dir();
    let plugin = load_plugin_by_id(&tabs_dir, id)?
        .ok_or_else(|| not_found(format!("tab '{id}' is not installed")))?;

    // Safety invariant: files are never deleted while our supervisor still owns
    // a backend process for this tab. This also avoids most Windows file locks.
    stop_backend_if_needed(id, &router).await?;
    if !router.remove_backend_slot(id) {
        return Err(workshop_error(format!(
            "backend for '{id}' is still stopping; uninstall aborted"
        )));
    }

    remove_dir_all_retry(&plugin.dir, FILE_OP_TIMEOUT)
        .await
        .map_err(|error| {
            workshop_error(format!(
                "cannot delete '{}': files are still busy or permissions deny removal ({error})",
                plugin.dir.display()
            ))
        })?;

    broadcast_plugins_changed(&router, "uninstalled", id);
    Ok(json!({ "ok": true, "id": id, "uninstalled": true }))
}

async fn install_plugin(params: &Value, router: Arc<Router>) -> Result<Value, WorkshopError> {
    let repo = required_string(params, "repo")?.to_string();
    let release_url = params
        .get("releaseUrl")
        .and_then(Value::as_str)
        .or_else(|| params.get("release_url").and_then(Value::as_str))
        .filter(|value| !value.trim().is_empty());
    let zipball_url = params
        .get("zipballUrl")
        .and_then(Value::as_str)
        .or_else(|| params.get("zipball_url").and_then(Value::as_str))
        .filter(|value| !value.trim().is_empty());
    if release_url.is_none() && zipball_url.is_none() {
        return Err(invalid_params("missing releaseUrl or zipballUrl"));
    }

    // Release assets are preferred; the repo source zipball is the fallback for
    // repositories that publish no release assets at all.
    let bytes = match release_url {
        Some(url) => match download_release(url).await {
            Ok(bytes) => bytes,
            Err(primary_error) => match zipball_url {
                Some(fallback) => download_release(fallback).await?,
                None => return Err(primary_error),
            },
        },
        None => download_release(zipball_url.expect("checked above")).await?,
    };
    let tabs_dir = tabs_dir();
    std::fs::create_dir_all(&tabs_dir).map_err(|error| {
        workshop_error(format!("cannot create tabs directory '{}': {error}", tabs_dir.display()))
    })?;

    let staging = unique_dir(&tabs_dir, ".workshop-install");
    std::fs::create_dir(&staging).map_err(|error| {
        workshop_error(format!("cannot create temporary install directory '{}': {error}", staging.display()))
    })?;

    let staging_for_extract = staging.clone();
    let extracted = tokio::task::spawn_blocking(move || extract_archive(&bytes, &staging_for_extract)).await;
    let manifest = match extracted {
        Ok(Ok(manifest)) => manifest,
        Ok(Err(error)) => {
            cleanup_dir_best_effort(&staging).await;
            return Err(workshop_error(error));
        }
        Err(error) => {
            cleanup_dir_best_effort(&staging).await;
            return Err(workshop_error(format!("zip extraction task failed: {error}")));
        }
    };
    let id = manifest.id.clone();
    let final_dir = tabs_dir.join(&id);

    if final_dir.exists() && !final_dir.is_dir() {
        cleanup_dir_best_effort(&staging).await;
        return Err(workshop_error(format!(
            "cannot install '{id}': '{}' exists and is not a directory",
            final_dir.display()
        )));
    }

    let existing = if final_dir.is_dir() {
        match read_plugin_manifest(&final_dir) {
            Ok(existing) => Some(existing),
            Err(error) => {
                dlog!("[workshop] existing manifest for '{id}' is invalid and will be replaced: {error}");
                None
            }
        }
    } else {
        None
    };
    let is_update = final_dir.is_dir();
    let previous_version = existing.as_ref().and_then(|item| item.version.clone());
    let was_enabled = !final_dir.join(DISABLED_MARKER_FILE).is_file();
    let action = if !is_update {
        "install".to_string()
    } else {
        match compare_versions(manifest.version.as_deref(), previous_version.as_deref()) {
            Ordering::Greater => "update".to_string(),
            Ordering::Equal => "reinstall".to_string(),
            Ordering::Less => "downgrade".to_string(),
        }
    };

    if is_update {
        if let Err(error) = stop_backend_if_needed(&id, &router).await {
            cleanup_dir_best_effort(&staging).await;
            return Err(error);
        }
    }

    let backup_dir = if is_update {
        Some(unique_dir(&tabs_dir, &format!(".workshop-backup-{id}")))
    } else {
        None
    };
    if let Some(backup) = &backup_dir {
        if let Err(error) = rename_retry(&final_dir, backup, FILE_OP_TIMEOUT).await {
            cleanup_dir_best_effort(&staging).await;
            return Err(workshop_error(format!(
                "cannot move existing '{id}' aside for update: {error}"
            )));
        }
    }

    if let Err(error) = rename_retry(&staging, &final_dir, FILE_OP_TIMEOUT).await {
        if let Some(backup) = &backup_dir {
            let _ = rename_retry(backup, &final_dir, FILE_OP_TIMEOUT).await;
        }
        cleanup_dir_best_effort(&staging).await;
        return Err(workshop_error(format!(
            "cannot move extracted tab '{id}' into place: {error}"
        )));
    }

    if !was_enabled {
        if let Err(error) = write_disabled_marker(&final_dir) {
            rollback_files_best_effort(&final_dir, backup_dir.as_deref(), !was_enabled).await;
            return Err(workshop_error(format!(
                "installed '{id}' but cannot preserve disabled state: {error}; rolled back"
            )));
        }
    }

    let backend_configured = manifest.backend_command.is_some();
    if backend_configured && was_enabled {
        let startup_result = start_plugin_backend(&manifest, &final_dir, &router);
        let startup_ok = match startup_result {
            Ok(()) => wait_for_backend_startup(&id, &router, STARTUP_GRACE).await,
            Err(error) => {
                rollback_failed_install(
                    &id,
                    &final_dir,
                    backup_dir.as_deref(),
                    was_enabled,
                    existing.as_ref(),
                    &router,
                )
                .await;
                return Err(error);
            }
        };
        if !startup_ok {
            let _ = router.request_backend_stop(&id);
            let _ = wait_backend_inactive(&id, &router, STOP_TIMEOUT).await;
            rollback_failed_install(
                &id,
                &final_dir,
                backup_dir.as_deref(),
                was_enabled,
                existing.as_ref(),
                &router,
            )
            .await;
            return Err(workshop_error(format!(
                "backend for '{id}' exits immediately after install; installation rolled back"
            )));
        }
    }

    if let Some(backup) = &backup_dir {
        cleanup_dir_best_effort(backup).await;
    }

    broadcast_plugins_changed(&router, &action, &id);
    dlog!("[workshop] {action} '{id}' from {repo} ({release_url:?})");
    let status = router.backend_status(&id);
    Ok(json!({
        "ok": true,
        "id": id,
        "action": action,
        "repo": repo,
        "version": manifest.version,
        "previousVersion": previous_version,
        "enabled": was_enabled,
        "backend": backend_status_json(backend_configured, Some(&status)),
    }))
}

async fn download_release(url: &str) -> Result<Vec<u8>, WorkshopError> {
    let client = reqwest::Client::builder()
        .user_agent(concat!("devin-tab-cli/", env!("CARGO_PKG_VERSION")))
        .timeout(DOWNLOAD_TIMEOUT)
        .connect_timeout(CONNECT_TIMEOUT)
        .build()
        .map_err(|error| workshop_error(format!("cannot initialize HTTP client: {error}")))?;
    let response = client.get(url).send().await.map_err(|error| {
        workshop_error(format!("network unavailable or release download failed: {error}"))
    })?;
    let status = response.status();
    if !status.is_success() {
        return Err(workshop_error(format!(
            "release download failed: HTTP {status} from {url}"
        )));
    }
    if let Some(length) = response.content_length() {
        if length > MAX_ARCHIVE_BYTES {
            return Err(workshop_error(format!(
                "release archive is too large ({length} bytes, limit {MAX_ARCHIVE_BYTES})"
            )));
        }
    }
    let bytes = response.bytes().await.map_err(|error| {
        workshop_error(format!("network interrupted while reading release archive: {error}"))
    })?;
    if bytes.len() as u64 > MAX_ARCHIVE_BYTES {
        return Err(workshop_error(format!(
            "release archive is too large ({} bytes, limit {MAX_ARCHIVE_BYTES})",
            bytes.len()
        )));
    }
    Ok(bytes.to_vec())
}

fn extract_archive(bytes: &[u8], staging: &Path) -> Result<PluginManifest, String> {
    let cursor = Cursor::new(bytes);
    let mut archive = ZipArchive::new(cursor)
        .map_err(|error| format!("zip cannot be read: {error}"))?;
    let options = ExtractOptions::default()
        .with_root_dir_filter(root_dir_common_filter)
        .with_size_limit(MAX_EXTRACTED_BYTES)
        .symlink_action(SymlinkExtractAction::ExtractAsFileUtf8);
    archive
        .extract_with_options(staging, options)
        .map_err(|error| format!("zip extraction failed: {error}"))?;

    let manifest = read_plugin_manifest(staging)
        .map_err(|error| format!("invalid devin-tab.json in archive: {error}"))?;
    validate_plugin_id(&manifest.id)
        .map_err(|error| format!("invalid devin-tab.json in archive: id {error}"))?;

    let entry_path = staging.join(&manifest.entry);
    if !entry_path.is_file() {
        return Err(format!(
            "invalid plugin archive: entry '{}' is missing after extraction",
            manifest.entry
        ));
    }
    if let Some(command) = &manifest.backend_command {
        let program = staging.join(command);
        if !program.is_file() {
            return Err(format!(
                "invalid plugin archive: backend command '{}' does not exist",
                command
            ));
        }
    }
    Ok(manifest)
}

fn parse_manifest(raw: Value) -> Result<PluginManifest, String> {
    let obj = raw.as_object().ok_or("manifest root must be a JSON object")?;
    let id = obj
        .get("id")
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .ok_or("required field 'id' is missing or empty")?
        .to_string();
    let entry = obj
        .get("entry")
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .ok_or("required field 'entry' is missing or empty")?
        .to_string();
    validate_relative_path(&entry, "entry")?;

    let name = obj
        .get("name")
        .and_then(Value::as_str)
        .or_else(|| obj.get("title").and_then(Value::as_str))
        .filter(|value| !value.trim().is_empty())
        .unwrap_or(&id)
        .to_string();
    let version = obj
        .get("version")
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .map(str::to_string);

    let (backend_command, backend_args) = match obj.get("backend") {
        None => (None, Vec::new()),
        Some(Value::Null) => (None, Vec::new()),
        Some(value) => {
            let backend = value.as_object().ok_or("backend must be an object")?;
            let command = backend
                .get("command")
                .and_then(Value::as_str)
                .filter(|value| !value.trim().is_empty())
                .ok_or("backend.command is missing or empty")?
                .to_string();
            let args = match backend.get("args") {
                None | Some(Value::Null) => Vec::new(),
                Some(value) => value
                    .as_array()
                    .ok_or("backend.args must be an array of strings")?
                    .iter()
                    .map(|item| {
                        item.as_str()
                            .map(str::to_string)
                            .ok_or("backend.args must be an array of strings".to_string())
                    })
                    .collect::<Result<Vec<_>, _>>()?,
            };
            (Some(command), args)
        }
    };

    Ok(PluginManifest {
        raw,
        id,
        name,
        version,
        entry,
        backend_command,
        backend_args,
    })
}

fn read_plugin_manifest(dir: &Path) -> Result<PluginManifest, String> {
    let path = dir.join("devin-tab.json");
    let text = std::fs::read_to_string(&path)
        .map_err(|error| format!("cannot read '{}': {error}", path.display()))?;
    let raw: Value = serde_json::from_str(&text)
        .map_err(|error| format!("cannot parse '{}': {error}", path.display()))?;
    parse_manifest(raw)
}

fn scan_installed_plugins(tabs_dir: &Path) -> Vec<InstalledPlugin> {
    let mut result = Vec::new();
    let entries = match std::fs::read_dir(tabs_dir) {
        Ok(entries) => entries,
        Err(error) => {
            dlog!("[workshop] cannot scan '{}': {error}", tabs_dir.display());
            return result;
        }
    };
    for entry in entries.flatten() {
        let dir = entry.path();
        if !dir.is_dir() {
            continue;
        }
        if !dir.join("devin-tab.json").is_file() {
            continue;
        }
        match read_plugin_manifest(&dir) {
            Ok(manifest) => result.push(InstalledPlugin {
                enabled: !dir.join(DISABLED_MARKER_FILE).is_file(),
                dir,
                manifest,
            }),
            Err(error) => dlog!(
                "[workshop] skipping installed tab '{}': invalid manifest: {error}",
                dir.display()
            ),
        }
    }
    result
}

fn load_plugin_by_id(tabs_dir: &Path, id: &str) -> Result<Option<InstalledPlugin>, WorkshopError> {
    let direct = tabs_dir.join(id);
    if direct.is_dir() && direct.join("devin-tab.json").is_file() {
        let manifest = read_plugin_manifest(&direct).map_err(|error| {
            workshop_error(format!("invalid devin-tab.json for '{id}': {error}"))
        })?;
        return Ok(Some(InstalledPlugin {
            enabled: !direct.join(DISABLED_MARKER_FILE).is_file(),
            dir: direct,
            manifest,
        }));
    }
    Ok(scan_installed_plugins(tabs_dir).into_iter().find(|plugin| plugin.manifest.id == id))
}

fn installed_plugin_json(
    plugin: &InstalledPlugin,
    status: Option<&super::router::BackendStatus>,
) -> Value {
    json!({
        "id": plugin.manifest.id,
        "name": plugin.manifest.name,
        "version": plugin.manifest.version,
        "enabled": plugin.enabled,
        "backend": backend_status_json(plugin.manifest.backend_command.is_some(), status),
    })
}

fn backend_status_json(configured: bool, status: Option<&super::router::BackendStatus>) -> Value {
    let running = status.map(|status| status.running).unwrap_or(false);
    let mut value = json!({
        "configured": configured,
        "running": running,
    });
    if running {
        if let Some(pid) = status.and_then(|status| status.pid) {
            value["pid"] = json!(pid);
        }
    }
    value
}

fn start_plugin_backend(
    manifest: &PluginManifest,
    dir: &Path,
    router: &Arc<Router>,
) -> Result<(), WorkshopError> {
    let Some(command) = &manifest.backend_command else {
        return Ok(());
    };
    let target = BackendTarget {
        id: manifest.id.clone(),
        program: dir.join(command),
        args: manifest.backend_args.clone(),
        workdir: dir.to_path_buf(),
    };
    if backend::start_supervisor(target, router.clone()) {
        Ok(())
    } else {
        Err(workshop_error(format!(
            "backend for '{}' is already starting or stopping; retry the operation",
            manifest.id
        )))
    }
}

async fn stop_backend_if_needed(id: &str, router: &Arc<Router>) -> Result<(), WorkshopError> {
    let status = router.backend_status(id);
    if !status.supervisor_active && !status.running {
        return Ok(());
    }
    if !router.request_backend_stop(id) {
        return Err(workshop_error(format!(
            "backend for '{id}' has no active stop control; refusing to continue"
        )));
    }
    if wait_backend_inactive(id, router, STOP_TIMEOUT).await {
        Ok(())
    } else {
        Err(workshop_error(format!(
            "backend for '{id}' did not stop within {} seconds; operation aborted",
            STOP_TIMEOUT.as_secs()
        )))
    }
}

async fn wait_backend_inactive(id: &str, router: &Arc<Router>, timeout: Duration) -> bool {
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        let status = router.backend_status(id);
        if !status.supervisor_active && !status.running {
            return true;
        }
        tokio::time::sleep(Duration::from_millis(60)).await;
    }
    false
}

async fn wait_for_backend_startup(id: &str, router: &Arc<Router>, grace: Duration) -> bool {
    let deadline = Instant::now() + grace;
    let mut saw_running = false;
    while Instant::now() < deadline {
        let status = router.backend_status(id);
        if status.running {
            saw_running = true;
        } else if saw_running || !status.supervisor_active {
            return false;
        }
        tokio::time::sleep(Duration::from_millis(80)).await;
    }
    saw_running && router.backend_status(id).running
}

async fn rollback_failed_install(
    id: &str,
    final_dir: &Path,
    backup_dir: Option<&Path>,
    was_enabled: bool,
    previous: Option<&PluginManifest>,
    router: &Arc<Router>,
) {
    rollback_files_best_effort(final_dir, backup_dir, !was_enabled).await;
    if was_enabled {
        if let Some(previous) = previous {
            if previous.backend_command.is_some() {
                if let Err(error) = start_plugin_backend(previous, final_dir, router) {
                    dlog!("[workshop] rollback restart of previous backend '{id}' failed: {}", error.message);
                }
            }
        }
    }
}

async fn rollback_files_best_effort(final_dir: &Path, backup_dir: Option<&Path>, was_disabled: bool) {
    let _ = remove_dir_all_retry(final_dir, FILE_OP_TIMEOUT).await;
    if let Some(backup) = backup_dir {
        if let Err(error) = rename_retry(backup, final_dir, FILE_OP_TIMEOUT).await {
            dlog!("[workshop] rollback rename failed for '{}': {error}", final_dir.display());
        }
    }
    if was_disabled {
        let _ = write_disabled_marker(final_dir);
    }
}

async fn cleanup_dir_best_effort(path: &Path) {
    if path.exists() {
        if let Err(error) = remove_dir_all_retry(path, Duration::from_secs(2)).await {
            dlog!("[workshop] cleanup of '{}' failed: {error}", path.display());
        }
    }
}

fn write_disabled_marker(dir: &Path) -> std::io::Result<()> {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|duration| duration.as_secs())
        .unwrap_or(0);
    std::fs::write(
        dir.join(DISABLED_MARKER_FILE),
        format!("disabled by devin-tab daemon at unix time {stamp}\n"),
    )
}

fn validate_relative_path(path: &str, field: &str) -> Result<(), String> {
    let parsed = Path::new(path);
    if parsed.is_absolute() {
        return Err(format!("{field} must be relative"));
    }
    for component in parsed.components() {
        match component {
            Component::Normal(_) | Component::CurDir => {}
            _ => return Err(format!("{field} must not contain '..' or filesystem roots")),
        }
    }
    Ok(())
}

fn validate_plugin_id(id: &str) -> Result<(), String> {
    if id.is_empty() || id == "." || id == ".." {
        return Err("must be non-empty and not a filesystem dot segment".to_string());
    }
    if !id
        .chars()
        .all(|ch| ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.'))
    {
        return Err("may contain only ASCII letters, digits, '-', '_' and '.'".to_string());
    }
    Ok(())
}

fn required_string<'a>(params: &'a Value, field: &str) -> Result<&'a str, WorkshopError> {
    params
        .get(field)
        .and_then(Value::as_str)
        .filter(|value| !value.trim().is_empty())
        .ok_or_else(|| invalid_params(format!("missing {field}")))
}

fn unique_dir(parent: &Path, prefix: &str) -> PathBuf {
    let serial = TEMP_COUNTER.fetch_add(1, AtomicOrdering::Relaxed);
    parent.join(format!("{prefix}-{}-{serial}", std::process::id()))
}

async fn rename_retry(from: &Path, to: &Path, timeout: Duration) -> Result<(), std::io::Error> {
    let from = from.to_path_buf();
    let to = to.to_path_buf();
    tokio::task::spawn_blocking(move || {
        retry_file_op(timeout, || std::fs::rename(&from, &to))
    })
    .await
    .unwrap_or_else(|error| Err(std::io::Error::other(error)))
}

async fn remove_dir_all_retry(path: &Path, timeout: Duration) -> Result<(), std::io::Error> {
    let path = path.to_path_buf();
    tokio::task::spawn_blocking(move || {
        if !path.exists() {
            return Ok(());
        }
        retry_file_op(timeout, || std::fs::remove_dir_all(&path))
    })
    .await
    .unwrap_or_else(|error| Err(std::io::Error::other(error)))
}

fn retry_file_op<F>(timeout: Duration, mut operation: F) -> Result<(), std::io::Error>
where
    F: FnMut() -> Result<(), std::io::Error>,
{
    let started = Instant::now();
    let mut delay = Duration::from_millis(80);
    loop {
        match operation() {
            Ok(()) => return Ok(()),
            Err(error) => {
                if started.elapsed() >= timeout {
                    return Err(error);
                }
                std::thread::sleep(delay);
                delay = (delay * 2).min(Duration::from_millis(500));
            }
        }
    }
}

fn compare_versions(new: Option<&str>, old: Option<&str>) -> Ordering {
    let new_key = version_key(new.unwrap_or("0"));
    let old_key = version_key(old.unwrap_or("0"));
    let len = new_key.len().max(old_key.len());
    for index in 0..len {
        let a = new_key.get(index).copied().unwrap_or(0);
        let b = old_key.get(index).copied().unwrap_or(0);
        match a.cmp(&b) {
            Ordering::Equal => {}
            other => return other,
        }
    }
    Ordering::Equal
}

fn version_key(version: &str) -> Vec<u64> {
    version
        .split('.')
        .map(|part| {
            let digits: String = part.chars().take_while(|ch| ch.is_ascii_digit()).collect();
            digits.parse::<u64>().unwrap_or(0)
        })
        .collect()
}

/// `workshop.logs` — the tail of the tee'd backend stderr log. Synchronous by
/// design: the file is capped at 256 KiB, so the read is trivially cheap.
fn read_backend_log(params: &Value) -> Result<Value, WorkshopError> {
    let id = params
        .get("id")
        .and_then(Value::as_str)
        .ok_or_else(|| invalid_params("missing string id"))?;
    validate_plugin_id(id).map_err(invalid_params)?;
    let plugin = scan_installed_plugins(&tabs_dir())
        .into_iter()
        .find(|p| p.manifest.id == id)
        .ok_or_else(|| workshop_error(format!("plugin '{id}' is not installed")))?;
    let log_path = plugin.dir.join(super::backend::BACKEND_LOG_FILE);
    let text = match std::fs::read_to_string(&log_path) {
        Ok(text) => text,
        Err(_) => {
            return Ok(json!({
                "id": id,
                "lines": [],
                "note": "no log yet — the backend has not written to stderr",
            }));
        }
    };
    let lines: Vec<&str> = text.lines().collect();
    let skip = lines.len().saturating_sub(200);
    Ok(json!({
        "id": id,
        "lines": lines[skip..],
    }))
}

pub(crate) fn broadcast_plugins_changed(router: &Router, action: &str, id: &str) {
    // Standard push envelope — frontends dispatch notifications strictly by
    // {"method":"push","params":{tab,channel,payload}} and silently drop bare frames.
    let message = json!({
        "jsonrpc": "2.0",
        "method": "push",
        "params": {
            "tab": "workshop",
            "channel": "plugins:changed",
            "payload": {
                "action": action,
                "id": id,
            }
        }
    })
    .to_string();
    let sent = router.broadcast(message);
    dlog!("[workshop] broadcast plugins:changed action={action} id={id} to {sent} frontend(s)");
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    fn make_zip(entries: &[(&str, &str)]) -> Vec<u8> {
        let writer = Cursor::new(Vec::new());
        let mut zip = zip::ZipWriter::new(writer);
        let options = zip::write::SimpleFileOptions::default()
            .compression_method(zip::CompressionMethod::Stored);
        for (name, contents) in entries {
            zip.start_file(*name, options).unwrap();
            zip.write_all(contents.as_bytes()).unwrap();
        }
        zip.finish().unwrap().into_inner()
    }

    fn test_dir(name: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!("devin-workshop-{name}-{}-{nanos}", std::process::id()))
    }

    fn manifest_json(id: &str) -> String {
        format!(
            r#"{{"id":"{id}","title":"Test","version":"1.2.3","entry":"index.js"}}"#
        )
    }

    #[test]
    fn extraction_unwraps_github_zipball_root() {
        let zip_bytes = make_zip(&[
            ("repo-main/devin-tab.json", &manifest_json("demo-tab")),
            ("repo-main/index.js", "console.log('demo')"),
        ]);
        let dir = test_dir("zipball");
        std::fs::create_dir(&dir).unwrap();
        let manifest = extract_archive(&zip_bytes, &dir).unwrap();
        assert_eq!(manifest.id, "demo-tab");
        assert!(dir.join("index.js").is_file());
        assert!(dir.join("devin-tab.json").is_file());
        assert!(!dir.join("repo-main").exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn extraction_accepts_manifest_at_archive_root() {
        let zip_bytes = make_zip(&[
            ("devin-tab.json", &manifest_json("root-tab")),
            ("index.js", "console.log('root')"),
        ]);
        let dir = test_dir("root");
        std::fs::create_dir(&dir).unwrap();
        let manifest = extract_archive(&zip_bytes, &dir).unwrap();
        assert_eq!(manifest.id, "root-tab");
        assert!(dir.join("index.js").is_file());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn extraction_rejects_missing_entry_file() {
        let zip_bytes = make_zip(&[("devin-tab.json", &manifest_json("broken-tab"))]);
        let dir = test_dir("missing-entry");
        std::fs::create_dir(&dir).unwrap();
        let error = extract_archive(&zip_bytes, &dir).unwrap_err();
        assert!(error.contains("entry 'index.js' is missing"), "{error}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn extraction_rejects_manifest_without_id() {
        let bad = r#"{"title":"No id","entry":"index.js"}"#;
        let zip_bytes = make_zip(&[
            ("devin-tab.json", bad),
            ("index.js", "console.log('x')"),
        ]);
        let dir = test_dir("no-id");
        std::fs::create_dir(&dir).unwrap();
        let error = extract_archive(&zip_bytes, &dir).unwrap_err();
        assert!(error.contains("required field 'id'"), "{error}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn version_comparison_is_numeric_by_segments() {
        assert_eq!(compare_versions(Some("1.10.0"), Some("1.9.9")), Ordering::Greater);
        assert_eq!(compare_versions(Some("1.2"), Some("1.2.0")), Ordering::Equal);
        assert_eq!(compare_versions(Some("0.9"), Some("1.0")), Ordering::Less);
    }
}
