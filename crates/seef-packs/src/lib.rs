pub mod builtins;
pub mod installer;
pub mod manager;
pub mod manifest;
pub mod mason;

pub use builtins::{StarterPackDefinition, curated_starter_packs};
pub use installer::{
    HttpFetcher, UreqFetcher, download_verified, extract_gz_file_safe, extract_tar_gz_safe,
    extract_zip_safe, sha256_hex,
};
pub use manager::{LanguagePackManager, PackActivatedCallback, PackRemovedCallback};
pub use manifest::{
    load_manifests_from_dir, normalize_extensions, parse_manifest_toml, save_manifest_to_dir,
    serialize_manifest_toml, validate_pack_id,
};
pub use mason::{
    BinSpec, MasonAssetSpec, MasonPackageSpec, MasonRegistryIndex, MasonSourceSpec,
    MasonTargetPlatform, OneOrMany, parse_registry_zip_bytes, resolve_github_asset_url,
};

#[cfg(test)]
mod tests {
    use std::io::Write;
    use std::path::PathBuf;

    use crate::builtins::curated_starter_packs;
    use crate::manifest::{
        load_manifests_from_dir, parse_manifest_toml, save_manifest_to_dir,
        serialize_manifest_toml,
    };
    use crate::mason::{
        MasonRegistryIndex, MasonTargetPlatform, parse_registry_zip_bytes,
        resolve_github_asset_url,
    };

    fn temp_test_dir(label: &str) -> PathBuf {
        let unique = format!(
            "seef_packs_test_{}_{}_{}",
            label,
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_nanos()
        );
        let dir = std::env::temp_dir().join(unique);
        std::fs::create_dir_all(&dir).expect("create temp test dir");
        dir
    }

    #[test]
    fn manifest_toml_roundtrip_and_dir_discovery() {
        let toml_input = r#"
[language]
id = "go"
name = "Go"
extensions = [".GO", "go"]
comment_line = "//"

[syntax]
grammar_source = "https://github.com/tree-sitter/tree-sitter-go"
grammar_wasm_url = "https://example.com/tree-sitter-go.wasm"
grammar_sha256 = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef"
highlights_query = "(identifier) @variable"

[lsp]
mason_package = "gopls"
command = "gopls"
args = ["serve"]
idle_timeout_secs = 180

[dap]
mason_package = "delve"
adapter_type = "go"
"#;

        let parsed = parse_manifest_toml(toml_input).expect("valid language.toml should parse");
        assert_eq!(parsed.language.id, "go");
        assert_eq!(parsed.language.extensions, vec!["go".to_string()]);
        assert_eq!(parsed.language.comment_line.as_deref(), Some("//"));
        assert_eq!(
            parsed.lsp.as_ref().map(|l| l.idle_timeout_secs),
            Some(180)
        );
        assert_eq!(
            parsed.dap.as_ref().map(|d| d.adapter_type.as_str()),
            Some("go")
        );

        let serialized = serialize_manifest_toml(&parsed).expect("serialize should succeed");
        let reparsed = parse_manifest_toml(&serialized).expect("reparsed manifest should succeed");
        assert_eq!(parsed, reparsed);

        let dir = temp_test_dir("manifest_discovery");
        let saved_path = save_manifest_to_dir(&dir, &parsed).expect("save_manifest_to_dir");
        assert_eq!(saved_path, dir.join("go").join("language.toml"));

        let discovered = load_manifests_from_dir(&dir).expect("load_manifests_from_dir");
        assert_eq!(discovered.len(), 1);
        assert_eq!(discovered[0].0, saved_path);
        assert_eq!(discovered[0].1, parsed);

        let missing_dir = dir.join("does_not_exist");
        let empty = load_manifests_from_dir(&missing_dir).expect("missing dir returns empty");
        assert!(empty.is_empty());

        let _ = std::fs::remove_dir_all(&dir);

        // Reject invalid IDs (empty, uppercase, path traversal) and empty extensions
        for bad in [
            "[language]\nid = \"\"\nname = \"Bad\"\nextensions = [\"x\"]\n",
            "[language]\nid = \"../evil\"\nname = \"Bad\"\nextensions = [\"x\"]\n",
            "[language]\nid = \"Go\"\nname = \"Bad\"\nextensions = [\"x\"]\n",
            "[language]\nid = \"go\"\nname = \"Go\"\nextensions = []\n",
            "[language]\nid = \"go\"\nname = \"Go\"\nextensions = [\".\"]\n",
        ] {
            assert!(
                parse_manifest_toml(bad).is_err(),
                "expected invalid manifest to fail: {bad}"
            );
        }
    }

    #[test]
    fn curated_starter_packs_cover_builtin_and_pluggable_languages() {
        let packs = curated_starter_packs();
        assert_eq!(packs.len(), 10);

        let find = |id: &str| {
            packs
                .iter()
                .find(|p| p.manifest.language.id == id)
                .unwrap_or_else(|| panic!("missing starter pack {id}"))
        };

        for (id, exts, mason, cmd, args) in [
            ("rust", vec!["rs"], "rust-analyzer", "rust-analyzer", vec![]),
            (
                "typescript",
                vec!["ts", "tsx", "js", "jsx"],
                "typescript-language-server",
                "typescript-language-server",
                vec!["--stdio"],
            ),
            (
                "python",
                vec!["py", "pyi"],
                "pyright",
                "pyright-langserver",
                vec!["--stdio"],
            ),
            ("c", vec!["c", "h", "cpp", "hpp"], "clangd", "clangd", vec![]),
        ] {
            let p = find(id);
            assert!(p.is_builtin_syntax, "{id} should be builtin syntax");
            assert_eq!(p.manifest.language.extensions, exts);
            let lsp = p.manifest.lsp.as_ref().expect("lsp config");
            assert_eq!(lsp.mason_package.as_deref(), Some(mason));
            assert_eq!(lsp.command, cmd);
            assert_eq!(lsp.args, args);
        }

        for (id, exts, mason, cmd, args) in [
            ("go", vec!["go"], "gopls", "gopls", vec![]),
            (
                "json",
                vec!["json", "jsonc"],
                "json-lsp",
                "vscode-json-language-server",
                vec!["--stdio"],
            ),
            ("toml", vec!["toml"], "taplo", "taplo", vec!["lsp", "stdio"]),
            (
                "markdown",
                vec!["md", "markdown"],
                "marksman",
                "marksman",
                vec!["server"],
            ),
            (
                "yaml",
                vec!["yml", "yaml"],
                "yaml-language-server",
                "yaml-language-server",
                vec!["--stdio"],
            ),
            (
                "bash",
                vec!["sh", "bash"],
                "bash-language-server",
                "bash-language-server",
                vec!["start"],
            ),
        ] {
            let p = find(id);
            assert!(!p.is_builtin_syntax, "{id} should be pluggable");
            assert_eq!(p.manifest.language.extensions, exts);
            let lsp = p.manifest.lsp.as_ref().expect("lsp config");
            assert_eq!(lsp.mason_package.as_deref(), Some(mason));
            assert_eq!(lsp.command, cmd);
            assert_eq!(lsp.args, args);
        }
    }

    #[test]
    fn mason_registry_zip_parser_extracts_packages_and_resolves_platform_target() {
        let registry_json = serde_json::json!([
            {
                "name": "gopls",
                "description": "Official Go language server",
                "homepage": "https://pkg.go.dev/golang.org/x/tools/gopls",
                "licenses": ["BSD-3-Clause"],
                "languages": ["Go"],
                "categories": ["LSP"],
                "source": {
                    "id": "pkg:golang/golang.org/x/tools/gopls@v0.16.2"
                },
                "bin": {
                    "gopls": "golang:gopls"
                }
            },
            {
                "name": "rust-analyzer",
                "description": "Rust compiler front-end for IDEs",
                "homepage": "https://rust-analyzer.github.io",
                "licenses": ["MIT", "Apache-2.0"],
                "languages": ["Rust"],
                "categories": ["LSP"],
                "source": {
                    "id": "pkg:github/rust-lang/rust-analyzer@2024-11-18",
                    "asset": [
                        {
                            "target": "win_x64",
                            "file": "rust-analyzer-x86_64-pc-windows-msvc.zip",
                            "bin": "rust-analyzer.exe"
                        },
                        {
                            "target": ["linux_x64", "linux_x64_gnu"],
                            "file": "rust-analyzer-x86_64-unknown-linux-gnu.gz",
                            "bin": "rust-analyzer"
                        },
                        {
                            "target": "darwin_arm64",
                            "file": "rust-analyzer-aarch64-apple-darwin.gz",
                            "bin": "rust-analyzer"
                        }
                    ]
                }
            },
            {
                "name": "taplo",
                "description": "A versatile TOML toolkit",
                "homepage": "https://taplo.tamasfe.dev",
                "licenses": ["MIT"],
                "languages": ["TOML"],
                "categories": ["LSP"],
                "source": {
                    "id": "pkg:github/tamasfe/taplo@v0.9.3",
                    "asset": [
                        {
                            "target": ["win_x64", "win_arm64"],
                            "file": ["taplo-windows-x86_64.zip", "README.md"]
                        },
                        {
                            "target": "linux_x64_gnu",
                            "file": "taplo-{{version | strip_prefix \"v\"}}-linux-x86_64.gz"
                        },
                        {
                            "target": "darwin_arm64",
                            "file": "taplo-{{version}}-darwin-aarch64.gz",
                            "bin": {
                                "taplo": "taplo-darwin-aarch64"
                            }
                        }
                    ]
                },
                "bin": {
                    "taplo": "taplo"
                }
            }
        ]);

        let mut zip_buf = std::io::Cursor::new(Vec::new());
        {
            let mut writer = zip::ZipWriter::new(&mut zip_buf);
            let options = zip::write::SimpleFileOptions::default();
            writer
                .start_file("registry.json", options)
                .expect("start registry.json");
            writer
                .write_all(serde_json::to_string(&registry_json).unwrap().as_bytes())
                .expect("write registry.json");
            writer.finish().expect("finish zip");
        }

        let index = parse_registry_zip_bytes(zip_buf.get_ref()).expect("parse_registry_zip_bytes");
        assert_eq!(index.len(), 3);

        let gopls = index.get("gopls").expect("gopls entry");
        assert!(resolve_github_asset_url(gopls, MasonTargetPlatform::WinX64).is_none());

        let ra = index.get("rust-analyzer").expect("rust-analyzer entry");
        assert_eq!(
            resolve_github_asset_url(ra, MasonTargetPlatform::WinX64),
            Some((
                "https://github.com/rust-lang/rust-analyzer/releases/download/2024-11-18/rust-analyzer-x86_64-pc-windows-msvc.zip".to_string(),
                Some("rust-analyzer.exe".to_string()),
            ))
        );
        assert_eq!(
            resolve_github_asset_url(ra, MasonTargetPlatform::LinuxX64),
            Some((
                "https://github.com/rust-lang/rust-analyzer/releases/download/2024-11-18/rust-analyzer-x86_64-unknown-linux-gnu.gz".to_string(),
                Some("rust-analyzer".to_string()),
            ))
        );
        assert_eq!(
            resolve_github_asset_url(ra, MasonTargetPlatform::DarwinArm64),
            Some((
                "https://github.com/rust-lang/rust-analyzer/releases/download/2024-11-18/rust-analyzer-aarch64-apple-darwin.gz".to_string(),
                Some("rust-analyzer".to_string()),
            ))
        );

        let taplo = index.get("taplo").expect("taplo entry");
        assert_eq!(
            resolve_github_asset_url(taplo, MasonTargetPlatform::WinX64),
            Some((
                "https://github.com/tamasfe/taplo/releases/download/v0.9.3/taplo-windows-x86_64.zip".to_string(),
                Some("taplo".to_string()),
            ))
        );
        assert_eq!(
            resolve_github_asset_url(taplo, MasonTargetPlatform::LinuxX64),
            Some((
                "https://github.com/tamasfe/taplo/releases/download/v0.9.3/taplo-0.9.3-linux-x86_64.gz".to_string(),
                Some("taplo".to_string()),
            ))
        );
        assert_eq!(
            resolve_github_asset_url(taplo, MasonTargetPlatform::DarwinArm64),
            Some((
                "https://github.com/tamasfe/taplo/releases/download/v0.9.3/taplo-v0.9.3-darwin-aarch64.gz".to_string(),
                Some("taplo-darwin-aarch64".to_string()),
            ))
        );

        assert!(MasonTargetPlatform::current().is_some());

        let cache_dir = temp_test_dir("mason_cache");
        let cache_path = cache_dir.join("registry.json");
        index.save_cache(&cache_path).expect("save_cache");
        let loaded = MasonRegistryIndex::load_cache(&cache_path).expect("load_cache");
        assert_eq!(loaded.len(), 3);
        assert!(loaded.get("rust-analyzer").is_some());
        let _ = std::fs::remove_dir_all(&cache_dir);
    }

    type FetchHandler = Box<dyn Fn(&str) -> anyhow::Result<Vec<u8>> + Send + Sync>;

    struct MockFetcher {
        handler: FetchHandler,
    }

    impl MockFetcher {
        fn new<F>(f: F) -> Self
        where
            F: Fn(&str) -> anyhow::Result<Vec<u8>> + Send + Sync + 'static,
        {
            Self {
                handler: Box::new(f),
            }
        }
    }

    impl crate::installer::HttpFetcher for MockFetcher {
        fn get_bytes(&self, url: &str) -> anyhow::Result<Vec<u8>> {
            (self.handler)(url)
        }
    }

    fn build_zip_bytes(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut buf = std::io::Cursor::new(Vec::new());
        {
            let mut writer = zip::ZipWriter::new(&mut buf);
            let options = zip::write::SimpleFileOptions::default();
            for (name, data) in entries {
                writer.start_file(*name, options).expect("start zip file");
                writer.write_all(data).expect("write zip data");
            }
            writer.finish().expect("finish zip");
        }
        buf.into_inner()
    }

    fn build_tar_gz_bytes(entries: &[(&str, &[u8])]) -> Vec<u8> {
        let mut gz_buf = Vec::new();
        {
            let encoder = flate2::write::GzEncoder::new(&mut gz_buf, flate2::Compression::default());
            let mut tar_builder = tar::Builder::new(encoder);
            for (name, data) in entries {
                let mut header = tar::Header::new_gnu();
                header.set_size(data.len() as u64);
                header.set_mode(0o755);
                header.set_cksum();
                tar_builder
                    .append_data(&mut header, *name, std::io::Cursor::new(*data))
                    .expect("append tar entry");
            }
            let encoder = tar_builder.into_inner().expect("finish tar");
            encoder.finish().expect("finish gz");
        }
        gz_buf
    }

    fn build_raw_tar_gz_with_traversal_path(raw_path: &str, data: &[u8]) -> Vec<u8> {
        // tar::Builder::append_data rejects `..`, so construct a raw UStar header block directly.
        let mut tar_bytes = Vec::new();
        let mut header = [0u8; 512];
        let name_bytes = raw_path.as_bytes();
        header[..name_bytes.len()].copy_from_slice(name_bytes);
        header[100..108].copy_from_slice(b"0000644\0");
        header[108..116].copy_from_slice(b"0000000\0");
        header[116..124].copy_from_slice(b"0000000\0");
        let size_oct = format!("{:011o}\0", data.len());
        header[124..136].copy_from_slice(size_oct.as_bytes());
        header[136..148].copy_from_slice(b"00000000000\0");
        header[148..156].copy_from_slice(b"        ");
        header[156] = b'0';
        header[257..263].copy_from_slice(b"ustar\0");
        header[263..265].copy_from_slice(b"00");
        let cksum: u32 = header.iter().map(|&b| b as u32).sum();
        let cksum_oct = format!("{:06o}\0 ", cksum);
        header[148..156].copy_from_slice(cksum_oct.as_bytes());
        tar_bytes.extend_from_slice(&header);
        tar_bytes.extend_from_slice(data);
        let rem = data.len() % 512;
        if rem != 0 {
            tar_bytes.resize(tar_bytes.len() + (512 - rem), 0);
        }
        tar_bytes.resize(tar_bytes.len() + 1024, 0);

        let mut gz_buf = Vec::new();
        let mut encoder = flate2::write::GzEncoder::new(&mut gz_buf, flate2::Compression::default());
        encoder.write_all(&tar_bytes).expect("write tar bytes");
        encoder.finish().expect("finish gz");
        gz_buf
    }

    fn test_registry_zip_for_current_platform(pkg_name: &str, asset_file: &str, bin_name: &str) -> Vec<u8> {
        let target = MasonTargetPlatform::current()
            .expect("supported test platform")
            .mason_target_names()[0];
        let registry_json = serde_json::json!([
            {
                "name": pkg_name,
                "description": "Mock LSP server",
                "homepage": "https://example.com",
                "licenses": ["MIT"],
                "languages": ["Go"],
                "categories": ["LSP"],
                "source": {
                    "id": "pkg:github/mock-org/mock-lsp@v1.0.0",
                    "asset": [
                        {
                            "target": target,
                            "file": asset_file,
                            "bin": bin_name
                        }
                    ]
                }
            }
        ]);
        build_zip_bytes(&[(
            "registry.json",
            serde_json::to_string(&registry_json).unwrap().as_bytes(),
        )])
    }

    #[test]
    fn installer_rejects_sha256_mismatch_and_rolls_back_cleanly() {
        use std::sync::Arc;
        use seef_api::{
            CoreEvent, EventBus, FlumeEventBus, LanguageMeta, LanguagePackManifest,
            LanguagePackProvider, LanguagePacksConfig, PackInstallState, SyntaxPackConfig,
        };

        let fetcher = MockFetcher::new(|_| Ok(b"tampered-wasm-bytes".to_vec()));
        let wrong_sha = "0000000000000000000000000000000000000000000000000000000000000000";
        let res = crate::installer::download_verified(
            &fetcher,
            "https://example.com/grammar.wasm",
            Some(wrong_sha),
        );
        assert!(res.is_err(), "SHA-256 mismatch must fail");

        // Verify archive extraction rollback preserves pre-existing files on failure
        let root = temp_test_dir("rollback_extract");
        let dest_dir = root.join("pkg");
        std::fs::create_dir_all(&dest_dir).unwrap();
        std::fs::write(dest_dir.join("preexisting.txt"), b"keep-me").unwrap();
        let bad_zip = build_zip_bytes(&[
            ("good.txt", b"partial-write"),
            ("../../evil.txt", b"escape"),
        ]);
        assert!(crate::installer::extract_zip_safe(&bad_zip, &dest_dir).is_err());
        assert_eq!(
            std::fs::read(dest_dir.join("preexisting.txt")).unwrap(),
            b"keep-me"
        );
        assert!(!dest_dir.join("good.txt").exists());

        // Verify LanguagePackManager update/install emits Failed and preserves pre-existing pack files
        let data_dir = root.join("languages");
        let mason_bin_dir = root.join("mason_bin");
        let cache_dir = root.join("cache");
        let custom_manifest = LanguagePackManifest {
            language: LanguageMeta {
                id: "customlang".to_string(),
                name: "CustomLang".to_string(),
                extensions: vec!["clg".to_string()],
                comment_line: Some("//".to_string()),
            },
            syntax: Some(SyntaxPackConfig {
                grammar_source: None,
                grammar_wasm_url: Some("https://example.com/customlang.wasm".to_string()),
                grammar_sha256: Some(wrong_sha.to_string()),
                highlights_query: Some("(identifier) @variable".to_string()),
            }),
            lsp: None,
            dap: None,
        };
        save_manifest_to_dir(&data_dir, &custom_manifest).unwrap();
        let wasm_path = data_dir.join("customlang").join("grammar.wasm");
        std::fs::write(&wasm_path, b"\0asm\x01\0\0\0original").unwrap();

        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let event_bus = Arc::new(FlumeEventBus::new());
        let rx = event_bus.subscribe();

        let mgr = crate::manager::LanguagePackManager::new_lazy_with_fetcher(
            data_dir.clone(),
            mason_bin_dir,
            cache_dir,
            LanguagePacksConfig::default(),
            rt.handle().clone(),
            event_bus.clone(),
            Arc::new(fetcher),
        );
        mgr.set_path_override(Some(std::ffi::OsString::new()));

        let update_res = mgr.update_pack("customlang");
        assert!(update_res.is_err(), "update with SHA-256 mismatch must fail");
        assert_eq!(
            std::fs::read(&wasm_path).unwrap(),
            b"\0asm\x01\0\0\0original",
            "existing grammar.wasm must be preserved on rollback"
        );

        let mut saw_failed = false;
        while let Ok(ev) = rx.try_recv() {
            if let CoreEvent::LanguagePackStatusChanged {
                pack_id, state, ..
            } = ev
                && pack_id == "customlang"
                && state == PackInstallState::Failed
            {
                saw_failed = true;
            }
        }
        assert!(saw_failed, "Failed LanguagePackStatusChanged event must be emitted");

        let tar_gz_valid = build_tar_gz_bytes(&[("bin/hello.txt", b"ok")]);
        let valid_tar_dest = root.join("valid_tar");
        crate::installer::extract_tar_gz_safe(&tar_gz_valid, &valid_tar_dest)
            .expect("valid tar.gz should extract");
        assert_eq!(
            std::fs::read(valid_tar_dest.join("bin").join("hello.txt")).unwrap(),
            b"ok"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn extractor_rejects_zip_slip_path_traversal() {
        let root = temp_test_dir("zip_slip");
        let dest_dir = root.join("extracted");
        let escaped_zip = root.join("escape.txt");
        let escaped_tar = root.join("escape_tar.txt");

        let malicious_zip = build_zip_bytes(&[("../../escape.txt", b"pwned")]);
        let zip_err = crate::installer::extract_zip_safe(&malicious_zip, &dest_dir)
            .expect_err("zip slip must be rejected");
        let msg = zip_err.to_string().to_ascii_lowercase();
        assert!(
            msg.contains("traversal") || msg.contains("unsafe") || msg.contains("parent"),
            "unexpected zip-slip error message: {zip_err}"
        );
        assert!(!escaped_zip.exists(), "zip-slip file must not exist outside dest");

        let malicious_tar_gz = build_raw_tar_gz_with_traversal_path("../escape_tar.txt", b"pwned");
        let tar_err = crate::installer::extract_tar_gz_safe(&malicious_tar_gz, &dest_dir)
            .expect_err("tar.gz traversal must be rejected");
        let tar_msg = tar_err.to_string().to_ascii_lowercase();
        assert!(
            tar_msg.contains("traversal") || tar_msg.contains("unsafe") || tar_msg.contains("parent"),
            "unexpected tar-slip error message: {tar_err}"
        );
        assert!(!escaped_tar.exists(), "tar-slip file must not exist outside dest");

        let tar_gz_valid = build_tar_gz_bytes(&[("bin/hello.txt", b"ok")]);
        let valid_tar_dest = root.join("valid_tar");
        crate::installer::extract_tar_gz_safe(&tar_gz_valid, &valid_tar_dest)
            .expect("valid tar.gz should extract");
        assert_eq!(
            std::fs::read(valid_tar_dest.join("bin").join("hello.txt")).unwrap(),
            b"ok"
        );

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn manager_deduplicates_concurrent_auto_installs() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::{Arc, Barrier};
        use seef_api::{
            CoreEvent, EventBus, FlumeEventBus, LanguagePackProvider, LanguagePacksConfig,
            PackInstallState,
        };

        let root = temp_test_dir("dedup_auto_install");
        let data_dir = root.join("languages");
        let mason_bin_dir = root.join("mason_bin");
        let cache_dir = root.join("cache");

        let bin_name = if cfg!(windows) { "gopls.exe" } else { "gopls" };
        let registry_zip = Arc::new(test_registry_zip_for_current_platform(
            "gopls",
            "gopls-mock.zip",
            bin_name,
        ));
        let asset_zip = Arc::new(build_zip_bytes(&[(bin_name, b"#!/bin/sh\necho mock gopls\n")]));
        let asset_fetch_count = Arc::new(AtomicUsize::new(0));
        let registry_fetch_count = Arc::new(AtomicUsize::new(0));

        let fetcher = Arc::new(MockFetcher::new({
            let registry_zip = Arc::clone(&registry_zip);
            let asset_zip = Arc::clone(&asset_zip);
            let asset_fetch_count = Arc::clone(&asset_fetch_count);
            let registry_fetch_count = Arc::clone(&registry_fetch_count);
            move |url: &str| {
                std::thread::sleep(std::time::Duration::from_millis(60));
                if url.ends_with("registry.json.zip") {
                    registry_fetch_count.fetch_add(1, Ordering::SeqCst);
                    Ok((*registry_zip).clone())
                } else {
                    asset_fetch_count.fetch_add(1, Ordering::SeqCst);
                    Ok((*asset_zip).clone())
                }
            }
        }));

        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(4)
            .enable_all()
            .build()
            .unwrap();
        let event_bus = Arc::new(FlumeEventBus::new());
        let rx = event_bus.subscribe();

        let mgr = Arc::new(crate::manager::LanguagePackManager::new_lazy_with_fetcher(
            data_dir,
            mason_bin_dir.clone(),
            cache_dir,
            LanguagePacksConfig::default(),
            rt.handle().clone(),
            event_bus,
            fetcher,
        ));
        mgr.set_path_override(Some(std::ffi::OsString::new()));

        let activated_count = Arc::new(AtomicUsize::new(0));
        mgr.set_callbacks(
            Arc::new({
                let activated_count = Arc::clone(&activated_count);
                move |_lang, _lsp, _bin_dir| {
                    activated_count.fetch_add(1, Ordering::SeqCst);
                }
            }),
            Arc::new(|_id| {}),
        );

        let barrier = Arc::new(Barrier::new(5));
        let mut handles = Vec::new();
        for idx in 0..5 {
            let mgr = Arc::clone(&mgr);
            let barrier = Arc::clone(&barrier);
            handles.push(std::thread::spawn(move || {
                barrier.wait();
                let filename = format!("{}.go", (b'a' + idx) as char);
                mgr.ensure_pack_for_path(std::path::Path::new(&filename))
                    .expect("ensure_pack_for_path should not error")
            }));
        }

        let triggered: Vec<bool> = handles.into_iter().map(|h| h.join().unwrap()).collect();
        let true_count = triggered.iter().filter(|&&b| b).count();
        assert_eq!(true_count, 1, "exactly one concurrent caller must trigger install");

        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(5);
        let mut installed = false;
        while std::time::Instant::now() < deadline {
            match rx.try_recv() {
                Ok(CoreEvent::LanguagePackStatusChanged {
                    pack_id,
                    state: PackInstallState::Installed,
                    ..
                }) if pack_id == "go" => {
                    installed = true;
                    break;
                }
                Ok(CoreEvent::LanguagePackStatusChanged {
                    pack_id,
                    state: PackInstallState::Failed,
                    message,
                }) if pack_id == "go" => {
                    panic!("concurrent auto-install failed unexpectedly: {:?}", message);
                }
                Ok(_) => {}
                Err(_) => std::thread::sleep(std::time::Duration::from_millis(20)),
            }
        }
        assert!(installed, "pack must transition to Installed");
        assert_eq!(asset_fetch_count.load(Ordering::SeqCst), 1);
        assert_eq!(registry_fetch_count.load(Ordering::SeqCst), 1);
        assert_eq!(activated_count.load(Ordering::SeqCst), 1);
        assert!(mason_bin_dir.join(bin_name).is_file());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn manager_respects_offline_mode_and_degrades_on_network_error() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;
        use seef_api::{
            CoreEvent, EventBus, FlumeEventBus, LanguagePackProvider, LanguagePacksConfig,
            PackInstallState,
        };

        let root = temp_test_dir("offline_and_net_err");
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();

        // Part A: offline_mode = true
        let offline_calls = Arc::new(AtomicUsize::new(0));
        let offline_fetcher = Arc::new(MockFetcher::new({
            let offline_calls = Arc::clone(&offline_calls);
            move |_| {
                offline_calls.fetch_add(1, Ordering::SeqCst);
                Ok(Vec::new())
            }
        }));
        let offline_cfg = LanguagePacksConfig {
            offline_mode: true,
            ..Default::default()
        };
        let offline_bus = Arc::new(FlumeEventBus::new());
        let offline_mgr = crate::manager::LanguagePackManager::new_lazy_with_fetcher(
            root.join("offline_langs"),
            root.join("offline_bin"),
            root.join("offline_cache"),
            offline_cfg,
            rt.handle().clone(),
            offline_bus,
            offline_fetcher,
        );
        offline_mgr.set_path_override(Some(std::ffi::OsString::new()));
        assert!(offline_mgr.is_offline_mode());
        assert!(!offline_mgr
            .ensure_pack_for_path(std::path::Path::new("main.go"))
            .unwrap());
        assert!(offline_mgr.install_pack("go").is_err());
        assert_eq!(offline_calls.load(Ordering::SeqCst), 0);

        // Part B: offline_mode = false with failing network
        let fail_fetcher = Arc::new(MockFetcher::new(|_| Err(anyhow::anyhow!("network unreachable"))));
        let online_bus = Arc::new(FlumeEventBus::new());
        let rx = online_bus.subscribe();
        let online_mgr = crate::manager::LanguagePackManager::new_lazy_with_fetcher(
            root.join("online_langs"),
            root.join("online_bin"),
            root.join("online_cache"),
            LanguagePacksConfig::default(),
            rt.handle().clone(),
            online_bus,
            fail_fetcher,
        );
        online_mgr.set_path_override(Some(std::ffi::OsString::new()));
        assert!(online_mgr.install_pack("go").is_err());

        let go_pack = online_mgr
            .list_packs()
            .into_iter()
            .find(|p| p.id == "go")
            .expect("go pack listed");
        assert_eq!(go_pack.state, PackInstallState::Failed);

        let mut saw_failed_event = false;
        while let Ok(ev) = rx.try_recv() {
            if let CoreEvent::LanguagePackStatusChanged {
                pack_id,
                state: PackInstallState::Failed,
                ..
            } = ev
                && pack_id == "go"
            {
                saw_failed_event = true;
            }
        }
        assert!(saw_failed_event, "Failed event must be emitted on network error");

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn manager_skips_lsp_download_when_executable_already_on_path() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;
        use seef_api::{FlumeEventBus, LanguagePackProvider, LanguagePacksConfig, PackInstallState};

        let root = temp_test_dir("skip_lsp_on_path");
        let custom_path_dir = root.join("local_bin");
        std::fs::create_dir_all(&custom_path_dir).unwrap();
        let exe_name = if cfg!(windows) { "gopls.exe" } else { "gopls" };
        let exe_path = custom_path_dir.join(exe_name);
        std::fs::write(&exe_path, b"mock-gopls").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = std::fs::metadata(&exe_path).unwrap().permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&exe_path, perms).unwrap();
        }

        let fetch_calls = Arc::new(AtomicUsize::new(0));
        let fetcher = Arc::new(MockFetcher::new({
            let fetch_calls = Arc::clone(&fetch_calls);
            move |url| {
                fetch_calls.fetch_add(1, Ordering::SeqCst);
                Err(anyhow::anyhow!("unexpected network call to {url}"))
            }
        }));

        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let event_bus = Arc::new(FlumeEventBus::new());
        let data_dir = root.join("languages");

        let mgr = crate::manager::LanguagePackManager::new_lazy_with_fetcher(
            data_dir.clone(),
            root.join("mason_bin"),
            root.join("cache"),
            LanguagePacksConfig::default(),
            rt.handle().clone(),
            event_bus,
            fetcher,
        );
        mgr.set_path_override(Some(custom_path_dir.as_os_str().to_os_string()));

        let activated_lsp = Arc::new(AtomicUsize::new(0));
        mgr.set_callbacks(
            Arc::new({
                let activated_lsp = Arc::clone(&activated_lsp);
                move |_lang, lsp, _bin_dir| {
                    if let Some(lsp) = lsp
                        && lsp.language_id == "go"
                    {
                        activated_lsp.fetch_add(1, Ordering::SeqCst);
                    }
                }
            }),
            Arc::new(|_| {}),
        );

        let info = mgr.install_pack("go").expect("install_pack should succeed");
        assert_eq!(info.state, PackInstallState::Installed);
        assert_eq!(fetch_calls.load(Ordering::SeqCst), 0, "must skip Mason download");
        assert_eq!(activated_lsp.load(Ordering::SeqCst), 1);
        assert!(data_dir.join("go").join("language.toml").is_file());

        let _ = std::fs::remove_dir_all(&root);
    }

    #[test]
    fn manager_uninstall_and_non_github_purl_reports_actionable_failure() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        use std::sync::Arc;
        use seef_api::{
            CoreEvent, EventBus, FlumeEventBus, LanguagePackProvider, LanguagePacksConfig,
            PackInstallState,
        };

        let root = temp_test_dir("uninstall_and_purl");
        let data_dir = root.join("languages");
        let mason_bin_dir = root.join("mason_bin");
        let cache_dir = root.join("cache");

        // 1. Verify single-file .gz extraction works safely
        let mut gz_bytes = Vec::new();
        {
            let mut enc = flate2::write::GzEncoder::new(&mut gz_bytes, flate2::Compression::default());
            enc.write_all(b"mock-single-binary").unwrap();
            enc.finish().unwrap();
        }
        let gz_dest = root.join("single").join("rust-analyzer");
        crate::installer::extract_gz_file_safe(&gz_bytes, &gz_dest).unwrap();
        assert_eq!(std::fs::read(&gz_dest).unwrap(), b"mock-single-binary");

        // 2. Non-GitHub PURL (pkg:golang/...) returns Failed with actionable install hint
        let registry_json = serde_json::json!([
            {
                "name": "gopls",
                "description": "Official Go language server",
                "homepage": "https://pkg.go.dev/golang.org/x/tools/gopls",
                "licenses": ["BSD-3-Clause"],
                "languages": ["Go"],
                "categories": ["LSP"],
                "source": {
                    "id": "pkg:golang/golang.org/x/tools/gopls@v0.16.2"
                }
            }
        ]);
        let reg_zip = build_zip_bytes(&[(
            "registry.json",
            serde_json::to_string(&registry_json).unwrap().as_bytes(),
        )]);
        let fetcher = Arc::new(MockFetcher::new(move |_| Ok(reg_zip.clone())));
        let rt = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(2)
            .enable_all()
            .build()
            .unwrap();
        let event_bus = Arc::new(FlumeEventBus::new());
        let rx = event_bus.subscribe();

        let mgr = crate::manager::LanguagePackManager::new_lazy_with_fetcher(
            data_dir.clone(),
            mason_bin_dir.clone(),
            cache_dir.clone(),
            LanguagePacksConfig::default(),
            rt.handle().clone(),
            event_bus.clone(),
            fetcher,
        );
        mgr.set_path_override(Some(std::ffi::OsString::new()));

        let err = mgr
            .install_pack("go")
            .expect_err("non-GitHub PURL without binary on PATH must fail cleanly");
        assert!(err.to_string().contains("PATH"));

        let mut saw_failed = false;
        while let Ok(ev) = rx.try_recv() {
            if let CoreEvent::LanguagePackStatusChanged {
                pack_id,
                state: PackInstallState::Failed,
                message,
            } = ev
                && pack_id == "go"
                && message.as_deref().is_some_and(|m| m.contains("PATH"))
            {
                saw_failed = true;
            }
        }
        assert!(saw_failed);

        // 3. Install via PATH override, verify activate_installed_packs and uninstall_pack
        let local_bin = root.join("local_bin");
        std::fs::create_dir_all(&local_bin).unwrap();
        let exe_name = if cfg!(windows) { "gopls.exe" } else { "gopls" };
        let exe_path = local_bin.join(exe_name);
        std::fs::write(&exe_path, b"mock").unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mut perms = std::fs::metadata(&exe_path).unwrap().permissions();
            perms.set_mode(0o755);
            std::fs::set_permissions(&exe_path, perms).unwrap();
        }
        mgr.set_path_override(Some(local_bin.as_os_str().to_os_string()));
        mgr.install_pack("go").unwrap();

        let mgr_reloaded = crate::manager::LanguagePackManager::new_lazy_with_fetcher(
            data_dir.clone(),
            mason_bin_dir,
            cache_dir,
            LanguagePacksConfig::default(),
            rt.handle().clone(),
            event_bus,
            Arc::new(MockFetcher::new(|_| Err(anyhow::anyhow!("unexpected network")))),
        );
        let activated = Arc::new(AtomicUsize::new(0));
        let removed = Arc::new(AtomicUsize::new(0));
        mgr_reloaded.set_callbacks(
            Arc::new({
                let activated = Arc::clone(&activated);
                move |_, _, _| {
                    activated.fetch_add(1, Ordering::SeqCst);
                }
            }),
            Arc::new({
                let removed = Arc::clone(&removed);
                move |id| {
                    if id == "go" {
                        removed.fetch_add(1, Ordering::SeqCst);
                    }
                }
            }),
        );
        mgr_reloaded.activate_installed_packs();
        assert_eq!(activated.load(Ordering::SeqCst), 1);

        mgr_reloaded.uninstall_pack("go").unwrap();
        assert_eq!(removed.load(Ordering::SeqCst), 1);
        assert!(!data_dir.join("go").exists());
        let go_after = mgr_reloaded
            .list_packs()
            .into_iter()
            .find(|p| p.id == "go")
            .unwrap();
        assert_eq!(go_after.state, PackInstallState::Available);

        let _ = std::fs::remove_dir_all(&root);
    }
}
