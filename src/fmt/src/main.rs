//! `faun-fmt`: formats files and folders, or standard input.

use std::fs;
use std::io::{self, Read, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use bpaf::{OptionParser, Parser, construct, long, positional};
use faun_frontend::Diagnostic;

struct Options {
    mode: Mode,
    paths: Vec<PathBuf>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Write,
    /// Names the files that would change, and changes none.
    Check,
}

fn options() -> OptionParser<Options> {
    let mode = long("check")
        .help("Name the files that would change, change none, and exit with 1 if there are any")
        .flag(Mode::Check, Mode::Write);
    let paths = positional::<PathBuf>("PATH")
        .help("Files, folders, or `-` for standard input to standard output (default: this folder)")
        .many()
        .map(|paths| {
            if paths.is_empty() {
                vec![PathBuf::from(".")]
            } else {
                paths
            }
        });
    construct!(Options { mode, paths })
        .to_options()
        .descr("Write Faun source in one layout")
}

fn main() -> ExitCode {
    let options = faun_command::parse(options());
    faun_command::run(move || run(&options).map(|()| ExitCode::SUCCESS))
}

fn run(options: &Options) -> Result<(), Diagnostic> {
    if options.paths == [Path::new("-")] {
        return filter_input(options.mode);
    }
    let mut files = Vec::new();
    for path in &options.paths {
        find_sources(path, &mut files)?;
    }
    let mut unformatted = 0;
    let mut failed = 0;
    for path in files {
        match format_file(&path, options.mode) {
            Ok(Outcome::Unchanged) => {}
            Ok(Outcome::Differs) => {
                unformatted += 1;
                print(&format!("{}\n", path.display()))?;
            }
            Ok(Outcome::Written) => print(&format!("formatted {}\n", path.display()))?,
            Err(error) => {
                failed += 1;
                faun_command::report(&error, "error");
                writeln!(io::stderr()).ok();
            }
        }
    }
    if failed > 0 {
        return Err(Diagnostic::new(format!(
            "{} not formatted",
            counted(failed)
        )));
    }
    if unformatted > 0 {
        return Err(
            Diagnostic::new(format!("{} not in the layout", counted(unformatted)))
                .help("run `faun-fmt` without `--check` to rewrite them"),
        );
    }
    Ok(())
}

fn counted(files: usize) -> String {
    if files == 1 {
        "1 file is".to_owned()
    } else {
        format!("{files} files are")
    }
}

fn print(text: &str) -> Result<(), Diagnostic> {
    let mut output = io::stdout().lock();
    output
        .write_all(text.as_bytes())
        .and_then(|()| output.flush())
        .map_err(|error| Diagnostic::new(format!("cannot write standard output: {error}")))
}

fn filter_input(mode: Mode) -> Result<(), Diagnostic> {
    let mut source = String::new();
    io::stdin()
        .read_to_string(&mut source)
        .map_err(|error| Diagnostic::new(format!("cannot read standard input: {error}")))?;
    let formatted = faun_fmt::format(Path::new("<stdin>"), &source)?;
    match mode {
        Mode::Write => print(&formatted),
        Mode::Check if formatted == source => Ok(()),
        Mode::Check => Err(Diagnostic::new("standard input is not in the layout")),
    }
}

/// Adds the file at `path`, or every Faun source below it in order, leaving out
/// hidden entries and links to directories.
fn find_sources(path: &Path, files: &mut Vec<PathBuf>) -> Result<(), Diagnostic> {
    let unreadable =
        |error: io::Error| Diagnostic::new(format!("cannot read `{}`: {error}", path.display()));
    if !fs::metadata(path).map_err(unreadable)?.is_dir() {
        files.push(path.strip_prefix(".").unwrap_or(path).to_owned());
        return Ok(());
    }
    let mut entries = fs::read_dir(path)
        .and_then(Iterator::collect::<Result<Vec<_>, _>>)
        .map_err(unreadable)?;
    entries.sort_by_key(fs::DirEntry::file_name);
    for entry in entries {
        let below = entry.path();
        let hidden = entry.file_name().to_string_lossy().starts_with('.');
        let is_directory = entry.file_type().map_err(unreadable)?.is_dir();
        let is_source = below.extension() == Some("fn".as_ref()) && below.is_file();
        if !hidden && (is_directory || is_source) {
            find_sources(&below, files)?;
        }
    }
    Ok(())
}

enum Outcome {
    Unchanged,
    /// `--check` leaves the file as it is.
    Differs,
    Written,
}

fn format_file(path: &Path, mode: Mode) -> Result<Outcome, Diagnostic> {
    let source = fs::read_to_string(path)
        .map_err(|error| Diagnostic::new(format!("cannot read `{}`: {error}", path.display())))?;
    let formatted = faun_fmt::format(path, &source)?;
    if formatted == source {
        return Ok(Outcome::Unchanged);
    }
    if mode == Mode::Check {
        return Ok(Outcome::Differs);
    }
    fs::write(path, formatted)
        .map_err(|error| Diagnostic::new(format!("cannot write `{}`: {error}", path.display())))?;
    Ok(Outcome::Written)
}
