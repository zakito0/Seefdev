use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use seef_api::{CommandHandler, CommandRegistry, CoreEvent, EventBus, PluginConfig, PluginHost};
use wasmtime::{Instance, Linker, Module, Store};

use crate::sandbox::{PluginStoreState, build_sandboxed_engine, serialize_core_event, wt_err};
use crate::sdk::register_host_abi;

struct LoadedPlugin {
    store: Store<PluginStoreState>,
    instance: Instance,
    commands: Vec<String>,
    logs: Arc<Mutex<Vec<String>>>,
    last_active: Instant,
}

impl LoadedPlugin {
    fn write_bytes_to_guest(&mut self, bytes: &[u8]) -> anyhow::Result<(i32, i32)> {
        let len = i32::try_from(bytes.len())?;
        let ptr = if let Ok(alloc) = self
            .instance
            .get_typed_func::<i32, i32>(&mut self.store, "seef_alloc")
        {
            alloc.call(&mut self.store, len).map_err(wt_err)?
        } else {
            0
        };
        let mem = self
            .instance
            .get_memory(&mut self.store, "memory")
            .ok_or_else(|| anyhow::anyhow!("WASM guest missing exported 'memory'"))?;
        let start = usize::try_from(ptr)?;
        let end = start + bytes.len();
        let data = mem.data_mut(&mut self.store);
        if end > data.len() {
            anyhow::bail!("guest memory write out of bounds");
        }
        data[start..end].copy_from_slice(bytes);
        Ok((ptr, len))
    }

    fn call_on_event(&mut self, fuel_budget: u64, payload: &[u8]) -> anyhow::Result<()> {
        let Ok(func) = self
            .instance
            .get_typed_func::<(i32, i32), ()>(&mut self.store, "seef_on_event")
        else {
            return Ok(());
        };
        let _ = self.store.set_fuel(fuel_budget);
        let (ptr, len) = self.write_bytes_to_guest(payload)?;
        func.call(&mut self.store, (ptr, len)).map_err(wt_err)?;
        self.last_active = Instant::now();
        Ok(())
    }

    fn call_on_command(&mut self, fuel_budget: u64, cmd_name: &str) -> anyhow::Result<()> {
        let Ok(func) = self
            .instance
            .get_typed_func::<(i32, i32), ()>(&mut self.store, "seef_on_command")
        else {
            return Ok(());
        };
        let _ = self.store.set_fuel(fuel_budget);
        let (ptr, len) = self.write_bytes_to_guest(cmd_name.as_bytes())?;
        func.call(&mut self.store, (ptr, len)).map_err(wt_err)?;
        self.last_active = Instant::now();
        Ok(())
    }
}

struct GuestCommandProxy {
    cmd_id: &'static str,
    plugin: Arc<Mutex<LoadedPlugin>>,
    fuel_budget: u64,
}

impl CommandHandler for GuestCommandProxy {
    fn id(&self) -> &'static str {
        self.cmd_id
    }

    fn execute(&self, _args: serde_json::Value) -> anyhow::Result<()> {
        let mut guard = self.plugin.lock().expect("plugin mutex poisoned");
        guard.call_on_command(self.fuel_budget, self.cmd_id)
    }
}

pub struct WasmPluginHost {
    config: PluginConfig,
    engine: wasmtime::Engine,
    commands: Arc<CommandRegistry>,
    event_bus: Arc<dyn EventBus>,
    plugins: Arc<Mutex<HashMap<String, Arc<Mutex<LoadedPlugin>>>>>,
    watcher_started: Mutex<bool>,
}

impl WasmPluginHost {
    pub fn new(
        config: PluginConfig,
        commands: Arc<CommandRegistry>,
        event_bus: Arc<dyn EventBus>,
    ) -> anyhow::Result<Self> {
        let engine = build_sandboxed_engine()?;
        Ok(Self {
            config,
            engine,
            commands,
            event_bus,
            plugins: Arc::new(Mutex::new(HashMap::new())),
            watcher_started: Mutex::new(false),
        })
    }

    fn ensure_event_listener(&self) {
        let mut started = self.watcher_started.lock().expect("watcher lock poisoned");
        if *started {
            return;
        }
        *started = true;
        let rx = self.event_bus.subscribe();
        let plugins = Arc::clone(&self.plugins);
        let fuel_budget = self.config.fuel_budget;
        let _ = std::thread::Builder::new()
            .name("seef-plugin-events".to_string())
            .spawn(move || {
                while let Ok(event) = rx.recv() {
                    if matches!(event, CoreEvent::CommandDispatched { .. }) {
                        continue;
                    }
                    let list: Vec<Arc<Mutex<LoadedPlugin>>> = plugins
                        .lock()
                        .expect("plugins lock poisoned")
                        .values()
                        .cloned()
                        .collect();
                    if list.is_empty() {
                        continue;
                    }
                    let json_bytes = serialize_core_event(&event).to_string().into_bytes();
                    for plugin in list {
                        if let Ok(mut guard) = plugin.lock() {
                            let _ = guard.call_on_event(fuel_budget, &json_bytes);
                        }
                    }
                }
            });
    }

    pub fn load_plugin_bytes(&self, plugin_id: String, wasm_bytes: &[u8]) -> anyhow::Result<String> {
        self.ensure_event_listener();

        let module = Module::new(&self.engine, wasm_bytes).map_err(wt_err)?;
        let mut linker = Linker::new(&self.engine);
        register_host_abi(&mut linker)?;

        let pending_commands = Arc::new(Mutex::new(Vec::new()));
        let logs = Arc::new(Mutex::new(Vec::new()));
        let state = PluginStoreState::new(
            plugin_id.clone(),
            &self.config,
            Arc::clone(&self.commands),
            Arc::clone(&self.event_bus),
            Arc::clone(&pending_commands),
            Arc::clone(&logs),
        );

        let mut store = Store::new(&self.engine, state);
        store.limiter(|s| &mut s.limits);
        store.set_fuel(self.config.fuel_budget).map_err(wt_err)?;

        let instance = linker.instantiate(&mut store, &module).map_err(wt_err)?;
        if let Ok(init_fn) = instance.get_typed_func::<(), ()>(&mut store, "seef_init") {
            init_fn.call(&mut store, ()).map_err(wt_err)?;
        }

        let reg_cmds: Vec<String> = pending_commands
            .lock()
            .expect("pending commands lock poisoned")
            .drain(..)
            .collect();

        let loaded = Arc::new(Mutex::new(LoadedPlugin {
            store,
            instance,
            commands: reg_cmds.clone(),
            logs,
            last_active: Instant::now(),
        }));

        for cmd_name in reg_cmds {
            let leaked_id: &'static str = Box::leak(cmd_name.into_boxed_str());
            self.commands.register(Arc::new(GuestCommandProxy {
                cmd_id: leaked_id,
                plugin: Arc::clone(&loaded),
                fuel_budget: self.config.fuel_budget,
            }));
        }

        self.plugins
            .lock()
            .expect("plugins lock poisoned")
            .insert(plugin_id.clone(), loaded);
        Ok(plugin_id)
    }

    pub fn dispatch_event_sync(&self, event: &CoreEvent) -> anyhow::Result<()> {
        let json_bytes = serialize_core_event(event).to_string().into_bytes();
        let list: Vec<Arc<Mutex<LoadedPlugin>>> = self
            .plugins
            .lock()
            .expect("plugins lock poisoned")
            .values()
            .cloned()
            .collect();
        for plugin in list {
            let mut guard = plugin.lock().expect("plugin lock poisoned");
            guard.call_on_event(self.config.fuel_budget, &json_bytes)?;
        }
        Ok(())
    }

    pub fn plugin_logs(&self, plugin_id: &str) -> Vec<String> {
        let plugin = self
            .plugins
            .lock()
            .expect("plugins lock poisoned")
            .get(plugin_id)
            .cloned();
        let Some(plugin) = plugin else {
            return Vec::new();
        };
        let guard = plugin.lock().expect("plugin lock poisoned");
        guard.logs.lock().expect("logs lock poisoned").clone()
    }

    pub fn evict_idle(&self, max_idle: Duration) -> Vec<String> {
        let now = Instant::now();
        let mut guard = self.plugins.lock().expect("plugins lock poisoned");
        let expired: Vec<String> = guard
            .iter()
            .filter_map(|(id, p)| {
                let lp = p.lock().ok()?;
                if now.duration_since(lp.last_active) >= max_idle {
                    Some(id.clone())
                } else {
                    None
                }
            })
            .collect();
        for id in &expired {
            guard.remove(id);
        }
        expired
    }
}

impl PluginHost for WasmPluginHost {
    fn load_plugin(&self, wasm_path: PathBuf) -> anyhow::Result<String> {
        let bytes = std::fs::read(&wasm_path)?;
        let id = wasm_path
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("plugin")
            .to_string();
        self.load_plugin_bytes(id, &bytes)
    }

    fn unload_plugin(&self, plugin_id: &str) -> anyhow::Result<()> {
        self.plugins
            .lock()
            .expect("plugins lock poisoned")
            .remove(plugin_id);
        Ok(())
    }

    fn loaded_plugins(&self) -> Vec<String> {
        let mut ids: Vec<String> = self
            .plugins
            .lock()
            .expect("plugins lock poisoned")
            .keys()
            .cloned()
            .collect();
        ids.sort();
        ids
    }

    fn registered_commands(&self) -> Vec<String> {
        let mut out = Vec::new();
        let guard = self.plugins.lock().expect("plugins lock poisoned");
        for plugin in guard.values() {
            if let Ok(lp) = plugin.lock() {
                out.extend(lp.commands.iter().cloned());
            }
        }
        out.sort();
        out
    }
}
