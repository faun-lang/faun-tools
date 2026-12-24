//! `faun-lint`: reports a package's lints, or applies their fixes.

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::process::ExitCode;

use bpaf::{OptionParser, Parser, construct, long, positional};
use faun_fetch::Fetcher;
use faun_frontend::packages::{self, OpenFiles};
use faun_frontend::{CheckedProgram, Diagnostic, ModuleId, Platform};
use faun_lint::{Fix, Lint};

struct Options {
    fix: bool,
    platform: Platform,
    source: PathBuf,
}

fn options() -> OptionParser<Options> {
    let fix = long("fix")
        .help("Rewrite what has a fix that keeps the program's meaning")
        .switch();
    let platform = faun_command::target();
    let source = positional::<PathBuf>("PATH").help("The source file whose package to lint");
    construct!(Options {
        fix,
        platform,
        source,
    })
    .to_options()
    .descr("Find spellings and names that have a better one in a Faun package")
}

fn main() -> ExitCode {
    let options = faun_command::parse(options());
    faun_command::run(move || lint(&options))
}

fn lint(options: &Options) -> Result<ExitCode, Diagnostic> {
    let Options {
        fix,
        platform,
        source,
    } = options;
    let lints = if *fix {
        fix_all(source, platform)?
    } else {
        let fixes = Fixes::default();
        let checked = fixes.check(source, platform)?;
        let mut lints = faun_lint::lint(&checked);
        lints.extend(fixes.plain_literals(&checked, source, platform));
        lints
    };
    if lints.is_empty() {
        say(&format!("linted {}", source.display()));
        return Ok(ExitCode::SUCCESS);
    }
    for lint in &lints {
        faun_command::report(&lint.diagnostic, "lint");
        writeln!(io::stderr()).ok();
    }
    Err(summary(&lints))
}

fn summary(lints: &[Lint]) -> Diagnostic {
    let fixable = lints.iter().filter(|lint| lint.fix.is_some()).count();
    let summary = Diagnostic::new(match lints.len() {
        1 => "the package has 1 lint".to_owned(),
        count => format!("the package has {count} lints"),
    });
    match fixable {
        0 => summary,
        _ if fixable == lints.len() => summary.help("pass `--fix` to fix all"),
        _ => summary.help(format!("pass `--fix` to fix {fixable}")),
    }
}

/// Where standard output is closed, there is nobody to tell.
fn say(text: &str) {
    writeln!(io::stdout(), "{text}").ok();
}

/// Writes nothing unless the fixed package checks. Returns the lints that
/// have no fix.
fn fix_all(source: &Path, platform: &Platform) -> Result<Vec<Lint>, Diagnostic> {
    let mut fixes = Fixes::default();
    let mut total = 0;
    loop {
        let checked = fixes.check(source, platform)?;
        let mut lints = faun_lint::lint(&checked);
        if lints.iter().all(|lint| lint.fix.is_none()) {
            lints.extend(fixes.plain_literals(&checked, source, platform));
        }
        // A fix may leave room for another. One that overlaps another waits.
        let before = fixes.0.clone();
        let applied = fixes.apply(&checked, &lints);
        if fixes.0 == before {
            if total > 0 {
                faun_frontend::lower_checked(checked, platform)?;
                fixes.write()?;
            }
            say(&format!("fixed {total}"));
            return Ok(lints);
        }
        total += applied;
    }
}

/// The text of each file a fix changed, by its path.
#[derive(Default)]
struct Fixes(OpenFiles);

impl Fixes {
    fn check(&self, source: &Path, platform: &Platform) -> Result<CheckedProgram, Diagnostic> {
        let packages = packages::resolve_open(source, &mut Fetcher::new()?, self.0.clone())?;
        Ok(faun_frontend::analyze_package(source, platform, packages)?.output)
    }

    fn plain_literals(
        &self,
        checked: &CheckedProgram,
        source: &Path,
        platform: &Platform,
    ) -> Vec<Lint> {
        faun_lint::plain_literals(checked, |texts| {
            let mut fixes = Self(self.0.clone());
            for (module, text) in texts {
                let source = checked.context.source(module);
                fixes.0.insert(on_disk(source.name()), text);
            }
            fixes.check(source, platform)
        })
    }

    /// Returns how many fixes it applied.
    fn apply(&mut self, checked: &CheckedProgram, lints: &[Lint]) -> usize {
        let mut by_module: BTreeMap<ModuleId, Vec<&Fix>> = BTreeMap::new();
        for lint in lints {
            if let Some(fix) = &lint.fix {
                by_module.entry(lint.module).or_default().push(fix);
            }
        }
        let mut applied = 0;
        for (module, fixes) in by_module {
            let source = checked.context.source(module);
            let fixed = faun_lint::apply(source.text(), fixes);
            applied += fixed.applied;
            self.0.insert(on_disk(source.name()), fixed.text);
        }
        applied
    }

    fn write(&self) -> Result<(), Diagnostic> {
        for (path, text) in &self.0 {
            fs::write(path, text).map_err(|error| {
                Diagnostic::new(format!("cannot write `{}`: {error}", path.display()))
            })?;
        }
        Ok(())
    }
}

/// A module of the standard library is named by its path under `faun`,
/// wherever `FAUN_LIBRARY` keeps it.
fn on_disk(name: &Path) -> PathBuf {
    let path = name.strip_prefix("faun").map_or_else(
        |_| name.to_path_buf(),
        |module| {
            faun_frontend::standard_path()
                .with_file_name("")
                .join(module)
        },
    );
    path.canonicalize().unwrap_or(path)
}
