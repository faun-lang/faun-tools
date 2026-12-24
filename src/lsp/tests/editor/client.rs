//! An editor that drives the server through its message loop.

use std::collections::HashMap;
use std::io::{self, BufRead, BufReader, PipeReader, PipeWriter, Write, pipe};
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::mpsc::{self, Receiver};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use faun_frontend::packages::{Fetch, PackageUrl};
use faun_frontend::{Diagnostic, Platform};
use faun_lsp::{Options, serve};
use serde_json::{Value, json};

/// Longer than any request takes on a busy machine.
const HUNG: Duration = Duration::from_mins(2);

struct Offline;

impl Fetch for Offline {
    fn fetch(&mut self, url: &PackageUrl) -> Result<PathBuf, Diagnostic> {
        Err(Diagnostic::new(format!(
            "`{}` is not downloaded",
            url.written
        )))
    }
}

pub(crate) struct Client {
    pub(crate) folder: PathBuf,
    input: Option<PipeWriter>,
    messages: Receiver<Value>,
    server: Option<JoinHandle<io::Result<ExitCode>>>,
    requests: u64,
    versions: HashMap<String, i64>,
    published: HashMap<String, Value>,
    /// What `initialize` returned.
    pub(crate) started: Value,
}

/// Options for a server whose standard library is written under `folder`.
pub(crate) fn options(folder: &Path) -> Options {
    Options {
        platform: Platform::new("x86_64-linux"),
        fetch: Box::new(Offline),
        standard: folder.join("standard"),
    }
}

impl Client {
    pub(crate) fn new() -> Self {
        Self::with(options, &json!({}))
    }

    pub(crate) fn with(
        options: impl FnOnce(&Path) -> Options + Send + 'static,
        capabilities: &Value,
    ) -> Self {
        faun_driver::load_standard();
        let start = move |folder: &Path, input, output| {
            serve(BufReader::new(input), output, options(folder))
        };
        Self::of(start, capabilities)
    }

    /// An editor of the command's own process, given `environment`.
    pub(crate) fn of_command(environment: &[(&str, &Path)]) -> Self {
        let mut command = Command::new(env!("CARGO_BIN_EXE_faun-lsp"));
        command
            .args(["--target", "x86_64-linux"])
            .envs(environment.iter().copied());
        let start = move |folder: &Path, input: PipeReader, output: PipeWriter| {
            command.stdin(input).stdout(output);
            let status = command.env("FAUN_CACHE", folder.join("cache")).status()?;
            Ok(if status.success() {
                ExitCode::SUCCESS
            } else {
                ExitCode::FAILURE
            })
        };
        Self::of(start, &json!({}))
    }

    fn of(
        start: impl FnOnce(&Path, PipeReader, PipeWriter) -> io::Result<ExitCode> + Send + 'static,
        capabilities: &Value,
    ) -> Self {
        static MADE: AtomicU32 = AtomicU32::new(0);
        let made = MADE.fetch_add(1, Ordering::Relaxed);
        let name = format!("faun lsp-{}-{made}", std::process::id());
        let folder = std::env::temp_dir().canonicalize().unwrap().join(name);
        std::fs::create_dir(&folder).unwrap();
        let (from_client, input) = pipe().unwrap();
        let (output, to_client) = pipe().unwrap();
        let of = folder.clone();
        let server = std::thread::Builder::new()
            .stack_size(512 << 20)
            .spawn(move || start(&of, from_client, to_client))
            .unwrap();
        let messages = received(BufReader::new(output));
        let mut client = Self {
            input: Some(input),
            messages,
            server: Some(server),
            requests: 0,
            versions: HashMap::new(),
            published: HashMap::new(),
            started: Value::Null,
            folder,
        };
        let root = client.uri("");
        let parameters = json!({
            "capabilities": capabilities,
            "workspaceFolders": [{ "uri": root, "name": "test" }],
        });
        client.started = client.request("initialize", &parameters).unwrap();
        client.notify("initialized", &json!({}));
        client
    }

    pub(crate) fn send(&mut self, message: &Value) {
        let body = message.to_string();
        let input = self.input.as_mut().unwrap();
        write!(input, "Content-Length: {}\r\n\r\n{body}", body.len()).unwrap();
    }

    pub(crate) fn notify(&mut self, method: &str, parameters: &Value) {
        self.send(&json!({ "jsonrpc": "2.0", "method": method, "params": parameters }));
    }

    pub(crate) fn request(&mut self, method: &str, parameters: &Value) -> Result<Value, Value> {
        self.requests += 1;
        let id = self.requests;
        let request = json!({
            "jsonrpc": "2.0", "id": id, "method": method, "params": parameters,
        });
        self.send(&request);
        loop {
            let message = self.receive(method);
            if message["id"] == id {
                return message
                    .get("error")
                    .map_or_else(|| Ok(message["result"].clone()), |error| Err(error.clone()));
            }
        }
    }

    fn receive(&mut self, waiting_for: &str) -> Value {
        let message = self.messages.recv_timeout(HUNG);
        let message = message.unwrap_or_else(|_| panic!("no reply to {waiting_for}"));
        if message["method"] == "textDocument/publishDiagnostics" {
            let published = &message["params"];
            let uri = published["uri"].as_str().unwrap().to_owned();
            self.published.insert(uri, published.clone());
        }
        message
    }

    pub(crate) fn uri(&self, name: &str) -> String {
        let path = self.folder.join(name);
        format!("file://{}", path.display()).replace(' ', "%20")
    }

    /// Writes a file to disk.
    pub(crate) fn write(&self, name: &str, text: &str) {
        let path = self.folder.join(name);
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        std::fs::write(path, text).unwrap();
    }

    pub(crate) fn open(&mut self, name: &str, text: &str) {
        let uri = self.uri(name);
        self.versions.insert(uri.clone(), 0);
        let document = json!({
            "uri": uri, "languageId": "faun", "version": 0, "text": text,
        });
        self.notify("textDocument/didOpen", &json!({ "textDocument": document }));
    }

    /// Gives an open file another text.
    pub(crate) fn replace(&mut self, name: &str, text: &str) {
        self.change(name, &json!([{ "text": text }]));
    }

    pub(crate) fn change(&mut self, name: &str, changes: &Value) {
        let uri = self.uri(name);
        let version = self.versions.get_mut(&uri).unwrap();
        *version += 1;
        let document = json!({ "uri": uri, "version": *version });
        let parameters = json!({ "textDocument": document, "contentChanges": changes });
        self.notify("textDocument/didChange", &parameters);
    }

    /// The diagnostics of the file as it is now, or of one not open.
    pub(crate) fn diagnostics(&mut self, name: &str) -> Vec<Value> {
        let uri = self.uri(name);
        let version = self.versions.get(&uri).copied();
        loop {
            if let Some(published) = self.published.get(&uri)
                && version.is_none_or(|version| published["version"] == version)
            {
                return published["diagnostics"].as_array().unwrap().clone();
            }
            self.receive("diagnostics");
        }
    }

    /// Asks about the place of the `index`th `code` in `text`.
    pub(crate) fn at(&mut self, method: &str, name: &str, place: Place<'_>) -> Value {
        self.ask(method, name, place, &json!({})).unwrap()
    }

    pub(crate) fn ask(
        &mut self,
        method: &str,
        name: &str,
        place: Place<'_>,
        more: &Value,
    ) -> Result<Value, Value> {
        let mut parameters = json!({
            "textDocument": { "uri": self.uri(name) },
            "position": place.position(),
        });
        for (key, value) in more.as_object().unwrap() {
            parameters[key] = value.clone();
        }
        self.request(&format!("textDocument/{method}"), &parameters)
    }

    pub(crate) fn hover(&mut self, name: &str, place: Place<'_>) -> String {
        let found = self.at("hover", name, place);
        found["contents"]["value"]
            .as_str()
            .unwrap_or_default()
            .to_owned()
    }

    /// What hover shows once the program is compiled, which tells of memory.
    pub(crate) fn hover_with_tags(&mut self, name: &str, place: Place<'_>) -> String {
        let asked = Instant::now();
        while asked.elapsed() < HUNG {
            let shown = self.hover(name, place);
            let (_, said) = shown.split_once("\n```").unwrap();
            if said.contains('`') {
                return shown;
            }
            // The server waits for quiet before it checks and compiles.
            std::thread::sleep(Duration::from_millis(200));
        }
        panic!("no tags for {}", place.code);
    }

    pub(crate) fn shut_down(mut self) {
        assert_eq!(self.request("shutdown", &Value::Null), Ok(Value::Null));
        self.notify("exit", &Value::Null);
        let server = self.server.take().unwrap();
        assert_eq!(server.join().unwrap().unwrap(), ExitCode::SUCCESS);
    }
}

impl Drop for Client {
    fn drop(&mut self) {
        // The server stops when its input ends.
        self.input = None;
        if let Some(server) = self.server.take() {
            let _ = server.join();
        }
        let _ = std::fs::remove_dir_all(&self.folder);
    }
}

/// The start of the `index`th place `code` is in `text`.
#[derive(Clone, Copy)]
pub(crate) struct Place<'a> {
    pub(crate) text: &'a str,
    pub(crate) code: &'a str,
    pub(crate) index: usize,
}

impl Place<'_> {
    pub(crate) fn position(self) -> Value {
        let mut found = self.text.match_indices(self.code);
        let (at, _) = found
            .nth(self.index)
            .unwrap_or_else(|| panic!("no {} `{}`", self.index, self.code));
        let line = self.text[..at].matches('\n').count();
        let start = self.text[..at].rfind('\n').map_or(0, |at| at + 1);
        let character = self.text[start..at].encode_utf16().count();
        json!({ "line": line, "character": character })
    }
}

/// The `index`th place `code` is in `text`.
pub(crate) const fn at<'a>(text: &'a str, code: &'a str, index: usize) -> Place<'a> {
    Place { text, code, index }
}

/// The text a range covers.
pub(crate) fn covered<'a>(text: &'a str, range: &Value) -> &'a str {
    let offset = |position: &Value| {
        let field = |name: &str| usize::try_from(position[name].as_u64().unwrap()).unwrap();
        let lines = text.split_inclusive('\n').take(field("line"));
        let start: usize = lines.map(str::len).sum();
        let mut units = 0;
        let mut letters = text[start..].char_indices();
        let end = letters.find(|(_, letter)| {
            let is_end = units >= field("character");
            units += letter.len_utf16();
            is_end
        });
        end.map_or(text.len(), |(at, _)| start + at)
    };
    &text[offset(&range["start"])..offset(&range["end"])]
}

/// `text` with a rename's edits, which come in order.
pub(crate) fn edited(text: &str, edits: &Value) -> String {
    let mut written = text.to_owned();
    for edit in edits.as_array().unwrap().iter().rev() {
        let old = covered(text, &edit["range"]);
        let start = old.as_ptr().addr() - text.as_ptr().addr();
        let new = edit["newText"].as_str().unwrap();
        written.replace_range(start..start + old.len(), new);
    }
    written
}

/// The messages of `output`, read on a thread so that a wait for one can end.
fn received(mut output: impl BufRead + Send + 'static) -> Receiver<Value> {
    let (sender, messages) = mpsc::channel();
    std::thread::spawn(move || {
        while let Some(message) = read(&mut output) {
            if sender.send(message).is_err() {
                break;
            }
        }
    });
    messages
}

fn read(input: &mut impl BufRead) -> Option<Value> {
    let mut length = 0;
    loop {
        let mut line = String::new();
        if input.read_line(&mut line).ok()? == 0 {
            return None;
        }
        if line.trim().is_empty() {
            break;
        }
        if let Some(value) = line.strip_prefix("Content-Length: ") {
            length = value.trim().parse().unwrap();
        }
    }
    let mut body = vec![0; length];
    input.read_exact(&mut body).ok()?;
    serde_json::from_slice(&body).ok()
}

/// Where Cargo keeps the source of the Faun this is built with.
pub(crate) fn faun() -> PathBuf {
    let metadata = Command::new(env!("CARGO"))
        .args(["metadata", "--format-version", "1", "--locked"])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .unwrap();
    let metadata: Value = serde_json::from_slice(&metadata.stdout).unwrap();
    let packages = metadata["packages"].as_array().unwrap();
    let frontend = packages
        .iter()
        .find(|package| package["name"] == "faun-frontend")
        .unwrap();
    let manifest = Path::new(frontend["manifest_path"].as_str().unwrap());
    manifest.ancestors().nth(3).unwrap().to_owned()
}
