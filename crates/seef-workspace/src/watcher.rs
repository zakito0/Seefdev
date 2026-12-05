use std::collections::HashSet;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use notify::{Event, RecommendedWatcher, RecursiveMode, Watcher};
use seef_api::{CoreEvent, EventBus};

pub struct WorkspaceWatcher {
    _watcher: Option<RecommendedWatcher>,
    stop: Arc<AtomicBool>,
    worker: Option<JoinHandle<()>>,
}

impl WorkspaceWatcher {
    pub fn watch(root: &Path, event_bus: Arc<dyn EventBus>) -> anyhow::Result<Self> {
        let mut watcher = notify::recommended_watcher(move |res: notify::Result<Event>| {
            if let Ok(event) = res {
                for path in event.paths {
                    event_bus.publish(CoreEvent::WorkspaceFileChanged { path });
                }
            }
        })?;
        watcher.watch(root, RecursiveMode::Recursive)?;
        Ok(Self {
            _watcher: Some(watcher),
            stop: Arc::new(AtomicBool::new(false)),
            worker: None,
        })
    }

    pub fn watch_debounced(
        root: &Path,
        event_bus: Arc<dyn EventBus>,
        debounce: Duration,
    ) -> anyhow::Result<Self> {
        let (tx, rx) = flume::bounded::<PathBuf>(256);
        let stop = Arc::new(AtomicBool::new(false));
        let stop_worker = Arc::clone(&stop);

        let mut watcher = notify::recommended_watcher(move |res: notify::Result<Event>| {
            if let Ok(event) = res {
                for path in event.paths {
                    let _ = tx.try_send(path);
                }
            }
        })?;
        watcher.watch(root, RecursiveMode::Recursive)?;

        let effective_debounce = debounce.max(Duration::from_millis(10));
        let max_batch_wait = effective_debounce.saturating_mul(3);

        let worker = std::thread::spawn(move || {
            let mut pending: Vec<PathBuf> = Vec::new();
            let mut pending_set: HashSet<PathBuf> = HashSet::new();
            let mut first_event: Option<Instant> = None;
            let mut last_event: Option<Instant> = None;

            loop {
                if stop_worker.load(Ordering::Relaxed) {
                    break;
                }

                let timeout = match last_event {
                    Some(last) => effective_debounce.saturating_sub(last.elapsed()),
                    None => Duration::from_millis(50),
                };

                match rx.recv_timeout(timeout) {
                    Ok(path) => {
                        let now = Instant::now();
                        if first_event.is_none() {
                            first_event = Some(now);
                        }
                        last_event = Some(now);
                        if pending_set.insert(path.clone()) {
                            pending.push(path);
                        }
                        while let Ok(more) = rx.try_recv() {
                            last_event = Some(Instant::now());
                            if pending_set.insert(more.clone()) {
                                pending.push(more);
                            }
                        }
                        if first_event.is_some_and(|t| t.elapsed() >= max_batch_wait)
                            && !pending.is_empty()
                        {
                            let batch = std::mem::take(&mut pending);
                            pending_set.clear();
                            first_event = None;
                            last_event = None;
                            event_bus.publish(CoreEvent::WorkspaceBatchChanged { paths: batch });
                        }
                    }
                    Err(flume::RecvTimeoutError::Timeout) => {
                        let ready = last_event
                            .is_some_and(|last| last.elapsed() >= effective_debounce)
                            || first_event.is_some_and(|first| first.elapsed() >= max_batch_wait);
                        if ready && !pending.is_empty() {
                            let batch = std::mem::take(&mut pending);
                            pending_set.clear();
                            first_event = None;
                            last_event = None;
                            event_bus.publish(CoreEvent::WorkspaceBatchChanged { paths: batch });
                        }
                    }
                    Err(flume::RecvTimeoutError::Disconnected) => {
                        if !stop_worker.load(Ordering::Relaxed) && !pending.is_empty() {
                            let batch = std::mem::take(&mut pending);
                            event_bus.publish(CoreEvent::WorkspaceBatchChanged { paths: batch });
                        }
                        break;
                    }
                }
            }
        });

        Ok(Self {
            _watcher: Some(watcher),
            stop,
            worker: Some(worker),
        })
    }
}

impl Drop for WorkspaceWatcher {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        self._watcher.take();
        if let Some(handle) = self.worker.take() {
            let _ = handle.join();
        }
    }
}
