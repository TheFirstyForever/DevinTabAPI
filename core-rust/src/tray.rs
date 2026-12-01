//! System tray application: tao event loop on the main thread, tray-icon
//! with a muda context menu, the daemon on a background thread, asset
//! watcher, first-run patching with a native restart dialog, OTA signature
//! refresh and zero-config embedded asset fallback.

use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

use tray_icon::menu::{CheckMenuItem, Menu, MenuEvent, MenuItem, PredefinedMenuItem};
use tray_icon::{Icon, TrayIconBuilder, TrayIconEvent};

use crate::bundle;
use crate::locate::{find_assets_dir, find_project_root};
use crate::patcher::{PatchEngine, RuleStatus};
use crate::signatures::load_signatures;
use crate::{autostart, backup, daemon, watcher};

/// Embedded copies for zero-config machines (no devin-toolkit checkout).
const EMBEDDED_RUNTIME: &str = include_str!("../../core/runtime-inject.js");
const EMBEDDED_SIGNATURES: &str = include_str!("../signatures.toml");

const OTA_URL: &str =
    "https://github.com/TheFirstyForever/DevinTabAPI/releases/latest/download/signatures.toml";

// ---------------------------------------------------------------------------
// Minimal Win32 FFI (no extra dependencies: user32/kernel32 link everywhere).
// ---------------------------------------------------------------------------

mod win32 {
    use std::ffi::c_void;

    #[link(name = "user32")]
    extern "system" {
        pub fn MessageBoxW(hwnd: *mut c_void, text: *const u16, caption: *const u16, utype: u32) -> i32;
    }

    #[link(name = "kernel32")]
    extern "system" {
        pub fn CreateJobObjectW(attrs: *mut c_void, name: *const u16) -> *mut c_void;
        pub fn SetInformationJobObject(job: *mut c_void, class: i32, info: *const c_void, len: u32) -> i32;
        pub fn AssignProcessToJobObject(job: *mut c_void, process: *mut c_void) -> i32;
        pub fn GetCurrentProcess() -> *mut c_void;
        pub fn CreateMutexW(attrs: *mut c_void, initial_owner: i32, name: *const u16) -> *mut c_void;
        pub fn GetLastError() -> u32;
    }

    pub const MB_YESNO: u32 = 0x4;
    pub const MB_ICONWARNING: u32 = 0x30;
    pub const MB_ICONERROR: u32 = 0x10;
    pub const MB_SYSTEMMODAL: u32 = 0x1000;
    pub const IDYES: i32 = 6;
    pub const ERROR_ALREADY_EXISTS: u32 = 183;

    // JOBOBJECT_EXTENDED_LIMIT_INFORMATION, x64 layout (repr(C) reproduces it).
    #[repr(C)]
    pub struct JobObjectBasicLimitInformation {
        pub per_process_user_time_limit: i64,
        pub per_job_user_time_limit: i64,
        pub limit_flags: u32,
        pub minimum_working_set_size: usize,
        pub maximum_working_set_size: usize,
        pub active_process_limit: u32,
        pub affinity: usize,
        pub priority_class: u32,
        pub scheduling_class: u32,
    }

    #[repr(C)]
    pub struct IoCounters {
        pub read_operation_count: u64,
        pub write_operation_count: u64,
        pub other_operation_count: u64,
        pub read_transfer_count: u64,
        pub write_transfer_count: u64,
        pub other_transfer_count: u64,
    }

    #[repr(C)]
    pub struct JobObjectExtendedLimitInformation {
        pub basic: JobObjectBasicLimitInformation,
        pub io: IoCounters,
        pub process_memory_limit: usize,
        pub job_memory_limit: usize,
        pub peak_process_memory_used: usize,
        pub peak_job_memory_used: usize,
    }

    pub const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x2000;
    pub const JOB_OBJECT_EXTENDED_LIMIT_INFORMATION_CLASS: i32 = 9;
}

fn wide(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

/// Native modal message box. Safe to call from any thread.
fn message_box(text: &str, caption: &str, flags: u32) -> i32 {
    let text = wide(text);
    let caption = wide(caption);
    unsafe { win32::MessageBoxW(std::ptr::null_mut(), text.as_ptr(), caption.as_ptr(), flags) }
}

/// Single-instance guard: a named mutex that survives as long as the process.
fn acquire_single_instance() -> bool {
    let name = wide("Local\\DevinTabTraySingleInstance");
    let handle = unsafe { win32::CreateMutexW(std::ptr::null_mut(), 0, name.as_ptr()) };
    if handle.is_null() {
        return true; // mutex failed — do not block the user over it
    }
    unsafe { win32::GetLastError() != win32::ERROR_ALREADY_EXISTS }
}

/// Put this process into a kill-on-close job object: every child process
/// the daemon ever spawns dies with us, even on a hard crash.
fn setup_job_object() {
    unsafe {
        let job = win32::CreateJobObjectW(std::ptr::null_mut(), std::ptr::null());
        if job.is_null() {
            return;
        }
        let mut info: win32::JobObjectExtendedLimitInformation = std::mem::zeroed();
        info.basic.limit_flags = win32::JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
        let ok = win32::SetInformationJobObject(
            job,
            win32::JOB_OBJECT_EXTENDED_LIMIT_INFORMATION_CLASS,
            &info as *const _ as *const _,
            std::mem::size_of_val(&info) as u32,
        );
        if ok != 0 {
            win32::AssignProcessToJobObject(job, win32::GetCurrentProcess());
        }
        // The handle is intentionally leaked: it must stay open for the
        // whole process lifetime, and the OS closes it on exit — which is
        // exactly what triggers the kill-on-close semantics.
    }
}

// ---------------------------------------------------------------------------
// Shared tray state
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq)]
enum Health {
    Active,
    NeedsSignatureUpdate,
    ClientMissing,
    Busy,
}

struct Shared {
    health: Health,
    patched_note: bool,
}

fn now_secs() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs())
        .unwrap_or(0)
}

// ---------------------------------------------------------------------------
// Embedded zero-config project root
// ---------------------------------------------------------------------------

fn app_data_dir() -> PathBuf {
    if let Some(appdata) = std::env::var_os("APPDATA") {
        return PathBuf::from(appdata).join("DevinTab");
    }
    std::env::temp_dir().join("DevinTab")
}

/// Resolve the project root used by the patcher. On a machine without the
/// devin-toolkit checkout, unpack the embedded runtime into a per-user
/// directory and use that as the root (`<root>/core/runtime-inject.js` is
/// the layout the bundle injector expects).
fn resolve_project_root() -> PathBuf {
    let root = find_project_root(None);
    if root.join("core").join("runtime-inject.js").is_file() {
        return root;
    }

    let embedded = app_data_dir().join("embedded");
    let core = embedded.join("core");
    let _ = std::fs::create_dir_all(&core);
    // Always overwrite: the embedded copy inside the binary is the freshest
    // one this build knows about.
    let _ = std::fs::write(core.join("runtime-inject.js"), EMBEDDED_RUNTIME);
    let _ = std::fs::write(embedded.join("signatures.toml"), EMBEDDED_SIGNATURES);
    embedded
}

// ---------------------------------------------------------------------------
// Patch orchestration (quiet, no stdout — tray has no console)
// ---------------------------------------------------------------------------

fn bundle_injected(assets: &Path) -> bool {
    if let Ok(entries) = std::fs::read_dir(assets) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with("chunk-WorkspaceTabPanel-") && name.ends_with(".js") {
                if let Ok(contents) = crate::patcher::read_universal(&entry.path()) {
                    return contents.contains(bundle::RUNTIME_BEGIN);
                }
            }
        }
    }
    false
}

/// Assess the client: (needs_patch, signature_failures).
fn assess(assets: &Path, rules: &[crate::signatures::Rule]) -> (bool, usize) {
    let reports = PatchEngine::verify(rules, assets);
    let failures = reports.iter().filter(|report| report.is_failure()).count();
    let pristine_hit = reports
        .iter()
        .any(|report| report.status == RuleStatus::Found);
    let needs_patch = pristine_hit || !bundle_injected(assets);
    (needs_patch, failures)
}

fn quiet_apply(rules: &[crate::signatures::Rule], assets: &Path, project_root: &Path) {
    let _report = PatchEngine::apply(rules, assets, project_root);
    let (_outcome, _file) = bundle::inject_runtime_bundle(assets, project_root);
}

/// Download fresh signatures over HTTPS. Uses the async reqwest client on a
/// throwaway single-threaded runtime so the `blocking` cargo feature (and a
/// dependency change) is not needed. All network errors are soft.
fn download_signatures() -> Result<PathBuf, String> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| format!("runtime: {error}"))?;

    let text = runtime.block_on(async {
        let client = reqwest::Client::builder()
            .timeout(std::time::Duration::from_secs(20))
            .user_agent("DevinTab-tray")
            .build()
            .map_err(|error| format!("client: {error}"))?;
        let response = client
            .get(OTA_URL)
            .send()
            .await
            .map_err(|error| format!("request: {error}"))?;
        if !response.status().is_success() {
            return Err(format!("http {}", response.status()));
        }
        response
            .text()
            .await
            .map_err(|error| format!("body: {error}"))
    })?;

    // Validate before touching the disk: a corrupt or HTML error page must
    // never become the active signature set.
    let probe = load_signatures_from_str(&text)?;
    if probe.is_empty() {
        return Err("downloaded file has no rules".to_string());
    }

    let path = app_data_dir().join("ota-signatures.toml");
    std::fs::write(&path, &text).map_err(|error| format!("write: {error}"))?;
    Ok(path)
}

fn load_signatures_from_str(text: &str) -> Result<Vec<crate::signatures::Rule>, String> {
    // Parse through the same Document shape load_signatures uses, but on a
    // string we already hold in memory.
    #[derive(serde::Deserialize)]
    struct SignatureDocument {
        #[serde(default)]
        rule: Vec<crate::signatures::Rule>,
    }
    toml::from_str::<SignatureDocument>(text)
        .map(|doc| doc.rule)
        .map_err(|error| format!("parse: {error}"))
}

/// The full maintenance pass. Returns the resulting health state plus
/// whether the client files were changed (caller may need to restart Devin).
fn maintain_patch(allow_ota: bool, suppress_until: &Arc<AtomicU64>) -> (Health, bool) {
    let assets = match find_assets_dir(None) {
        Ok(assets) => assets,
        Err(_) => return (Health::ClientMissing, false),
    };
    let project_root = resolve_project_root();
    let rules = match load_signatures(None) {
        Ok(rules) => rules,
        Err(_) => return (Health::NeedsSignatureUpdate, false),
    };

    let suppress = |until: &Arc<AtomicU64>| {
        // Cover our own writes plus the filesystem latency afterwards.
        until.store(now_secs() + 8, Ordering::SeqCst);
    };

    let mut changed = false;
    let (needs, _) = assess(&assets, &rules);
    if needs {
        suppress(suppress_until);
        quiet_apply(&rules, &assets, &project_root);
        changed = true;
    }

    let (_, failures) = assess(&assets, &rules);
    if failures == 0 {
        return (Health::Active, changed);
    }

    if !allow_ota {
        return (Health::NeedsSignatureUpdate, changed);
    }

    // Signature mismatch: try the OTA refresh once.
    let ota_path = match download_signatures() {
        Ok(path) => path,
        Err(_) => return (Health::NeedsSignatureUpdate, changed),
    };
    let ota_rules = match load_signatures(Some(&ota_path)) {
        Ok(rules) => rules,
        Err(_) => return (Health::NeedsSignatureUpdate, changed),
    };

    suppress(suppress_until);
    quiet_apply(&ota_rules, &assets, &project_root);
    changed = true;

    let (_, failures_after) = assess(&assets, &ota_rules);
    if failures_after == 0 {
        (Health::Active, changed)
    } else {
        (Health::NeedsSignatureUpdate, changed)
    }
}

// ---------------------------------------------------------------------------
// Devin Desktop process management
// ---------------------------------------------------------------------------

/// Kill every running Devin.exe (exact name match — never DevinTab.exe or
/// devin-tab-cli.exe), waiting briefly for them to exit.
fn stop_devin_client() {
    let mut system = sysinfo::System::new();
    system.refresh_processes();
    let mut killed = false;
    for process in system.processes().values() {
        if process.name().eq_ignore_ascii_case("devin.exe") {
            process.kill();
            killed = true;
        }
    }
    if killed {
        std::thread::sleep(Duration::from_secs(3));
    }
}

fn devin_exe_path() -> Option<PathBuf> {
    let local = std::env::var_os("LOCALAPPDATA")?;
    let exe = PathBuf::from(local)
        .join("Programs")
        .join("Devin")
        .join("Devin.exe");
    exe.is_file().then_some(exe)
}

fn start_devin_client() {
    if let Some(exe) = devin_exe_path() {
        let _ = std::process::Command::new(exe).spawn();
    }
}

fn client_running() -> bool {
    let mut system = sysinfo::System::new();
    system.refresh_processes();
    system
        .processes()
        .values()
        .any(|p| p.name().eq_ignore_ascii_case("devin.exe"))
}

// ---------------------------------------------------------------------------
// Icon: 32x32 RGBA, rounded indigo square with a lighter "D" vertical bar
// ---------------------------------------------------------------------------

fn make_icon() -> Icon {
    const SIZE: u32 = 32;
    let mut rgba = vec![0u8; (SIZE * SIZE * 4) as usize];
    for y in 0..SIZE {
        for x in 0..SIZE {
            let idx = ((y * SIZE + x) * 4) as usize;
            // Rounded-square mask.
            let margin = 2;
            let radius = 7i32;
            let fx = x as i32 - margin;
            let fy = y as i32 - margin;
            let inner = (SIZE - margin as u32 * 2) as i32;
            let in_rect = fx >= 0 && fy >= 0 && fx < inner && fy < inner;
            let corner_dist = {
                let cx = if fx < radius {
                    radius - fx
                } else if fx >= inner - radius {
                    fx - (inner - radius - 1)
                } else {
                    0
                };
                let cy = if fy < radius {
                    radius - fy
                } else if fy >= inner - radius {
                    fy - (inner - radius - 1)
                } else {
                    0
                };
                cx * cx + cy * cy
            };
            let inside = in_rect && corner_dist <= radius * radius;
            if !inside {
                continue; // transparent
            }
            // Base indigo.
            let (mut r, mut g, mut b) = (99u8, 102u8, 241u8);
            // "D" glyph: left vertical bar + right arc approximation.
            let bar = fx >= 7 && fx <= 10 && fy >= 6 && fy <= inner - 7;
            let arc = {
                let cx = 10f32;
                let cy = (inner / 2) as f32;
                let dx = fx as f32 - cx;
                let dy = fy as f32 - cy;
                let dist = (dx * dx * 0.6 + dy * dy).sqrt();
                dist >= 7.0 && dist <= 9.5 && fx >= 10 && fy >= 6 && fy <= inner - 7
            };
            if bar || arc {
                r = 255;
                g = 255;
                b = 255;
            }
            rgba[idx] = r;
            rgba[idx + 1] = g;
            rgba[idx + 2] = b;
            rgba[idx + 3] = 255;
        }
    }
    Icon::from_rgba(rgba, SIZE, SIZE).expect("generated icon must be valid")
}

// ---------------------------------------------------------------------------
// Entry point
// ---------------------------------------------------------------------------

enum UserEvent {
    Menu(MenuEvent),
    RefreshStatus,
}

/// Count backend tab directories in ~/.devin/tabs (one per tab plugin).
fn count_tabs() -> usize {
    let home = std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from);
    let Some(home) = home else { return 0 };
    let tabs = home.join(".devin").join("tabs");
    std::fs::read_dir(tabs)
        .map(|entries| entries.flatten().filter(|e| e.path().is_dir()).count())
        .unwrap_or(0)
}

fn tabs_dir() -> PathBuf {
    std::env::var_os("USERPROFILE")
        .or_else(|| std::env::var_os("HOME"))
        .map(PathBuf::from)
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".devin")
        .join("tabs")
}

pub fn run() {
    if !acquire_single_instance() {
        return; // another tray is already running — exit silently
    }
    setup_job_object();

    let shared = Arc::new(Mutex::new(Shared {
        health: Health::Busy,
        patched_note: false,
    }));
    let suppress_until = Arc::new(AtomicU64::new(0));

    // --- daemon on a background thread (tokio runtime lives inside) ---
    std::thread::Builder::new()
        .name("daemon-host".to_string())
        .spawn(|| {
            if let Err(error) = daemon::run() {
                eprintln!("[tray] daemon exited with error: {error:#}");
            }
        })
        .ok();

    // --- menu ---
    let status_item = MenuItem::new("Status: starting…", false, None);
    let reapply_item = MenuItem::new("Re-apply Patch && Check Signatures", true, None);
    let open_tabs_item = MenuItem::new("Open Tabs Directory", true, None);
    let restore_item = MenuItem::new("Restore Original Client (Unpatch)", true, None);
    let autostart_item = CheckMenuItem::new("Start with Windows", true, autostart::is_enabled(), None);
    let restart_item = MenuItem::new("Restart Daemon && Backends", true, None);
    let exit_item = MenuItem::new("Exit", true, None);

    let menu = Menu::new();
    let _ = menu.append(&status_item);
    let _ = menu.append(&PredefinedMenuItem::separator());
    let _ = menu.append(&reapply_item);
    let _ = menu.append(&open_tabs_item);
    let _ = menu.append(&restore_item);
    let _ = menu.append(&autostart_item);
    let _ = menu.append(&restart_item);
    let _ = menu.append(&PredefinedMenuItem::separator());
    let _ = menu.append(&exit_item);

    let _tray = TrayIconBuilder::new()
        .with_menu(Box::new(menu))
        .with_tooltip("DevinTab — Devin Desktop tab integration")
        .with_icon(make_icon())
        .build()
        .expect("tray icon must be created on the main thread");

    // --- event loop wiring ---
    let event_loop = tao::event_loop::EventLoopBuilder::<UserEvent>::with_user_event().build();

    let proxy = event_loop.create_proxy();
    MenuEvent::set_event_handler(Some(Arc::new(move |event| {
        let _ = proxy.send_event(UserEvent::Menu(event));
    })));
    // Tray icon click events are not needed for actions (the menu opens on
    // right click by itself), but installing the handler keeps the loop
    // responsive if a future version wants left-click behaviour.
    let proxy_tray = event_loop.create_proxy();
    TrayIconEvent::set_event_handler(Some(move |_event| {
        let _ = proxy_tray.send_event(UserEvent::RefreshStatus);
    }));

    // --- first-run bootstrap in a worker: patch if pristine, restart the
    // client when the user confirms ---
    {
        let shared = shared.clone();
        let suppress_until = suppress_until.clone();
        let proxy = event_loop.create_proxy();
        std::thread::Builder::new()
            .name("bootstrap".to_string())
            .spawn(move || {
                // Identify state before touching anything.
                let pristine_needs_patch = match find_assets_dir(None) {
                    Ok(assets) => match load_signatures(None) {
                        Ok(rules) => {
                            let (needs, failures) = assess(&assets, &rules);
                            needs && failures == 0 && client_running() && {
                                // Only treat as first run when NOTHING is
                                // patched yet: marker absence in every rule.
                                PatchEngine::verify(&rules, &assets)
                                    .iter()
                                    .all(|r| r.status != RuleStatus::AlreadyPatched)
                            }
                        }
                        Err(_) => false,
                    },
                    Err(_) => false,
                };

                if pristine_needs_patch {
                    let answer = message_box(
                        "DevinTab needs to patch Devin Desktop, which requires a full restart of the client.\n\nRestart Devin Desktop now?",
                        "DevinTab Setup",
                        win32::MB_YESNO | win32::MB_ICONWARNING | win32::MB_SYSTEMMODAL,
                    );
                    if answer == win32::IDYES {
                        stop_devin_client();
                        let (health, changed) = maintain_patch(true, &suppress_until);
                        shared.lock().unwrap().health = health;
                        if changed {
                            start_devin_client();
                        }
                    } else {
                        // User declined the restart: assess without patching
                        // so the menu reflects reality instead of "working…".
                        if let Ok(assets) = find_assets_dir(None) {
                            if let Ok(rules) = load_signatures(None) {
                                let (_, failures) = assess(&assets, &rules);
                                shared.lock().unwrap().health = if failures == 0 {
                                    Health::Active
                                } else {
                                    Health::NeedsSignatureUpdate
                                };
                            }
                        }
                    }
                } else {
                    // Silent maintenance: patch whatever is missing without
                    // disturbing a running client (it picks the patch up on
                    // its next restart).
                    let (health, _changed) = maintain_patch(true, &suppress_until);
                    shared.lock().unwrap().health = health;
                }
                let _ = proxy.send_event(UserEvent::RefreshStatus);
            })
            .ok();
    }

    // --- asset watcher: silent re-patch after Devin self-updates ---
    let _watcher = match find_assets_dir(None) {
        Ok(assets) => {
            let shared = shared.clone();
            let suppress_until = suppress_until.clone();
            let proxy = event_loop.create_proxy();
            watcher::start(assets, move || {
                if now_secs() < suppress_until.load(Ordering::SeqCst) {
                    return; // our own patch writes — ignore
                }
                let suppress = suppress_until.clone();
                let shared = shared.clone();
                let proxy = proxy.clone();
                std::thread::spawn(move || {
                    let (health, _changed) = maintain_patch(true, &suppress);
                    shared.lock().unwrap().health = health;
                    let _ = proxy.send_event(UserEvent::RefreshStatus);
                });
            })
            .ok()
        }
        Err(_) => None,
    };

    // --- status rendering ---
    let render_status = {
        let shared = shared.clone();
        move |status_item: &MenuItem| {
            let health = shared.lock().unwrap().health;
            let text = match health {
                Health::Active => format!("Status: Active ({} tabs)", count_tabs()),
                Health::NeedsSignatureUpdate => "Status: Needs Signature Update".to_string(),
                Health::ClientMissing => "Status: Devin Desktop not found".to_string(),
                Health::Busy => "Status: working…".to_string(),
            };
            status_item.set_text(text);
        }
    };

    // --- ids for menu dispatch ---
    let reapply_id = reapply_item.id().clone();
    let open_tabs_id = open_tabs_item.id().clone();
    let restore_id = restore_item.id().clone();
    let autostart_id = autostart_item.id().clone();
    let restart_id = restart_item.id().clone();
    let exit_id = exit_item.id().clone();

    let proxy_loop = event_loop.create_proxy();
    event_loop.run(move |event, _target, control_flow| {
        use tao::event_loop::ControlFlow;
        *control_flow = ControlFlow::WaitUntil(Instant::now() + Duration::from_secs(30));

        let tao::event::Event::UserEvent(user_event) = event else {
            return;
        };

        match user_event {
            UserEvent::RefreshStatus => render_status(&status_item),

            UserEvent::Menu(menu_event) => {
                let id = menu_event.id;

                if id == exit_id {
                    // The job object kills every daemon-spawned child when
                    // the process exits; tao's run() never returns.
                    *control_flow = ControlFlow::Exit;
                } else if id == reapply_id {
                    let shared = shared.clone();
                    let suppress = suppress_until.clone();
                    let proxy = proxy_loop.clone();
                    std::thread::spawn(move || {
                        let (health, _) = maintain_patch(true, &suppress);
                        shared.lock().unwrap().health = health;
                        let _ = proxy.send_event(UserEvent::RefreshStatus);
                    });
                } else if id == open_tabs_id {
                    let dir = tabs_dir();
                    let _ = std::fs::create_dir_all(&dir);
                    let _ = std::process::Command::new("explorer.exe").arg(&dir).spawn();
                } else if id == restore_id {
                    let shared = shared.clone();
                    let suppress = suppress_until.clone();
                    let proxy = proxy_loop.clone();
                    std::thread::spawn(move || {
                        suppress.store(now_secs() + 8, Ordering::SeqCst);
                        restore_original_client();
                        // After a restore nothing is patched: re-assess so
                        // the menu reflects reality (likely pristine, patch
                        // needed — but do NOT auto-repatch here; the user
                        // explicitly asked for the original client).
                        if let Ok(assets) = find_assets_dir(None) {
                            if let Ok(rules) = load_signatures(None) {
                                let (_, failures) = assess(&assets, &rules);
                                shared.lock().unwrap().health = if failures == 0 {
                                    Health::Active
                                } else {
                                    Health::NeedsSignatureUpdate
                                };
                            }
                        }
                        let _ = proxy.send_event(UserEvent::RefreshStatus);
                    });
                } else if id == autostart_id {
                    // muda flips the check state before emitting the event.
                    let checked = autostart_item.is_checked();
                    let result = if checked {
                        autostart::enable()
                    } else {
                        autostart::disable()
                    };
                    if result.is_err() {
                        // Revert the visual state when the registry write failed.
                        autostart_item.set_checked(!checked);
                    }
                } else if id == restart_id {
                    // The daemon supervises backends forever: killing the
                    // children makes supervision respawn them fresh. A full
                    // daemon restart requires a shutdown API the daemon crate
                    // does not expose yet — backends restarting is the
                    // operationally meaningful part.
                    restart_backend_processes();
                }
            }
        }
    });
}

/// Kill every direct child process of this process (the daemon's backends).
/// Supervision respawns them with fresh state.
fn restart_backend_processes() {
    let own_pid = sysinfo::Pid::from_u32(std::process::id());
    let mut system = sysinfo::System::new();
    system.refresh_processes();
    for process in system.processes().values() {
        if process.parent() == Some(own_pid) {
            process.kill();
        }
    }
}

/// Restore every patched file from its .bak — the quiet tray equivalent of
/// the CLI `restore` command.
fn restore_original_client() {
    use crate::patcher::{resolve_rule_file, FileResolution};
    use std::collections::HashMap;

    let Ok(assets) = find_assets_dir(None) else { return };
    let Ok(rules) = load_signatures(None) else { return };

    let mut cache = HashMap::new();
    let mut files: Vec<PathBuf> = Vec::new();
    for rule in &rules {
        if let FileResolution::Found(path) = resolve_rule_file(rule, &assets, &mut cache) {
            if !files.contains(&path) {
                files.push(path);
            }
        }
    }
    if let Ok(entries) = std::fs::read_dir(&assets) {
        for entry in entries.flatten() {
            let name = entry.file_name().to_string_lossy().to_string();
            if name.starts_with("chunk-WorkspaceTabPanel-") && name.ends_with(".js") {
                let path = entry.path();
                if !files.contains(&path) {
                    files.push(path);
                }
            }
        }
    }
    files.sort();
    let _results = backup::restore(&files);
}
