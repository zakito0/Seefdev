use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Arc, Mutex};

use lsp_types::{
    ClientCapabilities, CompletionItem as LspCompletionItem, CompletionParams, CompletionResponse,
    DiagnosticSeverity as LspSeverity, DidChangeTextDocumentParams, DidCloseTextDocumentParams,
    DidOpenTextDocumentParams, DidSaveTextDocumentParams, GotoDefinitionParams,
    GotoDefinitionResponse, Hover, HoverContents, HoverParams, InitializeParams,
    InitializedParams, MarkupContent, PartialResultParams, Position as LspPosition,
    PublishDiagnosticsParams, TextDocumentContentChangeEvent, TextDocumentIdentifier,
    TextDocumentItem, TextDocumentPositionParams, Uri, VersionedTextDocumentIdentifier,
    WorkDoneProgressParams,
};
use seef_api::{
    BufferId, CompletionItem, CoreEvent, Diagnostic, DiagnosticSeverity, EventBus, HoverInfo,
    Location, Position, Revision,
};
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncWrite, BufReader};
use tokio::sync::{mpsc, oneshot};

use crate::transport::{read_rpc_message, write_rpc_message};
use crate::uri::{path_to_uri, uri_to_path};

type PendingMap = Arc<Mutex<HashMap<i64, oneshot::Sender<anyhow::Result<Value>>>>>;
type BufferUriMap = Arc<Mutex<HashMap<BufferId, (Uri, String, i32)>>>;

pub struct LspClient {
    outgoing_tx: mpsc::UnboundedSender<Value>,
    pending: PendingMap,
    next_id: AtomicI64,
    diagnostics_by_uri: Arc<Mutex<HashMap<String, Vec<Diagnostic>>>>,
    uri_to_buffer: Arc<Mutex<HashMap<String, BufferId>>>,
    buffer_to_uri: BufferUriMap,
    _event_bus: Arc<dyn EventBus>,
}

impl LspClient {
    pub fn connect_streams<R, W>(
        reader: R,
        writer: W,
        runtime: &tokio::runtime::Handle,
        event_bus: Arc<dyn EventBus>,
    ) -> Arc<Self>
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        let (outgoing_tx, mut outgoing_rx) = mpsc::unbounded_channel::<Value>();
        let pending: PendingMap = Arc::new(Mutex::new(HashMap::new()));
        let diagnostics_by_uri: Arc<Mutex<HashMap<String, Vec<Diagnostic>>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let uri_to_buffer: Arc<Mutex<HashMap<String, BufferId>>> =
            Arc::new(Mutex::new(HashMap::new()));
        let buffer_to_uri: BufferUriMap = Arc::new(Mutex::new(HashMap::new()));

        let mut writer = writer;
        runtime.spawn(async move {
            while let Some(msg) = outgoing_rx.recv().await {
                if write_rpc_message(&mut writer, &msg).await.is_err() {
                    break;
                }
            }
        });

        let pending_clone = Arc::clone(&pending);
        let diags_clone = Arc::clone(&diagnostics_by_uri);
        let uri_map_clone = Arc::clone(&uri_to_buffer);
        let bus_clone = Arc::clone(&event_bus);
        runtime.spawn(async move {
            let mut buf_reader = BufReader::new(reader);
            while let Ok(Some(msg)) = read_rpc_message(&mut buf_reader).await {
                if let Some(id_val) = msg.get("id")
                    && let Some(id) = id_val.as_i64()
                {
                    let tx = pending_clone
                        .lock()
                        .expect("pending lock poisoned")
                        .remove(&id);
                    if let Some(tx) = tx {
                        if let Some(err) = msg.get("error") {
                            let _ = tx.send(Err(anyhow::anyhow!("LSP error: {err}")));
                        } else {
                            let res = msg.get("result").cloned().unwrap_or(Value::Null);
                            let _ = tx.send(Ok(res));
                        }
                    }
                    continue;
                }

                if msg.get("method").and_then(Value::as_str)
                    == Some("textDocument/publishDiagnostics")
                    && let Some(params_val) = msg.get("params")
                    && let Ok(params) =
                        serde_json::from_value::<PublishDiagnosticsParams>(params_val.clone())
                {
                    let uri_key = params.uri.as_str().to_string();
                    let converted: Vec<Diagnostic> = params
                        .diagnostics
                        .into_iter()
                        .map(convert_diagnostic)
                        .collect();
                    diags_clone
                        .lock()
                        .expect("diags lock poisoned")
                        .insert(uri_key.clone(), converted);
                    if let Some(&buf_id) = uri_map_clone
                        .lock()
                        .expect("uri map lock poisoned")
                        .get(&uri_key)
                    {
                        bus_clone.publish(CoreEvent::DiagnosticsUpdated { id: buf_id });
                    }
                }
            }
        });

        Arc::new(Self {
            outgoing_tx,
            pending,
            next_id: AtomicI64::new(1),
            diagnostics_by_uri,
            uri_to_buffer,
            buffer_to_uri,
            _event_bus: event_bus,
        })
    }

    pub async fn request(&self, method: &str, params: Value) -> anyhow::Result<Value> {
        let id = self.next_id.fetch_add(1, Ordering::SeqCst);
        let (tx, rx) = oneshot::channel();
        self.pending
            .lock()
            .expect("pending lock poisoned")
            .insert(id, tx);
        let payload = json!({
            "jsonrpc": "2.0",
            "id": id,
            "method": method,
            "params": params,
        });
        self.outgoing_tx
            .send(payload)
            .map_err(|_| anyhow::anyhow!("LSP transport closed"))?;
        rx.await
            .map_err(|_| anyhow::anyhow!("LSP response channel dropped"))?
    }

    pub fn notify(&self, method: &str, params: Value) -> anyhow::Result<()> {
        let payload = json!({
            "jsonrpc": "2.0",
            "method": method,
            "params": params,
        });
        self.outgoing_tx
            .send(payload)
            .map_err(|_| anyhow::anyhow!("LSP transport closed"))
    }

    pub async fn initialize(&self, root_path: Option<&Path>) -> anyhow::Result<Value> {
        let _root_uri = root_path.and_then(|p| path_to_uri(p).ok());
        #[allow(deprecated)]
        let params = InitializeParams {
            process_id: Some(std::process::id()),
            root_path: None,
            root_uri: _root_uri,
            initialization_options: None,
            capabilities: ClientCapabilities::default(),
            trace: None,
            workspace_folders: None,
            client_info: None,
            locale: None,
            work_done_progress_params: WorkDoneProgressParams::default(),
        };
        let res = self
            .request("initialize", serde_json::to_value(params)?)
            .await?;
        let _ = self.notify("initialized", serde_json::to_value(InitializedParams {})?);
        Ok(res)
    }

    pub fn did_open(
        &self,
        id: BufferId,
        path: &Path,
        language_id: &str,
        text: String,
    ) -> anyhow::Result<()> {
        let uri = path_to_uri(path)?;
        let uri_key = uri.as_str().to_string();
        self.uri_to_buffer
            .lock()
            .expect("uri map lock poisoned")
            .insert(uri_key, id);
        self.buffer_to_uri
            .lock()
            .expect("buf map lock poisoned")
            .insert(id, (uri.clone(), language_id.to_string(), 1));

        let params = DidOpenTextDocumentParams {
            text_document: TextDocumentItem {
                uri,
                language_id: language_id.to_string(),
                version: 1,
                text,
            },
        };
        self.notify("textDocument/didOpen", serde_json::to_value(params)?)
    }

    pub fn did_change(&self, id: BufferId, revision: Revision, text: String) -> anyhow::Result<()> {
        let mut guard = self.buffer_to_uri.lock().expect("buf map lock poisoned");
        let Some((uri, _lang, version)) = guard.get_mut(&id) else {
            return Ok(());
        };
        *version = (*version).max(revision.0 as i32 + 1);
        let params = DidChangeTextDocumentParams {
            text_document: VersionedTextDocumentIdentifier {
                uri: uri.clone(),
                version: *version,
            },
            content_changes: vec![TextDocumentContentChangeEvent {
                range: None,
                range_length: None,
                text,
            }],
        };
        drop(guard);
        self.notify("textDocument/didChange", serde_json::to_value(params)?)
    }

    pub fn did_save(&self, id: BufferId, path: &Path) -> anyhow::Result<()> {
        let uri = path_to_uri(path)?;
        let _ = id;
        let params = DidSaveTextDocumentParams {
            text_document: TextDocumentIdentifier { uri },
            text: None,
        };
        self.notify("textDocument/didSave", serde_json::to_value(params)?)
    }

    pub fn did_close(&self, id: BufferId) -> anyhow::Result<()> {
        let removed = self
            .buffer_to_uri
            .lock()
            .expect("buf map lock poisoned")
            .remove(&id);
        let Some((uri, _, _)) = removed else {
            return Ok(());
        };
        self.uri_to_buffer
            .lock()
            .expect("uri map lock poisoned")
            .remove(uri.as_str());
        let params = DidCloseTextDocumentParams {
            text_document: TextDocumentIdentifier { uri },
        };
        self.notify("textDocument/didClose", serde_json::to_value(params)?)
    }

    pub async fn hover(&self, id: BufferId, pos: Position) -> anyhow::Result<Option<HoverInfo>> {
        let uri = {
            let guard = self.buffer_to_uri.lock().expect("buf map lock poisoned");
            guard
                .get(&id)
                .map(|(u, _, _)| u.clone())
                .ok_or_else(|| anyhow::anyhow!("buffer not open in LSP: {id:?}"))?
        };
        let params = HoverParams {
            text_document_position_params: TextDocumentPositionParams {
                text_document: TextDocumentIdentifier { uri },
                position: LspPosition {
                    line: pos.line as u32,
                    character: pos.col as u32,
                },
            },
            work_done_progress_params: WorkDoneProgressParams::default(),
        };
        let val = self
            .request("textDocument/hover", serde_json::to_value(params)?)
            .await?;
        if val.is_null() {
            return Ok(None);
        }
        let hover: Hover = serde_json::from_value(val)?;
        let contents = match hover.contents {
            HoverContents::Scalar(ms) => match ms {
                lsp_types::MarkedString::String(s) => s,
                lsp_types::MarkedString::LanguageString(ls) => ls.value,
            },
            HoverContents::Array(arr) => arr
                .into_iter()
                .map(|ms| match ms {
                    lsp_types::MarkedString::String(s) => s,
                    lsp_types::MarkedString::LanguageString(ls) => ls.value,
                })
                .collect::<Vec<_>>()
                .join("\n"),
            HoverContents::Markup(MarkupContent { value, .. }) => value,
        };
        let range = hover.range.map(convert_range);
        Ok(Some(HoverInfo { contents, range }))
    }

    pub async fn goto_definition(
        &self,
        id: BufferId,
        pos: Position,
    ) -> anyhow::Result<Vec<Location>> {
        let uri = {
            let guard = self.buffer_to_uri.lock().expect("buf map lock poisoned");
            guard
                .get(&id)
                .map(|(u, _, _)| u.clone())
                .ok_or_else(|| anyhow::anyhow!("buffer not open in LSP: {id:?}"))?
        };
        let params = GotoDefinitionParams {
            text_document_position_params: TextDocumentPositionParams {
                text_document: TextDocumentIdentifier { uri },
                position: LspPosition {
                    line: pos.line as u32,
                    character: pos.col as u32,
                },
            },
            work_done_progress_params: WorkDoneProgressParams::default(),
            partial_result_params: PartialResultParams::default(),
        };
        let val = self
            .request("textDocument/definition", serde_json::to_value(params)?)
            .await?;
        if val.is_null() {
            return Ok(Vec::new());
        }
        let resp: GotoDefinitionResponse = serde_json::from_value(val)?;
        let locs = match resp {
            GotoDefinitionResponse::Scalar(l) => vec![l],
            GotoDefinitionResponse::Array(arr) => arr,
            GotoDefinitionResponse::Link(links) => links
                .into_iter()
                .map(|link| lsp_types::Location {
                    uri: link.target_uri,
                    range: link.target_selection_range,
                })
                .collect(),
        };
        Ok(locs
            .into_iter()
            .filter_map(|l| {
                uri_to_path(&l.uri).ok().map(|path| Location {
                    path,
                    range: convert_range(l.range),
                })
            })
            .collect())
    }

    pub async fn completions(
        &self,
        id: BufferId,
        pos: Position,
    ) -> anyhow::Result<Vec<CompletionItem>> {
        let uri = {
            let guard = self.buffer_to_uri.lock().expect("buf map lock poisoned");
            guard
                .get(&id)
                .map(|(u, _, _)| u.clone())
                .ok_or_else(|| anyhow::anyhow!("buffer not open in LSP: {id:?}"))?
        };
        let params = CompletionParams {
            text_document_position: TextDocumentPositionParams {
                text_document: TextDocumentIdentifier { uri },
                position: LspPosition {
                    line: pos.line as u32,
                    character: pos.col as u32,
                },
            },
            work_done_progress_params: WorkDoneProgressParams::default(),
            partial_result_params: PartialResultParams::default(),
            context: None,
        };
        let val = self
            .request("textDocument/completion", serde_json::to_value(params)?)
            .await?;
        if val.is_null() {
            return Ok(Vec::new());
        }
        let resp: CompletionResponse = serde_json::from_value(val)?;
        let items: Vec<LspCompletionItem> = match resp {
            CompletionResponse::Array(items) => items,
            CompletionResponse::List(list) => list.items,
        };
        Ok(items
            .into_iter()
            .map(|item| CompletionItem {
                label: item.label,
                detail: item.detail,
                insert_text: item.insert_text,
            })
            .collect())
    }

    pub fn diagnostics_for_buffer(&self, id: BufferId) -> Vec<Diagnostic> {
        let uri_key = {
            let guard = self.buffer_to_uri.lock().expect("buf map lock poisoned");
            guard.get(&id).map(|(u, _, _)| u.as_str().to_string())
        };
        let Some(key) = uri_key else {
            return Vec::new();
        };
        self.diagnostics_by_uri
            .lock()
            .expect("diags lock poisoned")
            .get(&key)
            .cloned()
            .unwrap_or_default()
    }

    pub fn all_diagnostics(&self) -> Vec<(BufferId, Vec<Diagnostic>)> {
        let buf_map = self.buffer_to_uri.lock().expect("buf map lock poisoned");
        let diags = self.diagnostics_by_uri.lock().expect("diags lock poisoned");
        buf_map
            .iter()
            .filter_map(|(&id, (uri, _, _))| {
                diags
                    .get(uri.as_str())
                    .map(|list| (id, list.clone()))
            })
            .collect()
    }

    pub async fn shutdown(&self) {
        let _ = self.request("shutdown", Value::Null).await;
        let _ = self.notify("exit", Value::Null);
    }

    pub fn handles_path(path: &Path) -> bool {
        crate::spawn::default_server_spec_for_path(path).is_some()
    }

    pub fn canonical_path(path: &Path) -> PathBuf {
        path.to_path_buf()
    }
}

fn convert_range(r: lsp_types::Range) -> std::ops::Range<Position> {
    Position {
        line: r.start.line as usize,
        col: r.start.character as usize,
    }..Position {
        line: r.end.line as usize,
        col: r.end.character as usize,
    }
}

fn convert_diagnostic(d: lsp_types::Diagnostic) -> Diagnostic {
    let severity = match d.severity {
        Some(LspSeverity::ERROR) | None => DiagnosticSeverity::Error,
        Some(LspSeverity::WARNING) => DiagnosticSeverity::Warning,
        Some(LspSeverity::INFORMATION) => DiagnosticSeverity::Info,
        Some(LspSeverity::HINT) => DiagnosticSeverity::Hint,
        Some(_) => DiagnosticSeverity::Info,
    };
    Diagnostic {
        range: convert_range(d.range),
        severity,
        message: d.message,
        source: d.source,
    }
}
