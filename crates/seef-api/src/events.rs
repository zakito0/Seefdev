use std::path::PathBuf;
use std::sync::Mutex;

use crate::{BufferId, Revision, TextEdit};

#[derive(
    Debug,
    Clone,
    Copy,
    PartialEq,
    Eq,
    Hash,
    serde::Serialize,
    serde::Deserialize,
)]
pub enum ToastLevel {
    Info,
    Warning,
    Error,
}

#[derive(Debug, Clone)]
pub enum CoreEvent {
    BufferOpened { id: BufferId, path: Option<PathBuf> },
    BufferEdited { id: BufferId, revision: Revision, edits: Vec<TextEdit> },
    BufferSaved { id: BufferId, path: PathBuf },
    BufferClosed { id: BufferId },
    SyntaxUpdated { id: BufferId, revision: Revision },
    DiagnosticsUpdated { id: BufferId },
    GitStatusChanged { root: PathBuf },
    WorkspaceFileChanged { path: PathBuf },
    WorkspaceBatchChanged { paths: Vec<PathBuf> },
    NotificationToast { level: ToastLevel, message: String },
    CommandDispatched { name: String, args: serde_json::Value },
    LanguagePackStatusChanged {
        pack_id: String,
        state: crate::PackInstallState,
        message: Option<String>,
    },
}

pub trait EventBus: Send + Sync {
    fn publish(&self, event: CoreEvent);
    fn subscribe(&self) -> flume::Receiver<CoreEvent>;
}

#[derive(Debug, Default)]
pub struct FlumeEventBus {
    subscribers: Mutex<Vec<flume::Sender<CoreEvent>>>,
}

impl FlumeEventBus {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn subscriber_count(&self) -> usize {
        let mut subs = self.subscribers.lock().expect("event bus mutex poisoned");
        subs.retain(|tx| !tx.is_disconnected());
        subs.len()
    }
}

impl EventBus for FlumeEventBus {
    fn publish(&self, event: CoreEvent) {
        let mut subs = self.subscribers.lock().expect("event bus mutex poisoned");
        if subs.is_empty() {
            return;
        }
        subs.retain(|tx| !tx.is_disconnected() && tx.send(event.clone()).is_ok());
    }

    fn subscribe(&self) -> flume::Receiver<CoreEvent> {
        let (tx, rx) = flume::unbounded();
        let mut subs = self.subscribers.lock().expect("event bus mutex poisoned");
        subs.push(tx);
        rx
    }
}
