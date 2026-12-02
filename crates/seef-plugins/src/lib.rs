pub mod host;
pub mod sandbox;
pub mod sdk;

pub use host::WasmPluginHost;

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::Duration;

    use seef_api::{
        BufferId, CommandRegistry, CoreEvent, EventBus, FlumeEventBus, PluginConfig, PluginHost,
    };

    use super::*;

    #[test]
    fn wasm_guest_registers_command_and_listens_to_core_events() {
        let bus: Arc<dyn EventBus> = Arc::new(FlumeEventBus::new());
        let commands = Arc::new(CommandRegistry::new(Arc::clone(&bus)));
        let host = WasmPluginHost::new(
            PluginConfig::default(),
            Arc::clone(&commands),
            Arc::clone(&bus),
        )
        .unwrap();

        // Lazy-first: 0 plugins loaded initially
        assert!(host.loaded_plugins().is_empty());

        let wat = r#"
        (module
          (import "seef" "register_command" (func $reg (param i32 i32) (result i32)))
          (import "seef" "log" (func $log (param i32 i32) (result i32)))
          (memory (export "memory") 1)
          (data (i32.const 0) "plugin.hello")
          (data (i32.const 32) "cmd_invoked")
          (func (export "seef_alloc") (param $size i32) (result i32)
            (i32.const 256)
          )
          (func (export "seef_init")
            (drop (call $reg (i32.const 0) (i32.const 12)))
          )
          (func (export "seef_on_command") (param $ptr i32) (param $len i32)
            (drop (call $log (i32.const 32) (i32.const 11)))
          )
          (func (export "seef_on_event") (param $ptr i32) (param $len i32)
            (drop (call $log (local.get $ptr) (local.get $len)))
          )
        )
        "#;
        let wasm = wat::parse_str(wat).unwrap();
        let id = host.load_plugin_bytes("hello_ext".to_string(), &wasm).unwrap();
        assert_eq!(id, "hello_ext");
        assert_eq!(host.registered_commands(), vec!["plugin.hello"]);
        assert!(commands.has_command("plugin.hello"));

        commands.dispatch_default("plugin.hello").unwrap();
        host.dispatch_event_sync(&CoreEvent::BufferOpened {
            id: BufferId(1),
            path: Some(PathBuf::from("demo.rs")),
        })
        .unwrap();

        let logs = host.plugin_logs("hello_ext");
        assert!(logs.iter().any(|l| l == "cmd_invoked"));
        assert!(logs.iter().any(|l| l.contains("BufferOpened") && l.contains("demo.rs")));

        std::thread::sleep(Duration::from_millis(20));
        let evicted = host.evict_idle(Duration::from_millis(5));
        assert_eq!(evicted, vec!["hello_ext"]);
        assert!(host.loaded_plugins().is_empty());
    }

    #[test]
    fn wasm_sandbox_enforces_memory_and_cpu_fuel_caps() {
        let bus: Arc<dyn EventBus> = Arc::new(FlumeEventBus::new());
        let commands = Arc::new(CommandRegistry::new(Arc::clone(&bus)));
        let cfg = PluginConfig {
            max_memory_bytes: 2 * 64 * 1024, // 2 WASM pages = 128 KiB
            fuel_budget: 100_000,
            idle_unload_secs: 60,
        };
        let host = WasmPluginHost::new(cfg, Arc::clone(&commands), Arc::clone(&bus)).unwrap();

        // Memory cap test: try growing by 10 pages -> memory.grow returns -1, logs "grow_denied"
        let mem_wat = r#"
        (module
          (import "seef" "log" (func $log (param i32 i32) (result i32)))
          (memory (export "memory") 1)
          (data (i32.const 0) "grow_denied")
          (data (i32.const 32) "grow_allowed")
          (func (export "seef_init")
            (if (i32.eq (memory.grow (i32.const 10)) (i32.const -1))
              (then (drop (call $log (i32.const 0) (i32.const 11))))
              (else (drop (call $log (i32.const 32) (i32.const 12))))
            )
          )
        )
        "#;
        let mem_wasm = wat::parse_str(mem_wat).unwrap();
        host.load_plugin_bytes("mem_test".to_string(), &mem_wasm).unwrap();
        assert_eq!(host.plugin_logs("mem_test"), vec!["grow_denied"]);

        // CPU fuel cap test: infinite loop must trap cleanly instead of hanging
        let loop_wat = r#"
        (module
          (memory (export "memory") 1)
          (func (export "seef_init")
            (loop $inf
              (br $inf)
            )
          )
        )
        "#;
        let loop_wasm = wat::parse_str(loop_wat).unwrap();
        let err = host
            .load_plugin_bytes("infinite_loop".to_string(), &loop_wasm)
            .unwrap_err();
        let msg = format!("{err:#}");
        assert!(
            msg.to_ascii_lowercase().contains("fuel"),
            "expected OutOfFuel trap error, got: {msg}"
        );
    }

    #[test]
    fn wasm_lazy_load_from_disk_on_demand() {
        let bus: Arc<dyn EventBus> = Arc::new(FlumeEventBus::new());
        let commands = Arc::new(CommandRegistry::new(Arc::clone(&bus)));
        let host = WasmPluginHost::new(
            PluginConfig::default(),
            Arc::clone(&commands),
            Arc::clone(&bus),
        )
        .unwrap();
        assert!(host.loaded_plugins().is_empty());

        let dir = std::env::temp_dir().join(format!("seef_plugin_disk_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let wasm_path = dir.join("disk_ext.wasm");
        let wasm_bytes = wat::parse_str(r#"(module (memory (export "memory") 1) (func (export "seef_init")))"#).unwrap();
        std::fs::write(&wasm_path, wasm_bytes).unwrap();

        let id = host.load_plugin(wasm_path).unwrap();
        assert_eq!(id, "disk_ext");
        assert_eq!(host.loaded_plugins(), vec!["disk_ext"]);
        host.unload_plugin("disk_ext").unwrap();
        assert!(host.loaded_plugins().is_empty());

        let _ = std::fs::remove_dir_all(&dir);
    }
}
