use anyhow::{Context, Result, bail};
use serde_json::{Value, json};
use std::collections::HashMap;
use std::fs::{self, OpenOptions};
use std::io::{self, BufRead, BufReader, BufWriter, Write};
use std::path::{Path, PathBuf};

const MAX_FRAME_BYTES: usize = 64 * 1024 * 1024;

#[derive(Debug, Clone, Default)]
pub struct MockLspOptions {
    pub ignore_shutdown: bool,
    pub log_path: Option<PathBuf>,
}

pub fn read_frame<R: BufRead>(reader: &mut R) -> Result<Option<Value>> {
    let mut content_length: Option<usize> = None;
    let mut header_count = 0usize;

    loop {
        let mut line = String::new();
        let n = reader
            .read_line(&mut line)
            .context("failed to read LSP header line")?;
        if n == 0 {
            if header_count == 0 {
                return Ok(None);
            }
            bail!("unexpected EOF before LSP header terminator");
        }
        if !line.ends_with("\r\n") {
            bail!("malformed LSP header line (missing CRLF): {:?}", line);
        }
        let trimmed = &line[..line.len() - 2];
        if trimmed.is_empty() {
            break;
        }
        header_count += 1;
        let (name, value) = trimmed
            .split_once(':')
            .ok_or_else(|| anyhow::anyhow!("malformed LSP header (missing ':'): {:?}", trimmed))?;
        if name.trim().eq_ignore_ascii_case("content-length") {
            let parsed: usize = value.trim().parse().with_context(|| {
                format!("invalid Content-Length header value: {:?}", value.trim())
            })?;
            if parsed > MAX_FRAME_BYTES {
                bail!("Content-Length {} exceeds limit {}", parsed, MAX_FRAME_BYTES);
            }
            if let Some(prev) = content_length
                && prev != parsed
            {
                bail!("conflicting Content-Length headers: {} vs {}", prev, parsed);
            }
            content_length = Some(parsed);
        }
    }

    let len = content_length.ok_or_else(|| anyhow::anyhow!("missing Content-Length header"))?;
    let mut payload = vec![0u8; len];
    reader
        .read_exact(&mut payload)
        .with_context(|| format!("unexpected EOF reading {} bytes of LSP payload", len))?;

    let value: Value =
        serde_json::from_slice(&payload).context("invalid JSON in LSP frame payload")?;
    Ok(Some(value))
}

pub fn write_frame<W: Write>(writer: &mut W, msg: &Value) -> Result<()> {
    let body = serde_json::to_vec(msg).context("failed to serialize JSON-RPC message")?;
    write!(writer, "Content-Length: {}\r\n\r\n", body.len())
        .context("failed to write LSP frame header")?;
    writer
        .write_all(&body)
        .context("failed to write LSP frame body")?;
    writer.flush().context("failed to flush LSP frame")?;
    Ok(())
}

pub struct MockLspServer {
    options: MockLspOptions,
    initialized: bool,
    shutdown_requested: bool,
    documents: HashMap<String, String>,
}

impl MockLspServer {
    pub fn new(options: MockLspOptions) -> Self {
        Self {
            options,
            initialized: false,
            shutdown_requested: false,
            documents: HashMap::new(),
        }
    }

    pub fn is_initialized(&self) -> bool {
        self.initialized
    }

    pub fn shutdown_requested(&self) -> bool {
        self.shutdown_requested
    }

    pub fn documents(&self) -> &HashMap<String, String> {
        &self.documents
    }

    fn log_line(&self, line: &str) {
        if let Some(path) = &self.options.log_path
            && let Ok(mut file) = OpenOptions::new().create(true).append(true).open(path)
        {
            let _ = writeln!(file, "{line}");
        }
    }

    /// Handles one incoming JSON-RPC message.
    /// Returns `(outbound_messages, should_exit_code)`.
    pub fn handle_message(&mut self, msg: &Value) -> (Vec<Value>, Option<i32>) {
        let method = msg.get("method").and_then(Value::as_str);
        let id = msg.get("id").cloned();
        let params = msg.get("params").cloned().unwrap_or(Value::Null);

        if let Some(m) = method {
            self.log_line(&format!("RECV {m}"));
        }

        match method {
            Some("initialize") => {
                let resp = json!({
                    "jsonrpc": "2.0",
                    "id": id.unwrap_or(Value::Null),
                    "result": {
                        "capabilities": {
                            "textDocumentSync": 1,
                            "hoverProvider": true,
                            "definitionProvider": true,
                            "completionProvider": {
                                "resolveProvider": false,
                                "triggerCharacters": [".", ":"]
                            }
                        },
                        "serverInfo": {
                            "name": "seef-mock-lsp",
                            "version": "0.1.0"
                        }
                    }
                });
                (vec![resp], None)
            }
            Some("initialized") => {
                self.initialized = true;
                (Vec::new(), None)
            }
            Some("textDocument/didOpen") => {
                let uri = params
                    .pointer("/textDocument/uri")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                let text = params
                    .pointer("/textDocument/text")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                let diags = compute_diagnostics(&text);
                self.documents.insert(uri.clone(), text);
                (vec![publish_diagnostics_notification(&uri, diags)], None)
            }
            Some("textDocument/didChange") => {
                let uri = params
                    .pointer("/textDocument/uri")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                let mut current = self.documents.get(&uri).cloned().unwrap_or_default();
                if let Some(changes) = params.get("contentChanges").and_then(Value::as_array) {
                    for change in changes {
                        let new_text = change
                            .get("text")
                            .and_then(Value::as_str)
                            .unwrap_or_default();
                        if let Some(range) = change.get("range") {
                            current = apply_incremental_change(&current, range, new_text);
                        } else {
                            current = new_text.to_string();
                        }
                    }
                }
                let diags = compute_diagnostics(&current);
                self.documents.insert(uri.clone(), current);
                (vec![publish_diagnostics_notification(&uri, diags)], None)
            }
            Some("textDocument/didSave") => {
                let uri = params
                    .pointer("/textDocument/uri")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                if let Some(text) = params.get("text").and_then(Value::as_str) {
                    self.documents.insert(uri.clone(), text.to_string());
                }
                let text = self.documents.get(&uri).map(String::as_str).unwrap_or("");
                let diags = compute_diagnostics(text);
                (vec![publish_diagnostics_notification(&uri, diags)], None)
            }
            Some("textDocument/didClose") => {
                let uri = params
                    .pointer("/textDocument/uri")
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_string();
                self.documents.remove(&uri);
                (
                    vec![publish_diagnostics_notification(&uri, Vec::new())],
                    None,
                )
            }
            Some("textDocument/hover") => {
                let uri = params
                    .pointer("/textDocument/uri")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let line = params
                    .pointer("/position/line")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                let character = params
                    .pointer("/position/character")
                    .and_then(Value::as_u64)
                    .unwrap_or(0);
                let resp = json!({
                    "jsonrpc": "2.0",
                    "id": id.unwrap_or(Value::Null),
                    "result": {
                        "contents": {
                            "kind": "markdown",
                            "value": format!("Mock hover for `{}` at {}:{}", uri, line, character)
                        },
                        "range": {
                            "start": { "line": line, "character": character },
                            "end": { "line": line, "character": character + 1 }
                        }
                    }
                });
                (vec![resp], None)
            }
            Some("textDocument/definition") => {
                let uri = params
                    .pointer("/textDocument/uri")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let resp = json!({
                    "jsonrpc": "2.0",
                    "id": id.unwrap_or(Value::Null),
                    "result": {
                        "uri": uri,
                        "range": {
                            "start": { "line": 0, "character": 0 },
                            "end": { "line": 0, "character": 1 }
                        }
                    }
                });
                (vec![resp], None)
            }
            Some("textDocument/completion") => {
                let resp = json!({
                    "jsonrpc": "2.0",
                    "id": id.unwrap_or(Value::Null),
                    "result": {
                        "isIncomplete": false,
                        "items": [
                            {
                                "label": "seef_mock_fn",
                                "kind": 3,
                                "detail": "fn() -> ()",
                                "insertText": "seef_mock_fn()"
                            },
                            {
                                "label": "seef_mock_var",
                                "kind": 6,
                                "detail": "usize",
                                "insertText": "seef_mock_var"
                            }
                        ]
                    }
                });
                (vec![resp], None)
            }
            Some("shutdown") => {
                if self.options.ignore_shutdown {
                    self.log_line("IGNORED shutdown");
                    (Vec::new(), None)
                } else {
                    self.shutdown_requested = true;
                    let resp = json!({
                        "jsonrpc": "2.0",
                        "id": id.unwrap_or(Value::Null),
                        "result": Value::Null
                    });
                    (vec![resp], None)
                }
            }
            Some("exit") => {
                if self.options.ignore_shutdown {
                    self.log_line("IGNORED exit");
                    (Vec::new(), None)
                } else {
                    let code = if self.shutdown_requested { 0 } else { 1 };
                    (Vec::new(), Some(code))
                }
            }
            Some(other) => {
                if let Some(req_id) = id {
                    let resp = json!({
                        "jsonrpc": "2.0",
                        "id": req_id,
                        "error": {
                            "code": -32601,
                            "message": format!("Method not found: {}", other)
                        }
                    });
                    (vec![resp], None)
                } else {
                    (Vec::new(), None)
                }
            }
            None => (Vec::new(), None),
        }
    }
}

pub fn serve_stream<R: BufRead, W: Write>(
    reader: &mut R,
    writer: &mut W,
    options: MockLspOptions,
) -> Result<i32> {
    let mut server = MockLspServer::new(options);
    while let Some(msg) = read_frame(reader)? {
        let (outbound, exit_code) = server.handle_message(&msg);
        for out in &outbound {
            write_frame(writer, out)?;
        }
        if let Some(code) = exit_code {
            return Ok(code);
        }
    }
    let _ = server.shutdown_requested();
    Ok(0)
}

pub fn serve_stdio(options: MockLspOptions) -> Result<i32> {
    let stdin = io::stdin();
    let stdout = io::stdout();
    let mut reader = BufReader::new(stdin.lock());
    let mut writer = BufWriter::new(stdout.lock());
    serve_stream(&mut reader, &mut writer, options)
}

pub fn write_mock_lsp_shim(
    dir: &Path,
    exe_path: &Path,
    log_path: Option<&Path>,
    ignore_shutdown: bool,
) -> Result<PathBuf> {
    if cfg!(windows) {
        write_mock_lsp_cmd_shim(dir, exe_path, log_path, ignore_shutdown)
    } else {
        write_mock_lsp_sh_shim(dir, exe_path, log_path, ignore_shutdown)
    }
}

pub fn write_mock_lsp_cmd_shim(
    dir: &Path,
    exe_path: &Path,
    log_path: Option<&Path>,
    ignore_shutdown: bool,
) -> Result<PathBuf> {
    fs::create_dir_all(dir)?;
    let shim_path = dir.join("mock-lsp.cmd");
    let mut args = vec!["--mock-lsp-stdio".to_string()];
    if let Some(log) = log_path {
        args.push("--log".to_string());
        args.push(format!("\"{}\"", log.display()));
    }
    if ignore_shutdown {
        args.push("--ignore-shutdown".to_string());
    }
    let content = format!(
        "@echo off\r\n\"{}\" {} %*\r\n",
        exe_path.display(),
        args.join(" ")
    );
    fs::write(&shim_path, content).context("failed to write mock-lsp.cmd shim")?;
    Ok(shim_path)
}

pub fn write_mock_lsp_sh_shim(
    dir: &Path,
    exe_path: &Path,
    log_path: Option<&Path>,
    ignore_shutdown: bool,
) -> Result<PathBuf> {
    fs::create_dir_all(dir)?;
    let shim_path = dir.join("mock-lsp.sh");
    let mut args = vec!["--mock-lsp-stdio".to_string()];
    if let Some(log) = log_path {
        args.push("--log".to_string());
        args.push(format!("\"{}\"", log.display()));
    }
    if ignore_shutdown {
        args.push("--ignore-shutdown".to_string());
    }
    let content = format!(
        "#!/bin/sh\nexec \"{}\" {} \"$@\"\n",
        exe_path.display(),
        args.join(" ")
    );
    fs::write(&shim_path, content).context("failed to write mock-lsp.sh shim")?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let mut perms = fs::metadata(&shim_path)?.permissions();
        perms.set_mode(0o755);
        fs::set_permissions(&shim_path, perms)?;
    }
    Ok(shim_path)
}

pub fn resolve_seef_e2e_binary() -> Result<PathBuf> {
    if let Ok(exe) = std::env::current_exe() {
        let stem = exe
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or_default();
        let in_deps = exe
            .parent()
            .and_then(|p| p.file_name())
            .and_then(|s| s.to_str())
            == Some("deps");
        if stem == "seef-e2e" && !in_deps && exe.is_file() {
            return Ok(exe);
        }
        if let Some(target_profile_dir) = exe
            .parent()
            .and_then(|p| if in_deps { p.parent() } else { Some(p) })
        {
            let bin_name = if cfg!(windows) {
                "seef-e2e.exe"
            } else {
                "seef-e2e"
            };
            let sibling = target_profile_dir.join(bin_name);
            if sibling.is_file() {
                return Ok(sibling);
            }
        }
    }

    let manifest_dir = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    let manifest_path = manifest_dir.join("Cargo.toml");
    let cargo = crate::harness::resolve_cargo_executable();
    let status = std::process::Command::new(&cargo)
        .args(["build", "--bin", "seef-e2e", "--manifest-path"])
        .arg(&manifest_path)
        .status()
        .context("failed to build seef-e2e binary for mock LSP child test")?;
    if !status.success() {
        bail!("cargo build --bin seef-e2e failed with status {status}");
    }

    let bin_name = if cfg!(windows) {
        "seef-e2e.exe"
    } else {
        "seef-e2e"
    };
    let built = manifest_dir.join("target").join("debug").join(bin_name);
    if built.is_file() {
        return Ok(built);
    }
    bail!(
        "seef-e2e binary not found after build at {}",
        built.display()
    );
}

fn publish_diagnostics_notification(uri: &str, diagnostics: Vec<Value>) -> Value {
    json!({
        "jsonrpc": "2.0",
        "method": "textDocument/publishDiagnostics",
        "params": {
            "uri": uri,
            "diagnostics": diagnostics
        }
    })
}

fn compute_diagnostics(text: &str) -> Vec<Value> {
    let mut diags = Vec::new();
    for (line_idx, line) in text.split('\n').enumerate() {
        let line = line.strip_suffix('\r').unwrap_or(line);
        for (marker, severity, message) in [
            ("ERROR_DIAG", 1u64, "Mock error diagnostic: ERROR_DIAG"),
            ("WARN_DIAG", 2u64, "Mock warning diagnostic: WARN_DIAG"),
        ] {
            let mut search_from = 0usize;
            while let Some(rel) = line[search_from..].find(marker) {
                let byte_start = search_from + rel;
                let byte_end = byte_start + marker.len();
                let start_col = line[..byte_start].encode_utf16().count();
                let end_col = line[..byte_end].encode_utf16().count();
                diags.push(json!({
                    "range": {
                        "start": { "line": line_idx, "character": start_col },
                        "end": { "line": line_idx, "character": end_col }
                    },
                    "severity": severity,
                    "source": "seef-mock-lsp",
                    "message": message
                }));
                search_from = byte_end;
            }
        }
    }
    diags
}

fn apply_incremental_change(text: &str, range: &Value, new_text: &str) -> String {
    let start_line = range
        .pointer("/start/line")
        .and_then(Value::as_u64)
        .unwrap_or(0) as usize;
    let start_char = range
        .pointer("/start/character")
        .and_then(Value::as_u64)
        .unwrap_or(0) as usize;
    let end_line = range
        .pointer("/end/line")
        .and_then(Value::as_u64)
        .unwrap_or(0) as usize;
    let end_char = range
        .pointer("/end/character")
        .and_then(Value::as_u64)
        .unwrap_or(0) as usize;

    let start_offset = line_col_to_byte_offset(text, start_line, start_char);
    let end_offset = line_col_to_byte_offset(text, end_line, end_char);
    let (s, e) = if start_offset <= end_offset {
        (start_offset, end_offset)
    } else {
        (end_offset, start_offset)
    };

    let mut out = String::with_capacity(text.len() + new_text.len());
    out.push_str(&text[..s]);
    out.push_str(new_text);
    out.push_str(&text[e..]);
    out
}

fn line_col_to_byte_offset(text: &str, target_line: usize, target_utf16_col: usize) -> usize {
    let mut line_start = 0usize;
    for (idx, segment) in text.split_inclusive('\n').enumerate() {
        if idx == target_line {
            let mut utf16_acc = 0usize;
            for (byte_i, ch) in segment.char_indices() {
                if ch == '\n' || ch == '\r' || utf16_acc >= target_utf16_col {
                    return line_start + byte_i;
                }
                utf16_acc += ch.len_utf16();
            }
            return line_start + segment.len();
        }
        line_start += segment.len();
    }
    text.len()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use std::process::{Command, Stdio};

    fn encode_frames(messages: &[Value]) -> Vec<u8> {
        let mut buf = Vec::new();
        for m in messages {
            write_frame(&mut buf, m).expect("write_frame");
        }
        buf
    }

    fn decode_all_frames(bytes: &[u8]) -> Result<Vec<Value>> {
        let mut cursor = Cursor::new(bytes);
        let mut out = Vec::new();
        while let Some(v) = read_frame(&mut cursor)? {
            out.push(v);
        }
        Ok(out)
    }

    #[test]
    fn test_frame_roundtrip_ascii_and_utf8() {
        let msgs = vec![
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize"}),
            json!({"jsonrpc": "2.0", "id": 2, "result": {"text": "héllo 🚀 日本語"}}),
        ];
        let wire = encode_frames(&msgs);
        let decoded = decode_all_frames(&wire).expect("frames should decode cleanly");
        assert_eq!(decoded, msgs);
    }

    #[test]
    fn test_rejects_malformed_frames() {
        // 1. Missing Content-Length
        let mut r = Cursor::new(b"X-Other: 123\r\n\r\n{}".as_slice());
        assert!(read_frame(&mut r).is_err());

        // 2. Non-numeric Content-Length
        let mut r = Cursor::new(b"Content-Length: abc\r\n\r\n{}".as_slice());
        assert!(read_frame(&mut r).is_err());

        // 3. Missing CRLF (bare LF)
        let mut r = Cursor::new(b"Content-Length: 2\n\n{}".as_slice());
        assert!(read_frame(&mut r).is_err());

        // 4. Truncated body
        let mut r = Cursor::new(b"Content-Length: 20\r\n\r\n{}".as_slice());
        assert!(read_frame(&mut r).is_err());

        // 5. Invalid JSON payload
        let mut r = Cursor::new(b"Content-Length: 3\r\n\r\n{bad".as_slice());
        assert!(read_frame(&mut r).is_err());
    }

    #[test]
    fn test_in_process_lsp_lifecycle_and_diagnostics() {
        let uri = "file:///C:/workspace/main.rs";
        let requests = vec![
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}}),
            json!({"jsonrpc": "2.0", "method": "initialized", "params": {}}),
            json!({
                "jsonrpc": "2.0",
                "method": "textDocument/didOpen",
                "params": {
                    "textDocument": {
                        "uri": uri,
                        "languageId": "rust",
                        "version": 1,
                        "text": "fn main() {\n    // ERROR_DIAG\n    // WARN_DIAG\n}\n"
                    }
                }
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 2,
                "method": "textDocument/hover",
                "params": { "textDocument": { "uri": uri }, "position": { "line": 1, "character": 4 } }
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 3,
                "method": "textDocument/definition",
                "params": { "textDocument": { "uri": uri }, "position": { "line": 1, "character": 4 } }
            }),
            json!({
                "jsonrpc": "2.0",
                "id": 4,
                "method": "textDocument/completion",
                "params": { "textDocument": { "uri": uri }, "position": { "line": 1, "character": 4 } }
            }),
            json!({
                "jsonrpc": "2.0",
                "method": "textDocument/didChange",
                "params": {
                    "textDocument": { "uri": uri, "version": 2 },
                    "contentChanges": [{ "text": "fn main() {}\n" }]
                }
            }),
            json!({
                "jsonrpc": "2.0",
                "method": "textDocument/didSave",
                "params": { "textDocument": { "uri": uri } }
            }),
            json!({
                "jsonrpc": "2.0",
                "method": "textDocument/didClose",
                "params": { "textDocument": { "uri": uri } }
            }),
            json!({"jsonrpc": "2.0", "id": 5, "method": "shutdown"}),
            json!({"jsonrpc": "2.0", "method": "exit"}),
        ];

        let input = encode_frames(&requests);
        let mut reader = Cursor::new(input);
        let mut output = Vec::new();
        let exit_code = serve_stream(&mut reader, &mut output, MockLspOptions::default())
            .expect("serve_stream should succeed");
        assert_eq!(exit_code, 0);

        let responses = decode_all_frames(&output).expect("responses should decode");
        // initialize(1), didOpen->diag, hover(2), def(3), completion(4), didChange->diag([]), didSave->diag([]), didClose->diag([]), shutdown(5)
        assert_eq!(responses.len(), 9);
        assert_eq!(responses[0]["id"], 1);
        assert_eq!(responses[0]["result"]["capabilities"]["hoverProvider"], true);
        assert_eq!(
            responses[0]["result"]["capabilities"]["definitionProvider"],
            true
        );

        assert_eq!(responses[1]["method"], "textDocument/publishDiagnostics");
        let open_diags = responses[1]["params"]["diagnostics"]
            .as_array()
            .expect("diagnostics array");
        assert_eq!(open_diags.len(), 2);
        assert_eq!(open_diags[0]["severity"], 1);
        assert_eq!(open_diags[1]["severity"], 2);

        let hover_md = responses[2]["result"]["contents"]["value"]
            .as_str()
            .unwrap_or_default();
        assert!(hover_md.contains(uri));

        assert_eq!(responses[3]["result"]["uri"], uri);
        let comp_items = responses[4]["result"]["items"]
            .as_array()
            .expect("completion items");
        assert!(!comp_items.is_empty());

        // didChange cleared diagnostics
        let change_diags = responses[5]["params"]["diagnostics"]
            .as_array()
            .expect("cleared diagnostics");
        assert!(change_diags.is_empty());

        // shutdown ack
        assert_eq!(responses[8]["id"], 5);
        assert!(responses[8]["result"].is_null());
    }

    #[test]
    fn test_ignore_shutdown_mode_skips_shutdown_reply_and_exit() {
        let requests = vec![
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}}),
            json!({"jsonrpc": "2.0", "id": 2, "method": "shutdown"}),
            json!({"jsonrpc": "2.0", "method": "exit"}),
            json!({"jsonrpc": "2.0", "id": 3, "method": "textDocument/completion", "params": {}}),
        ];
        let input = encode_frames(&requests);
        let mut reader = Cursor::new(input);
        let mut output = Vec::new();
        let opts = MockLspOptions {
            ignore_shutdown: true,
            log_path: None,
        };
        let _ = serve_stream(&mut reader, &mut output, opts).expect("serve_stream");
        let responses = decode_all_frames(&output).expect("decode responses");
        // Only initialize (id=1) and completion (id=3) should have produced replies; shutdown & exit ignored.
        assert_eq!(responses.len(), 2);
        assert_eq!(responses[0]["id"], 1);
        assert_eq!(responses[1]["id"], 3);
    }

    #[test]
    fn test_real_child_process_mock_lsp_stdio_and_shim() {
        let bin = resolve_seef_e2e_binary().expect("resolve seef-e2e binary");
        let temp = tempfile::tempdir().expect("temp dir");
        let log_path = temp.path().join("lsp.log");
        let shim = write_mock_lsp_shim(temp.path(), &bin, Some(&log_path), false)
            .expect("write mock-lsp shim");

        let mut cmd = if cfg!(windows) {
            let mut c = Command::new("cmd.exe");
            c.arg("/C").arg(&shim);
            c
        } else {
            Command::new(&shim)
        };

        let mut child = cmd
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .expect("spawn mock LSP via shim");

        let requests = vec![
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize", "params": {}}),
            json!({"jsonrpc": "2.0", "method": "initialized", "params": {}}),
            json!({
                "jsonrpc": "2.0",
                "method": "textDocument/didOpen",
                "params": {
                    "textDocument": { "uri": "file:///test.rs", "text": "let x = ERROR_DIAG;" }
                }
            }),
            json!({"jsonrpc": "2.0", "id": 2, "method": "shutdown"}),
            json!({"jsonrpc": "2.0", "method": "exit"}),
        ];

        {
            let mut stdin = child.stdin.take().expect("child stdin");
            for req in &requests {
                write_frame(&mut stdin, req).expect("write frame to child stdin");
            }
        }

        let output = child.wait_with_output().expect("wait child");
        assert!(
            output.status.success(),
            "child mock LSP failed ({}): {}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        );

        let frames = decode_all_frames(&output.stdout).expect("decode child stdout frames");
        assert_eq!(frames.len(), 3);
        assert_eq!(frames[0]["id"], 1);
        assert_eq!(frames[1]["method"], "textDocument/publishDiagnostics");
        assert_eq!(frames[1]["params"]["diagnostics"][0]["severity"], 1);
        assert_eq!(frames[2]["id"], 2);

        let log_content = fs::read_to_string(&log_path).expect("read log file");
        assert!(log_content.contains("RECV initialize"));
        assert!(log_content.contains("RECV shutdown"));
        assert!(log_content.contains("RECV exit"));
    }
}
