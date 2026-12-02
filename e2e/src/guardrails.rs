use serde_json::Value;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::harness::resolve_cargo_executable;

pub const ALL_CRATES: [&str; 10] = [
    "seef-api",
    "seef-core",
    "seef-syntax",
    "seef-workspace",
    "seef-lsp",
    "seef-term",
    "seef-git",
    "seef-plugins",
    "seef-ui",
    "seef-app",
];

pub const PEER_FEATURE_CRATES: [&str; 7] = [
    "seef-syntax",
    "seef-workspace",
    "seef-lsp",
    "seef-term",
    "seef-git",
    "seef-plugins",
    "seef-ui",
];

pub const OPTIONAL_APP_FEATURES: [&str; 7] = [
    "gui-gpui",
    "syntax",
    "workspace",
    "lsp",
    "terminal",
    "git",
    "plugins",
];

pub const FORBIDDEN_GIT_C_DEPS: [&str; 5] = [
    "git2",
    "libgit2-sys",
    "openssl-sys",
    "curl-sys",
    "libssh2-sys",
];

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RustSourceView {
    pub prod_with_strings: String,
    pub prod_code_only: String,
}

#[derive(Debug, Clone)]
enum LexSegment {
    Code(String),
    StringLit(String),
    CharLit(String),
}

impl RustSourceView {
    /// Lexically strips `//` line comments, nested `/* ... */` block comments,
    /// and `#[cfg(test)]` items (tracked with balanced braces/semicolons),
    /// producing both `prod_with_strings` and `prod_code_only`.
    pub fn parse(src: &str) -> Self {
        let segments = tokenize_rust_segments(src);
        let filtered = strip_cfg_test_segments(&segments);

        let mut prod_with_strings = String::with_capacity(src.len());
        let mut prod_code_only = String::with_capacity(src.len());

        for seg in filtered {
            match seg {
                LexSegment::Code(s) => {
                    prod_with_strings.push_str(&s);
                    prod_code_only.push_str(&s);
                }
                LexSegment::StringLit(s) => {
                    prod_with_strings.push_str(&s);
                    prod_code_only.push_str("\"\"");
                }
                LexSegment::CharLit(s) => {
                    prod_with_strings.push_str(&s);
                    prod_code_only.push_str("''");
                }
            }
        }

        Self {
            prod_with_strings,
            prod_code_only,
        }
    }
}

fn is_ident_continue(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b == b'_'
}

fn try_parse_raw_string(bytes: &[u8], start: usize) -> Option<usize> {
    let mut i = start;
    if i >= bytes.len() {
        return None;
    }
    if bytes[i] == b'b' || bytes[i] == b'c' {
        i += 1;
    }
    if i >= bytes.len() || bytes[i] != b'r' {
        return None;
    }
    if start > 0 && is_ident_continue(bytes[start - 1]) {
        return None;
    }
    i += 1;
    let mut hashes = 0usize;
    while i < bytes.len() && bytes[i] == b'#' {
        hashes += 1;
        i += 1;
    }
    if i >= bytes.len() || bytes[i] != b'"' {
        return None;
    }
    i += 1;
    while i < bytes.len() {
        if bytes[i] == b'"' {
            let mut matched = 0usize;
            while matched < hashes && i + 1 + matched < bytes.len() && bytes[i + 1 + matched] == b'#'
            {
                matched += 1;
            }
            if matched == hashes {
                return Some(i + 1 + hashes);
            }
        }
        i += 1;
    }
    Some(bytes.len())
}

fn parse_quoted_string(bytes: &[u8], quote_idx: usize) -> usize {
    let mut i = quote_idx + 1;
    while i < bytes.len() {
        if bytes[i] == b'\\' {
            i = (i + 2).min(bytes.len());
            continue;
        }
        if bytes[i] == b'"' {
            return i + 1;
        }
        i += 1;
    }
    bytes.len()
}

fn try_parse_char_literal(src: &str, bytes: &[u8], start: usize) -> Option<usize> {
    let mut quote_idx = start;
    if bytes[quote_idx] == b'b' {
        if start > 0 && is_ident_continue(bytes[start - 1]) {
            return None;
        }
        quote_idx += 1;
    }
    if quote_idx >= bytes.len() || bytes[quote_idx] != b'\'' {
        return None;
    }
    let after_quote = quote_idx + 1;
    if after_quote >= bytes.len() {
        return None;
    }
    if bytes[after_quote] == b'\\' {
        let mut i = after_quote + 1;
        if i < bytes.len() {
            i += 1;
        }
        while i < bytes.len() {
            if bytes[i] == b'\'' {
                return Some(i + 1);
            }
            if bytes[i] == b'\n' || bytes[i] == b'\r' {
                return None;
            }
            i += 1;
        }
        return None;
    }
    if bytes[after_quote] == b'\'' || bytes[after_quote] == b'\n' || bytes[after_quote] == b'\r' {
        return None;
    }
    let ch = src[after_quote..].chars().next()?;
    let end_char = after_quote + ch.len_utf8();
    if end_char < bytes.len() && bytes[end_char] == b'\'' {
        Some(end_char + 1)
    } else {
        None
    }
}

fn tokenize_rust_segments(src: &str) -> Vec<LexSegment> {
    let bytes = src.as_bytes();
    let mut segments = Vec::new();
    let mut code_buf = String::new();
    let mut i = 0usize;

    let flush_code = |buf: &mut String, out: &mut Vec<LexSegment>| {
        if !buf.is_empty() {
            out.push(LexSegment::Code(std::mem::take(buf)));
        }
    };

    while i < bytes.len() {
        // Line comment
        if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'/' {
            i += 2;
            while i < bytes.len() && bytes[i] != b'\n' {
                i += 1;
            }
            code_buf.push(' ');
            if i < bytes.len() && bytes[i] == b'\n' {
                code_buf.push('\n');
                i += 1;
            }
            continue;
        }

        // Nested block comment
        if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' {
            let mut depth = 1usize;
            i += 2;
            code_buf.push(' ');
            while i < bytes.len() && depth > 0 {
                if i + 1 < bytes.len() && bytes[i] == b'/' && bytes[i + 1] == b'*' {
                    depth += 1;
                    i += 2;
                } else if i + 1 < bytes.len() && bytes[i] == b'*' && bytes[i + 1] == b'/' {
                    depth -= 1;
                    i += 2;
                } else {
                    if bytes[i] == b'\n' {
                        code_buf.push('\n');
                    }
                    i += 1;
                }
            }
            continue;
        }

        // Raw string literal (r"...", r#"..."#, br#"..."#, cr#"..."#)
        if let Some(end) = try_parse_raw_string(bytes, i) {
            flush_code(&mut code_buf, &mut segments);
            segments.push(LexSegment::StringLit(src[i..end].to_string()));
            i = end;
            continue;
        }

        // Byte/C prefixed string literal b"..." or c"..."
        if (bytes[i] == b'b' || bytes[i] == b'c')
            && i + 1 < bytes.len()
            && bytes[i + 1] == b'"'
            && (i == 0 || !is_ident_continue(bytes[i - 1]))
        {
            let end = parse_quoted_string(bytes, i + 1);
            flush_code(&mut code_buf, &mut segments);
            segments.push(LexSegment::StringLit(src[i..end].to_string()));
            i = end;
            continue;
        }

        // Regular string literal "..."
        if bytes[i] == b'"' {
            let end = parse_quoted_string(bytes, i);
            flush_code(&mut code_buf, &mut segments);
            segments.push(LexSegment::StringLit(src[i..end].to_string()));
            i = end;
            continue;
        }

        // Char or byte-char literal
        if (bytes[i] == b'\'' || (bytes[i] == b'b' && i + 1 < bytes.len() && bytes[i + 1] == b'\''))
            && let Some(end) = try_parse_char_literal(src, bytes, i)
        {
            flush_code(&mut code_buf, &mut segments);
            segments.push(LexSegment::CharLit(src[i..end].to_string()));
            i = end;
            continue;
        }

        let ch = src[i..].chars().next().expect("valid UTF-8 char boundary");
        code_buf.push(ch);
        i += ch.len_utf8();
    }

    flush_code(&mut code_buf, &mut segments);
    segments
}

#[derive(Debug, Clone, Copy)]
enum FlatUnit {
    CodeChar(char),
    SegIdx(usize),
}

fn is_cfg_test_attribute(attr_inner: &str) -> bool {
    let no_ws: String = attr_inner.chars().filter(|c| !c.is_whitespace()).collect();
    if no_ws == "cfg(test)" {
        return true;
    }
    if let Some(rest) = no_ws.strip_prefix("cfg(all(")
        && !no_ws.contains("not(test)")
    {
        return contains_ident_token(rest, "test");
    }
    false
}

fn read_attribute(units: &[FlatUnit], hash_pos: usize) -> Option<(String, usize)> {
    let mut idx = hash_pos + 1;
    while idx < units.len() {
        match units[idx] {
            FlatUnit::CodeChar(c) if c.is_whitespace() => idx += 1,
            FlatUnit::CodeChar('[') => {
                idx += 1;
                break;
            }
            _ => return None,
        }
    }
    if idx > units.len() {
        return None;
    }
    let mut depth = 1usize;
    let mut inner = String::new();
    while idx < units.len() && depth > 0 {
        match units[idx] {
            FlatUnit::CodeChar('[') => {
                depth += 1;
                inner.push('[');
            }
            FlatUnit::CodeChar(']') => {
                depth -= 1;
                if depth > 0 {
                    inner.push(']');
                }
            }
            FlatUnit::CodeChar(c) => inner.push(c),
            FlatUnit::SegIdx(_) => inner.push(' '),
        }
        idx += 1;
    }
    if depth == 0 {
        Some((inner, idx))
    } else {
        None
    }
}

fn strip_cfg_test_segments(segments: &[LexSegment]) -> Vec<LexSegment> {
    let mut units = Vec::new();
    for (seg_idx, seg) in segments.iter().enumerate() {
        match seg {
            LexSegment::Code(s) => {
                for ch in s.chars() {
                    units.push(FlatUnit::CodeChar(ch));
                }
            }
            LexSegment::StringLit(_) | LexSegment::CharLit(_) => {
                units.push(FlatUnit::SegIdx(seg_idx));
            }
        }
    }

    let mut out = Vec::new();
    let mut code_buf = String::new();
    let mut i = 0usize;

    let flush_code = |buf: &mut String, out: &mut Vec<LexSegment>| {
        if !buf.is_empty() {
            out.push(LexSegment::Code(std::mem::take(buf)));
        }
    };

    while i < units.len() {
        if let FlatUnit::CodeChar('#') = units[i]
            && let Some((attr_inner, after_attr)) = read_attribute(&units, i)
            && is_cfg_test_attribute(&attr_inner)
        {
            // Skip subsequent outer attributes and the annotated item (`{ ... }` or `;`).
            let mut cur = after_attr;
            let mut brace_depth = 0usize;
            let mut seen_brace = false;

            while cur < units.len() {
                if !seen_brace
                    && let FlatUnit::CodeChar('#') = units[cur]
                    && let Some((_, next_after)) = read_attribute(&units, cur)
                {
                    cur = next_after;
                    continue;
                }
                match units[cur] {
                    FlatUnit::CodeChar('{') => {
                        seen_brace = true;
                        brace_depth += 1;
                        cur += 1;
                    }
                    FlatUnit::CodeChar('}') => {
                        cur += 1;
                        if seen_brace {
                            brace_depth = brace_depth.saturating_sub(1);
                            if brace_depth == 0 {
                                break;
                            }
                        }
                    }
                    FlatUnit::CodeChar(';') if !seen_brace => {
                        cur += 1;
                        break;
                    }
                    FlatUnit::CodeChar('\n') => {
                        code_buf.push('\n');
                        cur += 1;
                    }
                    _ => {
                        cur += 1;
                    }
                }
            }
            code_buf.push(' ');
            i = cur;
            continue;
        }

        match units[i] {
            FlatUnit::CodeChar(c) => code_buf.push(c),
            FlatUnit::SegIdx(seg_idx) => {
                flush_code(&mut code_buf, &mut out);
                out.push(segments[seg_idx].clone());
            }
        }
        i += 1;
    }

    flush_code(&mut code_buf, &mut out);
    out
}

pub fn contains_ident_token(haystack: &str, ident: &str) -> bool {
    if ident.is_empty() {
        return false;
    }
    let bytes = haystack.as_bytes();
    let ident_bytes = ident.as_bytes();
    let mut start = 0usize;
    while let Some(rel) = haystack[start..].find(ident) {
        let idx = start + rel;
        let end = idx + ident_bytes.len();
        let left_ok = idx == 0 || !is_ident_continue(bytes[idx - 1]);
        let right_ok = end == bytes.len() || !is_ident_continue(bytes[end]);
        if left_ok && right_ok {
            return true;
        }
        start = idx + 1;
    }
    false
}

fn collect_rs_files(dir: &Path) -> Result<Vec<PathBuf>, String> {
    if !dir.is_dir() {
        return Err(format!("missing source directory: {}", dir.display()));
    }
    let mut files = Vec::new();
    let mut stack = vec![dir.to_path_buf()];
    while let Some(cur) = stack.pop() {
        let entries = fs::read_dir(&cur)
            .map_err(|e| format!("failed to read directory {}: {e}", cur.display()))?;
        for entry in entries {
            let entry = entry.map_err(|e| format!("dir entry error in {}: {e}", cur.display()))?;
            let path = entry.path();
            if path.is_dir() {
                stack.push(path);
            } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
                files.push(path);
            }
        }
    }
    files.sort();
    Ok(files)
}

fn collect_crate_sources(crate_dir: &Path) -> Result<Vec<(PathBuf, RustSourceView)>, String> {
    let src_dir = crate_dir.join("src");
    let files = collect_rs_files(&src_dir)?;
    let mut views = Vec::with_capacity(files.len());
    for file in files {
        let raw = fs::read_to_string(&file)
            .map_err(|e| format!("failed to read {}: {e}", file.display()))?;
        views.push((file, RustSourceView::parse(&raw)));
    }
    Ok(views)
}

fn parse_toml_file(path: &Path) -> Result<toml::Value, String> {
    if !path.is_file() {
        return Err(format!("missing manifest: {}", path.display()));
    }
    let content =
        fs::read_to_string(path).map_err(|e| format!("failed to read {}: {e}", path.display()))?;
    toml::from_str(&content).map_err(|e| format!("invalid TOML in {}: {e}", path.display()))
}

#[derive(Debug, Clone)]
pub struct GuardrailContext {
    pub workspace_root: PathBuf,
    pub metadata: Option<Value>,
    pub metadata_error: Option<String>,
}

impl GuardrailContext {
    pub fn load(workspace_root: &Path) -> Self {
        let root_manifest = workspace_root.join("Cargo.toml");
        if !root_manifest.is_file() {
            return Self {
                workspace_root: workspace_root.to_path_buf(),
                metadata: None,
                metadata_error: Some(format!(
                    "missing workspace Cargo.toml at {}",
                    root_manifest.display()
                )),
            };
        }

        let cargo_bin = resolve_cargo_executable();
        let output = Command::new(&cargo_bin)
            .arg("metadata")
            .arg("--manifest-path")
            .arg(&root_manifest)
            .arg("--format-version")
            .arg("1")
            .output();

        match output {
            Ok(out) if out.status.success() => {
                match serde_json::from_slice::<Value>(&out.stdout) {
                    Ok(val) => Self {
                        workspace_root: workspace_root.to_path_buf(),
                        metadata: Some(val),
                        metadata_error: None,
                    },
                    Err(err) => Self {
                        workspace_root: workspace_root.to_path_buf(),
                        metadata: None,
                        metadata_error: Some(format!("failed to parse cargo metadata JSON: {err}")),
                    },
                }
            }
            Ok(out) => Self {
                workspace_root: workspace_root.to_path_buf(),
                metadata: None,
                metadata_error: Some(format!(
                    "cargo metadata failed (code {}): {}",
                    out.status.code().unwrap_or(-1),
                    String::from_utf8_lossy(&out.stderr).trim()
                )),
            },
            Err(err) => Self {
                workspace_root: workspace_root.to_path_buf(),
                metadata: None,
                metadata_error: Some(format!("failed to execute cargo metadata: {err}")),
            },
        }
    }

    pub fn metadata(&self) -> Result<&Value, String> {
        self.metadata.as_ref().ok_or_else(|| {
            self.metadata_error
                .clone()
                .unwrap_or_else(|| "cargo metadata unavailable".to_string())
        })
    }
}

#[derive(Debug, Clone)]
struct MetadataGraph<'a> {
    pkg_name_by_id: BTreeMap<&'a str, &'a str>,
    pkg_by_name: BTreeMap<&'a str, &'a Value>,
    workspace_member_ids: BTreeSet<&'a str>,
    resolve_edges: BTreeMap<&'a str, Vec<&'a str>>,
    resolve_features: BTreeMap<&'a str, BTreeSet<&'a str>>,
}

impl<'a> MetadataGraph<'a> {
    fn from_json(meta: &'a Value) -> Result<Self, String> {
        let packages = meta
            .get("packages")
            .and_then(Value::as_array)
            .ok_or_else(|| "cargo metadata missing 'packages' array".to_string())?;

        let mut pkg_name_by_id = BTreeMap::new();
        let mut pkg_by_name = BTreeMap::new();
        for pkg in packages {
            let id = pkg
                .get("id")
                .and_then(Value::as_str)
                .ok_or_else(|| "package missing 'id'".to_string())?;
            let name = pkg
                .get("name")
                .and_then(Value::as_str)
                .ok_or_else(|| "package missing 'name'".to_string())?;
            pkg_name_by_id.insert(id, name);
            pkg_by_name.insert(name, pkg);
        }

        let mut workspace_member_ids = BTreeSet::new();
        if let Some(members) = meta.get("workspace_members").and_then(Value::as_array) {
            for m in members {
                if let Some(id) = m.as_str() {
                    workspace_member_ids.insert(id);
                }
            }
        }

        let mut resolve_edges = BTreeMap::new();
        let mut resolve_features = BTreeMap::new();
        if let Some(nodes) = meta
            .get("resolve")
            .and_then(|r| r.get("nodes"))
            .and_then(Value::as_array)
        {
            for node in nodes {
                let Some(id) = node.get("id").and_then(Value::as_str) else {
                    continue;
                };
                let mut edges = Vec::new();
                if let Some(deps) = node.get("deps").and_then(Value::as_array) {
                    for dep in deps {
                        let Some(dep_pkg) = dep.get("pkg").and_then(Value::as_str) else {
                            continue;
                        };
                        let include_edge = match dep.get("dep_kinds").and_then(Value::as_array) {
                            Some(kinds) if !kinds.is_empty() => kinds.iter().any(|k| {
                                let kind = k.get("kind");
                                kind.is_none()
                                    || kind.is_some_and(Value::is_null)
                                    || kind.and_then(Value::as_str) == Some("build")
                            }),
                            _ => true,
                        };
                        if include_edge {
                            edges.push(dep_pkg);
                        }
                    }
                } else if let Some(deps) = node.get("dependencies").and_then(Value::as_array) {
                    for dep in deps {
                        if let Some(dep_pkg) = dep.as_str() {
                            edges.push(dep_pkg);
                        }
                    }
                }
                resolve_edges.insert(id, edges);

                let mut feats = BTreeSet::new();
                if let Some(farr) = node.get("features").and_then(Value::as_array) {
                    for f in farr {
                        if let Some(fs) = f.as_str() {
                            feats.insert(fs);
                        }
                    }
                }
                resolve_features.insert(id, feats);
            }
        }

        Ok(Self {
            pkg_name_by_id,
            pkg_by_name,
            workspace_member_ids,
            resolve_edges,
            resolve_features,
        })
    }

    fn package_id(&self, name: &str) -> Option<&'a str> {
        self.pkg_by_name
            .get(name)
            .and_then(|p| p.get("id"))
            .and_then(Value::as_str)
    }

    fn direct_dep_names(&self, name: &str) -> Vec<&'a str> {
        let Some(pkg) = self.pkg_by_name.get(name) else {
            return Vec::new();
        };
        let Some(deps) = pkg.get("dependencies").and_then(Value::as_array) else {
            return Vec::new();
        };
        deps.iter()
            .filter_map(|d| d.get("name").and_then(Value::as_str))
            .collect()
    }

    fn transitive_dep_names(&self, root_pkg_name: &str) -> BTreeSet<&'a str> {
        let mut out = BTreeSet::new();
        let Some(start_id) = self.package_id(root_pkg_name) else {
            return out;
        };
        let mut visited = BTreeSet::new();
        let mut queue = VecDeque::new();
        visited.insert(start_id);
        queue.push_back(start_id);

        while let Some(cur) = queue.pop_front() {
            if let Some(nexts) = self.resolve_edges.get(cur) {
                for &next_id in nexts {
                    if let Some(&dep_name) = self.pkg_name_by_id.get(next_id) {
                        out.insert(dep_name);
                    }
                    if visited.insert(next_id) {
                        queue.push_back(next_id);
                    }
                }
            }
        }
        out
    }

    fn workspace_member_names(&self) -> BTreeSet<&'a str> {
        let mut names = BTreeSet::new();
        for id in &self.workspace_member_ids {
            if let Some(&name) = self.pkg_name_by_id.get(id) {
                names.insert(name);
            }
        }
        names
    }
}

/// Checks `T1-F01-01`: root `Cargo.toml` + `cargo metadata` declare all 10 workspace crates.
pub fn check_workspace_members_10(root: &Path, ctx: &GuardrailContext) -> Result<String, String> {
    let root_toml = parse_toml_file(&root.join("Cargo.toml"))?;
    let members = root_toml
        .get("workspace")
        .and_then(|w| w.get("members"))
        .and_then(toml::Value::as_array)
        .ok_or_else(|| "root Cargo.toml missing [workspace].members".to_string())?;

    let member_strs: BTreeSet<&str> = members.iter().filter_map(toml::Value::as_str).collect();
    let mut missing = Vec::new();
    for krate in ALL_CRATES {
        let expected_rel = format!("crates/{krate}");
        if !member_strs.contains(expected_rel.as_str()) {
            missing.push(format!("{expected_rel} (not in [workspace].members)"));
        } else if !root.join(&expected_rel).join("Cargo.toml").is_file() {
            missing.push(format!("{expected_rel}/Cargo.toml (missing on disk)"));
        }
    }
    if !missing.is_empty() {
        return Err(format!("missing workspace crates: {}", missing.join(", ")));
    }

    let meta = ctx.metadata()?;
    let graph = MetadataGraph::from_json(meta)?;
    let meta_members = graph.workspace_member_names();
    for krate in ALL_CRATES {
        if !meta_members.contains(krate) {
            return Err(format!(
                "crate '{krate}' missing from cargo metadata workspace_members"
            ));
        }
    }
    Ok("all 10 workspace crates present in Cargo.toml and cargo metadata".to_string())
}

/// Checks `T1-F01-02`: `resolver="2"`, `edition="2024"`, `license="Apache-2.0"`,
/// `[profile.release]`, and member manifest compliance.
pub fn check_workspace_package_and_profile(root: &Path) -> Result<String, String> {
    let root_toml = parse_toml_file(&root.join("Cargo.toml"))?;
    let ws = root_toml
        .get("workspace")
        .ok_or_else(|| "root Cargo.toml missing [workspace]".to_string())?;

    if ws.get("resolver").and_then(toml::Value::as_str) != Some("2") {
        return Err("root [workspace].resolver must be \"2\"".to_string());
    }

    let ws_pkg = ws
        .get("package")
        .ok_or_else(|| "root Cargo.toml missing [workspace.package]".to_string())?;
    if ws_pkg.get("edition").and_then(toml::Value::as_str) != Some("2024") {
        return Err("root [workspace.package].edition must be \"2024\"".to_string());
    }
    if ws_pkg.get("license").and_then(toml::Value::as_str) != Some("Apache-2.0") {
        return Err("root [workspace.package].license must be \"Apache-2.0\"".to_string());
    }

    let prof = root_toml
        .get("profile")
        .and_then(|p| p.get("release"))
        .ok_or_else(|| "root Cargo.toml missing [profile.release]".to_string())?;
    if prof.get("lto").and_then(toml::Value::as_str) != Some("thin") {
        return Err("[profile.release].lto must be \"thin\"".to_string());
    }
    if prof.get("codegen-units").and_then(toml::Value::as_integer) != Some(1) {
        return Err("[profile.release].codegen-units must be 1".to_string());
    }
    if prof.get("strip").and_then(toml::Value::as_bool) != Some(true) {
        return Err("[profile.release].strip must be true".to_string());
    }
    if prof.get("opt-level").and_then(toml::Value::as_integer) != Some(3) {
        return Err("[profile.release].opt-level must be 3".to_string());
    }

    let members = ws
        .get("members")
        .and_then(toml::Value::as_array)
        .ok_or_else(|| "root Cargo.toml missing [workspace].members".to_string())?;
    for member in members.iter().filter_map(toml::Value::as_str) {
        let m_toml = parse_toml_file(&root.join(member).join("Cargo.toml"))?;
        let pkg = m_toml
            .get("package")
            .ok_or_else(|| format!("{member}/Cargo.toml missing [package]"))?;
        let ed_ok = pkg.get("edition").and_then(toml::Value::as_str) == Some("2024")
            || pkg
                .get("edition")
                .and_then(|v| v.get("workspace"))
                .and_then(toml::Value::as_bool)
                == Some(true);
        if !ed_ok {
            return Err(format!("{member}/Cargo.toml must specify edition 2024"));
        }
        let lic_ok = pkg.get("license").and_then(toml::Value::as_str) == Some("Apache-2.0")
            || pkg
                .get("license")
                .and_then(|v| v.get("workspace"))
                .and_then(toml::Value::as_bool)
                == Some(true);
        if !lic_ok {
            return Err(format!("{member}/Cargo.toml must specify Apache-2.0 license"));
        }
    }

    Ok("resolver=2, edition=2024, license=Apache-2.0, and [profile.release] verified".to_string())
}

/// Combined workspace manifest guardrail check (`T1-F01-01` + `T1-F01-02`).
pub fn check_workspace_manifest(root: &Path, ctx: &GuardrailContext) -> Result<String, String> {
    let a = check_workspace_members_10(root, ctx)?;
    let b = check_workspace_package_and_profile(root)?;
    Ok(format!("{a}; {b}"))
}

/// Checks `T1-F01-05` on in-memory `cargo metadata` JSON.
pub fn check_base_dependency_topology_json(meta: &Value) -> Result<String, String> {
    let graph = MetadataGraph::from_json(meta)?;
    if !graph.pkg_by_name.contains_key("seef-api") {
        return Err("seef-api missing from cargo metadata".to_string());
    }
    if !graph.pkg_by_name.contains_key("seef-core") {
        return Err("seef-core missing from cargo metadata".to_string());
    }

    for dep in graph.direct_dep_names("seef-api") {
        if dep.starts_with("seef-") || dep == "gpui" {
            return Err(format!(
                "seef-api must have zero seef-* or gpui deps, found '{dep}'"
            ));
        }
    }
    for dep in graph.transitive_dep_names("seef-api") {
        if dep.starts_with("seef-") || dep == "gpui" {
            return Err(format!(
                "seef-api transitive graph must not contain '{dep}'"
            ));
        }
    }

    for dep in graph.direct_dep_names("seef-core") {
        if dep == "gpui" || (dep.starts_with("seef-") && dep != "seef-api") {
            return Err(format!(
                "seef-core may only depend on seef-api among seef-* crates, found '{dep}'"
            ));
        }
    }
    for dep in graph.transitive_dep_names("seef-core") {
        if dep == "gpui" || (dep.starts_with("seef-") && dep != "seef-api") {
            return Err(format!(
                "seef-core transitive graph must not contain '{dep}'"
            ));
        }
    }

    Ok("seef-api has 0 seef-* deps; seef-core depends only on seef-api".to_string())
}

pub fn check_base_dependency_topology(ctx: &GuardrailContext) -> Result<String, String> {
    let meta = ctx.metadata()?;
    check_base_dependency_topology_json(meta)
}

/// Checks `gpui` isolation in `cargo metadata` JSON for all crates except `seef-ui` and `seef-app`.
pub fn check_gpui_isolation_json(meta: &Value) -> Result<String, String> {
    let graph = MetadataGraph::from_json(meta)?;
    for &id in &graph.workspace_member_ids {
        let Some(&name) = graph.pkg_name_by_id.get(id) else {
            continue;
        };
        if name == "seef-ui" || name == "seef-app" {
            continue;
        }
        if graph.direct_dep_names(name).contains(&"gpui") {
            return Err(format!("forbidden direct gpui dependency in {name}"));
        }
        if graph.transitive_dep_names(name).contains("gpui") {
            return Err(format!("forbidden transitive gpui dependency in {name}"));
        }
    }
    Ok("zero gpui dependencies outside seef-ui/seef-app in cargo metadata".to_string())
}

/// Checks `T1-F11-01`: zero `gpui` deps or `gpui` identifiers outside `seef-ui` and `seef-app`.
pub fn check_gpui_isolation(root: &Path, ctx: &GuardrailContext) -> Result<String, String> {
    let meta = ctx.metadata()?;
    check_gpui_isolation_json(meta)?;

    let crates_dir = root.join("crates");
    let entries = fs::read_dir(&crates_dir)
        .map_err(|e| format!("failed to read {}: {e}", crates_dir.display()))?;
    let mut scanned_crates = 0usize;
    for entry in entries {
        let entry = entry.map_err(|e| format!("dir entry error: {e}"))?;
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        let crate_name = path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default();
        if crate_name == "seef-ui" || crate_name == "seef-app" {
            continue;
        }
        let manifest_path = path.join("Cargo.toml");
        if manifest_path.is_file() {
            scanned_crates += 1;
            let toml_val = parse_toml_file(&manifest_path)?;
            for table_key in ["dependencies", "dev-dependencies", "build-dependencies"] {
                if let Some(tbl) = toml_val.get(table_key).and_then(toml::Value::as_table)
                    && tbl.contains_key("gpui")
                {
                    return Err(format!(
                        "{}/Cargo.toml [{table_key}] contains forbidden gpui dependency",
                        crate_name
                    ));
                }
            }
            for (file, view) in collect_crate_sources(&path)? {
                if contains_ident_token(&view.prod_code_only, "gpui") {
                    return Err(format!(
                        "forbidden gpui reference in production source {}",
                        file.display()
                    ));
                }
            }
        }
    }

    if scanned_crates < 2 {
        return Err(format!(
            "expected at least seef-api and seef-core under crates/, scanned {scanned_crates}"
        ));
    }

    Ok(format!(
        "gpui strictly isolated to seef-ui/seef-app ({scanned_crates} non-UI crates verified)"
    ))
}

/// Checks hexagonal peer isolation in `cargo metadata` JSON.
pub fn check_hexagonal_isolation_json(meta: &Value) -> Result<String, String> {
    let graph = MetadataGraph::from_json(meta)?;
    for peer in PEER_FEATURE_CRATES {
        if !graph.pkg_by_name.contains_key(peer) {
            return Err(format!("missing peer feature crate '{peer}' in metadata"));
        }
    }
    for peer in PEER_FEATURE_CRATES {
        let direct = graph.direct_dep_names(peer);
        let transitive = graph.transitive_dep_names(peer);
        for other in PEER_FEATURE_CRATES {
            if other == peer {
                continue;
            }
            if direct.contains(&other) || transitive.contains(other) {
                return Err(format!(
                    "hexagonal violation: peer crate '{peer}' depends on peer '{other}'"
                ));
            }
        }
    }
    Ok("all 7 peer feature crates isolated in cargo metadata".to_string())
}

/// Checks `T1-F31-04`: zero direct/transitive deps or `seef_<peer>` imports between the 7 peer crates.
pub fn check_hexagonal_isolation(root: &Path, ctx: &GuardrailContext) -> Result<String, String> {
    let meta = ctx.metadata()?;
    check_hexagonal_isolation_json(meta)?;

    for peer in PEER_FEATURE_CRATES {
        let crate_dir = root.join("crates").join(peer);
        for (file, view) in collect_crate_sources(&crate_dir)? {
            for other in PEER_FEATURE_CRATES {
                if other == peer {
                    continue;
                }
                let ident = other.replace('-', "_");
                if contains_ident_token(&view.prod_code_only, &ident) {
                    return Err(format!(
                        "hexagonal violation: {} references peer crate '{ident}'",
                        file.display()
                    ));
                }
            }
        }
    }

    Ok("hexagonal dependency and source isolation verified across all 7 peer crates".to_string())
}

/// Checks `ARCHITECTURE.md §7`: `seef-core` is 100% OS-agnostic.
pub fn check_seef_core_os_agnostic(root: &Path) -> Result<String, String> {
    let core_dir = root.join("crates").join("seef-core");
    let manifest = parse_toml_file(&core_dir.join("Cargo.toml"))?;
    if manifest.get("target").is_some() {
        return Err("crates/seef-core/Cargo.toml must not define [target.'cfg(...)'] OS deps".to_string());
    }

    let forbidden_idents = [
        "target_os",
        "target_family",
        "winapi",
        "windows_sys",
        "libc",
    ];
    let forbidden_substrings = ["std::os::windows", "std::os::unix"];

    for (file, view) in collect_crate_sources(&core_dir)? {
        for ident in forbidden_idents {
            if contains_ident_token(&view.prod_code_only, ident) {
                return Err(format!(
                    "OS-specific token '{ident}' in seef-core source {}",
                    file.display()
                ));
            }
        }
        for sub in forbidden_substrings {
            if view.prod_code_only.contains(sub) {
                return Err(format!(
                    "OS-specific path '{sub}' in seef-core source {}",
                    file.display()
                ));
            }
        }
        let no_ws: String = view
            .prod_code_only
            .chars()
            .filter(|c| !c.is_whitespace())
            .collect();
        for pat in ["cfg(windows)", "cfg(unix)", "cfg(target_os", "cfg(target_family"] {
            if no_ws.contains(pat) {
                return Err(format!(
                    "OS-specific attribute '{pat}' in seef-core source {}",
                    file.display()
                ));
            }
        }
    }

    Ok("seef-core is 100% OS-agnostic".to_string())
}

/// Checks `T1-F28-01` & `T1-F28-02`: no hardcoded config paths; uses `ProjectDirs::from("dev", "seef", "seef")`.
pub fn check_no_hardcoded_config_paths(root: &Path) -> Result<String, String> {
    let crates_dir = root.join("crates");
    let entries = fs::read_dir(&crates_dir)
        .map_err(|e| format!("failed to read {}: {e}", crates_dir.display()))?;

    let forbidden = [
        "~/.config/seef",
        "~/.config",
        ".config/seef",
        "/Users/",
        "C:\\Users\\",
        "C:/Users/",
    ];

    let mut found_project_dirs = false;
    let mut scanned = 0usize;

    for entry in entries {
        let entry = entry.map_err(|e| format!("dir entry error: {e}"))?;
        let crate_dir = entry.path();
        if !crate_dir.is_dir() || !crate_dir.join("Cargo.toml").is_file() {
            continue;
        }
        scanned += 1;
        let crate_name = crate_dir
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or_default();

        for (file, view) in collect_crate_sources(&crate_dir)? {
            for bad in forbidden {
                if view.prod_with_strings.contains(bad) {
                    return Err(format!(
                        "hardcoded user/config path '{bad}' in {}",
                        file.display()
                    ));
                }
            }
            if (crate_name == "seef-api" || crate_name == "seef-workspace")
                && view.prod_with_strings.contains("ProjectDirs::from")
                && view.prod_with_strings.contains("\"dev\"")
                && view.prod_with_strings.contains("\"seef\"")
            {
                found_project_dirs = true;
            }
        }
    }

    if scanned == 0 {
        return Err("no crates found under crates/".to_string());
    }
    if !found_project_dirs {
        return Err(
            "ProjectDirs::from(\"dev\", \"seef\", \"seef\") not found in seef-api or seef-workspace"
                .to_string(),
        );
    }

    Ok("zero hardcoded config paths; ProjectDirs::from(\"dev\", \"seef\", \"seef\") verified".to_string())
}

/// Checks `T1-F12-04` & `T1-F29-02`: `Modifiers::PRIMARY` gated by `target_os = "macos"` and used in `seef-ui`.
pub fn check_primary_modifier_abstraction(root: &Path) -> Result<String, String> {
    let input_rs = root.join("crates/seef-api/src/input.rs");
    let raw = fs::read_to_string(&input_rs)
        .map_err(|e| format!("failed to read {}: {e}", input_rs.display()))?;
    let view = RustSourceView::parse(&raw);
    let no_ws: String = view
        .prod_with_strings
        .chars()
        .filter(|c| !c.is_whitespace())
        .collect();

    if !contains_ident_token(&view.prod_code_only, "PRIMARY")
        || !no_ws.contains("cfg(target_os=\"macos\")")
    {
        return Err(
            "seef-api/src/input.rs must define PRIMARY gated by #[cfg(target_os = \"macos\")]"
                .to_string(),
        );
    }

    let ui_dir = root.join("crates/seef-ui");
    let mut ui_uses_primary = false;
    let forbidden_shortcuts = ["\"ctrl+s\"", "\"cmd+s\"", "\"ctrl-s\"", "\"cmd-s\""];
    for (file, ui_view) in collect_crate_sources(&ui_dir)? {
        let lower = ui_view.prod_with_strings.to_ascii_lowercase();
        for bad in forbidden_shortcuts {
            if lower.contains(bad) {
                return Err(format!(
                    "hardcoded platform shortcut {bad} in {}",
                    file.display()
                ));
            }
        }
        if contains_ident_token(&ui_view.prod_code_only, "PRIMARY")
            || contains_ident_token(&ui_view.prod_code_only, "matches_primary")
        {
            ui_uses_primary = true;
        }
    }

    if !ui_uses_primary {
        return Err("seef-ui production code does not reference PRIMARY or matches_primary".to_string());
    }

    Ok("Modifiers::PRIMARY abstraction verified in seef-api and seef-ui".to_string())
}

/// Checks `T1-F06-*`: `LineEnding` (`Lf`, `CrLf`) in `seef-api` and `line_ending` on `TextBuffer`/`BufferSnapshot` in `seef-core`.
pub fn check_line_ending_contract(root: &Path) -> Result<String, String> {
    let api_dir = root.join("crates/seef-api");
    let mut api_combined = String::new();
    for (_, view) in collect_crate_sources(&api_dir)? {
        api_combined.push_str(&view.prod_code_only);
        api_combined.push('\n');
    }
    if !contains_ident_token(&api_combined, "LineEnding")
        || !contains_ident_token(&api_combined, "Lf")
        || !contains_ident_token(&api_combined, "CrLf")
    {
        return Err("seef-api must define LineEnding { Lf, CrLf }".to_string());
    }

    let core_dir = root.join("crates/seef-core");
    let mut core_combined = String::new();
    for (_, view) in collect_crate_sources(&core_dir)? {
        core_combined.push_str(&view.prod_code_only);
        core_combined.push('\n');
    }
    if !contains_ident_token(&core_combined, "line_ending") {
        return Err("seef-core must expose line_ending on TextBuffer/BufferSnapshot".to_string());
    }

    Ok("LineEnding contract verified in seef-api and seef-core".to_string())
}

/// Checks `T1-F25-01`, `T1-F25-04`, `T1-F25-05` in `crates/seef-lsp/src/`.
pub fn check_lsp_windows_and_uri_rules(root: &Path) -> Result<String, String> {
    let lsp_dir = root.join("crates/seef-lsp");
    let views = collect_crate_sources(&lsp_dir)?;

    let mut combined_with_strings = String::new();
    let mut combined_code = String::new();
    for (file, view) in &views {
        if view.prod_with_strings.contains("\"file://") {
            return Err(format!(
                "forbidden hardcoded \"file://\" concatenation in {}",
                file.display()
            ));
        }
        combined_with_strings.push_str(&view.prod_with_strings);
        combined_with_strings.push('\n');
        combined_code.push_str(&view.prod_code_only);
        combined_code.push('\n');
    }

    let has_silent_helper = contains_ident_token(&combined_code, "configure_silent_command");
    let has_direct_creation_flags = contains_ident_token(&combined_code, "creation_flags")
        && (combined_code.contains("0x08000000")
            || combined_code.contains("0x0800_0000")
            || contains_ident_token(&combined_code, "WINDOWS_CREATE_NO_WINDOW"));

    if !has_silent_helper && !has_direct_creation_flags {
        return Err(
            "seef-lsp must configure Windows CREATE_NO_WINDOW (0x08000000) or call configure_silent_command"
                .to_string(),
        );
    }

    let has_shim_helper = contains_ident_token(&combined_code, "find_executable")
        || contains_ident_token(&combined_code, "find_executable_in_paths");
    let has_explicit_shims = combined_with_strings.contains("\".exe\"")
        && combined_with_strings.contains("\".cmd\"")
        && combined_with_strings.contains("\".bat\"");
    if !has_shim_helper && !has_explicit_shims {
        return Err(
            "seef-lsp must resolve .exe/.cmd/.bat shims or call seef_api::platform::find_executable"
                .to_string(),
        );
    }

    Ok("seef-lsp URI, CREATE_NO_WINDOW, and .exe/.cmd/.bat shim rules verified".to_string())
}

/// Checks `T1-F27-01` in `cargo metadata` JSON.
pub fn check_git_pure_rust_json(meta: &Value) -> Result<String, String> {
    let graph = MetadataGraph::from_json(meta)?;
    if !graph.pkg_by_name.contains_key("seef-git") {
        return Err("missing crate 'seef-git' in cargo metadata".to_string());
    }
    if !graph.direct_dep_names("seef-git").contains(&"gix") {
        return Err("seef-git must directly depend on pure-Rust 'gix'".to_string());
    }
    let trans = graph.transitive_dep_names("seef-git");
    for forbidden in FORBIDDEN_GIT_C_DEPS {
        if trans.contains(forbidden) {
            return Err(format!(
                "seef-git depends transitively on forbidden C/native dep '{forbidden}'"
            ));
        }
    }
    Ok("seef-git uses pure-Rust gix with zero git2/libgit2/openssl/curl/libssh2 deps".to_string())
}

pub fn check_git_pure_rust(root: &Path, ctx: &GuardrailContext) -> Result<String, String> {
    let git_manifest = root.join("crates/seef-git/Cargo.toml");
    if !git_manifest.is_file() {
        return Err(format!("missing {}", git_manifest.display()));
    }
    let meta = ctx.metadata()?;
    check_git_pure_rust_json(meta)
}

/// Checks `T1-F31-01` & `T1-F31-03`: all 9 feature keys in `crates/seef-app/Cargo.toml` and `minimal` composition.
pub fn check_app_feature_flags(root: &Path) -> Result<String, String> {
    let app_toml = parse_toml_file(&root.join("crates/seef-app/Cargo.toml"))?;
    let features = app_toml
        .get("features")
        .and_then(toml::Value::as_table)
        .ok_or_else(|| "crates/seef-app/Cargo.toml missing [features]".to_string())?;

    let mut missing = Vec::new();
    for key in ["default", "minimal"]
        .into_iter()
        .chain(OPTIONAL_APP_FEATURES.iter().copied())
    {
        if !features.contains_key(key) {
            missing.push(key);
        }
    }
    if !missing.is_empty() {
        return Err(format!(
            "crates/seef-app/Cargo.toml [features] missing flags: {}",
            missing.join(", ")
        ));
    }

    let minimal: BTreeSet<&str> = features
        .get("minimal")
        .and_then(toml::Value::as_array)
        .ok_or_else(|| "[features].minimal must be an array".to_string())?
        .iter()
        .filter_map(toml::Value::as_str)
        .collect();

    for req in ["gui-gpui", "syntax", "workspace"] {
        if !minimal.contains(req) {
            return Err(format!("[features].minimal must include '{req}'"));
        }
    }
    for excl in ["lsp", "terminal", "git", "plugins"] {
        if minimal.contains(excl) {
            return Err(format!("[features].minimal must NOT include '{excl}'"));
        }
    }

    Ok("all 9 seef-app feature flags and minimal composition verified".to_string())
}

/// Checks `T1-F10-05` & `T1-F32-05` in `cargo metadata` JSON.
pub fn check_lasso_and_no_ai_coupling_json(meta: &Value) -> Result<String, String> {
    let graph = MetadataGraph::from_json(meta)?;
    if !graph.direct_dep_names("seef-core").contains(&"lasso") {
        return Err("seef-core must depend on 'lasso'".to_string());
    }
    if let Some(lasso_id) = graph.package_id("lasso")
        && let Some(feats) = graph.resolve_features.get(lasso_id)
        && !feats.contains("multi-threaded")
    {
        return Err("lasso must enable 'multi-threaded' feature".to_string());
    }

    for krate in ["seef-core", "seef-ui"] {
        if graph
            .direct_dep_names(krate)
            .iter()
            .any(|d| *d == "seef-ai" || *d == "seef_ai")
            || graph
                .transitive_dep_names(krate)
                .iter()
                .any(|d| *d == "seef-ai" || *d == "seef_ai")
        {
            return Err(format!("forbidden seef-ai dependency in {krate}"));
        }
    }
    Ok("lasso multi-threaded verified; zero seef-ai dependency coupling".to_string())
}

pub fn check_lasso_and_no_ai_coupling(root: &Path, ctx: &GuardrailContext) -> Result<String, String> {
    let root_toml = parse_toml_file(&root.join("Cargo.toml"))?;
    let lasso_spec = root_toml
        .get("workspace")
        .and_then(|w| w.get("dependencies"))
        .and_then(|d| d.get("lasso"));
    let lasso_mt = lasso_spec
        .and_then(|v| v.get("features"))
        .and_then(toml::Value::as_array)
        .is_some_and(|arr| arr.iter().any(|x| x.as_str() == Some("multi-threaded")));
    if !lasso_mt {
        return Err("root [workspace.dependencies].lasso must enable \"multi-threaded\"".to_string());
    }

    let meta = ctx.metadata()?;
    check_lasso_and_no_ai_coupling_json(meta)?;

    for krate in ["seef-core", "seef-ui"] {
        let crate_dir = root.join("crates").join(krate);
        if crate_dir.is_dir() {
            for (file, view) in collect_crate_sources(&crate_dir)? {
                if contains_ident_token(&view.prod_code_only, "seef_ai") {
                    return Err(format!(
                        "forbidden seef_ai coupling in {}",
                        file.display()
                    ));
                }
            }
        }
    }

    Ok("lasso (multi-threaded) and zero seef-ai coupling verified".to_string())
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CiWorkflowSummary {
    pub jobs_found: Vec<String>,
    pub runner_oses: BTreeSet<String>,
    pub run_commands: Vec<String>,
    pub uses_actions: Vec<String>,
    pub toolchain_specs: Vec<String>,
}

fn strip_yaml_comment_outside_quotes(line: &str) -> Result<&str, String> {
    let bytes = line.as_bytes();
    let mut in_single = false;
    let mut in_double = false;
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'\'' if !in_double => in_single = !in_single,
            b'"' if !in_single => in_double = !in_double,
            b'\\' if in_double => {
                i += 1;
            }
            b'#' if !in_single && !in_double => {
                if i == 0 || bytes[i - 1].is_ascii_whitespace() {
                    return Ok(line[..i].trim_end());
                }
            }
            b'\t' if !in_single && !in_double => {
                return Err("YAML contains forbidden unquoted tab character".to_string());
            }
            _ => {}
        }
        i += 1;
    }
    if in_single || in_double {
        return Err(format!("unclosed quote in YAML line: {line}"));
    }
    Ok(line.trim_end())
}

fn unquote_yaml_scalar(raw: &str) -> String {
    let t = raw.trim();
    if t.len() >= 2
        && ((t.starts_with('"') && t.ends_with('"')) || (t.starts_with('\'') && t.ends_with('\'')))
    {
        t[1..t.len() - 1].to_string()
    } else {
        t.to_string()
    }
}

fn split_yaml_key_val(trimmed: &str) -> Option<(&str, &str)> {
    let bytes = trimmed.as_bytes();
    let mut in_single = false;
    let mut in_double = false;
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'\'' if !in_double => in_single = !in_single,
            b'"' if !in_single => in_double = !in_double,
            b'\\' if in_double => i += 1,
            b':' if !in_single
                && !in_double
                && (i + 1 == bytes.len() || bytes[i + 1].is_ascii_whitespace()) =>
            {
                let key = trimmed[..i].trim();
                let val = trimmed[i + 1..].trim();
                if !key.is_empty() {
                    return Some((key, val));
                }
            }
            _ => {}
        }
        i += 1;
    }
    None
}

/// Zero-dependency strict structural YAML parser for `.github/workflows/ci.yml`.
pub fn parse_ci_workflow_yaml(content: &str) -> Result<CiWorkflowSummary, String> {
    if content.trim().is_empty() {
        return Err("ci.yml is empty".to_string());
    }

    let mut summary = CiWorkflowSummary {
        jobs_found: Vec::new(),
        runner_oses: BTreeSet::new(),
        run_commands: Vec::new(),
        uses_actions: Vec::new(),
        toolchain_specs: Vec::new(),
    };

    let lines: Vec<&str> = content.lines().collect();
    let mut i = 0usize;
    let mut has_jobs = false;
    let mut jobs_indent: Option<usize> = None;
    let mut current_job_indent: Option<usize> = None;
    let mut in_matrix_os = false;
    let mut matrix_os_indent = 0usize;

    while i < lines.len() {
        let raw_line = lines[i];
        if raw_line.starts_with('\t')
            || raw_line
                .chars()
                .take_while(|c| *c == ' ' || *c == '\t')
                .any(|c| c == '\t')
        {
            return Err(format!(
                "YAML line {} uses tab indentation",
                i + 1
            ));
        }

        let cleaned = strip_yaml_comment_outside_quotes(raw_line)
            .map_err(|e| format!("YAML line {}: {e}", i + 1))?;
        let trimmed = cleaned.trim();
        if trimmed.is_empty() || trimmed == "---" || trimmed == "..." {
            i += 1;
            continue;
        }

        let indent = cleaned.len() - cleaned.trim_start_matches(' ').len();

        if in_matrix_os && indent <= matrix_os_indent && !trimmed.starts_with('-') {
            in_matrix_os = false;
        }

        if let Some(j_ind) = jobs_indent
            && indent <= j_ind
        {
            jobs_indent = None;
            current_job_indent = None;
        }

        let effective = trimmed.strip_prefix("- ").map(str::trim).unwrap_or(trimmed);

        if in_matrix_os && trimmed.starts_with('-') {
            let item = unquote_yaml_scalar(trimmed.trim_start_matches('-').trim());
            if !item.is_empty() {
                summary.runner_oses.insert(item);
            }
            i += 1;
            continue;
        }

        let Some((raw_key, val)) = split_yaml_key_val(effective) else {
            if trimmed == "-" || trimmed.starts_with("- ") {
                i += 1;
                continue;
            }
            return Err(format!(
                "YAML line {} has invalid syntax (expected key: value or list item): {}",
                i + 1,
                trimmed
            ));
        };
        let key = unquote_yaml_scalar(raw_key);

        if indent == 0 && key == "jobs" {
            has_jobs = true;
            jobs_indent = Some(indent);
            current_job_indent = None;
            i += 1;
            continue;
        }

        if let Some(j_ind) = jobs_indent
            && indent > j_ind
        {
            let is_job_key = match current_job_indent {
                None => {
                    current_job_indent = Some(indent);
                    true
                }
                Some(ji) => indent == ji,
            };
            if is_job_key {
                summary.jobs_found.push(key.clone());
            }
        }

        // Multiline block scalar `|` or `>`
        if val == "|" || val == "|-" || val == "|+" || val == ">" || val == ">-" || val == ">+" {
            let mut block_lines = Vec::new();
            let mut j = i + 1;
            let mut block_indent: Option<usize> = None;
            while j < lines.len() {
                let b_raw = lines[j];
                if b_raw.trim().is_empty() {
                    block_lines.push(String::new());
                    j += 1;
                    continue;
                }
                if b_raw
                    .chars()
                    .take_while(|c| *c == ' ' || *c == '\t')
                    .any(|c| c == '\t')
                {
                    return Err(format!("YAML line {} uses tab indentation", j + 1));
                }
                let b_ind = b_raw.len() - b_raw.trim_start_matches(' ').len();
                if b_ind <= indent {
                    break;
                }
                let base = *block_indent.get_or_insert(b_ind);
                let slice_at = base.min(b_raw.len());
                block_lines.push(b_raw[slice_at..].to_string());
                j += 1;
            }
            if key == "run" {
                summary.run_commands.push(block_lines.join("\n"));
            }
            i = j;
            continue;
        }

        match key.as_str() {
            "runs-on" => {
                let os = unquote_yaml_scalar(val);
                if !os.is_empty() && !os.contains("${{") {
                    summary.runner_oses.insert(os);
                }
            }
            "os" => {
                if val.starts_with('[') {
                    if !val.ends_with(']') {
                        return Err(format!("YAML line {} has unclosed inline list", i + 1));
                    }
                    let inner = &val[1..val.len() - 1];
                    for part in inner.split(',') {
                        let os = unquote_yaml_scalar(part);
                        if !os.is_empty() {
                            summary.runner_oses.insert(os);
                        }
                    }
                } else if val.is_empty() {
                    in_matrix_os = true;
                    matrix_os_indent = indent;
                } else {
                    let os = unquote_yaml_scalar(val);
                    if !os.is_empty() {
                        summary.runner_oses.insert(os);
                    }
                }
            }
            "run" => {
                let cmd = unquote_yaml_scalar(val);
                if !cmd.is_empty() {
                    summary.run_commands.push(cmd);
                }
            }
            "uses" => {
                let act = unquote_yaml_scalar(val);
                if !act.is_empty() {
                    summary.uses_actions.push(act);
                }
            }
            "toolchain" => {
                let tc = unquote_yaml_scalar(val);
                if !tc.is_empty() {
                    summary.toolchain_specs.push(tc);
                }
            }
            _ => {}
        }

        i += 1;
    }

    if !has_jobs || summary.jobs_found.is_empty() {
        return Err("ci.yml must define a non-empty 'jobs:' mapping".to_string());
    }

    Ok(summary)
}

fn is_valid_rust_toolchain_spec(spec: &str) -> bool {
    let lower = spec
        .trim()
        .trim_matches(|c| c == '"' || c == '\'')
        .to_ascii_lowercase();
    let base = lower.split('-').next().unwrap_or(&lower);
    if base == "stable" || base == "beta" || base == "nightly" {
        return true;
    }
    let clean = base.strip_prefix('v').unwrap_or(base);
    let mut parts = clean.split('.');
    let Some(maj) = parts.next().and_then(|s| s.parse::<u32>().ok()) else {
        return false;
    };
    let Some(min) = parts.next().and_then(|s| s.parse::<u32>().ok()) else {
        return false;
    };
    if let Some(patch) = parts.next()
        && patch.parse::<u32>().is_err()
    {
        return false;
    }
    if parts.next().is_some() {
        return false;
    }
    maj > 1 || (maj == 1 && min >= 85)
}

fn strip_shell_comments(script: &str) -> String {
    let mut out_lines = Vec::new();
    for line in script.lines() {
        let bytes = line.as_bytes();
        let mut in_single = false;
        let mut in_double = false;
        let mut i = 0usize;
        let mut cut = line.len();
        while i < bytes.len() {
            match bytes[i] {
                b'\'' if !in_double => in_single = !in_single,
                b'"' if !in_single => in_double = !in_double,
                b'\\' if !in_single => {
                    i += 1;
                }
                b'#' if !in_single
                    && !in_double
                    && (i == 0 || bytes[i - 1].is_ascii_whitespace()) =>
                {
                    cut = i;
                    break;
                }
                _ => {}
            }
            i += 1;
        }
        out_lines.push(line[..cut].trim_end());
    }

    let mut joined_lines: Vec<String> = Vec::new();
    let mut current = String::new();
    for line in out_lines {
        let trimmed_end = line.trim_end();
        if let Some(without_slash) = trimmed_end.strip_suffix('\\')
            && !without_slash.ends_with('\\')
        {
            if !current.is_empty() {
                current.push(' ');
            }
            current.push_str(without_slash.trim());
        } else if !current.is_empty() {
            current.push(' ');
            current.push_str(trimmed_end.trim());
            joined_lines.push(std::mem::take(&mut current));
        } else {
            joined_lines.push(trimmed_end.to_string());
        }
    }
    if !current.is_empty() {
        joined_lines.push(current);
    }
    joined_lines.join("\n")
}

fn split_shell_command_segments(script: &str) -> Vec<String> {
    let stripped = strip_shell_comments(script);
    let mut segments = Vec::new();
    let bytes = stripped.as_bytes();
    let mut in_single = false;
    let mut in_double = false;
    let mut start = 0usize;
    let mut i = 0usize;
    while i < bytes.len() {
        match bytes[i] {
            b'\'' if !in_double => in_single = !in_single,
            b'"' if !in_single => in_double = !in_double,
            b'\\' if !in_single => {
                i += 1;
            }
            b'\n' | b';' if !in_single && !in_double => {
                let seg = stripped[start..i].trim();
                if !seg.is_empty() {
                    segments.push(seg.to_string());
                }
                start = i + 1;
            }
            b'&' if !in_single && !in_double && i + 1 < bytes.len() && bytes[i + 1] == b'&' => {
                let seg = stripped[start..i].trim();
                if !seg.is_empty() {
                    segments.push(seg.to_string());
                }
                i += 1;
                start = i + 1;
            }
            _ => {}
        }
        i += 1;
    }
    let tail = stripped[start..].trim();
    if !tail.is_empty() {
        segments.push(tail.to_string());
    }
    segments
}

fn segment_runs_cargo_workspace_subcommand(segment: &str, subcommand: &str) -> bool {
    let tokens: Vec<&str> = segment.split_whitespace().collect();
    let Some(cargo_idx) = tokens
        .iter()
        .position(|t| *t == "cargo" || *t == "cargo.exe" || t.ends_with("/cargo"))
    else {
        return false;
    };
    let rest = &tokens[cargo_idx + 1..];
    let Some(actual_subcmd) = rest.iter().copied().find(|t| !t.starts_with('+')) else {
        return false;
    };
    actual_subcmd == subcommand && rest.contains(&"--workspace")
}

pub fn check_ci_workflow_file(root: &Path) -> Result<CiWorkflowSummary, String> {
    let ci_path = root.join(".github/workflows/ci.yml");
    if !ci_path.is_file() {
        return Err(format!("missing CI workflow file: {}", ci_path.display()));
    }
    let content = fs::read_to_string(&ci_path)
        .map_err(|e| format!("failed to read {}: {e}", ci_path.display()))?;
    parse_ci_workflow_yaml(&content)
}

pub fn check_ci_runners(summary: &CiWorkflowSummary) -> Result<String, String> {
    let required = ["windows-latest", "ubuntu-latest", "macos-latest"];
    let missing: Vec<&str> = required
        .into_iter()
        .filter(|os| !summary.runner_oses.contains(*os))
        .collect();
    if !missing.is_empty() {
        return Err(format!(
            "ci.yml missing required OS runners: {} (found: {:?})",
            missing.join(", "),
            summary.runner_oses
        ));
    }
    Ok("ci.yml covers windows-latest, ubuntu-latest, and macos-latest".to_string())
}

pub fn check_ci_cargo_commands(summary: &CiWorkflowSummary) -> Result<String, String> {
    let segments: Vec<String> = summary
        .run_commands
        .iter()
        .flat_map(|cmd| split_shell_command_segments(cmd))
        .collect();
    let has_check = segments
        .iter()
        .any(|seg| segment_runs_cargo_workspace_subcommand(seg, "check"));
    let has_test = segments
        .iter()
        .any(|seg| segment_runs_cargo_workspace_subcommand(seg, "test"));
    if !has_check || !has_test {
        return Err(format!(
            "ci.yml must run both 'cargo check --workspace' and 'cargo test --workspace' (checked {} command segments)",
            segments.len()
        ));
    }
    Ok("ci.yml executes cargo check --workspace and cargo test --workspace".to_string())
}

pub fn check_ci_linux_deps(summary: &CiWorkflowSummary) -> Result<String, String> {
    let stripped_joined = summary
        .run_commands
        .iter()
        .map(|cmd| strip_shell_comments(cmd))
        .collect::<Vec<_>>()
        .join("\n");
    let required = ["libx11-dev", "libwayland-dev", "libvulkan-dev"];
    let missing: Vec<&str> = required
        .into_iter()
        .filter(|pkg| !stripped_joined.contains(pkg))
        .collect();
    if !missing.is_empty() {
        return Err(format!(
            "ci.yml missing Ubuntu native dev packages: {}",
            missing.join(", ")
        ));
    }
    Ok("ci.yml installs libx11-dev, libwayland-dev, and libvulkan-dev".to_string())
}

pub fn check_ci_rust_toolchain(summary: &CiWorkflowSummary) -> Result<String, String> {
    let has_action = summary
        .uses_actions
        .iter()
        .any(|u| u.contains("dtolnay/rust-toolchain") || u.contains("actions-rs/toolchain"));

    let action_tag_valid = summary.uses_actions.iter().any(|u| {
        if let Some((_, tag)) = u.split_once('@') {
            is_valid_rust_toolchain_spec(tag)
        } else {
            false
        }
    });
    let spec_valid = summary
        .toolchain_specs
        .iter()
        .any(|s| is_valid_rust_toolchain_spec(s));
    let rustup_valid = summary
        .run_commands
        .iter()
        .flat_map(|cmd| split_shell_command_segments(cmd))
        .any(|seg| {
            let tokens: Vec<&str> = seg.split_whitespace().collect();
            let has_rustup = tokens
                .iter()
                .any(|t| *t == "rustup" || *t == "rustup.exe" || t.ends_with("/rustup"));
            has_rustup && tokens.iter().any(|t| is_valid_rust_toolchain_spec(t))
        });

    if (has_action && (action_tag_valid || spec_valid)) || rustup_valid {
        return Ok("ci.yml configures Rust toolchain compatible with edition 2024".to_string());
    }

    Err("ci.yml missing Rust toolchain setup >= 1.85 or stable".to_string())
}

pub fn check_ci_workflow(root: &Path) -> Result<String, String> {
    let summary = check_ci_workflow_file(root)?;
    check_ci_runners(&summary)?;
    check_ci_cargo_commands(&summary)?;
    check_ci_linux_deps(&summary)?;
    check_ci_rust_toolchain(&summary)?;
    Ok("ci.yml validated across runners, cargo commands, Linux deps, and Rust toolchain".to_string())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn write_file(path: &Path, content: &str) {
        if let Some(p) = path.parent() {
            fs::create_dir_all(p).expect("create parent");
        }
        fs::write(path, content).expect("write file");
    }

    fn build_valid_synthetic_workspace(root: &Path) {
        let root_cargo = r#"[workspace]
resolver = "2"
members = [
    "crates/seef-api",
    "crates/seef-core",
    "crates/seef-syntax",
    "crates/seef-workspace",
    "crates/seef-lsp",
    "crates/seef-term",
    "crates/seef-git",
    "crates/seef-plugins",
    "crates/seef-ui",
    "crates/seef-app",
]

[workspace.package]
version = "0.1.0"
edition = "2024"
license = "Apache-2.0"

[workspace.dependencies]
lasso = { version = "0.7", features = ["multi-threaded"] }

[profile.release]
lto = "thin"
codegen-units = 1
strip = true
opt-level = 3
"#;
        write_file(&root.join("Cargo.toml"), root_cargo);

        for krate in ALL_CRATES {
            let mut extra = String::new();
            if krate == "seef-app" {
                extra.push_str(
                    r#"
[features]
default = ["gui-gpui", "syntax", "workspace", "lsp", "terminal", "git", "plugins"]
minimal = ["gui-gpui", "syntax", "workspace"]
gui-gpui = []
syntax = []
workspace = []
lsp = []
terminal = []
git = []
plugins = []
"#,
                );
            }
            let manifest = format!(
                "[package]\nname = \"{krate}\"\nversion.workspace = true\nedition.workspace = true\nlicense.workspace = true\n{extra}"
            );
            write_file(&root.join("crates").join(krate).join("Cargo.toml"), &manifest);

            let lib_src = match krate {
                "seef-api" => {
                    r#"
pub enum LineEnding { Lf, CrLf }
pub fn cfg_dir() { let _ = ProjectDirs::from("dev", "seef", "seef"); }
"#
                }
                "seef-core" => {
                    r#"
pub fn line_ending() {}
// gpui inside comment should be ignored
#[cfg(test)]
mod tests {
    use gpui::App;
    #[cfg(target_os = "windows")]
    fn test_only() { let _ = "}"; }
}
"#
                }
                "seef-ui" => {
                    r#"
pub fn match_key() { let _ = Modifiers::PRIMARY; }
"#
                }
                "seef-lsp" => {
                    r#"
pub fn spawn() {
    configure_silent_command(&mut cmd);
    let _ = find_executable("rust-analyzer");
}
#[cfg(test)]
mod tests {
    fn uri_fixture() { let _ = "file:///C:/ignored_in_tests"; }
}
"#
                }
                _ => "pub fn ok() {}\n",
            };
            write_file(&root.join("crates").join(krate).join("src/lib.rs"), lib_src);
        }

        write_file(
            &root.join("crates/seef-api/src/input.rs"),
            r#"
pub struct Modifiers;
impl Modifiers {
    #[cfg(target_os = "macos")]
    pub const PRIMARY: u8 = 1;
    #[cfg(not(target_os = "macos"))]
    pub const PRIMARY: u8 = 2;
}
"#,
        );

        write_file(
            &root.join(".github/workflows/ci.yml"),
            r#"name: CI
on: [push, pull_request]
jobs:
  build:
    strategy:
      matrix:
        os: [windows-latest, ubuntu-latest, macos-latest]
    runs-on: ${{ matrix.os }}
    steps:
      - uses: dtolnay/rust-toolchain@stable
      - name: Install Linux deps
        if: matrix.os == 'ubuntu-latest'
        run: sudo apt-get install -y libx11-dev libwayland-dev libvulkan-dev
      - run: cargo check --workspace
      - run: cargo test --workspace
"#,
        );
    }

    fn build_valid_metadata_json() -> Value {
        json!({
            "workspace_members": [
                "seef-api", "seef-core", "seef-syntax", "seef-workspace",
                "seef-lsp", "seef-term", "seef-git", "seef-plugins", "seef-ui", "seef-app"
            ],
            "packages": [
                { "id": "seef-api", "name": "seef-api", "dependencies": [{"name": "flume"}] },
                { "id": "seef-core", "name": "seef-core", "dependencies": [{"name": "seef-api"}, {"name": "lasso"}] },
                { "id": "seef-syntax", "name": "seef-syntax", "dependencies": [{"name": "seef-api"}] },
                { "id": "seef-workspace", "name": "seef-workspace", "dependencies": [{"name": "seef-api"}] },
                { "id": "seef-lsp", "name": "seef-lsp", "dependencies": [{"name": "seef-api"}] },
                { "id": "seef-term", "name": "seef-term", "dependencies": [{"name": "seef-api"}] },
                { "id": "seef-git", "name": "seef-git", "dependencies": [{"name": "seef-api"}, {"name": "gix"}] },
                { "id": "seef-plugins", "name": "seef-plugins", "dependencies": [{"name": "seef-api"}] },
                { "id": "seef-ui", "name": "seef-ui", "dependencies": [{"name": "seef-api"}, {"name": "gpui"}] },
                { "id": "seef-app", "name": "seef-app", "dependencies": [{"name": "seef-api"}, {"name": "seef-ui"}] },
                { "id": "gix", "name": "gix", "dependencies": [] },
                { "id": "gpui", "name": "gpui", "dependencies": [] },
                { "id": "lasso", "name": "lasso", "dependencies": [] },
                { "id": "flume", "name": "flume", "dependencies": [] }
            ],
            "resolve": {
                "nodes": [
                    { "id": "seef-api", "dependencies": ["flume"], "features": [] },
                    { "id": "seef-core", "dependencies": ["seef-api", "lasso"], "features": [] },
                    { "id": "seef-syntax", "dependencies": ["seef-api"], "features": [] },
                    { "id": "seef-workspace", "dependencies": ["seef-api"], "features": [] },
                    { "id": "seef-lsp", "dependencies": ["seef-api"], "features": [] },
                    { "id": "seef-term", "dependencies": ["seef-api"], "features": [] },
                    { "id": "seef-git", "dependencies": ["seef-api", "gix"], "features": [] },
                    { "id": "seef-plugins", "dependencies": ["seef-api"], "features": [] },
                    { "id": "seef-ui", "dependencies": ["seef-api", "gpui"], "features": [] },
                    { "id": "seef-app", "dependencies": ["seef-api", "seef-ui"], "features": [] },
                    { "id": "gix", "dependencies": [], "features": [] },
                    { "id": "gpui", "dependencies": [], "features": [] },
                    { "id": "lasso", "dependencies": [], "features": ["multi-threaded"] },
                    { "id": "flume", "dependencies": [], "features": [] }
                ]
            }
        })
    }

    #[test]
    fn test_rust_source_view_strips_comments_strings_and_cfg_test() {
        let src = r##"
// gpui in line comment
/* gpui in /* nested */ block comment */
pub fn prod() {
    let s = "gpui and ~/.config/seef and }";
    let r = r#"file://raw"#;
    let id = r#type;
    let c = '"';
    let _lifetime: &'static str = s;
}
#[cfg(test)]
mod tests {
    use gpui::App;
    fn inside_test() {
        let b = "}";
        let _ = b;
    }
}
"##;
        let view = RustSourceView::parse(src);
        assert!(view.prod_with_strings.contains("~/.config/seef"));
        assert!(view.prod_with_strings.contains("file://raw"));
        assert!(!view.prod_with_strings.contains("use gpui::App"));

        assert!(!contains_ident_token(&view.prod_code_only, "gpui"));
        assert!(!view.prod_code_only.contains("~/.config/seef"));
        assert!(!view.prod_code_only.contains("file://raw"));
        assert!(view.prod_code_only.contains("r#type"));
        assert!(view.prod_code_only.contains("'static"));
    }

    #[test]
    fn test_guardrails_positive_synthetic_workspace() {
        let tmp = tempfile::tempdir().expect("tempdir");
        build_valid_synthetic_workspace(tmp.path());
        let meta = build_valid_metadata_json();
        let ctx = GuardrailContext {
            workspace_root: tmp.path().to_path_buf(),
            metadata: Some(meta.clone()),
            metadata_error: None,
        };

        check_workspace_manifest(tmp.path(), &ctx).expect("manifest");
        check_base_dependency_topology(&ctx).expect("topology");
        check_gpui_isolation(tmp.path(), &ctx).expect("gpui isolation");
        check_hexagonal_isolation(tmp.path(), &ctx).expect("hexagonal");
        check_seef_core_os_agnostic(tmp.path()).expect("os agnostic");
        check_no_hardcoded_config_paths(tmp.path()).expect("config paths");
        check_primary_modifier_abstraction(tmp.path()).expect("primary mod");
        check_line_ending_contract(tmp.path()).expect("line ending");
        check_lsp_windows_and_uri_rules(tmp.path()).expect("lsp rules");
        check_git_pure_rust(tmp.path(), &ctx).expect("git pure rust");
        check_app_feature_flags(tmp.path()).expect("app flags");
        check_lasso_and_no_ai_coupling(tmp.path(), &ctx).expect("lasso & ai");
        check_ci_workflow(tmp.path()).expect("ci workflow");
    }

    #[test]
    fn test_guardrails_negative_gpui_in_core_prod_fails() {
        let tmp = tempfile::tempdir().expect("tempdir");
        build_valid_synthetic_workspace(tmp.path());
        write_file(
            &tmp.path().join("crates/seef-core/src/lib.rs"),
            "use gpui::App;\npub fn line_ending() {}\n",
        );
        let ctx = GuardrailContext {
            workspace_root: tmp.path().to_path_buf(),
            metadata: Some(build_valid_metadata_json()),
            metadata_error: None,
        };
        let err = check_gpui_isolation(tmp.path(), &ctx).expect_err("must reject gpui in core");
        assert!(err.contains("gpui"));
    }

    #[test]
    fn test_guardrails_negative_peer_crate_import_fails() {
        let tmp = tempfile::tempdir().expect("tempdir");
        build_valid_synthetic_workspace(tmp.path());
        write_file(
            &tmp.path().join("crates/seef-lsp/src/lib.rs"),
            "use seef_git::Repo;\npub fn spawn() { configure_silent_command(); find_executable(\"a\"); }\n",
        );
        let ctx = GuardrailContext {
            workspace_root: tmp.path().to_path_buf(),
            metadata: Some(build_valid_metadata_json()),
            metadata_error: None,
        };
        let err = check_hexagonal_isolation(tmp.path(), &ctx).expect_err("must reject peer import");
        assert!(err.contains("seef_git"));
    }

    #[test]
    fn test_guardrails_negative_os_specific_seef_core_fails() {
        let tmp = tempfile::tempdir().expect("tempdir");
        build_valid_synthetic_workspace(tmp.path());
        write_file(
            &tmp.path().join("crates/seef-core/src/lib.rs"),
            "#[cfg(target_os = \"windows\")]\npub fn bad() {}\n",
        );
        let err = check_seef_core_os_agnostic(tmp.path()).expect_err("must reject cfg(target_os)");
        assert!(err.contains("target_os"));
    }

    #[test]
    fn test_guardrails_negative_hardcoded_config_path_fails() {
        let tmp = tempfile::tempdir().expect("tempdir");
        build_valid_synthetic_workspace(tmp.path());
        write_file(
            &tmp.path().join("crates/seef-workspace/src/lib.rs"),
            "pub fn bad_cfg() -> &'static str { \"~/.config/seef\" }\n",
        );
        let err = check_no_hardcoded_config_paths(tmp.path()).expect_err("must reject ~/.config/seef");
        assert!(err.contains("~/.config/seef"));
    }

    #[test]
    fn test_guardrails_negative_lsp_file_url_and_missing_silent_spawn_fail() {
        let tmp = tempfile::tempdir().expect("tempdir");
        build_valid_synthetic_workspace(tmp.path());
        write_file(
            &tmp.path().join("crates/seef-lsp/src/lib.rs"),
            "pub fn uri(p: &str) -> String { format!(\"file://{}\", p) }\n",
        );
        let err1 = check_lsp_windows_and_uri_rules(tmp.path()).expect_err("must reject file://");
        assert!(err1.contains("file://"));

        write_file(
            &tmp.path().join("crates/seef-lsp/src/lib.rs"),
            "pub fn uri() { let _ = find_executable(\"a\"); }\n",
        );
        let err2 =
            check_lsp_windows_and_uri_rules(tmp.path()).expect_err("must require silent spawn");
        assert!(err2.contains("CREATE_NO_WINDOW"));
    }

    #[test]
    fn test_guardrails_negative_git_c_deps_in_metadata_fail() {
        for bad_dep in ["libgit2-sys", "git2", "openssl-sys"] {
            let mut meta = build_valid_metadata_json();
            meta["packages"]
                .as_array_mut()
                .unwrap()
                .push(json!({ "id": bad_dep, "name": bad_dep, "dependencies": [] }));
            let nodes = meta["resolve"]["nodes"].as_array_mut().unwrap();
            nodes.push(json!({ "id": bad_dep, "dependencies": [], "features": [] }));
            nodes[6]["dependencies"]
                .as_array_mut()
                .unwrap()
                .push(json!(bad_dep));

            let err = check_git_pure_rust_json(&meta)
                .expect_err("must reject C git dependency");
            assert!(err.contains(bad_dep), "error for {bad_dep}: {err}");
        }
    }

    #[test]
    fn test_guardrails_negative_ci_workflow_violations_fail() {
        let tmp = tempfile::tempdir().expect("tempdir");
        build_valid_synthetic_workspace(tmp.path());

        // Missing macos-latest
        write_file(
            &tmp.path().join(".github/workflows/ci.yml"),
            "jobs:\n  build:\n    strategy:\n      matrix:\n        os: [windows-latest, ubuntu-latest]\n    steps:\n      - uses: dtolnay/rust-toolchain@stable\n      - run: libx11-dev libwayland-dev libvulkan-dev\n      - run: cargo check --workspace\n      - run: cargo test --workspace\n",
        );
        assert!(check_ci_workflow(tmp.path()).is_err());

        // Missing cargo test --workspace
        write_file(
            &tmp.path().join(".github/workflows/ci.yml"),
            "jobs:\n  build:\n    strategy:\n      matrix:\n        os: [windows-latest, ubuntu-latest, macos-latest]\n    steps:\n      - uses: dtolnay/rust-toolchain@stable\n      - run: libx11-dev libwayland-dev libvulkan-dev\n      - run: cargo check --workspace\n",
        );
        assert!(check_ci_workflow(tmp.path()).is_err());

        // Tab indentation
        write_file(
            &tmp.path().join(".github/workflows/ci.yml"),
            "jobs:\n\tbuild:\n    runs-on: ubuntu-latest\n",
        );
        assert!(check_ci_workflow(tmp.path()).is_err());
    }

    #[test]
    fn test_guardrails_negative_app_missing_plugins_feature_fails() {
        let tmp = tempfile::tempdir().expect("tempdir");
        build_valid_synthetic_workspace(tmp.path());
        write_file(
            &tmp.path().join("crates/seef-app/Cargo.toml"),
            r#"[package]
name = "seef-app"
version = "0.1.0"
edition = "2024"
license = "Apache-2.0"

[features]
default = ["gui-gpui"]
minimal = ["gui-gpui", "syntax", "workspace"]
gui-gpui = []
syntax = []
workspace = []
lsp = []
terminal = []
git = []
"#,
        );
        let err = check_app_feature_flags(tmp.path()).expect_err("must reject missing plugins flag");
        assert!(err.contains("plugins"));
    }

    #[test]
    fn test_guardrails_positive_ci_yaml_scalar_lists_and_rustup_1_87() {
        let tmp = tempfile::tempdir().expect("tempdir");
        build_valid_synthetic_workspace(tmp.path());

        write_file(
            &tmp.path().join(".github/workflows/ci.yml"),
            r#"name: CI
on:
  push:
    branches:
      - main
      - develop
  pull_request:
    branches:
      - main
jobs:
  build:
    strategy:
      matrix:
        os: [windows-latest, ubuntu-latest, macos-latest]
    runs-on: ${{ matrix.os }}
    steps:
      - run: rustup toolchain install 1.87.0 && rustup default 1.87.0
      - name: Install Linux deps
        if: matrix.os == 'ubuntu-latest'
        run: |
          sudo apt-get install -y \
            libx11-dev \
            libwayland-dev \
            libvulkan-dev
      - run: |
          cargo check --workspace
          cargo test --workspace
"#,
        );
        check_ci_workflow(tmp.path()).expect("scalar list branches and rustup 1.87.0 should pass");

        // Rustup 1.84.0 is below edition 2024 minimum 1.85
        let old_summary = parse_ci_workflow_yaml(
            r#"jobs:
  build:
    runs-on: ubuntu-latest
    steps:
      - run: rustup toolchain install 1.84.0
"#,
        )
        .expect("valid yaml");
        assert!(check_ci_rust_toolchain(&old_summary).is_err());

        // Invalid bare non-list line without ':' must still be rejected
        let bare_err = parse_ci_workflow_yaml(
            r#"on:
  push:
    branches:
      main
jobs:
  build:
    runs-on: ubuntu-latest
"#,
        )
        .expect_err("bare scalar without '-' or ':' must fail");
        assert!(bare_err.contains("invalid syntax"));
    }

    #[test]
    fn test_guardrails_negative_ci_sneaky_combined_run_and_commented_pkg_fail() {
        // sneaky_combined_run: multiline block mixes `cargo check --workspace` with `cargo test -p seef-api`
        for cmd in [
            "cargo check --workspace\ncargo test -p seef-api",
            "cargo check --workspace && cargo test -p seef-api",
            "cargo check --workspace; cargo test -p seef-api",
            "cargo check --workspace\n# cargo test --workspace",
        ] {
            let summary = CiWorkflowSummary {
                jobs_found: vec!["build".to_string()],
                runner_oses: ["windows-latest", "ubuntu-latest", "macos-latest"]
                    .into_iter()
                    .map(str::to_string)
                    .collect(),
                run_commands: vec![cmd.to_string()],
                uses_actions: vec!["dtolnay/rust-toolchain@stable".to_string()],
                toolchain_specs: Vec::new(),
            };
            assert!(
                check_ci_cargo_commands(&summary).is_err(),
                "sneaky combined run should fail: {cmd}"
            );
        }

        // sneaky_commented_pkg: `# libvulkan-dev` comment inside run: |
        let tmp = tempfile::tempdir().expect("tempdir");
        build_valid_synthetic_workspace(tmp.path());
        write_file(
            &tmp.path().join(".github/workflows/ci.yml"),
            r#"jobs:
  build:
    strategy:
      matrix:
        os: [windows-latest, ubuntu-latest, macos-latest]
    runs-on: ${{ matrix.os }}
    steps:
      - uses: dtolnay/rust-toolchain@stable
      - run: |
          sudo apt-get install -y libx11-dev libwayland-dev
          # libvulkan-dev
      - run: |
          cargo check --workspace
          cargo test --workspace
"#,
        );
        let summary = check_ci_workflow_file(tmp.path()).expect("valid yaml");
        let err = check_ci_linux_deps(&summary).expect_err("commented package must fail");
        assert!(err.contains("libvulkan-dev"));
    }
}
