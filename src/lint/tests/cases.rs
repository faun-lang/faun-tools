//! Each program in `cases` has what a rule finds and what only looks like it.
//! `<case>.err` is what the linter says of it, and `<case>.fixed` what `--fix`
//! makes of it. `just bless` writes both.

use std::fmt::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::{env, fs};

fn lint(directory: &Path, arguments: &[&str]) -> Output {
    Command::new(env!("CARGO_BIN_EXE_faun-lint"))
        .args(["--target", "x86_64-linux"])
        .args(arguments)
        .current_dir(directory)
        .output()
        .unwrap()
}

fn files(directory: &Path, extension: &str) -> Vec<PathBuf> {
    let entries = fs::read_dir(directory).unwrap();
    let mut files: Vec<_> = entries
        .map(|entry| entry.unwrap().path())
        .filter(|path| path.extension().is_some_and(|found| found == extension))
        .collect();
    files.sort();
    files
}

/// What differs from the file at `golden`, which blessing writes.
fn compare(golden: &Path, found: &str, wrong: &mut String) {
    if env::var_os("FAUN_BLESS").is_some() {
        fs::write(golden, found).unwrap();
    }
    let expected = fs::read_to_string(golden).unwrap_or_default();
    if expected != found {
        let name = golden.display();
        writeln!(wrong, "--- {name} ---\n{expected}\n--- found ---\n{found}").unwrap();
    }
}

#[test]
fn cases_are_as_blessed() {
    let directory = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/cases");
    let scratch = Path::new(env!("CARGO_TARGET_TMPDIR"));
    let cases = files(&directory, "fn");
    let mut wrong = String::new();
    for case in &cases {
        let name = case.file_name().unwrap().to_str().unwrap();
        let said = lint(&directory, &[name]);
        assert_eq!(said.status.code(), Some(1), "{name}");
        let said = String::from_utf8(said.stderr).unwrap();
        compare(&case.with_extension("err"), &said, &mut wrong);

        fs::copy(case, scratch.join(name)).unwrap();
        lint(scratch, &["--fix", name]);
        let fixed = fs::read_to_string(scratch.join(name)).unwrap();
        compare(&case.with_extension("fixed"), &fixed, &mut wrong);
        let left = String::from_utf8(lint(scratch, &[name]).stderr).unwrap();
        assert!(!left.contains("`--fix`"), "{name} has a fix left:\n{left}");
    }
    assert!(wrong.is_empty(), "{wrong}");
    assert_eq!(files(&directory, "err").len(), cases.len());
    assert_eq!(files(&directory, "fixed").len(), cases.len());
}

#[test]
fn a_program_that_does_not_check_is_left_alone() {
    let scratch = Path::new(env!("CARGO_TARGET_TMPDIR"));
    let source = "main!(host) -> host.exit!(!(1 == \"one\"))\n";
    fs::write(scratch.join("broken.fn"), source).unwrap();
    let said = lint(scratch, &["--fix", "broken.fn"]);
    assert_eq!(said.status.code(), Some(1));
    assert!(said.stderr.starts_with(b"error: "));
    let left = fs::read_to_string(scratch.join("broken.fn")).unwrap();
    assert_eq!(left, source);
}

#[test]
fn a_function_in_two_modules_is_found_once() {
    let package = Path::new(env!("CARGO_TARGET_TMPDIR")).join("two");
    fs::create_dir_all(&package).unwrap();
    // `doubled` is too short to tell, and `closed` answers otherwise.
    let other = "export {area, closed, doubled}\n\n\
        area : (Nat, Nat) -> Str\n\
        area(width, height) -> if width == 0 then \"flat\" else \"${width * height + 1} tiles\"\n\n\
        closed : (Nat, Nat) -> Str\n\
        closed(from, to) -> if from == 0 then \"shut\" else \"${from * to + 2} hours\"\n\n\
        doubled : Nat -> Nat\n\
        doubled(n) -> n * 2\n";
    let main = "import other {area, closed, doubled}\n\n\
        export {shown}\n\n\
        covered : (Nat, Nat) -> Str\n\
        covered(a, b) -> if a == 0 then \"flat\" else \"${a * b + 1} tiles\"\n\n\
        opened : (Nat, Nat) -> Str\n\
        opened(from, to) -> if from == 0 then \"shut\" else \"${from * to + 1} hours\"\n\n\
        twice : Nat -> Nat\n\
        twice(n) -> n * 2\n\n\
        shown : (Nat, Nat) -> List(Str)\n\
        shown(a, b) -> [area(a, b), covered(a, b), closed(a, b), opened(a, twice(doubled(b)))]\n";
    fs::write(package.join("other.fn"), other).unwrap();
    fs::write(package.join("main.fn"), main).unwrap();
    let said = String::from_utf8(lint(&package, &["main.fn"]).stderr).unwrap();
    assert!(said.contains("another module"), "{said}");
    assert!(
        said.contains("`area`") && said.contains("`covered`"),
        "{said}"
    );
    assert!(said.contains("the package has 1 lint"), "{said}");
}

#[test]
fn misuse_has_a_status_of_its_own() {
    assert_eq!(lint(Path::new("."), &[]).status.code(), Some(2));
}
