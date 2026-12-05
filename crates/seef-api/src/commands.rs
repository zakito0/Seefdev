use std::collections::HashMap;
use std::sync::{Arc, RwLock};

use crate::{ApiError, CoreEvent, EventBus};

pub trait CommandHandler: Send + Sync {
    fn id(&self) -> &'static str; // e.g. "editor.save", "git.stage", "lsp.goto_definition"
    fn execute(&self, args: serde_json::Value) -> anyhow::Result<()>;
}

pub struct CommandRegistry {
    handlers: RwLock<HashMap<&'static str, Arc<dyn CommandHandler>>>,
    bus: Arc<dyn EventBus>,
}

impl CommandRegistry {
    pub fn new(bus: Arc<dyn EventBus>) -> Self {
        Self {
            handlers: RwLock::new(HashMap::new()),
            bus,
        }
    }

    pub fn register(&self, handler: Arc<dyn CommandHandler>) {
        let id = handler.id();
        let mut map = self.handlers.write().expect("command registry poisoned");
        if map.insert(id, handler).is_some() {
            tracing::warn!(command = id, "overwriting existing command handler");
        }
    }

    pub fn unregister(&self, id: &str) -> bool {
        self.handlers
            .write()
            .expect("command registry poisoned")
            .remove(id)
            .is_some()
    }

    pub fn has_command(&self, id: &str) -> bool {
        self.handlers
            .read()
            .expect("command registry poisoned")
            .contains_key(id)
    }

    pub fn dispatch(&self, id: &str, args: serde_json::Value) -> anyhow::Result<()> {
        // Clone Arc and drop read lock BEFORE executing to prevent re-entrant deadlocks.
        let handler = {
            let map = self.handlers.read().expect("command registry poisoned");
            map.get(id).cloned()
        };
        let handler = handler.ok_or_else(|| ApiError::CommandNotFound(id.to_string()))?;
        handler.execute(args.clone())?;
        self.bus.publish(CoreEvent::CommandDispatched {
            name: id.to_string(),
            args,
        });
        Ok(())
    }

    pub fn dispatch_default(&self, id: &str) -> anyhow::Result<()> {
        self.dispatch(id, serde_json::Value::Null)
    }

    pub fn list_commands(&self) -> Vec<&'static str> {
        let map = self.handlers.read().expect("command registry poisoned");
        let mut ids: Vec<&'static str> = map.keys().copied().collect();
        ids.sort_unstable();
        ids
    }
}
