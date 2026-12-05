use std::path::Path;
use std::sync::OnceLock;

use tree_sitter::{Language, Query};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum LanguageId {
    Rust,
    TypeScript,
    Tsx,
    Python,
    C,
}

impl LanguageId {
    pub fn from_path(path: &Path) -> Option<Self> {
        let ext = path.extension()?.to_str()?.to_ascii_lowercase();
        match ext.as_str() {
            "rs" => Some(Self::Rust),
            "ts" | "mts" | "cts" => Some(Self::TypeScript),
            "tsx" => Some(Self::Tsx),
            "py" | "pyi" => Some(Self::Python),
            "c" | "h" => Some(Self::C),
            _ => None,
        }
    }

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Rust => "rust",
            Self::TypeScript => "typescript",
            Self::Tsx => "tsx",
            Self::Python => "python",
            Self::C => "c",
        }
    }

    pub fn grammar(self) -> Language {
        match self {
            Self::Rust => {
                static LANG: OnceLock<Language> = OnceLock::new();
                LANG.get_or_init(|| tree_sitter_rust::LANGUAGE.into()).clone()
            }
            Self::TypeScript => {
                static LANG: OnceLock<Language> = OnceLock::new();
                LANG.get_or_init(|| tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into())
                    .clone()
            }
            Self::Tsx => {
                static LANG: OnceLock<Language> = OnceLock::new();
                LANG.get_or_init(|| tree_sitter_typescript::LANGUAGE_TSX.into())
                    .clone()
            }
            Self::Python => {
                static LANG: OnceLock<Language> = OnceLock::new();
                LANG.get_or_init(|| tree_sitter_python::LANGUAGE.into())
                    .clone()
            }
            Self::C => {
                static LANG: OnceLock<Language> = OnceLock::new();
                LANG.get_or_init(|| tree_sitter_c::LANGUAGE.into()).clone()
            }
        }
    }

    pub fn highlight_query(self) -> &'static Query {
        match self {
            Self::Rust => {
                static Q: OnceLock<Query> = OnceLock::new();
                Q.get_or_init(|| {
                    Query::new(&self.grammar(), crate::highlight::RUST_HIGHLIGHT_QUERY)
                        .expect("valid Rust highlight query")
                })
            }
            Self::TypeScript => {
                static Q: OnceLock<Query> = OnceLock::new();
                Q.get_or_init(|| {
                    Query::new(&self.grammar(), crate::highlight::TS_HIGHLIGHT_QUERY)
                        .expect("valid TypeScript highlight query")
                })
            }
            Self::Tsx => {
                static Q: OnceLock<Query> = OnceLock::new();
                Q.get_or_init(|| {
                    Query::new(&self.grammar(), crate::highlight::TS_HIGHLIGHT_QUERY)
                        .expect("valid TSX highlight query")
                })
            }
            Self::Python => {
                static Q: OnceLock<Query> = OnceLock::new();
                Q.get_or_init(|| {
                    Query::new(&self.grammar(), crate::highlight::PYTHON_HIGHLIGHT_QUERY)
                        .expect("valid Python highlight query")
                })
            }
            Self::C => {
                static Q: OnceLock<Query> = OnceLock::new();
                Q.get_or_init(|| {
                    Query::new(&self.grammar(), crate::highlight::C_HIGHLIGHT_QUERY)
                        .expect("valid C highlight query")
                })
            }
        }
    }
}
