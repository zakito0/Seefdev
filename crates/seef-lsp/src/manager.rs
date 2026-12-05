use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use seef_api::{
    BufferId, CompletionItem, Diagnostic, DynamicLspRegistration, EventBus, HoverInfo, Location,
    LspProvider, Position, Revision,
};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::process::Child;

use crate::client::LspClient;
use crate::spawn::{
    LspServerSpec, default_server_spec_for_path, spawn_silent_lsp_process_with_dirs,
};

pub type TransportFactory =
    Arc<dyn Fn(&str) -> anyhow::Result<InProcessTransport> + Send + Sync>;

pub struct InProcessTransport {
    pub reader: Box<dyn AsyncRead + Unpin + Send>,
    pub writer: Box<dyn AsyncWrite + Unpin + Send>,
}

struct ManagedServer {
    client: Arc<LspClient>,
    _child: Option<Child>,
    last_activity: Instant,
}

struct LspManagerState {
    servers: HashMap<String, ManagedServer>,
    buffer_langs: HashMap<BufferId, (String, PathBuf)>,
    custom_transports: HashMap<String, TransportFactory>,
    dynamic_specs: HashMap<String, LspServerSpec>,
    dynamic_timeouts: HashMap<String, Duration>,
    extra_search_dirs: Vec<PathBuf>,
}

fn normalize_extension(ext: &str) -> Option<String> {
    let trimmed = ext.trim().trim_start_matches('.').to_ascii_lowercase();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed)
    }
}

pub struct LspManager {
    root: Option<PathBuf>,
    runtime: tokio::runtime::Handle,
    event_bus: Arc<dyn EventBus>,
    idle_timeout: Duration,
    state: Mutex<LspManagerState>,
}

impl LspManager {
    pub fn new(
        root: Option<PathBuf>,
        runtime: tokio::runtime::Handle,
        event_bus: Arc<dyn EventBus>,
        idle_timeout: Duration,
    ) -> Self {
        Self {
            root,
            runtime,
            event_bus,
            idle_timeout,
            state: Mutex::new(LspManagerState {
                servers: HashMap::new(),
                buffer_langs: HashMap::new(),
                custom_transports: HashMap::new(),
                dynamic_specs: HashMap::new(),
                dynamic_timeouts: HashMap::new(),
                extra_search_dirs: Vec::new(),
            }),
        }
    }

    pub fn register_in_process_server(&self, language_id: &str, factory: TransportFactory) {
        self.state
            .lock()
            .expect("lsp manager lock poisoned")
            .custom_transports
            .insert(language_id.to_string(), factory);
    }

    pub fn register_server_spec(&self, spec: DynamicLspRegistration) {
        let mut guard = self.state.lock().expect("lsp manager lock poisoned");
        guard
            .dynamic_specs
            .retain(|_, existing| existing.language_id != spec.language_id);
        let server_spec = LspServerSpec {
            language_id: spec.language_id.clone(),
            program: spec.program,
            args: spec.args,
        };
        for ext in spec.extensions {
            if let Some(norm) = normalize_extension(&ext) {
                guard.dynamic_specs.insert(norm, server_spec.clone());
            }
        }
        if spec.idle_timeout_secs > 0 {
            guard.dynamic_timeouts.insert(
                spec.language_id,
                Duration::from_secs(spec.idle_timeout_secs),
            );
        } else {
            guard.dynamic_timeouts.remove(&spec.language_id);
        }
    }

    pub fn unregister_server_spec(&self, language_id: &str) {
        let removed_server = {
            let mut guard = self.state.lock().expect("lsp manager lock poisoned");
            guard
                .dynamic_specs
                .retain(|_, spec| spec.language_id != language_id);
            guard.dynamic_timeouts.remove(language_id);
            guard
                .buffer_langs
                .retain(|_, (lang, _)| lang != language_id);
            guard.servers.remove(language_id)
        };

        if let Some(mut server) = removed_server {
            if tokio::runtime::Handle::try_current().is_ok() {
                self.runtime.spawn(async move {
                    server.client.shutdown().await;
                    if let Some(child) = server._child.as_mut() {
                        let _ = child.start_kill();
                    }
                });
            } else {
                self.runtime.block_on(server.client.shutdown());
                if let Some(child) = server._child.as_mut() {
                    let _ = child.start_kill();
                }
            }
        }
    }

    pub fn add_executable_search_dir(&self, dir: PathBuf) {
        let mut guard = self.state.lock().expect("lsp manager lock poisoned");
        if !guard.extra_search_dirs.contains(&dir) {
            guard.extra_search_dirs.push(dir);
        }
    }

    pub fn hibernate_idle(&self) -> Vec<String> {
        let now = Instant::now();
        let to_hibernate: Vec<(String, ManagedServer)> = {
            let mut guard = self.state.lock().expect("lsp manager lock poisoned");
            let idle_keys: Vec<String> = guard
                .servers
                .iter()
                .filter(|(lang, s)| {
                    let timeout = guard
                        .dynamic_timeouts
                        .get(*lang)
                        .copied()
                        .unwrap_or(self.idle_timeout);
                    now.duration_since(s.last_activity) >= timeout
                })
                .map(|(k, _)| k.clone())
                .collect();
            idle_keys
                .into_iter()
                .filter_map(|k| guard.servers.remove(&k).map(|s| (k, s)))
                .collect()
        };

        let mut hibernated = Vec::new();
        for (lang, mut server) in to_hibernate {
            self.runtime.block_on(server.client.shutdown());
            if let Some(child) = server._child.as_mut() {
                let _ = child.start_kill();
            }
            hibernated.push(lang);
        }
        hibernated
    }

    fn ensure_server_for_path(&self, path: &Path) -> Option<(String, Arc<LspClient>)> {
        let ext = path
            .extension()
            .and_then(|e| e.to_str())
            .and_then(normalize_extension);

        let (spec, factory_opt, extra_dirs) = {
            let mut guard = self.state.lock().expect("lsp manager lock poisoned");
            let spec = ext
                .as_deref()
                .and_then(|e| guard.dynamic_specs.get(e).cloned())
                .or_else(|| default_server_spec_for_path(path))?;

            if let Some(existing) = guard.servers.get_mut(&spec.language_id) {
                existing.last_activity = Instant::now();
                return Some((spec.language_id, Arc::clone(&existing.client)));
            }

            let factory_opt = guard.custom_transports.get(&spec.language_id).cloned();
            let extra_dirs = guard.extra_search_dirs.clone();
            (spec, factory_opt, extra_dirs)
        };

        let lang = spec.language_id.clone();

        let (client, child_opt) = if let Some(factory) = factory_opt {
            let transport = factory(&lang).ok()?;
            let c = LspClient::connect_streams(
                transport.reader,
                transport.writer,
                &self.runtime,
                Arc::clone(&self.event_bus),
            );
            (c, None)
        } else {
            let mut child = spawn_silent_lsp_process_with_dirs(&spec, &extra_dirs).ok()?;
            let stdout = child.stdout.take()?;
            let stdin = child.stdin.take()?;
            let c = LspClient::connect_streams(
                stdout,
                stdin,
                &self.runtime,
                Arc::clone(&self.event_bus),
            );
            (c, Some(child))
        };

        if self
            .runtime
            .block_on(client.initialize(self.root.as_deref()))
            .is_err()
        {
            return None;
        }

        let mut guard = self.state.lock().expect("lsp manager lock poisoned");
        guard.servers.insert(
            lang.clone(),
            ManagedServer {
                client: Arc::clone(&client),
                _child: child_opt,
                last_activity: Instant::now(),
            },
        );
        Some((lang, client))
    }

    fn client_for_buffer(&self, id: BufferId) -> Option<Arc<LspClient>> {
        let mut guard = self.state.lock().expect("lsp manager lock poisoned");
        let lang = guard.buffer_langs.get(&id)?.0.clone();
        let server = guard.servers.get_mut(&lang)?;
        server.last_activity = Instant::now();
        Some(Arc::clone(&server.client))
    }
}

impl LspProvider for LspManager {
    fn diagnostics(&self, id: BufferId) -> Vec<Diagnostic> {
        self.client_for_buffer(id)
            .map(|c| c.diagnostics_for_buffer(id))
            .unwrap_or_default()
    }

    fn all_diagnostics(&self) -> Vec<(BufferId, Vec<Diagnostic>)> {
        let clients: Vec<Arc<LspClient>> = self
            .state
            .lock()
            .expect("lsp manager lock poisoned")
            .servers
            .values()
            .map(|s| Arc::clone(&s.client))
            .collect();
        let mut out = Vec::new();
        for c in clients {
            out.extend(c.all_diagnostics());
        }
        out
    }

    fn notify_buffer_opened(&self, id: BufferId, path: PathBuf, text: String) {
        let Some((lang, client)) = self.ensure_server_for_path(&path) else {
            return;
        };
        self.state
            .lock()
            .expect("lsp manager lock poisoned")
            .buffer_langs
            .insert(id, (lang.clone(), path.clone()));
        let _ = client.did_open(id, &path, &lang, text);
    }

    fn notify_buffer_changed(&self, id: BufferId, revision: Revision, text: String) {
        if let Some(client) = self.client_for_buffer(id) {
            let _ = client.did_change(id, revision, text);
        }
    }

    fn notify_buffer_saved(&self, id: BufferId, path: PathBuf) {
        if let Some(client) = self.client_for_buffer(id) {
            let _ = client.did_save(id, &path);
        }
    }

    fn notify_buffer_closed(&self, id: BufferId) {
        if let Some(client) = self.client_for_buffer(id) {
            let _ = client.did_close(id);
        }
        self.state
            .lock()
            .expect("lsp manager lock poisoned")
            .buffer_langs
            .remove(&id);
    }

    fn hover(&self, id: BufferId, pos: Position) -> anyhow::Result<Option<HoverInfo>> {
        let Some(client) = self.client_for_buffer(id) else {
            return Ok(None);
        };
        self.runtime.block_on(client.hover(id, pos))
    }

    fn goto_definition(&self, id: BufferId, pos: Position) -> anyhow::Result<Vec<Location>> {
        let Some(client) = self.client_for_buffer(id) else {
            return Ok(Vec::new());
        };
        self.runtime.block_on(client.goto_definition(id, pos))
    }

    fn completions(&self, id: BufferId, pos: Position) -> anyhow::Result<Vec<CompletionItem>> {
        let Some(client) = self.client_for_buffer(id) else {
            return Ok(Vec::new());
        };
        self.runtime.block_on(client.completions(id, pos))
    }

    fn active_servers(&self) -> Vec<String> {
        let mut names: Vec<String> = self
            .state
            .lock()
            .expect("lsp manager lock poisoned")
            .servers
            .keys()
            .cloned()
            .collect();
        names.sort();
        names
    }

    fn register_server_spec(&self, spec: DynamicLspRegistration) {
        LspManager::register_server_spec(self, spec);
    }

    fn unregister_server_spec(&self, language_id: &str) {
        LspManager::unregister_server_spec(self, language_id);
    }

    fn add_executable_search_dir(&self, dir: PathBuf) {
        LspManager::add_executable_search_dir(self, dir);
    }
}
