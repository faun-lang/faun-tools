//! Tests `faun-fmt`: what it writes, what it refuses, and that Faun's own
//! sources keep their tokens and have one layout, wherever their lines break.

use std::fmt::Write as _;
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::thread;

use faun_syntax::lex::{Kind, lex};

struct Ran {
    status: Option<i32>,
    stdout: String,
    stderr: String,
}

fn fmt(directory: &Path, args: &[&str], input: &str) -> Ran {
    let mut child = Command::new(env!("CARGO_BIN_EXE_faun-fmt"))
        .args(args)
        .current_dir(directory)
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let mut stdin = child.stdin.take().unwrap();
    stdin.write_all(input.as_bytes()).unwrap();
    drop(stdin);
    let output = child.wait_with_output().unwrap();
    Ran {
        status: output.status.code(),
        stdout: String::from_utf8(output.stdout).unwrap(),
        stderr: String::from_utf8(output.stderr).unwrap(),
    }
}

/// An empty folder for the test called `name`.
fn folder(name: &str) -> PathBuf {
    let path = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    fs::remove_dir_all(&path).ok();
    fs::create_dir_all(&path).unwrap();
    path
}

fn write(folder: &Path, name: &str, text: &str) -> PathBuf {
    let path = folder.join(name);
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(&path, text).unwrap();
    path
}

/// The text formatted, which formatting again must leave as it is.
fn formatted(source: &str) -> String {
    let path = Path::new("test.fn");
    let once = faun_fmt::format(path, source).unwrap_or_else(|error| panic!("{error}"));
    let twice = faun_fmt::format(path, &once).unwrap_or_else(|error| panic!("{error}"));
    assert_eq!(once, twice, "{source}");
    once
}

#[test]
fn a_folder_is_formatted_in_place() {
    let root = folder("in-place");
    let messy = write(&root, "messy.fn", "x=[1,\n2]\r\n");
    let nested = write(&root, "a/b/nested.fn", "y  =  2");
    let tidy = write(&root, "tidy.fn", "z = 3\n");
    let hidden = write(&root, ".hidden/h.fn", "x=1");
    let other = write(&root, "notes.txt", "x=1");

    let checked = fmt(&root, &["--check"], "");
    assert_eq!(checked.status, Some(1));
    let nested_name = Path::new("a").join("b").join("nested.fn");
    let nested_name = nested_name.display();
    assert_eq!(checked.stdout, format!("{nested_name}\nmessy.fn\n"));
    let said = &checked.stderr;
    assert!(said.contains("2 files are not in the layout"), "{said}");
    assert_eq!(fs::read_to_string(&nested).unwrap(), "y  =  2");

    let ran = fmt(&root, &[], "");
    assert_eq!(ran.status, Some(0), "{}", ran.stderr);
    let said = format!("formatted {nested_name}\nformatted messy.fn\n");
    assert_eq!(ran.stdout, said);
    assert_eq!(fs::read_to_string(messy).unwrap(), "x = [1, 2]\n");
    assert_eq!(fs::read_to_string(nested).unwrap(), "y = 2\n");
    assert_eq!(fs::read_to_string(tidy).unwrap(), "z = 3\n");
    assert_eq!(fs::read_to_string(hidden).unwrap(), "x=1");
    assert_eq!(fs::read_to_string(other).unwrap(), "x=1");

    let again = fmt(&root, &["--check", "messy.fn", "a"], "");
    assert_eq!((again.status, again.stdout.as_str()), (Some(0), ""));
}

#[test]
fn a_file_with_a_syntax_error_is_left_alone() {
    let root = folder("syntax-error");
    let broken = write(&root, "broken.fn", "x = (1\n");
    let messy = write(&root, "messy.fn", "x=1");
    let ran = fmt(&root, &["."], "");
    assert_eq!(ran.status, Some(1));
    assert!(ran.stderr.contains("broken.fn:1:"), "{}", ran.stderr);
    assert!(ran.stderr.contains("1 file is not formatted"));
    assert_eq!(fs::read_to_string(broken).unwrap(), "x = (1\n");
    assert_eq!(fs::read_to_string(messy).unwrap(), "x = 1\n");
}

#[test]
fn a_dash_filters_standard_input() {
    let here = folder("filter");
    let ran = fmt(&here, &["-"], "x=1");
    assert_eq!((ran.status, ran.stdout.as_str()), (Some(0), "x = 1\n"));
    let checked = fmt(&here, &["--check", "-"], "x=1");
    assert_eq!((checked.status, checked.stdout.as_str()), (Some(1), ""));
    let broken = fmt(&here, &["-"], "x = )");
    assert_eq!((broken.status, broken.stdout.as_str()), (Some(1), ""));
    assert!(broken.stderr.contains("<stdin>:1:5"), "{}", broken.stderr);
}

#[test]
fn sources_have_one_layout() {
    for (source, expected) in [
        ("", ""),
        ("\n\n", ""),
        ("#a \n\n\n\n#b", "#a\n\n#b\n"),
        ("\u{feff}x=1\r\n\r\n\r\ny=2", "x = 1\n\ny = 2\n"),
        ("x=\"a \r\n${f( n )}\"", "x = \"a \r\n${f(n)}\"\n"),
        // A comma at the end keeps the elements apart, and nothing else does.
        ("x = [1, 2,]", "x = [\n  1,\n  2,\n]\n"),
        ("x = [\n1,\n\n2]", "x = [1, 2]\n"),
        ("x = [1, 2 # a\n]", "x = [\n  1,\n  2,  # a\n]\n"),
        ("f(a,\n  b) -> a", "f(a, b) -> a\n"),
        ("x = [a, # b\nc]", "x = [\n  a,  # b\n  c,\n]\n"),
        ("f(a) -> (b = a b)", "f(a) -> (\n  b = a\n  b\n)\n"),
        (
            "f(a)\nif a then 1\n# note\nelse 2",
            "f(a)\n  if a then 1\n  # note\n  else 2\n",
        ),
        ("x = 1 # é\nyy = 22    # b", "x = 1  # é\nyy = 22  # b\n"),
        // No other break stays.
        (
            "f(a) ->\n  a\n  .b()\n  .c() &\n  a\n",
            "f(a) -> a.b().c() & a\n",
        ),
        ("f(a)\nif a then\n1\nelse\n2", "f(a) if a then 1 else 2\n"),
    ] {
        assert_eq!(formatted(source), expected, "{source:?}");
    }
}

/// Lines past the widest, where `N` is a name of 38 letters, each with what it
/// becomes.
const WIDE: &[(&str, &str)] = &[
    ("f(N) -> g(N, 12345)", "f(N) ->\n  g(N, 12345)\n"),
    // What a bracket contains has a line of its own if it fits there, to the
    // last column, and is on the bracket's line again once it fits there.
    ("x = g(N, N, 123456)", "x = g(\n  N, N, 123456\n)\n"),
    (
        "x = g(N, N, 1234567)",
        "x = g(\n  N,\n  N,\n  1234567,\n)\n",
    ),
    ("x = g(\n  N, 12345\n)", "x = g(N, 12345)\n"),
    // What it contains that is in brackets fits there too.
    ("x = (N, N, [a, b])", "x = (\n  N, N, [a, b]\n)\n"),
    ("export {N, N, a}", "export {\n  N, N, a\n}\n"),
    // A comma at the end and a comment keep a line for each.
    ("x = g(N, N, 12345,)", "x = g(\n  N,\n  N,\n  12345,\n)\n"),
    ("x = g(N, N, # b\n1)", "x = g(\n  N,\n  N,  # b\n  1,\n)\n"),
    ("x = g(N, N, [a, b])", "x = g(\n  N, N, [a, b]\n)\n"),
    ("import m {N, N, N}", "import m {\n  N,\n  N,\n  N,\n}\n"),
    ("x = N == 1 & N == 2", "x = N == 1\n  & N == 2\n"),
    (
        "x = N.b(1).c(2).d(N, 3)",
        "x = N\n  .b(1)\n  .c(2)\n  .d(N, 3)\n",
    ),
    // The call that makes the value stays with it: one of a type's, or of a name.
    ("x = A.b(1).c(N).d(N)", "x = A.b(1)\n  .c(N)\n  .d(N)\n"),
    ("x = a.b.c(N).d(N)", "x = a.b\n  .c(N)\n  .d(N)\n"),
    // A chain breaks before a bracket in it, on a side of a comparison too.
    (
        "expect f(1).b(N, 2).c(N).d() == 1",
        "expect f(1)\n  .b(N, 2)\n  .c(N)\n  .d()\n  == 1\n",
    ),
    // Each operator as loose as the loosest begins a line, and none that is tighter.
    (
        "f(a) -> a * N + a * N +\na + N",
        "f(a) -> a * N\n  + a * N\n  + a\n  + N\n",
    ),
    ("expect f(N) == g(N, 1)", "expect f(N)\n  == g(N, 1)\n"),
    // They line up with the first operand where a bracket contains nothing else.
    (
        "x = a | (N + (a - N) + N)",
        "x = a | (\n  N\n  + (a - N)\n  + N\n)\n",
    ),
    (
        "f(a) -> (b = N + N + N b)",
        "f(a) -> (\n  b = N\n    + N\n    + N\n  b\n)\n",
    ),
    // A guard goes below its clause only if it does not fit up to `then`.
    ("f(N) if N\nthen 12345", "f(N) if N then\n  12345\n"),
    ("f(N, 1)\nif N(1) then 1", "f(N, 1)\n  if N(1) then 1\n"),
    (
        "f(a) if a then N else N(12)",
        "f(a)\n  if a then N\n  else N(12)\n",
    ),
    (
        "x = if a then N(1) else N(12)",
        "x =\n  if a then N(1)\n  else N(12)\n",
    ),
    (
        "f : (N) -> N where C(b) & D(b)",
        "f : (N) -> N\n  where C(b) & D(b)\n",
    ),
    // The methods stay where they are.
    (
        "T : {a: N, b: N, c: N}.(\n  d = 1\n)",
        "T : {\n  a: N,\n  b: N,\n  c: N,\n}.(\n  d = 1\n)\n",
    ),
    // What breaks for its width is measured the same when it is read again.
    (
        "f(a) -> a.g(|b|\n  if b then h(N, N, 1,)\n  else [])",
        "f(a) -> a.g(|b|\n  if b then h(\n    N,\n    N,\n    1,\n  )\n  else []\n)\n",
    ),
    (
        "x = if a then f(N, N, 1, 2, 3) else []",
        "x =\n  if a then f(\n    N,\n    N,\n    1,\n    2,\n    3,\n  )\n  else []\n",
    ),
    // Nothing here can break.
    ("x = \"NNN\"  # N", "x = \"NNN\"  # N\n"),
    ("x = 1  # NNN", "x = 1  # NNN\n"),
];

#[test]
fn wide_lines_are_broken_where_they_can_be() {
    assert_layout(WIDE);
}

/// Calls past the widest line, `N` as in `WIDE`, that hold on to their last
/// argument.
const HELD: &[(&str, &str)] = &[
    // The only argument, however many calls it is in.
    ("x = g(h({a: N, b: N}))", "x = g(h({\n  a: N, b: N\n}))\n"),
    (
        "x = g(h({a: N, b: N,}))",
        "x = g(h({\n  a: N,\n  b: N,\n}))\n",
    ),
    ("x = g(h(|a| N + N + 1))", "x = g(h(|a|\n  N + N + 1\n))\n"),
    ("x = [g(N, N, 1)]", "x = [g(\n  N, N, 1\n)]\n"),
    (
        "x = g(h(N, N, 1234567))",
        "x = g(h(\n  N,\n  N,\n  1234567,\n))\n",
    ),
    // A chain, only if it does not fit on a line of its own.
    (
        "x = g(N.b(|a| N + a).c(1))",
        "x = g(\n  N\n    .b(|a| N + a)\n    .c(1)\n)\n",
    ),
    (
        "x = g(a.b(|a| N + 1).c(1234567890123456789012345678))",
        "x = g(\n  a.b(|a| N + 1).c(1234567890123456789012345678)\n)\n",
    ),
    // The last of several.
    ("x = g(a, {b: N, c: N})", "x = g(a, {\n  b: N, c: N\n})\n"),
    (
        "x = g(1, |a| N + N + 1) == 2",
        "x = g(1, |a|\n  N + N + 1\n) == 2\n",
    ),
    (
        "x = g(1, |a| {b: N, c: N})",
        "x = g(1, |a| {\n  b: N, c: N\n})\n",
    ),
    (
        "x = g(N, N, (\n  a = 1\n  a\n))",
        "x = g(N, N, (\n  a = 1\n  a\n))\n",
    ),
    ("g(N, a, {b, c: N}) -> 1", "g(N, a, {\n  b, c: N\n}) -> 1\n"),
    // A tuple only if it does not fit on a line of its own.
    ("x = g(1, |a| (N, N))", "x = g(1, |a|\n  (N, N)\n)\n"),
    (
        "x = g(|a| (N, N, 1234567))",
        "x = g(|a| (\n  N,\n  N,\n  1234567,\n))\n",
    ),
    // Not where another argument is written alike, or the text before is wide.
    (
        "x = g({a: N}, {b: N, c: 1})",
        "x = g(\n  {a: N},\n  {b: N, c: 1},\n)\n",
    ),
    (
        "x = g(N, N, |a| (\n  b = a\n  b\n))",
        "x = g(\n  N,\n  N,\n  |a| (\n    b = a\n    b\n  ),\n)\n",
    ),
];

#[test]
fn a_call_holds_on_to_its_last_argument() {
    assert_layout(HELD);
}

fn assert_layout(cases: &[(&str, &str)]) {
    let name = "n".repeat(38);
    for (source, expected) in cases {
        let source = source.replace('N', &name);
        assert_eq!(formatted(&source), expected.replace('N', &name));
    }
}

#[test]
fn only_numbers_and_characters_fill_lines() {
    let numbers = |ends: &str| format!("x = [{}'a', (1, 2){ends}]", "100, ".repeat(18));
    let filled = format!(
        "x = [\n  {},\n  100, 'a', (1, 2),\n]\n",
        ["100"; 17].join(", ")
    );
    assert_eq!(formatted(&numbers("")), filled);
    assert_eq!(formatted(&numbers(",")), filled);
    let names = format!("export {{{}a}}", "name, ".repeat(18));
    let apart = format!("export {{\n{}  a,\n}}\n", "  name,\n".repeat(18));
    assert_eq!(formatted(&names), apart);
}

#[test]
fn a_blank_line_is_above_each_definition() {
    for (source, expected) in [
        // Above the comment that touches it. Its examples stay with it.
        (
            "f : A\nf(0) -> 1\nf(a) -> a\nexpect f(0) == 1\n# g\ng(a) -> a\n\n\nh = 1",
            "f : A\nf(0) -> 1\nf(a) -> a\nexpect f(0) == 1\n\n# g\ng(a) -> a\n\nh = 1\n",
        ),
        // One above an example has a meaning, so it is as it was.
        (
            "f(a) -> a\n\nexpect f(1) == 1\n# b\nexpect f(2) == 2",
            "f(a) -> a\n\nexpect f(1) == 1\n# b\nexpect f(2) == 2\n",
        ),
        // Signatures alone, and values without one, may stand together.
        ("f : A\ng : A\n\n\nh : A", "f : A\ng : A\n\nh : A\n"),
        (
            "a = 1\nb = 2\nc : A\nc = 3",
            "a = 1\nb = 2\n\nc : A\nc = 3\n",
        ),
        // The methods of a type, and what a block contains.
        (
            "T : A.(\n\nf : A\nf(0) -> 1\ng(b) -> (a = 1 b = 2 a)\n)",
            "T : A.(\n  f : A\n  f(0) -> 1\n\n  g(b) -> (\n    a = 1\n    b = 2\n    a\n  )\n)\n",
        ),
        // Between a file's first comment, its header and the rest.
        (
            "# a\nimport b {c}\nimport d {e}\nexpect c",
            "# a\n\nimport b {c}\nimport d {e}\n\nexpect c\n",
        ),
        ("# a\nf(b) -> 1", "# a\nf(b) -> 1\n"),
    ] {
        assert_eq!(formatted(source), expected, "{source:?}");
    }
}

#[test]
fn a_part_that_is_off_stays_as_it_is() {
    let table = "\n t  =  [ 1,2,\r\n\t 3 ]  \n\n  ";
    let source = format!("a=1\n# fmt: off{table}\n# fmt: on\nb=[2,\n3]");
    let expected = format!("a = 1\n# fmt: off{table}\n# fmt: on\nb = [2, 3]\n");
    assert_eq!(formatted(&source), expected);

    let rows = "\n    A1,  B1,\n    A2,  B2,";
    let source = format!("T:[\n# fmt: off{rows}\n# fmt: on\n].(a=1)");
    let expected = format!("T : [\n  # fmt: off{rows}\n  # fmt: on\n].(\n  a = 1\n)\n");
    assert_eq!(formatted(&source), expected);

    // The rest of the file, whether or not it ends with a line break.
    for rest in ["b=2", "b=2\n\n\n", "b=2\r\n"] {
        let source = format!("a=1\n# fmt: off\n{rest}");
        let expected = format!("a = 1\n# fmt: off\n{rest}");
        assert_eq!(formatted(&source), expected);
    }
}

#[test]
fn a_part_that_is_off_ends_in_the_brackets_it_began_in() {
    for (source, line) in [
        ("x =\n# fmt: off\n1", 2),
        ("x = [\n# fmt: off\n1]\n# fmt: on", 2),
        ("x=1\n# fmt: off\ny = [\n# fmt: on\n1]", 2),
        ("# fmt: off\nx = 1 +\n# fmt: on\n1", 3),
    ] {
        let error = faun_fmt::format(Path::new("a.fn"), source).unwrap_err();
        let said = error.to_string();
        assert!(said.contains("need to be in the same brackets"), "{said}");
        assert!(said.contains(&format!("a.fn:{line}:1")), "{said}");
    }
}

/// Where Cargo keeps the source of the Faun this is built with.
fn faun() -> PathBuf {
    let metadata = Command::new(env!("CARGO"))
        .args(["metadata", "--format-version", "1", "--locked"])
        .current_dir(env!("CARGO_MANIFEST_DIR"))
        .output()
        .unwrap();
    let metadata: serde_json::Value = serde_json::from_slice(&metadata.stdout).unwrap();
    let packages = metadata["packages"].as_array().unwrap();
    let frontend = packages
        .iter()
        .find(|package| package["name"] == "faun-frontend")
        .unwrap();
    let manifest = Path::new(frontend["manifest_path"].as_str().unwrap());
    manifest.ancestors().nth(3).unwrap().to_owned()
}

fn find_sources(directory: &Path, sources: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(directory).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            find_sources(&path, sources);
        } else if path.extension() == Some("fn".as_ref()) {
            sources.push(path);
        }
    }
}

#[test]
fn the_formatter_is_in_its_own_layout() {
    let source = Path::new(env!("CARGO_MANIFEST_DIR")).join("faun");
    let checked = fmt(&source, &["--check"], "");
    assert_eq!(checked.status, Some(0), "{}", checked.stdout);
}

/// Puts `gap` between any two tokens that have no comment or blank line between
/// them, but before a call's `(`, in a string, and before a `return`.
fn rebroken(source: &str, gap: &str) -> String {
    let mut text = String::new();
    let mut end = 0;
    let mut in_string = false;
    for token in lex(source).unwrap() {
        let start = usize::try_from(token.start).unwrap();
        let between = &source[end..start];
        let stays = between.contains('#') || between.matches('\n').count() > 1;
        let is_held = in_string || token.kind == Kind::CallParen || end == 0;
        text.push_str(match token.kind {
            _ if stays || is_held => between,
            Kind::KwReturn => " ",
            _ => gap,
        });
        in_string = match token.kind {
            Kind::StrStart => true,
            Kind::StrEnd => false,
            _ => in_string,
        };
        let written = token.text(source);
        text.push_str(written);
        end = start + written.len();
    }
    text
}

#[test]
fn every_source_of_faun_has_one_layout_wherever_its_lines_break() {
    let mut sources = Vec::new();
    for directory in ["examples", "library", "src"] {
        find_sources(&faun().join(directory), &mut sources);
    }
    // Some have syntax errors on purpose. This one is a megabyte of numbers.
    let mut texts = sources
        .into_iter()
        .map(|path| (fs::read_to_string(&path).unwrap(), path))
        .filter(|(text, _)| faun_syntax::parse(text).is_ok() && text.len() < 1 << 20)
        .collect::<Vec<_>>();
    assert!(texts.len() > 500, "{} sources found", texts.len());
    // Each thread has large and small ones.
    texts.sort_by_key(|(text, _)| text.len());
    let threads = thread::available_parallelism().unwrap().get();
    thread::scope(|scope| {
        for first in 0..threads {
            let texts = texts.iter().skip(first).step_by(threads);
            scope.spawn(|| texts.for_each(|(text, path)| assert_one_layout(text, path)));
        }
    });
}

fn assert_one_layout(text: &str, path: &Path) {
    let expected = formatted(text);
    for gap in [" ", "\n"] {
        if !text.contains("# fmt: off") {
            let again = faun_fmt::format(path, &rebroken(text, gap)).unwrap();
            assert_eq!(again, expected, "{}", path.display());
        }
    }
}

/// Puts each of `gaps` in turn between two tokens, but before a call's `(`, in a
/// string, and before a `return`, which begins no line.
fn respaced(source: &str, gaps: &[&str]) -> String {
    let mut gaps = gaps.iter().cycle();
    let mut text = String::new();
    let mut in_string = false;
    for token in lex(source).unwrap() {
        if token.kind == Kind::KwReturn {
            text.push(' ');
        } else if !in_string && token.kind != Kind::CallParen {
            text.push_str(gaps.next().unwrap());
        } else if !text.ends_with(['"', '{']) && token.kind != Kind::CallParen {
            // Space in a splice may part two words.
            let start = usize::try_from(token.start).unwrap();
            let before = source[..start].trim_end().len();
            text.push_str(&source[before..start]);
        }
        in_string = match token.kind {
            Kind::StrStart => true,
            Kind::StrEnd => false,
            _ => in_string,
        };
        write!(text, "{}", token.text(source)).unwrap();
    }
    text
}

#[test]
fn a_comment_or_a_break_fits_between_any_tokens() {
    let mut sources = Vec::new();
    find_sources(&faun().join("examples/syntax"), &mut sources);
    assert!(!sources.is_empty());
    for path in sources {
        let source = fs::read_to_string(path).unwrap();
        for gaps in [
            &[" "][..],
            &["\r\n\t"],
            &[" # after\n"],
            &["\n\n\n# above\n", " ", "\n", " # after\n\n"],
        ] {
            formatted(&respaced(&source, gaps));
        }
    }
}

#[test]
fn deep_nesting_and_long_lines_are_formatted() {
    // The parser refuses more than a thousand levels, and an operator is one.
    let depth = 900;
    let deep = format!("x = {}1{}", "(".repeat(depth), ")".repeat(depth));
    let long = format!("x = {}0\n", "1 + ".repeat(depth));
    let broken = format!("x = 1\n{}  + 0\n", "  + 1\n".repeat(depth - 1));
    let here = folder("deep");
    let ran = fmt(&here, &["-"], &deep);
    assert_eq!((ran.status, ran.stderr.as_str()), (Some(0), ""));
    let written = ran.stdout.split_whitespace().collect::<String>();
    assert_eq!(written, deep.replace(' ', ""));
    let ran = fmt(&here, &["-"], &long);
    assert_eq!((ran.status, ran.stderr.as_str()), (Some(0), ""));
    assert_eq!(ran.stdout, broken);
}
