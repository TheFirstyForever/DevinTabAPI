//! Filesystem watcher over the client's asset directory.
//!
//! Devin Desktop self-updates by replacing its `resources/app` bundle files.
//! When that happens the patch is wiped, so the watcher debounces change
//! bursts (3 seconds of quiet) and then fires `on_change` once. The callback
//! is responsible for deciding whether a re-patch is actually needed — the
//! patcher itself writes files, and that verification step is what breaks
//! the feedback loop.

use notify::{RecommendedWatcher, RecursiveMode, Watcher};
use std::path::PathBuf;
use std::sync::mpsc::{channel, RecvTimeoutError};
use std::time::Duration;

const DEBOUNCE: Duration = Duration::from_secs(3);

/// An event is relevant when any of its paths is a `.js` bundle file in the
/// watched directory (never a `.js.bak` backup).
fn relevant(event: &notify::Event) -> bool {
    event.paths.iter().any(|path| {
        let name = path.file_name().map(|n| n.to_string_lossy().to_string());
        match name {
            Some(name) => name.ends_with(".js"),
            None => false,
        }
    })
}

/// Start watching `assets` non-recursively. The returned watcher must be
/// kept alive for the watch to persist. `on_change` runs on a dedicated
/// debounce thread after 3 quiet seconds following the last relevant event.
pub fn start(
    assets: PathBuf,
    on_change: impl Fn() + Send + 'static,
) -> notify::Result<RecommendedWatcher> {
    let (tx, rx) = channel::<notify::Result<notify::Event>>();
    let mut watcher = notify::recommended_watcher(tx)?;
    watcher.watch(&assets, RecursiveMode::NonRecursive)?;

    std::thread::Builder::new()
        .name("asset-watcher".to_string())
        .spawn(move || {
            loop {
                // Block for the first event of a burst.
                let first = match rx.recv() {
                    Ok(Ok(event)) => event,
                    Ok(Err(_)) => continue,
                    Err(_) => break, // watcher dropped, channel closed
                };
                if !relevant(&first) {
                    continue;
                }

                // Drain the burst: keep waiting until 3 quiet seconds pass.
                loop {
                    match rx.recv_timeout(DEBOUNCE) {
                        Ok(Ok(event)) => {
                            // Any relevant event restarts the quiet window;
                            // irrelevant ones are ignored but do not reset it.
                            if relevant(&event) {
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
