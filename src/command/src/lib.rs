//! What the tools' commands share: options, errors, colour and the version of
//! Faun they are built with.

use std::io::{self, IsTerminal, Write};
use std::process::ExitCode;
use std::sync::LazyLock;

use bpaf::{Args, OptionParser, ParseFailure, Parser, long};
use faun_frontend::diagnostic::Severity;
use faun_frontend::highlight::highlight;
use faun_frontend::{Diagnostic, Platform};

static LOCK: &str = include_str!("../../../Cargo.lock");

/// The tool's version, then the version and revision of Faun whose code it
/// reads, as `Cargo.lock` has them.
#[must_use]
pub fn version() -> &'static str {
    static VERSION: LazyLock<String> = LazyLock::new(|| {
        let ours = env!("CARGO_PKG_VERSION");
        format!("{ours} (Faun {})", locked(LOCK).unwrap_or_default())
    });
    &VERSION
}

fn locked(lock: &str) -> Option<String> {
    let (_, package) = lock.split_once("name = \"faun-frontend\"\n")?;
    let package = package.split("\n\n").next()?;
    let field = |name: &str| {
        let (_, rest) = package.split_once(&format!("{name} = \""))?;
        rest.split('"').next()
    };
    let version = field("version")?;
    // A build against a checkout has no revision. The flake's is by path, and
    // says which it is.
    let revision = field("source")
        .and_then(|source| source.split_once('#'))
        .map(|(_, revision)| revision)
        .or(option_env!("FAUN_REVISION"));
    Some(revision.map_or_else(
        || version.to_owned(),
        |revision| format!("{version}, {}", revision.get(..9).unwrap_or(revision)),
    ))
}

/// The command line as `options` reads it, with `--version` and `--help`.
/// Exits with status 2 where it cannot be read, as `faun` does.
#[must_use]
pub fn parse<T>(options: OptionParser<T>) -> T {
    match options.version(version()).run_inner(Args::current_args()) {
        Ok(parsed) => parsed,
        Err(ParseFailure::Stdout(text, full)) => {
            writeln!(io::stdout(), "{}", text.monochrome(full).trim_end()).ok();
            std::process::exit(0)
        }
        Err(ParseFailure::Completion(text)) => {
            write!(io::stdout(), "{text}").ok();
            std::process::exit(0)
        }
        Err(ParseFailure::Stderr(text)) => {
            writeln!(io::stderr(), "error: {}", text.monochrome(true).trim_end()).ok();
            std::process::exit(2)
        }
    }
}

const NATIVE: Option<&str> = if cfg!(all(target_arch = "x86_64", target_os = "linux")) {
    Some("x86_64-linux")
} else if cfg!(all(target_arch = "aarch64", target_os = "macos")) {
    Some("aarch64-macos")
} else if cfg!(all(target_arch = "x86_64", target_os = "windows")) {
    Some("x86_64-windows")
} else {
    None
};

/// `--target`, whose host package the program is checked with.
pub fn target() -> impl Parser<Platform> {
    long("target")
        .help("The target whose host to check with (default: this machine)")
        .argument::<String>("TARGET")
        .fallback_with(|| {
            let native = NATIVE.map(str::to_owned);
            native.ok_or("this machine is not a target, so `--target` is needed")
        })
        .map(Platform::new)
}

/// Runs a command, whose error it reports, with the stack that deeply nested
/// source needs.
///
/// # Panics
/// Panics where `command` does, or if the system starts no thread.
pub fn run(command: impl FnOnce() -> Result<ExitCode, Diagnostic> + Send + 'static) -> ExitCode {
    std::thread::Builder::new()
        .stack_size(512 << 20)
        .spawn(command)
        .expect("the command's thread starts")
        .join()
        .unwrap_or_else(|panic| std::panic::resume_unwind(panic))
        .unwrap_or_else(|error| {
            report(&error, "error");
            ExitCode::FAILURE
        })
}

/// Writes a diagnostic to standard error, called `kind` in place of an error
/// or a warning, with paths from the working directory.
pub fn report(diagnostic: &Diagnostic, kind: &str) {
    let here = std::env::current_dir().and_then(std::fs::canonicalize);
    let diagnostic = here.map_or_else(
        |_| diagnostic.clone(),
        |here| diagnostic.clone().relative_to(&here),
    );
    let mut stderr = io::stderr();
    let no_color = std::env::var_os("NO_COLOR").is_some_and(|value| !value.is_empty());
    let text = if stderr.is_terminal() && !no_color {
        diagnostic.colored(highlight).to_string()
    } else {
        diagnostic.to_string()
    };
    let severity = match diagnostic.severity {
        Severity::Error => "error",
        Severity::Warning => "warning",
    };
    // Where standard error is closed there is nowhere left to say so.
    // The severity is the first word.
    writeln!(stderr, "{}", text.replacen(severity, kind, 1)).ok();
}

#[cfg(test)]
mod tests {
    use super::locked;

    #[test]
    fn reads_the_locked_revision() {
        let lock = "[[package]]\nname = \"faun-frontend\"\nversion = \"0.1.0\"\n\
                    source = \"git+https://example.com/faun#0123456789abcdef\"\n\n";
        assert_eq!(locked(lock).unwrap(), "0.1.0, 012345678");
        let unlocked = "name = \"faun-frontend\"\nversion = \"0.1.0\"\n\n\
                        [[package]]\nsource = \"other#0123456789\"\n";
        assert!(!locked(unlocked).unwrap().contains("other"));
        assert!(locked(super::LOCK).is_some());
    }
}
