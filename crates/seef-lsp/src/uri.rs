use std::path::{Path, PathBuf};
use std::str::FromStr;

use anyhow::Context;

pub fn path_to_uri(path: &Path) -> anyhow::Result<lsp_types::Uri> {
    let abs = if path.is_absolute() {
        path.to_path_buf()
    } else {
        std::env::current_dir()?.join(path)
    };
    let file_url = url::Url::from_file_path(&abs)
        .map_err(|()| anyhow::anyhow!("cannot convert path to file URL: {}", abs.display()))?;
    lsp_types::Uri::from_str(file_url.as_str())
        .with_context(|| format!("invalid LSP URI derived from {}", abs.display()))
}

pub fn uri_to_path(uri: &lsp_types::Uri) -> anyhow::Result<PathBuf> {
    let parsed = url::Url::parse(uri.as_str())
        .with_context(|| format!("invalid URL syntax in LSP URI: {}", uri.as_str()))?;
    parsed
        .to_file_path()
        .map_err(|()| anyhow::anyhow!("LSP URI is not a file path: {}", uri.as_str()))
}
