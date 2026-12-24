//! The message loop.

use std::collections::VecDeque;
use std::io::{self, BufRead, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError};
use std::time::Duration;

use serde_json::{Value, json};

use crate::completion::Offered;
use crate::diagnostics::{FIX_ALL, Published, QUICK_FIX};
use crate::memory::Memories;
use crate::paths::path_of;
use crate::protocol::{
    CANCELLED, Failure, INTERNAL_ERROR, INVALID_REQUEST, METHOD_NOT_FOUND, NOT_INITIALIZED,
    REQUEST_FAILED, notification, read, response, write,
};
use crate::sharing::Named;
use crate::text::Encoding;
use crate::workspace::{Opened, Workspace};
use crate::{Options, completion, hints, hover, navigation, rename, symbols};

/// Diagnostics wait until the user has stopped typing for this long.
const QUIET: Duration = Duration::from_millis(50);

/// Serves one editor until it says to exit.
///
/// A thread reads the messages, so that a burst of edits is seen to be one,
/// and this one does everything else. Give it a stack deep enough to compile
/// on.
///
/// # Errors
/// Reports that `output` cannot be written.
pub fn serve(
    input: impl BufRead + Send + 'static,
    output: impl Write,
    options: Options,
) -> io::Result<ExitCode> {
    let (sender, incoming) = mpsc::channel();
    std::thread::spawn(move || {
        let mut input = input;
        while let Ok(Some(message)) = read(&mut input) {
            if sender.send(message).is_err() {
                break;
            }
        }
    });
    let mut server = Server {
        output,
        incoming,
        waiting: VecDeque::new(),
        workspace: Workspace::new(options),
        published: Published::default(),
        memories: Memories::default(),
        offered: Offered::default(),
        unchecked: Vec::new(),
        is_changed: false,
        state: State::Started,
        can_watch: false,
    };
    server.run()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    Started,
    Initialized,
    ShutDown,
}

struct Server<W> {
    output: W,
    incoming: Receiver<Value>,
    waiting: VecDeque<Value>,
    workspace: Workspace,
    published: Published,
    memories: Memories,
    offered: Offered,
    /// The packages to check once the user stops typing.
    unchecked: Vec<PathBuf>,
    /// Whether the editor's diagnostics may be out of date.
    is_changed: bool,
    state: State,
    can_watch: bool,
}

type Reply = Result<Value, Failure>;

impl<W: Write> Server<W> {
    fn run(&mut self) -> io::Result<ExitCode> {
        loop {
            let Some(message) = self.next()? else {
                return Ok(ExitCode::FAILURE);
            };
            if message["method"] == "exit" {
                let is_expected = self.state == State::ShutDown;
                return Ok(if is_expected {
                    ExitCode::SUCCESS
                } else {
                    ExitCode::FAILURE
                });
            }
            self.receive(&message)?;
        }
    }

    /// The next message, checking packages while there is none, and then
    /// having them compiled. None once the editor is gone.
    fn next(&mut self) -> io::Result<Option<Value>> {
        loop {
            self.waiting.extend(self.incoming.try_iter());
            if let Some(message) = self.waiting.pop_front() {
                return Ok(Some(message));
            }
            let quiet = if self.is_changed {
                Some(QUIET)
            } else {
                self.memories.next()
            };
            let Some(quiet) = quiet else {
                return Ok(self.incoming.recv().ok());
            };
            match self.incoming.recv_timeout(quiet) {
                Ok(message) => return Ok(Some(message)),
                Err(RecvTimeoutError::Timeout) if self.is_changed => self.check_next()?,
                Err(RecvTimeoutError::Timeout) => self.memories.compile(&mut self.workspace),
                Err(RecvTimeoutError::Disconnected) => return Ok(None),
            }
        }
    }

    fn check_next(&mut self) -> io::Result<()> {
        if !self.unchecked.is_empty() {
            let root = self.unchecked.remove(0);
            self.check(&root);
        }
        self.is_changed = !self.unchecked.is_empty();
        for parameters in self.published.publish(&self.workspace) {
            let message = notification("textDocument/publishDiagnostics", &parameters);
            write(&mut self.output, &message)?;
        }
        Ok(())
    }

    fn check(&mut self, root: &Path) {
        let files = self.published.check(&mut self.workspace, root);
        self.memories.checked(root, self.workspace.edits, files);
    }

    fn receive(&mut self, message: &Value) -> io::Result<()> {
        let method = message["method"].as_str();
        let parameters = &message["params"];
        let (method, id) = match (method, message.get("id")) {
            (Some(method), Some(id)) => (method, id),
            (Some(method), None) => {
                self.notified(method, parameters);
                if method == "initialized" && self.can_watch {
                    write(&mut self.output, &watch_files())?;
                }
                return Ok(());
            }
            // A reply to the server's own request.
            (None, Some(_)) if message.is_object() => return Ok(()),
            (None, _) => {
                let failure = Failure::new(INVALID_REQUEST, "this is not a message");
                return write(&mut self.output, &response(&Value::Null, Err(failure)));
            }
        };
        let is_cancelled = self.is_cancelled(id);
        let reply = match self.state {
            _ if is_cancelled => Err(Failure::new(CANCELLED, "the request was cancelled")),
            State::Started if method != "initialize" => Err(Failure::new(
                NOT_INITIALIZED,
                "the server is not initialized",
            )),
            State::ShutDown => Err(Failure::new(INVALID_REQUEST, "the server is shut down")),
            _ => self.guarded(method, parameters),
        };
        write(&mut self.output, &response(id, reply))
    }

    fn is_cancelled(&mut self, id: &Value) -> bool {
        self.waiting.extend(self.incoming.try_iter());
        self.waiting
            .iter()
            .any(|message| message["method"] == "$/cancelRequest" && message["params"]["id"] == *id)
    }

    /// A panic fails one request and no more.
    fn guarded(&mut self, method: &str, parameters: &Value) -> Reply {
        let replying = std::panic::AssertUnwindSafe(|| self.reply(method, parameters));
        std::panic::catch_unwind(replying)
            .unwrap_or_else(|_| Err(Failure::new(INTERNAL_ERROR, "the server panicked")))
    }

    fn notified(&mut self, method: &str, parameters: &Value) {
        let document = &parameters["textDocument"];
        let path = document["uri"].as_str().and_then(path_of);
        let version = document["version"].clone();
        match (method, path) {
            ("textDocument/didOpen", Some(path)) => {
                let text = document["text"].as_str().unwrap_or_default();
                self.workspace.open(path, text, version);
            }
            ("textDocument/didChange", Some(path)) => {
                let changes = parameters["contentChanges"].as_array();
                let changes = changes.map_or(&[][..], Vec::as_slice);
                self.workspace.edit(&path, changes, version);
                self.memories.edited();
            }
            ("textDocument/didClose", Some(path)) => self.workspace.close(&path),
            ("textDocument/didSave" | "workspace/didChangeWatchedFiles", _) => {
                self.workspace.changed_on_disk();
            }
            _ => return,
        }
        self.unchecked = self.workspace.open_roots();
        self.published.retain(&self.unchecked);
        self.memories.retain(&self.unchecked);
        if let Some(path) = document["uri"].as_str().and_then(path_of) {
            // The package being written is checked before the others.
            let own = self.workspace.root_of(&path);
            self.unchecked.sort_by_key(|root| *root != own);
        }
        self.is_changed = true;
    }

    fn reply(&mut self, method: &str, parameters: &Value) -> Reply {
        if let Some(reply) = self.reply_to_editor(method, parameters) {
            return reply;
        }
        let uri = parameters["textDocument"]["uri"].as_str();
        let Some(path) = uri.and_then(path_of) else {
            return Err(unknown_method(method));
        };
        if !self.workspace.documents.contains_key(&path) {
            return Ok(Value::Null);
        }
        if method == "textDocument/codeAction" {
            return Ok(self.actions(&path, parameters));
        }
        if let Some(reply) = self.reply_from_text(method, &path, parameters) {
            return reply;
        }
        self.reply_from_survey(method, &path, parameters)
    }

    /// Requests that name no file.
    fn reply_to_editor(&mut self, method: &str, parameters: &Value) -> Option<Reply> {
        Some(Ok(match method {
            "initialize" => self.initialize(parameters),
            "shutdown" => {
                self.state = State::ShutDown;
                Value::Null
            }
            "completionItem/resolve" => self.offered.resolve(parameters),
            "workspace/symbol" => {
                let query = parameters["query"].as_str().unwrap_or_default();
                symbols::workspace_symbols(&mut self.workspace, query)
            }
            _ => return None,
        }))
    }

    /// The fixes for the text as it is now, checked first if it has changed.
    fn actions(&mut self, path: &Path, parameters: &Value) -> Value {
        let root = self.workspace.root_of(path);
        if let Some(waiting) = self.unchecked.iter().position(|package| *package == root) {
            self.unchecked.remove(waiting);
            self.check(&root);
        }
        let text = &self.workspace.documents[path].text;
        self.published.actions(&root, path, text, parameters)
    }

    /// Requests that need no survey, or one of their own.
    fn reply_from_text(&mut self, method: &str, path: &Path, parameters: &Value) -> Option<Reply> {
        let workspace = &mut self.workspace;
        let text = &workspace.documents.get(path)?.text;
        let cursor = text.offset(&parameters["position"]);
        let found = match method {
            "textDocument/foldingRange" => Some(symbols::folding(text)),
            "textDocument/completion" => self.offered.complete(workspace, path, cursor?),
            "textDocument/signatureHelp" => completion::signature(workspace, path, cursor?),
            "textDocument/rename" => {
                let new = parameters["newName"].as_str().unwrap_or_default();
                let renamed = rename::rename(workspace, path, cursor?, new);
                return Some(renamed.map_err(rejected));
            }
            "textDocument/prepareRename" => {
                let found = rename::prepare(workspace, path, cursor?);
                return Some(found.map_err(rejected));
            }
            "textDocument/hover" => self.hover(path, &parameters["position"]),
            "textDocument/definition" | "textDocument/declaration" => {
                let opened = workspace.opened(path)?;
                let offset = opened.offset(&parameters["position"])?;
                navigation::definition(workspace, path, offset)
            }
            "textDocument/references" => {
                let declared = parameters["context"]["includeDeclaration"] != false;
                let offset = workspace.opened(path)?.offset(&parameters["position"])?;
                navigation::references(workspace, path, offset, declared)
            }
            "textDocument/formatting" => {
                let formatted = faun_fmt::format(path, text.as_str());
                let formatted = formatted.map_err(|error| rejected(error.message));
                return Some(formatted.map(|new| {
                    let edit = text.least_edit(&new);
                    edit.into_iter().collect()
                }));
            }
            _ => return None,
        };
        Some(Ok(found.unwrap_or_default()))
    }

    fn hover(&mut self, path: &Path, position: &Value) -> Option<Value> {
        let offset = self.workspace.opened(path)?.offset(position)?;
        let tags = self.memories.tags(&mut self.workspace, path);
        hover::hover(&mut self.workspace, path, offset, tags)
    }

    fn reply_from_survey(&mut self, method: &str, path: &Path, parameters: &Value) -> Reply {
        let Some(opened) = self.workspace.opened(path) else {
            return Ok(Value::Null);
        };
        let found = match method {
            "textDocument/documentSymbol" => Some(symbols::document_symbols(&opened)),
            "textDocument/inlayHint" => {
                let wanted = opened.document.text.span(&parameters["range"]);
                wanted.map(|wanted| hints::hints(&opened, wanted))
            }
            _ => {
                let offset = opened.offset(&parameters["position"]);
                let Some(offset) = offset else {
                    return Ok(Value::Null);
                };
                reply_at(&opened, method, offset)?
            }
        };
        Ok(found.unwrap_or_default())
    }

    fn initialize(&mut self, parameters: &Value) -> Value {
        self.state = State::Initialized;
        let capabilities = &parameters["capabilities"];
        let encodings = capabilities["general"]["positionEncodings"].as_array();
        if encodings.is_some_and(|offered| offered.iter().any(|name| name == "utf-8")) {
            self.workspace.encoding = Encoding::Utf8;
        }
        let watching = &capabilities["workspace"]["didChangeWatchedFiles"];
        self.can_watch = watching["dynamicRegistration"] == true;
        let folders = parameters["workspaceFolders"]
            .as_array()
            .into_iter()
            .flatten();
        let folders = folders.map(|folder| &folder["uri"]);
        let uris = folders.chain([&parameters["rootUri"]]);
        self.workspace.folders = uris.filter_map(|uri| path_of(uri.as_str()?)).collect();
        json!({
            "capabilities": self.capabilities(),
            "serverInfo": { "name": "faun-lsp", "version": faun_command::version() },
        })
    }

    fn capabilities(&self) -> Value {
        json!({
            "positionEncoding": self.workspace.encoding.name(),
            "textDocumentSync": {
                "openClose": true,
                "change": 2,
                "save": true,
            },
            "hoverProvider": true,
            "definitionProvider": true,
            "declarationProvider": true,
            "typeDefinitionProvider": true,
            "referencesProvider": true,
            "documentHighlightProvider": true,
            "documentSymbolProvider": true,
            "workspaceSymbolProvider": true,
            "foldingRangeProvider": true,
            "inlayHintProvider": true,
            "renameProvider": { "prepareProvider": true },
            "completionProvider": { "triggerCharacters": ["."], "resolveProvider": true },
            "signatureHelpProvider": { "triggerCharacters": ["(", ","] },
            "documentFormattingProvider": true,
            "codeActionProvider": { "codeActionKinds": [QUICK_FIX, FIX_ALL] },
        })
    }
}

/// Requests about the name at `offset`.
fn reply_at(opened: &Opened<'_>, method: &str, offset: usize) -> Result<Option<Value>, Failure> {
    let Opened {
        analysis, module, ..
    } = *opened;
    Ok(match method {
        "textDocument/typeDefinition" => {
            let found = navigation::type_definition(analysis, module, offset);
            found.and_then(|at| opened.location(at))
        }
        "textDocument/documentHighlight" => Named::at(opened, offset).map(|named| {
            let places = named.places(true).into_iter();
            let here = places.filter(|place| place.module == module);
            let ranges = here.filter_map(|place| opened.range(place));
            ranges.map(|range| json!({ "range": range })).collect()
        }),
        _ => return Err(unknown_method(method)),
    })
}

fn unknown_method(method: &str) -> Failure {
    Failure::new(METHOD_NOT_FOUND, format!("unknown method `{method}`"))
}

fn rejected(reason: String) -> Failure {
    Failure::new(REQUEST_FAILED, reason)
}

/// Requests notice of changes to files that are not open.
fn watch_files() -> Value {
    json!({
        "jsonrpc": "2.0",
        "id": "watch",
        "method": "client/registerCapability",
        "params": { "registrations": [{
            "id": "watch",
            "method": "workspace/didChangeWatchedFiles",
            "registerOptions": { "watchers": [{ "globPattern": "**/*.fn" }] },
        }] },
    })
}
