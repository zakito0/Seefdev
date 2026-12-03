pub mod builtins;
pub mod manifest;
pub mod mason;

pub use builtins::{StarterPackDefinition, curated_starter_packs};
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
}
