use seef_api::{LanguageMeta, LanguagePackManifest, LspPackConfig};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct StarterPackDefinition {
    pub manifest: LanguagePackManifest,
    pub description: String,
    pub is_builtin_syntax: bool,
}

struct StarterPackSpec<'a> {
    id: &'a str,
    name: &'a str,
    extensions: &'a [&'a str],
    comment_line: Option<&'a str>,
    mason_package: &'a str,
    command: &'a str,
    args: &'a [&'a str],
    description: &'a str,
    is_builtin_syntax: bool,
}

fn starter_pack(spec: StarterPackSpec<'_>) -> StarterPackDefinition {
    StarterPackDefinition {
        manifest: LanguagePackManifest {
            language: LanguageMeta {
                id: spec.id.to_string(),
                name: spec.name.to_string(),
                extensions: spec.extensions.iter().map(|s| (*s).to_string()).collect(),
                comment_line: spec.comment_line.map(ToString::to_string),
            },
            syntax: None,
            lsp: Some(LspPackConfig {
                mason_package: Some(spec.mason_package.to_string()),
                command: spec.command.to_string(),
                args: spec.args.iter().map(|s| (*s).to_string()).collect(),
                idle_timeout_secs: 300,
            }),
            dap: None,
        },
        description: spec.description.to_string(),
        is_builtin_syntax: spec.is_builtin_syntax,
    }
}

pub fn curated_starter_packs() -> Vec<StarterPackDefinition> {
    vec![
        starter_pack(StarterPackSpec {
            id: "rust",
            name: "Rust",
            extensions: &["rs"],
            comment_line: Some("//"),
            mason_package: "rust-analyzer",
            command: "rust-analyzer",
            args: &[],
            description: "Rust language support (built-in Tree-sitter grammar + rust-analyzer)",
            is_builtin_syntax: true,
        }),
        starter_pack(StarterPackSpec {
            id: "typescript",
            name: "TypeScript / JavaScript",
            extensions: &["ts", "tsx", "js", "jsx"],
            comment_line: Some("//"),
            mason_package: "typescript-language-server",
            command: "typescript-language-server",
            args: &["--stdio"],
            description: "TypeScript and JavaScript support (built-in Tree-sitter grammar + typescript-language-server)",
            is_builtin_syntax: true,
        }),
        starter_pack(StarterPackSpec {
            id: "python",
            name: "Python",
            extensions: &["py", "pyi"],
            comment_line: Some("#"),
            mason_package: "pyright",
            command: "pyright-langserver",
            args: &["--stdio"],
            description: "Python language support (built-in Tree-sitter grammar + Pyright)",
            is_builtin_syntax: true,
        }),
        starter_pack(StarterPackSpec {
            id: "c",
            name: "C / C++",
            extensions: &["c", "h", "cpp", "hpp"],
            comment_line: Some("//"),
            mason_package: "clangd",
            command: "clangd",
            args: &[],
            description: "C and C++ support (built-in Tree-sitter grammar + clangd)",
            is_builtin_syntax: true,
        }),
        starter_pack(StarterPackSpec {
            id: "go",
            name: "Go",
            extensions: &["go"],
            comment_line: Some("//"),
            mason_package: "gopls",
            command: "gopls",
            args: &[],
            description: "Go language support via gopls",
            is_builtin_syntax: false,
        }),
        starter_pack(StarterPackSpec {
            id: "json",
            name: "JSON",
            extensions: &["json", "jsonc"],
            comment_line: Some("//"),
            mason_package: "json-lsp",
            command: "vscode-json-language-server",
            args: &["--stdio"],
            description: "JSON and JSONC support via vscode-json-language-server",
            is_builtin_syntax: false,
        }),
        starter_pack(StarterPackSpec {
            id: "toml",
            name: "TOML",
            extensions: &["toml"],
            comment_line: Some("#"),
            mason_package: "taplo",
            command: "taplo",
            args: &["lsp", "stdio"],
            description: "TOML language support via Taplo",
            is_builtin_syntax: false,
        }),
        starter_pack(StarterPackSpec {
            id: "markdown",
            name: "Markdown",
            extensions: &["md", "markdown"],
            comment_line: None,
            mason_package: "marksman",
            command: "marksman",
            args: &["server"],
            description: "Markdown language support via Marksman",
            is_builtin_syntax: false,
        }),
        starter_pack(StarterPackSpec {
            id: "yaml",
            name: "YAML",
            extensions: &["yml", "yaml"],
            comment_line: Some("#"),
            mason_package: "yaml-language-server",
            command: "yaml-language-server",
            args: &["--stdio"],
            description: "YAML language support via yaml-language-server",
            is_builtin_syntax: false,
        }),
        starter_pack(StarterPackSpec {
            id: "bash",
            name: "Bash / Shell",
            extensions: &["sh", "bash"],
            comment_line: Some("#"),
            mason_package: "bash-language-server",
            command: "bash-language-server",
            args: &["start"],
            description: "Shell and Bash script support via bash-language-server",
            is_builtin_syntax: false,
        }),
    ]
}
