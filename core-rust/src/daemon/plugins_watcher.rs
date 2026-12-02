//! Filesystem watcher over the plugins directory (`~/.devin/tabs`).
//!
//! Editing an installed plugin's entry code must reach the running client
//! without any workshop RPC: the watcher debounces change bursts (3 quiet
//! seconds, same cadence as the client-asset watcher) and then fires
//! `on_change` once. The callback broadcasts `plugins:changed`, upon which
//! frontends re-pull `plugins.listDynamic` and hot re-evaluate changed code.
//!
//! Relevance is deliberately narrow: only files directly at a plugin's root
//! (`<tabs>/<plugin-id>/<file>`) count — the entry `.js`, the `devin-tab.json`
//! manifest and the `disabled.marker` sidecar. Backend noise (logs, state
//! files, python workdir writes) lives in deeper subdirectories and must not
//! trigger a broadcast storm.

use notify::{RecommendedWatcher, RecursiveMode, Watcher};
use std::path::{Path, PathBuf};
use std::sync::mpsc::{channel, RecvTimeoutError};
use std::time::Duration;

const DEBOUNCE: Duration = Duration::from_secs(3);

/// An event is relevant when any of its paths sits exactly two components
/// below the tabs dir (plugin root level) and names the entry code, the
/// manifest, or the enabled-state sidecar.
fn relevant(event: &notify::Event, tabs_dir: &Path) -> bool {
    event.paths.iter().any(|path| {
        let rel = match path.strip_prefix(tabs_dir) {
            Ok(rel) => rel,
            Err(_) => return false,
        };
        if rel.components().count() != 2 {
            return false;
        }
        let name = path
            .file_name()
            .map(|n| n.to_string_lossy().to_lowercase())
            .unwrap_or_default();
        name.ends_with(".js") || name == "devin-tab.json" || name == "disabled.marker"
    })
}

/// Start watching `tabs_dir` recursively. The returned watcher must be kept
/// alive for the watch to persist. `on_change` runs on a dedicated debounce
/// thread after 3 quiet seconds following the last relevant event.
pub fn start(
    tabs_dir: PathBuf,
    on_change: impl Fn() + Send + 'static,
) -> notify::Result<RecommendedWatcher> {
    let (tx, rx) = channel::<notify::Result<notify::Event>>();
    let mut watcher = notify::recommended_watcher(tx)?;
    watcher.watch(&tabs_dir, RecursiveMode::Recursive)?;

    std::thread::Builder::new()
        .name("plugins-watcher".to_string())
        .spawn(move || {
            loop {
                // Block for the first event of a burst.
                let first = match rx.recv() {
                    Ok(Ok(event)) => event,
                    Ok(Err(_)) => continue,
                    Err(_) => break, // watcher dropped, channel closed
                };
                if !relevant(&first, &tabs_dir) {
                    continue;
                }

                // Drain the burst: keep waiting until 3 quiet seconds pass.
                loop {
                    match rx.recv_timeout(DEBOUNCE) {
                        Ok(Ok(event)) => {
                            // Any relevant event restarts the quiet window;
                            // irrelevant ones are ignored but do not reset it.
                            if relevant(&event, &tabs_dir) {
                                continue;
                            }
                        }
                        Ok(Err(_)) => {}
                        Err(RecvTimeoutError::Timeout) => break,
                        Err(RecvTimeoutError::Disconnected) => return,
                    }
                }

                on_change();
            }
        })
        .ok();

    Ok(watcher)
}

#[cfg(test)]
mod tests {
    use super::*;
    use notify::event::ModifyKind;
    use notify::EventKind;

    fn event_with(path: PathBuf) -> notify::Event {
        notify::Event::new(EventKind::Modify(ModifyKind::Data(
            notify::event::DataChange::Content,
        )))
        .add_path(path)
    }

    #[test]
    fn entry_js_at_plugin_root_is_relevant() {
        let tabs = PathBuf::from("/home/u/.devin/tabs");
        let ev = event_with(tabs.join("my-tab").join("plugin.js"));
        assert!(relevant(&ev, &tabs));
    }

    #[test]
    fn manifest_and_marker_at_plugin_root_are_relevant() {
        let tabs = PathBuf::from("/home/u/.devin/tabs");
        assert!(relevant(&event_with(tabs.join("t").join("devin-tab.json")), &tabs));
        assert!(relevant(&event_with(tabs.join("t").join("disabled.marker")), &tabs));
    }

    #[test]
    fn backend_noise_in_subdirectories_is_irrelevant() {
        let tabs = PathBuf::from("/home/u/.devin/tabs");
        assert!(!relevant(&event_with(tabs.join("t").join("backend").join("state.json")), &tabs));
        assert!(!relevant(&event_with(tabs.join("t").join("backend").join("app.py")), &tabs));
        assert!(!relevant(&event_with(tabs.join("t").join("logs").join("out.js")), &tabs));
    }

    #[test]
    fn non_js_files_at_plugin_root_are_irrelevant() {
        let tabs = PathBuf::from("/home/u/.devin/tabs");
        assert!(!relevant(&event_with(tabs.join("t").join("notes.txt")), &tabs));
        assert!(!relevant(&event_with(tabs.join("t").join("state.db")), &tabs));
    }

    #[test]
    fn loose_files_directly_in_tabs_dir_are_irrelevant() {
        let tabs = PathBuf::from("/home/u/.devin/tabs");
        assert!(!relevant(&event_with(tabs.join("stray.js")), &tabs));
    }

    #[test]
    fn paths_outside_tabs_dir_are_irrelevant() {
        let tabs = PathBuf::from("/home/u/.devin/tabs");
        assert!(!relevant(&event_with(PathBuf::from("/elsewhere/t/plugin.js")), &tabs));
    }
}
