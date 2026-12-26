//! Filesystem watcher thread (FSEvents on macOS via `notify`).
//!
//! `notify`'s watcher lives on a dedicated std thread: it owns the
//! `RecommendedWatcher` and a command channel for `Watch`/`Shutdown`. Change
//! batches are forwarded over a tokio unbounded channel (whose `send` is a plain
//! sync call, safe from this thread); debouncing + index rebuild happen in the
//! tokio service task. No polling anywhere — idle CPU stays ~0%.

use std::path::PathBuf;
use std::sync::mpsc;

use notify::{RecommendedWatcher, RecursiveMode, Watcher};
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};
use tracing::{debug, warn};

/// Commands for the watcher thread.
pub enum WatchCmd {
    Watch(PathBuf),
    Shutdown,
}

/// Start the watcher thread watching `initial_root` recursively.
/// Returns the command sender and the tokio-side receiver of changed-path batches.
pub fn start(
    initial_root: PathBuf,
) -> (mpsc::Sender<WatchCmd>, UnboundedReceiver<Vec<PathBuf>>) {
    let (event_tx, event_rx) = unbounded_channel::<Vec<PathBuf>>();
    let (cmd_tx, cmd_rx) = mpsc::channel::<WatchCmd>();

    std::thread::Builder::new()
        .name("rustfinder-watcher".into())
        .spawn(move || {
            let tx: UnboundedSender<Vec<PathBuf>> = event_tx;
            let mut watcher = match RecommendedWatcher::new(
                move |res: notify::Result<notify::Event>| {
                    if let Ok(ev) = res {
                        if !ev.paths.is_empty() {
                            let _ = tx.send(ev.paths);
                        }
                    }
                },
                notify::Config::default(),
            ) {
                Ok(w) => w,
                Err(e) => {
                    warn!(error = %e, "failed to create watcher; fs events disabled");
                    return;
                }
            };

            if let Err(e) = watcher.watch(&initial_root, RecursiveMode::Recursive) {
                warn!(error = %e, path = %initial_root.display(), "failed to watch initial root");
            } else {
                debug!(path = %initial_root.display(), "watching");
            }

            while let Ok(cmd) = cmd_rx.recv() {
                match cmd {
                    WatchCmd::Watch(p) => {
                        if let Err(e) = watcher.watch(&p, RecursiveMode::Recursive) {
                            warn!(error = %e, path = %p.display(), "watch failed");
                        } else {
                            debug!(path = %p.display(), "watching (added)");
                        }
                    }
                    WatchCmd::Shutdown => break,
                }
            }
            debug!("watcher thread exiting");
        })
        .expect("spawn watcher thread");

    (cmd_tx, event_rx)
}
