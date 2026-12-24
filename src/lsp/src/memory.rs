//! What each open package does with memory, as the compiler tags it.
//!
//! That takes a whole compile, longer than an editor may wait for, so a thread
//! of its own does it, one package at a time. It starts once a package has no
//! error and its author has paused, and tags are shown only while every file
//! of the package is as it was compiled.

use std::collections::HashMap;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, Sender};
use std::time::{Duration, Instant};

use faun_aarch64::Aarch64Macos;
use faun_armv6m::Armv6mMkr1010;
use faun_driver::memory::{Function, Memory, Operation, Place, Tag, of_package};
use faun_frontend::packages::{OpenFiles, Packages};
use faun_machine::targets::Target;
use faun_mos6502::{Mos6502Nes, Mos6502Sim65};
use faun_syntax::Span;
use faun_wasm32::Wasm32Wasi;
use faun_x86_64::{X86_64_LINUX, X86_64_WINDOWS};

use crate::brackets::is_in_name;
use crate::text::contains;
use crate::workspace::{SHOWN, Workspace};

const TARGETS: [&dyn Target; 7] = [
    &X86_64_LINUX,
    &X86_64_WINDOWS,
    &Wasm32Wasi,
    &Mos6502Sim65,
    &Mos6502Nes,
    &Aarch64Macos,
    &Armv6mMkr1010,
];

/// The least time without an edit before a package is compiled. One that
/// takes longer to compile waits for as long as it takes.
const PAUSE: Duration = Duration::from_secs(1);

/// The stack that deeply nested source needs, as the command's own thread has.
const STACK: usize = 512 << 20;

/// The tags of the packages with an open file.
#[derive(Default)]
pub(crate) struct Memories {
    packages: HashMap<PathBuf, Known>,
    /// When the editor last changed a text.
    edited: Option<Instant>,
    thread: Option<Thread>,
}

/// What is known of one package.
#[derive(Default)]
struct Known {
    /// Its files as the last check read them, unless there was an error, and
    /// the workspace's count of edits then.
    checked: Option<Arc<OpenFiles>>,
    edits: u64,
    asked: Option<Arc<OpenFiles>>,
    /// What was last compiled, and its tags, which a package that does not
    /// compile for the target has none of.
    compiled: Option<Arc<OpenFiles>>,
    tags: Option<Tags>,
    took: Duration,
}

struct Job {
    root: PathBuf,
    files: Arc<OpenFiles>,
    packages: Packages,
    /// The target's name.
    target: String,
}

struct Done {
    root: PathBuf,
    files: Arc<OpenFiles>,
    tags: Option<Tags>,
    took: Duration,
}

struct Thread {
    jobs: Sender<Job>,
    done: Receiver<Done>,
}

impl Memories {
    pub(crate) fn edited(&mut self) {
        self.edited = Some(Instant::now());
    }

    pub(crate) fn retain(&mut self, roots: &[PathBuf]) {
        self.packages.retain(|root, _| roots.contains(root));
    }

    /// Notes the files that a check of the package at `root` read, or that it
    /// has an error.
    pub(crate) fn checked(&mut self, root: &Path, edits: u64, files: Option<OpenFiles>) {
        self.receive();
        let known = self.packages.entry(root.to_owned()).or_default();
        known.edits = edits;
        // A save changes no text.
        if known.checked.as_deref() != files.as_ref() {
            known.checked = files.map(Arc::new);
        }
    }

    /// How long until a package is to be compiled, if one is.
    pub(crate) fn next(&self) -> Option<Duration> {
        let waiting = self.packages.values().filter(|known| known.is_waiting());
        waiting.map(|known| self.left(known)).min()
    }

    fn left(&self, known: &Known) -> Duration {
        self.edited.map_or(Duration::ZERO, |edited| {
            let pause = PAUSE.max(known.took);
            pause.saturating_sub(edited.elapsed())
        })
    }

    /// Has each package compiled whose time has come.
    pub(crate) fn compile(&mut self, workspace: &mut Workspace) {
        let due = self.packages.iter();
        let due = due.filter(|(_, known)| known.is_waiting() && self.left(known).is_zero());
        let due: Vec<_> = due.map(|(root, _)| root.clone()).collect();
        for root in due {
            let known = self.packages.get_mut(&root).expect("it is due");
            let Some(files) = known.checked.clone() else {
                continue;
            };
            known.asked = Some(Arc::clone(&files));
            let packages = workspace.resolve(&root, OpenFiles::clone(&files));
            if let Ok(packages) = packages {
                let job = Job {
                    root,
                    files,
                    packages,
                    target: workspace.options.platform.name().to_owned(),
                };
                let thread = self.thread.get_or_insert_with(Thread::start);
                // Without the thread there are no tags.
                thread.jobs.send(job).ok();
            }
        }
    }

    /// The tags of the package that the file at `path` is in, if its files
    /// are as they were when compiled.
    pub(crate) fn tags(&mut self, workspace: &mut Workspace, path: &Path) -> Option<&Tags> {
        self.receive();
        let known = self.packages.get(&workspace.root_of(path))?;
        let files = known.checked.as_ref()?;
        let is_current = known.edits == workspace.edits && known.compiled.as_ref() == Some(files);
        known.tags.as_ref().filter(|_| is_current)
    }

    /// Takes what has been compiled since.
    fn receive(&mut self) {
        let done = self.thread.iter().flat_map(|thread| thread.done.try_iter());
        for Done {
            root,
            files,
            tags,
            took,
        } in done
        {
            if let Some(known) = self.packages.get_mut(&root) {
                known.tags = tags;
                known.compiled = Some(files);
                known.took = took;
            }
        }
    }
}

impl Known {
    fn is_waiting(&self) -> bool {
        self.checked.is_some() && self.asked != self.checked
    }
}

impl Thread {
    fn start() -> Self {
        let (jobs, asked) = mpsc::channel();
        let (sender, done) = mpsc::channel();
        let compiling = std::thread::Builder::new()
            .name("memory".to_owned())
            .stack_size(STACK);
        let started = compiling.spawn(move || compile_each(&asked, &sender));
        if let Err(error) = started {
            eprintln!("faun-lsp: cannot find what programs do with memory: {error}");
        }
        Self { jobs, done }
    }
}

/// Compiles what is asked for until the server is gone.
fn compile_each(asked: &Receiver<Job>, done: &Sender<Done>) {
    let mut jobs: Vec<Job> = Vec::new();
    while let Some(job) = next_job(&mut jobs, asked) {
        let started = Instant::now();
        let compiled = catch_unwind(AssertUnwindSafe(|| {
            let mut targets = TARGETS.into_iter();
            let target = targets.find(|target| target.name() == job.target)?;
            let memory = of_package(&job.root, job.packages, target).ok()?;
            Some(Tags::of(memory))
        }));
        let sent = done.send(Done {
            root: job.root,
            files: job.files,
            tags: compiled.unwrap_or_default(),
            took: started.elapsed(),
        });
        if sent.is_err() {
            return;
        }
    }
}

/// The first of the packages asked for, as it was last asked for.
fn next_job(jobs: &mut Vec<Job>, asked: &Receiver<Job>) -> Option<Job> {
    if jobs.is_empty() {
        jobs.push(asked.recv().ok()?);
    }
    for job in asked.try_iter() {
        jobs.retain(|earlier| earlier.root != job.root);
        jobs.push(job);
    }
    Some(jobs.remove(0))
}

/// A place by its file, as [`Place::file`] has it, and its offset there.
type Spot = (Box<str>, u32);

/// The tags of one package, by where source has what they are of.
pub(crate) struct Tags {
    /// Whether it was compiled as its expectations use it, having no `main!`.
    pub(crate) is_library: bool,
    functions: HashMap<Spot, Definition>,
    types: HashMap<Spot, Vec<Tag>>,
    operations: HashMap<Box<str>, Vec<Expression>>,
}

pub(crate) struct Definition {
    /// Whether the package has it, rather than one that it uses.
    pub(crate) in_package: bool,
    pub(crate) tags: Vec<Tag>,
    /// Each by its name, or its type where it has none.
    pub(crate) parameters: Vec<(Box<str>, Vec<Tag>)>,
    pub(crate) result: Vec<Tag>,
}

struct Expression {
    /// Where what it does is named, and the whole of it.
    named: u32,
    span: Span,
    tags: Vec<Tag>,
}

impl Tags {
    fn of(memory: Memory) -> Self {
        let is_main = |function: &Function| function.in_package && &*function.name == "main!";
        let is_library = !memory.functions.iter().any(is_main);
        let mut tags = Self {
            is_library,
            functions: HashMap::new(),
            types: HashMap::new(),
            operations: HashMap::new(),
        };
        for ty in memory.types {
            let same = tags
                .types
                .entry(spot(&ty.at))
                .or_insert_with(|| ty.tags.clone());
            // `Pair(U8)` and `Pair(Str)` are declared at one place.
            same.retain(|tag| ty.tags.contains(tag));
        }
        for function in memory.functions {
            tags.function(function);
        }
        tags
    }

    fn function(&mut self, function: Function) {
        for Operation { at, tags, .. } in function.operations {
            if let Some(at) = at {
                let expression = Expression {
                    named: at.offset,
                    span: Span {
                        start: at.span.start,
                        end: at.span.end,
                    },
                    tags,
                };
                let file = self.operations.entry((*at.file).into()).or_default();
                file.push(expression);
            }
        }
        let parameters = function.parameters.into_iter();
        let mut definition = Definition {
            in_package: function.in_package,
            tags: function.tags,
            parameters: parameters
                .map(|parameter| (parameter.name.unwrap_or(parameter.ty), parameter.tags))
                .collect(),
            result: function.result,
        };
        // Most of a library's expectations are worked out in advance, which
        // says nothing of a program that uses it. A dependency's function may
        // be a part of what calls it.
        if self.is_library || !function.in_package {
            definition.tags.retain(|tag| *tag != Tag::NoCode);
        }
        self.functions.insert(spot(&function.at), definition);
    }

    pub(crate) fn definition(&self, file: &Path, name: Span) -> Option<&Definition> {
        self.functions.get(&(shown(file), name.start))
    }

    pub(crate) fn ty(&self, file: &Path, name: Span) -> Option<&[Tag]> {
        let tags = self.types.get(&(shown(file), name.start))?;
        Some(tags)
    }

    /// What the expression named by `name` does, or, for an operator or a
    /// literal, the one that is all of `name`. `source` is the text of `file`.
    pub(crate) fn operation(&self, file: &Path, name: Span, source: &str) -> Option<&[Tag]> {
        let is_path = |expression: &&Expression| {
            // `Map.insert(map, k, v)` is named from its start.
            let is_before = expression.named <= name.start;
            let before = Span {
                start: expression.named,
                end: name.start,
            };
            contains(expression.span, name)
                && is_before
                && before.text(source).chars().all(is_in_path)
        };
        let expressions = self.operations.get(&shown(file))?.iter();
        let found = expressions
            .filter(|expression| expression.span == name || is_path(expression))
            .min_by_key(|expression| expression.span.end - expression.span.start)?;
        Some(&found.tags)
    }
}

fn spot(at: &Place) -> Spot {
    ((*at.file).into(), at.offset)
}

/// What [`Place::file`] is for a file that a diagnostic shows as `path`.
fn shown(path: &Path) -> Box<str> {
    let standard = path.strip_prefix(SHOWN).ok();
    let shown = standard.map(|name| Path::new("library").join(name));
    shown.as_deref().unwrap_or(path).to_string_lossy().into()
}

const fn is_in_path(letter: char) -> bool {
    is_in_name(letter) || letter == '.'
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn what_cannot_be_compiled_has_no_tags() {
        faun_driver::load_standard();
        let folder = std::env::temp_dir().join(format!("faun-memory-{}", std::process::id()));
        std::fs::create_dir(&folder).unwrap();
        let program = folder.join("program.fn");
        std::fs::write(&program, "main!(host) -> host.exit!(0)\n").unwrap();
        let library = folder.join("library.fn");
        std::fs::write(&library, "expect 1 + 1 == 2\n").unwrap();
        let Thread { jobs, done } = Thread::start();
        let is_tagged = |root: &Path, target: &str| {
            let job = Job {
                root: root.to_owned(),
                files: Arc::default(),
                packages: Packages::default(),
                target: target.to_owned(),
            };
            jobs.send(job).unwrap();
            done.recv().unwrap().tags.is_some()
        };
        assert!(!is_tagged(&program, "none"));
        assert!(!is_tagged(&folder.join("missing.fn"), "x86_64-linux"));
        // Its host has nothing to report an expectation with.
        assert!(!is_tagged(&library, "mos6502-nes"));
        assert!(is_tagged(&library, "x86_64-linux"));
        for target in TARGETS {
            assert!(is_tagged(&program, target.name()), "{}", target.name());
        }
        std::fs::remove_dir_all(folder).unwrap();
    }
}
