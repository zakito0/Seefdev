pub mod client;
pub mod manager;
pub mod spawn;
pub mod transport;
pub mod uri;

pub use client::LspClient;
pub use manager::{InProcessTransport, LspManager, TransportFactory};
pub use spawn::{
    LspServerSpec, build_silent_lsp_command, default_server_spec_for_path,
    resolve_server_executable, resolve_server_executable_in_env,
    resolve_server_executable_with_dirs, spawn_silent_lsp_process,
    spawn_silent_lsp_process_with_dirs,
};
pub use uri::{path_to_uri, uri_to_path};

#[cfg(test)]
mod tests {
    use std::path::PathBuf;
    use std::sync::Arc;
    use std::time::Duration;

    use seef_api::{
        BufferId, CoreEvent, DiagnosticSeverity, EventBus, FlumeEventBus, LspProvider, Position,
    };
    use serde_json::{Value, json};
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    use super::*;

    async fn read_frame(r: &mut tokio::io::DuplexStream) -> Option<Value> {
        let mut header_buf = Vec::new();
        let mut byte = [0u8; 1];
        loop {
            match r.read_exact(&mut byte).await {
                Ok(_) => header_buf.push(byte[0]),
                Err(_) => return None,
            }
            if header_buf.ends_with(b"\r\n\r\n") {
                break;
            }
        }
        let header_str = String::from_utf8_lossy(&header_buf);
        let len: usize = header_str
            .lines()
            .find_map(|l| l.strip_prefix("Content-Length:"))
            .unwrap()
            .trim()
            .parse()
            .unwrap();
        let mut body = vec![0u8; len];
        r.read_exact(&mut body).await.unwrap();
        Some(serde_json::from_slice(&body).unwrap())
    }

    async fn write_frame(w: &mut tokio::io::DuplexStream, val: &Value) {
        let bytes = serde_json::to_vec(val).unwrap();
        let hdr = format!("Content-Length: {}\r\n\r\n", bytes.len());
        w.write_all(hdr.as_bytes()).await.unwrap();
        w.write_all(&bytes).await.unwrap();
        w.flush().await.unwrap();
    }

    #[test]
    fn cross_platform_uri_normalization_roundtrip() {
        let temp_file = std::env::temp_dir().join("seef lsp space").join("main.rs");
        let uri = path_to_uri(&temp_file).expect("path to uri");
        assert!(uri.as_str().starts_with("file:"));
        let back = uri_to_path(&uri).expect("uri to path");
        assert_eq!(back, temp_file);
    }

    #[test]
    fn windows_shim_resolution_and_silent_command_builder() {
        let dir = std::env::temp_dir().join(format!("seef_lsp_shim_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();

        #[cfg(windows)]
        let shim = dir.join("typescript-language-server.cmd");
        #[cfg(not(windows))]
        let shim = dir.join("typescript-language-server");

        std::fs::write(&shim, "@echo off\n").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&shim, std::fs::Permissions::from_mode(0o755)).unwrap();
        }

        let path_env = std::env::join_paths([&dir]).unwrap();
        let found = seef_api::platform::find_executable_in_paths(
            "typescript-language-server",
            Some(path_env.as_os_str()),
        );
        assert_eq!(found.as_deref(), Some(shim.as_path()));

        let _cmd = build_silent_lsp_command(&shim, &["--stdio".to_string()]);
        assert_eq!(seef_api::platform::WINDOWS_CREATE_NO_WINDOW, 0x0800_0000);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn lazy_lsp_mock_diagnostics_hover_definition_completions_and_hibernation() {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();

        let bus: Arc<dyn EventBus> = Arc::new(FlumeEventBus::new());
        let rx = bus.subscribe();
        let manager = LspManager::new(
            Some(std::env::temp_dir()),
            rt.handle().clone(),
            Arc::clone(&bus),
            Duration::from_millis(40),
        );

        // Lazy-first: 0 servers spawned initially
        assert!(manager.active_servers().is_empty());

        let rt_handle = rt.handle().clone();
        let sample_path = std::env::temp_dir().join("seef_lsp_mock_sample.rs");
        let sample_uri = path_to_uri(&sample_path).unwrap();
        let sample_uri_str = sample_uri.as_str().to_string();

        manager.register_in_process_server(
            "rust",
            Arc::new(move |_lang| {
                let (client_read, mut server_write) = tokio::io::duplex(64 * 1024);
                let (mut server_read, client_write) = tokio::io::duplex(64 * 1024);
                let doc_uri = sample_uri_str.clone();

                rt_handle.spawn(async move {
                    while let Some(req) = read_frame(&mut server_read).await {
                        let method = req.get("method").and_then(Value::as_str).unwrap_or("");
                        let id = req.get("id").cloned();
                        match method {
                            "initialize" => {
                                write_frame(
                                    &mut server_write,
                                    &json!({
                                        "jsonrpc": "2.0",
                                        "id": id,
                                        "result": { "capabilities": { "hoverProvider": true } }
                                    }),
                                )
                                .await;
                            }
                            "textDocument/didOpen" => {
                                write_frame(
                                    &mut server_write,
                                    &json!({
                                        "jsonrpc": "2.0",
                                        "method": "textDocument/publishDiagnostics",
                                        "params": {
                                            "uri": doc_uri,
                                            "diagnostics": [{
                                                "range": {
                                                    "start": { "line": 0, "character": 3 },
                                                    "end": { "line": 0, "character": 7 }
                                                },
                                                "severity": 1,
                                                "message": "mock syntax error",
                                                "source": "mock-ra"
                                            }]
                                        }
                                    }),
                                )
                                .await;
                            }
                            "textDocument/hover" => {
                                write_frame(
                                    &mut server_write,
                                    &json!({
                                        "jsonrpc": "2.0",
                                        "id": id,
                                        "result": {
                                            "contents": { "kind": "markdown", "value": "fn main()" }
                                        }
                                    }),
                                )
                                .await;
                            }
                            "textDocument/definition" => {
                                write_frame(
                                    &mut server_write,
                                    &json!({
                                        "jsonrpc": "2.0",
                                        "id": id,
                                        "result": {
                                            "uri": doc_uri,
                                            "range": {
                                                "start": { "line": 0, "character": 0 },
                                                "end": { "line": 0, "character": 2 }
                                            }
                                        }
                                    }),
                                )
                                .await;
                            }
                            "textDocument/completion" => {
                                write_frame(
                                    &mut server_write,
                                    &json!({
                                        "jsonrpc": "2.0",
                                        "id": id,
                                        "result": [{
                                            "label": "println!",
                                            "detail": "macro",
                                            "insertText": "println!(\"{}\")"
                                        }]
                                    }),
                                )
                                .await;
                            }
                            "shutdown" => {
                                write_frame(
                                    &mut server_write,
                                    &json!({ "jsonrpc": "2.0", "id": id, "result": null }),
                                )
                                .await;
                            }
                            "exit" => break,
                            _ => {}
                        }
                    }
                });

                Ok(InProcessTransport {
                    reader: Box::new(client_read),
                    writer: Box::new(client_write),
                })
            }),
        );

        let buf_id = BufferId(50);
        manager.notify_buffer_opened(buf_id, sample_path.clone(), "fn main() {}".to_string());
        assert_eq!(manager.active_servers(), vec!["rust"]);

        let ev = rx.recv_timeout(Duration::from_secs(2)).expect("diag event");
        assert!(matches!(ev, CoreEvent::DiagnosticsUpdated { id } if id == buf_id));

        let diags = manager.diagnostics(buf_id);
        assert_eq!(diags.len(), 1);
        assert_eq!(diags[0].severity, DiagnosticSeverity::Error);
        assert_eq!(diags[0].message, "mock syntax error");

        let hover = manager
            .hover(buf_id, Position { line: 0, col: 3 })
            .unwrap()
            .expect("hover info");
        assert_eq!(hover.contents, "fn main()");

        let defs = manager
            .goto_definition(buf_id, Position { line: 0, col: 3 })
            .unwrap();
        assert_eq!(defs.len(), 1);
        assert_eq!(defs[0].path, PathBuf::from(&sample_path));

        let comps = manager
            .completions(buf_id, Position { line: 0, col: 3 })
            .unwrap();
        assert_eq!(comps.len(), 1);
        assert_eq!(comps[0].label, "println!");

        // Idle hibernation
        std::thread::sleep(Duration::from_millis(70));
        let hibernated = manager.hibernate_idle();
        assert_eq!(hibernated, vec!["rust"]);
        assert!(manager.active_servers().is_empty());
    }

    #[test]
    fn test_jsonrpc_initialize_handshake_multi_language_routing_and_async_lifecycle() {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let bus: Arc<dyn EventBus> = Arc::new(FlumeEventBus::new());
        let manager = LspManager::new(
            Some(std::env::temp_dir()),
            rt.handle().clone(),
            Arc::clone(&bus),
            Duration::from_secs(30),
        );

        let rt_handle = rt.handle().clone();
        for lang in ["rust", "typescript"] {
            let h = rt_handle.clone();
            manager.register_in_process_server(
                lang,
                Arc::new(move |_| {
                    let (client_read, mut server_write) = tokio::io::duplex(32 * 1024);
                    let (mut server_read, client_write) = tokio::io::duplex(32 * 1024);
                    h.spawn(async move {
                        while let Some(req) = read_frame(&mut server_read).await {
                            let method = req.get("method").and_then(Value::as_str).unwrap_or("");
                            let id = req.get("id").cloned();
                            if method == "initialize" {
                                write_frame(
                                    &mut server_write,
                                    &json!({ "jsonrpc": "2.0", "id": id, "result": { "capabilities": {} } }),
                                )
                                .await;
                            } else if method == "shutdown" {
                                write_frame(
                                    &mut server_write,
                                    &json!({ "jsonrpc": "2.0", "id": id, "result": null }),
                                )
                                .await;
                            } else if method == "exit" {
                                break;
                            }
                        }
                    });
                    Ok(InProcessTransport {
                        reader: Box::new(client_read),
                        writer: Box::new(client_write),
                    })
                }),
            );
        }

        let rs_path = std::env::temp_dir().join("route_test.rs");
        let ts_path = std::env::temp_dir().join("route_test.ts");
        manager.notify_buffer_opened(BufferId(101), rs_path.clone(), "fn a() {}".to_string());
        manager.notify_buffer_opened(BufferId(102), ts_path.clone(), "const x = 1;".to_string());
        assert_eq!(manager.active_servers(), vec!["rust", "typescript"]);

        manager.notify_buffer_changed(
            BufferId(101),
            seef_api::Revision(1),
            "fn a() { let y = 2; }".to_string(),
        );
        manager.notify_buffer_saved(BufferId(101), rs_path);
        manager.notify_buffer_closed(BufferId(101));
        manager.notify_buffer_closed(BufferId(102));
    }

    #[test]
    fn resolve_executable_checks_system_path_before_extra_dirs() {
        let base = std::env::temp_dir().join(format!("seef_lsp_path_order_{}", std::process::id()));
        let path_dir = base.join("sys_path");
        let mason_dir = base.join("mason_bin");
        let _ = std::fs::remove_dir_all(&base);
        std::fs::create_dir_all(&path_dir).unwrap();
        std::fs::create_dir_all(&mason_dir).unwrap();

        #[cfg(windows)]
        let exe_name = "mock_gopls.cmd";
        #[cfg(not(windows))]
        let exe_name = "mock_gopls";

        let sys_bin = path_dir.join(exe_name);
        let mason_bin = mason_dir.join(exe_name);
        std::fs::write(&sys_bin, "@echo off\n").unwrap();
        std::fs::write(&mason_bin, "@echo off\n").unwrap();

        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&sys_bin, std::fs::Permissions::from_mode(0o755)).unwrap();
            std::fs::set_permissions(&mason_bin, std::fs::Permissions::from_mode(0o755)).unwrap();
        }

        let path_env = std::env::join_paths([&path_dir]).unwrap();
        let extra = vec![mason_dir.clone()];

        let found_sys = spawn::resolve_server_executable_in_env(
            "mock_gopls",
            Some(path_env.as_os_str()),
            &extra,
        );
        assert_eq!(found_sys.as_deref(), Some(sys_bin.as_path()));

        let found_mason = spawn::resolve_server_executable_in_env("mock_gopls", None, &extra);
        assert_eq!(found_mason.as_deref(), Some(mason_bin.as_path()));

        let missing = spawn::resolve_server_executable_in_env(
            "nonexistent_lsp_bin",
            Some(path_env.as_os_str()),
            &extra,
        );
        assert!(missing.is_none());

        let _ = std::fs::remove_dir_all(&base);
    }

    #[test]
    fn dynamic_server_spec_routes_new_extension_and_unregisters() {
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let bus: Arc<dyn EventBus> = Arc::new(FlumeEventBus::new());
        let manager = LspManager::new(
            Some(std::env::temp_dir()),
            rt.handle().clone(),
            Arc::clone(&bus),
            Duration::from_secs(30),
        );

        let rt_handle = rt.handle().clone();
        manager.register_in_process_server(
            "go",
            Arc::new(move |_| {
                let (client_read, mut server_write) = tokio::io::duplex(32 * 1024);
                let (mut server_read, client_write) = tokio::io::duplex(32 * 1024);
                rt_handle.spawn(async move {
                    while let Some(req) = read_frame(&mut server_read).await {
                        let method = req.get("method").and_then(Value::as_str).unwrap_or("");
                        let id = req.get("id").cloned();
                        if method == "initialize" {
                            write_frame(
                                &mut server_write,
                                &json!({ "jsonrpc": "2.0", "id": id, "result": { "capabilities": {} } }),
                            )
                            .await;
                        } else if method == "shutdown" {
                            write_frame(
                                &mut server_write,
                                &json!({ "jsonrpc": "2.0", "id": id, "result": null }),
                            )
                            .await;
                        } else if method == "exit" {
                            break;
                        }
                    }
                });
                Ok(InProcessTransport {
                    reader: Box::new(client_read),
                    writer: Box::new(client_write),
                })
            }),
        );

        manager.register_server_spec(seef_api::DynamicLspRegistration {
            language_id: "go".to_string(),
            extensions: vec![".GO".to_string()],
            program: "gopls".to_string(),
            args: Vec::new(),
            idle_timeout_secs: 60,
        });

        let go_path = std::env::temp_dir().join("main.go");
        manager.notify_buffer_opened(BufferId(201), go_path.clone(), "package main".to_string());
        assert_eq!(manager.active_servers(), vec!["go"]);

        manager.unregister_server_spec("go");
        assert!(manager.active_servers().is_empty());

        manager.notify_buffer_opened(BufferId(202), go_path.clone(), "package main".to_string());
        assert!(manager.active_servers().is_empty());

        let provider: &dyn LspProvider = &manager;
        provider.register_server_spec(seef_api::DynamicLspRegistration {
            language_id: "go".to_string(),
            extensions: vec!["go".to_string()],
            program: "gopls".to_string(),
            args: Vec::new(),
            idle_timeout_secs: 0,
        });
        provider.add_executable_search_dir(std::env::temp_dir());
        provider.notify_buffer_opened(BufferId(203), go_path, "package main".to_string());
        assert_eq!(provider.active_servers(), vec!["go"]);

        // Calling unregister_server_spec from inside a Tokio runtime must not panic.
        rt.block_on(async {
            provider.unregister_server_spec("go");
        });
        assert!(provider.active_servers().is_empty());
    }
}
