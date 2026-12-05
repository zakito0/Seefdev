use std::sync::{Arc, Mutex};

use seef_api::{CommandRegistry, CoreEvent, EventBus, PluginConfig};
use wasmtime::{Config, Engine, StoreLimits, StoreLimitsBuilder};

pub struct PluginStoreState {
    pub plugin_id: String,
    pub limits: StoreLimits,
    pub commands: Arc<CommandRegistry>,
    pub event_bus: Arc<dyn EventBus>,
    pub pending_commands: Arc<Mutex<Vec<String>>>,
    pub logs: Arc<Mutex<Vec<String>>>,
}

impl PluginStoreState {
    pub fn new(
        plugin_id: String,
        cfg: &PluginConfig,
        commands: Arc<CommandRegistry>,
        event_bus: Arc<dyn EventBus>,
        pending_commands: Arc<Mutex<Vec<String>>>,
        logs: Arc<Mutex<Vec<String>>>,
    ) -> Self {
        let limits = StoreLimitsBuilder::new()
            .memory_size(cfg.max_memory_bytes)
            .build();
        Self {
            plugin_id,
            limits,
            commands,
            event_bus,
            pending_commands,
            logs,
        }
    }
}

pub fn wt_err(err: wasmtime::Error) -> anyhow::Error {
    anyhow::anyhow!("{err:#}")
}

pub fn build_sandboxed_engine() -> anyhow::Result<Engine> {
    let mut cfg = Config::new();
    cfg.consume_fuel(true);
    Engine::new(&cfg).map_err(wt_err)
}

pub fn serialize_core_event(event: &CoreEvent) -> serde_json::Value {
    match event {
        CoreEvent::BufferOpened { id, path } => serde_json::json!({
            "type": "BufferOpened",
            "id": id.0,
            "path": path,
        }),
        CoreEvent::BufferEdited { id, revision, edits } => serde_json::json!({
            "type": "BufferEdited",
            "id": id.0,
            "revision": revision.0,
            "edit_count": edits.len(),
        }),
        CoreEvent::BufferSaved { id, path } => serde_json::json!({
            "type": "BufferSaved",
            "id": id.0,
            "path": path,
        }),
        CoreEvent::BufferClosed { id } => serde_json::json!({
            "type": "BufferClosed",
            "id": id.0,
        }),
        CoreEvent::SyntaxUpdated { id, revision } => serde_json::json!({
            "type": "SyntaxUpdated",
            "id": id.0,
            "revision": revision.0,
        }),
        CoreEvent::DiagnosticsUpdated { id } => serde_json::json!({
            "type": "DiagnosticsUpdated",
            "id": id.0,
        }),
        CoreEvent::GitStatusChanged { root } => serde_json::json!({
            "type": "GitStatusChanged",
            "root": root,
        }),
        CoreEvent::WorkspaceFileChanged { path } => serde_json::json!({
            "type": "WorkspaceFileChanged",
            "path": path,
        }),
        CoreEvent::WorkspaceBatchChanged { paths } => serde_json::json!({
            "type": "WorkspaceBatchChanged",
            "paths": paths,
        }),
        CoreEvent::NotificationToast { level, message } => serde_json::json!({
            "type": "NotificationToast",
            "level": level,
            "message": message,
        }),
        CoreEvent::CommandDispatched { name, args } => serde_json::json!({
            "type": "CommandDispatched",
            "name": name,
            "args": args,
        }),
        CoreEvent::LanguagePackStatusChanged {
            pack_id,
            state,
            message,
        } => serde_json::json!({
            "type": "LanguagePackStatusChanged",
            "pack_id": pack_id,
            "state": state,
            "message": message,
        }),
    }
}
