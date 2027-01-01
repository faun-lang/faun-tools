//! Each feature, through the server's message loop.

use std::path::{Path, PathBuf};

use faun_frontend::Diagnostic;
use faun_frontend::packages::{Fetch, PackageUrl};
use faun_lsp::Options;
use serde_json::{Value, json};

use crate::client::{Client, Place, at, covered, edited, faun, options};
use crate::packages::rename;

fn labels(found: &Value) -> Vec<&str> {
    let items = found.as_array().into_iter().flatten();
    items.map(|item| item["label"].as_str().unwrap()).collect()
}

fn names(found: &Value) -> Vec<&str> {
    let items = found.as_array().into_iter().flatten();
    items.map(|item| item["name"].as_str().unwrap()).collect()
}

#[test]
fn a_session_starts_and_ends() {
    let client = Client::new();
    assert_eq!(client.started["capabilities"]["positionEncoding"], "utf-16");
    assert_eq!(client.started["capabilities"]["hoverProvider"], true);
    assert_eq!(client.started["serverInfo"]["name"], "faun-lsp");
    let version = client.started["serverInfo"]["version"].as_str().unwrap();
    assert!(version.contains("(Faun "), "{version}");
    client.shut_down();
}

#[test]
fn what_is_not_a_request_is_rejected() {
    let mut client = Client::new();
    let unknown = client.request("faun/unknown", &json!({})).unwrap_err();
    assert_eq!(unknown["code"], -32601);
    client.send(&json!([1, 2]));
    client.notify("$/unknown", &json!({}));
    let missing = json!({ "textDocument": { "uri": "file:///none.fn" }, "position": {} });
    assert_eq!(
        client.request("textDocument/hover", &missing),
        Ok(Value::Null)
    );
    client.open("lib.fn", "one = 1\n");
    client.change("lib.fn", &json!([{ "range": { "start": 3 } }, 5]));
    assert_eq!(client.diagnostics("lib.fn"), [Value::Null; 0]);
    client.shut_down();
}

#[test]
fn diagnostics_follow_the_text() {
    let mut client = Client::new();
    let text = "f : Nat -> Str\nf(x) -> x\n";
    client.open("lib.fn", text);
    let found = client.diagnostics("lib.fn");
    let [error] = &found[..] else {
        panic!("one error: {found:?}");
    };
    assert_eq!(error["severity"], 1);
    let message = error["message"].as_str().unwrap();
    assert!(message.contains("`f` returns the wrong type"), "{message}");
    assert!(message.contains("expected `Str`, found `Nat`"), "{message}");
    assert_eq!(covered(text, &error["range"]), "x");

    let end = json!({ "line": 1, "character": 8 });
    let range = json!({ "start": end, "end": { "line": 1, "character": 9 } });
    client.change(
        "lib.fn",
        &json!([{ "range": range, "text": "x.inspect()" }]),
    );
    assert_eq!(client.diagnostics("lib.fn"), [Value::Null; 0]);
}

#[test]
fn warnings_and_labels_are_kept() {
    let mut client = Client::new();
    client.open("lib.fn", "f(x) -> (\n  y = x + 1\n  x\n)\n");
    let found = client.diagnostics("lib.fn");
    assert_eq!(found[0]["severity"], 2, "{found:?}");

    client.replace("lib.fn", "one = 1\ntwo = 2\none = 3\n");
    let found = client.diagnostics("lib.fn");
    assert_eq!(found[0]["severity"], 1);
    let related = &found[0]["relatedInformation"][0];
    assert_eq!(
        related["location"]["uri"],
        client.uri("lib.fn"),
        "{found:?}"
    );
}

#[test]
fn an_error_is_reported_in_its_own_file() {
    let mut client = Client::new();
    client.write(
        "main.fn",
        "import part {one}\n\nmain! : {} => {}\nmain!({}) -> {}\n\ntwo = one\n",
    );
    client.write("part.fn", "export {one}\n\none = 1\n");
    client.open("part.fn", "export {one}\n\none = missing\n");
    let found = client.diagnostics("part.fn");
    assert!(
        found[0]["message"].as_str().unwrap().contains("missing"),
        "{found:?}"
    );
    client.replace("part.fn", "export {}\n");
    let found = client.diagnostics("main.fn");
    assert_eq!(found[0]["severity"], 1, "{found:?}");
    client.replace("part.fn", "export {one}\n\none = 1\n");
    client.diagnostics("part.fn");
}

#[test]
fn an_error_in_the_standard_library_is_shown_where_it_comes_from() {
    let mut client = Client::new();
    let refused =
        "src/cli/tests/refused/a_list_of_functions_is_rejected_at_the_call_that_reads_it.fn";
    let text = std::fs::read_to_string(faun().join(refused)).unwrap();
    client.open("main.fn", &text);
    let found = client.diagnostics("main.fn");
    let shown = covered(&text, &found[0]["range"]);
    assert_eq!(shown, "functions.map(|f| f(1))", "{found:?}");
    let related = &found[0]["relatedInformation"][0];
    assert_eq!(related["message"], "the function is used as a value here");
    let name = "standard/list.fn";
    assert_eq!(related["location"]["uri"], client.uri(name));
    let standard = std::fs::read_to_string(client.folder.join(name)).unwrap();
    assert_eq!(covered(&standard, &related["location"]["range"]), "head");
}

const LIBRARY: &str = "# Shapes, and how large they are.

export {Shape.*, area, largest}

# A shape on a grid.
Shape : [Square(Nat), Oblong(Nat, Nat)].(
  # How many cells it covers.
  size : Shape -> Nat
  size(Square(side)) -> side * side
  size(Oblong(width, height)) -> width * height
)

unit = Square(1)

# The cells of every shape.
area : List(Shape) -> Nat
area(shapes) -> (
  sizes = shapes.map(|shape| shape.size())
  total = sizes.sum()
  total
)

largest : List(Shape) -> Nat
largest(shapes) -> shapes.fold(0, |most, shape| most.max(shape.size()))
";

#[test]
fn hover_shows_types_and_comments() {
    let mut client = Client::new();
    // With an error it is not compiled, which would add its memory tags.
    let text = &format!("{LIBRARY}\nexpect \"\"\n");
    client.open("lib.fn", text);
    assert!(!client.diagnostics("lib.fn").is_empty());
    let mut hover = |code: &str, index| client.hover("lib.fn", at(text, code, index));
    assert_eq!(
        hover("size()", 0),
        "```faun\nsize : Shape -> Nat\n```\n\nHow many cells it covers."
    );
    assert_eq!(
        hover("area :", 0),
        "```faun\narea : List(Shape) -> Nat\n```\n\nThe cells of every shape."
    );
    assert_eq!(hover("unit", 0), "```faun\nunit : Shape\n```");
    assert_eq!(hover("side *", 0), "```faun\nside : Nat\n```");
    assert_eq!(hover("sizes.", 0), "```faun\nsizes : List(Nat)\n```");
    assert_eq!(hover("shape.size", 0), "```faun\nshape : Shape\n```");
    assert_eq!(
        hover("Shape)", 0),
        "```faun\nShape : [Square(Nat), Oblong(Nat, Nat)]\n```\n\nA shape on a grid."
    );
    assert_eq!(
        hover("Oblong(w", 0),
        "```faun\nOblong : (Nat, Nat) -> Shape\n```\n\nA shape on a grid."
    );
    assert_eq!(hover("0,", 0), "```faun\nNat\n```");
    let of_standard = hover("sum()", 0);
    assert!(of_standard.starts_with("```faun\nsum : "), "{of_standard}");
    assert!(of_standard.len() > "```faun\nsum : List(Nat) -> Nat\n```".len());
}

#[test]
fn an_error_leaves_the_rest_of_its_function() {
    let mut client = Client::new();
    for broken in [
        "missing(shapes)",
        "shapes.missing()",
        "= = (",
        "shapes.map(",
    ] {
        let text = LIBRARY.replace("sizes.sum()", broken);
        client.open("lib.fn", &text);
        assert!(!client.diagnostics("lib.fn").is_empty(), "{broken}");
        let mut hover = |code: &str| client.hover("lib.fn", at(&text, code, 0));
        assert_eq!(
            hover("sizes ="),
            "```faun\nsizes : List(Nat)\n```",
            "{broken}"
        );
        assert_eq!(hover("most.max"), "```faun\nmost : Nat\n```", "{broken}");
    }
}

#[test]
fn names_are_followed_across_modules_and_packages() {
    let mut client = Client::new();
    let main = "package {
  uses: {shapes: \"shapes/main\"},
}

import part {twice}
import shapes {one}
import shapes.area {area}

export {four, five}

four = twice(2)
five = area(4) + one
";
    let part = "export { twice }\n\ntwice : Nat -> Nat\ntwice(x) -> x + x\n";
    client.write("part.fn", part);
    let shapes = "package {}\n\nimport area\n\nexport {one, area}\n\none = 1\n";
    client.write("shapes/main.fn", shapes);
    client.write(
        "shapes/area.fn",
        "export { area }\n\narea(side) -> side * side\n",
    );
    client.open("main.fn", main);
    let errors = client.diagnostics("main.fn");
    assert_eq!(errors, [Value::Null; 0]);
    let mut follow =
        |code: &str, index, method: &str| client.at(method, "main.fn", at(main, code, index));
    let twice = follow("twice(", 0, "definition");
    assert_eq!(covered(part, &twice["range"]), "twice");
    assert_eq!(twice["range"]["start"]["line"], 2);
    let one = follow("one", 1, "definition");
    let area = follow("area(", 0, "definition");
    let module = follow("part", 0, "definition");
    let nat = follow("four", 0, "typeDefinition");
    assert_eq!(twice["uri"], client.uri("part.fn"));
    assert_eq!(one["uri"], client.uri("shapes/main.fn"));
    assert_eq!(area["uri"], client.uri("shapes/area.fn"));
    assert_eq!(module["uri"], client.uri("part.fn"));
    let uri = nat["uri"].as_str().unwrap();
    assert!(uri.contains("standard/"), "{nat}");
}

#[test]
fn a_field_is_followed_to_its_type() {
    let mut client = Client::new();
    let shapes = "export {Point.*, Line.*, Either.*}

Point : {across : Nat, down : Nat}

Line : [Line({from : Point, to : Point})]

Either : [Left({across : Nat}), Right]
";
    client.write("shapes.fn", shapes);
    let main = "import shapes {Point, Line}

export {size, moved}

size : (Line, {down : Nat}) -> Nat
size(line, plain) -> line.to.across + plain.down

moved : List(Point) -> List(Nat)
moved(points) -> points.map(|point| point.down + 1)
";
    client.open("main.fn", main);
    assert_eq!(client.diagnostics("main.fn"), [Value::Null; 0]);
    for (code, line) in [("to.across", 4), ("across +", 2), ("down + 1", 2)] {
        let found = client.at("definition", "main.fn", at(main, code, 0));
        assert_eq!(found["uri"], client.uri("shapes.fn"), "{code}");
        assert_eq!(found["range"]["start"]["line"], line, "{code}");
        let name = covered(shapes, &found["range"]);
        assert!(code.starts_with(name), "{code}: {name}");
    }
    // The type of a plain record has no declaration.
    let found = client.at("definition", "main.fn", at(main, "down\n", 0));
    assert_eq!(found, Value::Null);
}

#[test]
fn the_standard_library_can_be_opened() {
    let mut client = Client::new();
    let text = "f(x) -> [x].size()\n";
    client.open("lib.fn", text);
    let found = client.at("definition", "lib.fn", at(text, "size", 0));
    let name = "standard/list.fn";
    assert_eq!(found["uri"], client.uri(name));
    let standard = std::fs::read_to_string(client.folder.join(name)).unwrap();
    assert_eq!(covered(&standard, &found["range"]), "size");

    client.open(name, &standard);
    let place = Place {
        text: &standard,
        code: "List(a)",
        index: 1,
    };
    let hover = client.hover(name, place);
    assert!(hover.contains("List(a) :"), "{hover}");
    assert_eq!(client.diagnostics(name), [Value::Null; 0]);
}

#[test]
fn references_and_highlights_are_found() {
    let mut client = Client::new();
    let main = "import part {twice}\n\nfour = twice(2)\neight = twice(four)\n";
    client.write(
        "part.fn",
        "export {twice}\n\ntwice : Nat -> Nat\ntwice(x) -> x + x\n",
    );
    client.open("main.fn", main);
    let place = at(main, "twice", 1);
    let mut count = |method: &str, declared: bool| {
        let context = json!({ "context": { "includeDeclaration": declared } });
        let found = client.ask(method, "main.fn", place, &context).unwrap();
        found.as_array().unwrap().len()
    };
    // The import, two calls, the export, the signature and the clause.
    assert_eq!(count("references", true), 6);
    assert_eq!(count("references", false), 4);
    assert_eq!(count("documentHighlight", true), 3);
}

#[test]
fn symbols_are_listed() {
    let mut client = Client::new();
    client.open("lib.fn", LIBRARY);
    let document = json!({ "textDocument": { "uri": client.uri("lib.fn") } });
    let found = client
        .request("textDocument/documentSymbol", &document)
        .unwrap();
    assert_eq!(names(&found), ["Shape", "unit", "area", "largest"]);
    assert_eq!(names(&found[0]["children"]), ["Square", "Oblong", "size"]);
    let area = covered(LIBRARY, &found[2]["range"]);
    assert!(area.starts_with("area :") && area.ends_with(')'), "{area}");
    let mut search = |query: &str| {
        let found = client.request("workspace/symbol", &json!({ "query": query }));
        names(&found.unwrap()).join(" ")
    };
    assert_eq!(search("lgs"), "largest");
    assert_eq!(search("sz"), "size");

    let folds = client
        .request("textDocument/foldingRange", &document)
        .unwrap();
    let area = json!({ "startLine": 16, "endLine": 20 });
    assert!(folds.as_array().unwrap().contains(&area), "{folds}");
}

#[test]
fn a_name_is_renamed_wherever_it_is_written() {
    let mut client = Client::new();
    let main = "import part {Point, twice}\n\nmove(point) -> (\n  {x, *} = point\n  twice(x)\n)\n";
    let part = "export {Point, twice}\n\nPoint = {x : Nat, y : Nat}\n\ntwice(n) -> n + n\n";
    client.write("part.fn", part);
    client.open("main.fn", main);
    let mut rename = |code: &str, index, new: &str| {
        let more = json!({ "newName": new });
        client.ask("rename", "main.fn", at(main, code, index), &more)
    };
    let local = rename("x)", 0, "across").unwrap();
    let double = rename("twice(", 0, "double").unwrap();
    let main_uri = client.uri("main.fn");
    let part_uri = client.uri("part.fn");
    let renamed = edited(main, &local["changes"][&main_uri]);
    assert!(
        renamed.contains("{x: across, *} = point\n  twice(across)"),
        "{renamed}"
    );
    let renamed = edited(main, &double["changes"][&main_uri]);
    assert_eq!(renamed, main.replace("twice", "double"));
    let renamed = edited(part, &double["changes"][&part_uri]);
    assert_eq!(renamed, part.replace("twice", "double"));
}

#[test]
fn an_import_keeps_the_name_it_gives() {
    let mut client = Client::new();
    let main = "import part {one: first}\n\ntwo = first + first\n";
    let part = "export {one}\n\none = 1\n";
    client.write("part.fn", part);
    client.open("main.fn", main);
    let mut rename = |code: &str, index| {
        let more = json!({ "newName": "unit" });
        let place = at(main, code, index);
        let renamed = client.ask("rename", "main.fn", place, &more).unwrap();
        renamed["changes"].clone()
    };
    let declared = rename("one", 0);
    let given = rename("first", 1);
    let (main_uri, part_uri) = (client.uri("main.fn"), client.uri("part.fn"));
    let expected = main.replace("one", "unit");
    assert_eq!(edited(main, &declared[&main_uri]), expected);
    let expected = part.replace("one", "unit");
    assert_eq!(edited(part, &declared[&part_uri]), expected);
    let expected = main.replace("first", "unit");
    assert_eq!(edited(main, &given[&main_uri]), expected);
    assert_eq!(given[&part_uri], Value::Null);
}

#[test]
fn a_rename_that_changes_a_meaning_is_rejected() {
    let mut client = Client::new();
    let text = "one = 1

f(x) -> (
  y = x + one
  [x].map(|z| z + y)
)

h! : {} => {}
h!({}) -> {}
";
    client.open("lib.fn", text);
    let mut rejection = |code: &str, new: &str| {
        let more = json!({ "newName": new });
        let rejected = client.ask("rename", "lib.fn", at(text, code, 0), &more);
        rejected.expect_err(new)["message"]
            .as_str()
            .unwrap()
            .to_owned()
    };
    // A capture, a capture of the renamed name, and a clash.
    rejection("y =", "z");
    rejection("z|", "y");
    rejection("one =", "x");
    rejection("one =", "f");
    assert_eq!(rejection("one =", "is"), "`is` is not a name");
    assert_eq!(rejection("one =", "a b"), "`a b` is not a name");
    assert!(rejection("one =", "One").contains("capitalised"));
    assert!(rejection("h!", "i").contains('!'));
    let more = json!({ "newName": "w" });
    client
        .ask("rename", "lib.fn", at(text, "y =", 0), &more)
        .unwrap();

    let text = "f(x) -> [x].size()\n";
    client.replace("lib.fn", text);
    let rejected = client.ask("rename", "lib.fn", at(text, "size", 0), &more);
    let message = rejected.unwrap_err()["message"].clone();
    assert_eq!(message, "this name is declared in the standard library");
    client
        .ask("prepareRename", "lib.fn", at(text, "size", 0), &json!({}))
        .unwrap_err();
}

/// Finds one package, which is no download, wherever a URL says it is.
struct Bundle(PathBuf);

impl Fetch for Bundle {
    fn fetch(&mut self, _: &PackageUrl) -> Result<PathBuf, Diagnostic> {
        Ok(self.0.clone())
    }
}

fn rejection(client: &mut Client, name: &str, place: Place<'_>) -> String {
    rename(client, name, place, "unit", &[]).unwrap_err()
}

#[test]
fn a_name_of_a_download_is_not_renamed() {
    let bundled = |folder: &Path| Options {
        fetch: Box::new(Bundle(folder.join("bundle"))),
        ..options(folder)
    };
    let mut client = Client::with(bundled, &json!({}));
    let library = "export {one, pair}\n\none = 1\n\npair = {left: 1}\n";
    client.write("bundle/main.fn", library);
    let url = format!("https://example.com/{}.tar.zst", "1".repeat(32));
    let main = format!(
        "package {{uses: {{lib: \"{url}\"}}}}

import lib {{one, pair}}

two = one + pair.left
"
    );
    client.open("main.fn", &main);
    client.open("bundle/main.fn", library);
    let expected = "this name is declared in a downloaded package";
    assert_eq!(
        rejection(&mut client, "main.fn", at(&main, "one", 1)),
        expected
    );
    assert_eq!(
        rejection(&mut client, "bundle/main.fn", at(library, "one", 1)),
        expected
    );
    let expected = "a downloaded package has this name too";
    assert_eq!(
        rejection(&mut client, "main.fn", at(&main, "left", 0)),
        expected
    );
}

#[test]
fn a_name_of_the_standard_library_is_not_renamed() {
    let mut client = Client::new();
    let main = "two = 1.max(2)\n";
    client.open("main.fn", main);
    let expected = "this name is declared in the standard library";
    assert_eq!(
        rejection(&mut client, "main.fn", at(main, "max", 0)),
        expected
    );
    let found = client.at("definition", "main.fn", at(main, "max", 0));
    let name = "standard/nat.fn";
    assert_eq!(found["uri"], client.uri(name));
    let standard = std::fs::read_to_string(client.folder.join(name)).unwrap();
    client.open(name, &standard);
    assert_eq!(
        rejection(&mut client, name, at(&standard, "max :", 0)),
        expected
    );
}

/// What is offered at the `§` in `marked`.
fn completions(client: &mut Client, marked: &str) -> Value {
    let text = marked.replace('§', "");
    client.open("lib.fn", &text);
    client.at("completion", "lib.fn", at(marked, "§", 0))
}

#[test]
fn completion_offers_what_can_be_written() {
    let mut client = Client::new();
    let mut within = |line: &str| {
        let marked = LIBRARY.replace("total = sizes.sum()", line);
        completions(&mut client, &marked)
    };
    for line in [
        "total = shapes.§",
        "total = shapes.si§",
        "total = shapes.map(|x| x).§",
        "if shapes.§",
        "shapes.§",
        "total = area([], shapes.§",
        "total = \"${shapes.§",
        "match shapes.§",
    ] {
        let found = within(line);
        let found = labels(&found);
        assert!(
            found.contains(&"map") && found.contains(&"size"),
            "{line}: {found:?}"
        );
        assert!(!found.contains(&"sizes"), "{line}: {found:?}");
    }
    let names = within("total = §");
    let names = labels(&names);
    for expected in [
        "shapes", "sizes", "area", "largest", "Shape", "Square", "List", "Ok",
    ] {
        assert!(names.contains(&expected), "{expected}: {names:?}");
    }
    assert!(!names.contains(&"side"), "{names:?}");
    let of_type = within("total = Shape.§");
    assert_eq!(labels(&of_type), ["Oblong", "Square", "size"]);
    assert_eq!(within("total = \"shapes.§"), json!(null));
}

#[test]
fn completion_knows_types_fields_and_imports() {
    let mut client = Client::new();
    let point = "Point = {across : Nat, down : Str}\n\n";
    let fields = completions(
        &mut client,
        &format!("{point}f : Point -> Nat\nf(p) -> p.§\n"),
    );
    assert_eq!(labels(&fields), ["across", "down"]);
    assert_eq!(fields[1]["detail"], "Str");
    let types = completions(&mut client, &format!("{point}f : Po§\n"));
    assert!(labels(&types).contains(&"Point"), "{types}");
    assert!(!labels(&types).contains(&"f"), "{types}");

    client.write("tools/part.fn", "export {one, Two}\n\nTwo : Nat\none = 1\n");
    let modules = completions(&mut client, "import §\n");
    assert!(labels(&modules).contains(&"tools"), "{modules}");
    assert!(labels(&modules).contains(&"faun"), "{modules}");
    let modules = completions(&mut client, "import tools.§\n");
    assert_eq!(labels(&modules), ["part"]);
    let modules = completions(&mut client, "import faun {Order}\nimport faun.§\n");
    assert!(labels(&modules).contains(&"host"), "{modules}");
    let names = completions(&mut client, "import tools.part {§}\n");
    assert_eq!(labels(&names), ["Two", "one"]);
}

#[test]
fn a_completion_is_documented_when_asked() {
    let mut client = Client::new();
    let found = completions(&mut client, &LIBRARY.replace("shape.size()", "shape.§"));
    let mut items = found.as_array().unwrap().iter();
    let size = items.find(|item| item["label"] == "size").unwrap();
    assert_eq!(size["detail"], "Shape -> Nat");
    let resolved = client.request("completionItem/resolve", size).unwrap();
    assert_eq!(
        resolved["documentation"]["value"],
        "How many cells it covers."
    );
}

#[test]
fn a_call_shows_its_signature() {
    let mut client = Client::new();
    let mut signature = |line: &str| {
        let marked = LIBRARY.replace("total = sizes.sum()", line);
        client.open("lib.fn", &marked.replace('§', ""));
        client.at("signatureHelp", "lib.fn", at(&marked, "§", 0))
    };
    let found = signature("total = largest(§");
    assert_eq!(
        found["signatures"][0]["label"],
        "largest : List(Shape) -> Nat"
    );
    assert_eq!(found["activeParameter"], 0);
    let found = signature("total = sizes.fold(0, §)");
    assert_eq!(found["activeParameter"], 2, "{found}");
    assert_eq!(
        found["signatures"][0]["parameters"]
            .as_array()
            .unwrap()
            .len(),
        3
    );
    assert_eq!(signature("total = (1, §)"), Value::Null);
}

#[test]
fn hints_show_what_is_not_plain() {
    let mut client = Client::new();
    let text = "f(xs) -> (\n  one = 1\n  size = [one].concat(xs).size()\n  size + one\n)\n";
    client.open("lib.fn", text);
    let parameters = json!({
        "textDocument": { "uri": client.uri("lib.fn") },
        "range": { "start": { "line": 0, "character": 0 }, "end": { "line": 9, "character": 0 } },
    });
    let found = client
        .request("textDocument/inlayHint", &parameters)
        .unwrap();
    assert_eq!(labels(&found), [" : Nat"]);
    assert_eq!(found[0]["position"], json!({ "line": 2, "character": 6 }));
}

#[test]
fn positions_count_the_units_agreed_on() {
    let text = "f(x) -> (\n  y = \"é𝄞\".size() + x\n  y + missing\n)\n";
    let character = |client: &mut Client, units: u32| {
        client.open("lib.fn", text);
        let position = json!({ "line": 1, "character": units });
        let parameters = json!({
            "textDocument": { "uri": client.uri("lib.fn") }, "position": position,
        });
        client.request("textDocument/hover", &parameters).unwrap()
    };
    let mut client = Client::new();
    // `x` is after 7 characters, 3 units of UTF-16 and 6 of UTF-8.
    let column = |in_string: u32| 7 + in_string + 11;
    let found = character(&mut client, column(3));
    assert_eq!(found["contents"]["value"], "```faun\nx : Nat\n```");
    assert_eq!(covered(text, &found["range"]), "x");

    let utf8 = json!({ "general": { "positionEncodings": ["utf-16", "utf-8"] } });
    let mut client = Client::with(options, &utf8);
    assert_eq!(client.started["capabilities"]["positionEncoding"], "utf-8");
    let found = character(&mut client, column(6));
    assert_eq!(found["contents"]["value"], "```faun\nx : Nat\n```");
    assert_eq!(found["range"]["start"]["character"], column(6));
}

#[test]
fn formats_a_file() {
    let mut client = Client::new();
    let text = "# é𝄞\none  = 1\n\ntwo = 2\n";
    client.open("lib.fn", text);
    let document = json!({ "textDocument": { "uri": client.uri("lib.fn") } });
    let edits = client
        .request("textDocument/formatting", &document)
        .unwrap();
    let formatted = edited(text, &edits);
    assert_eq!(formatted, text.replace("  ", " "));
    client.replace("lib.fn", &formatted);
    let edits = client.request("textDocument/formatting", &document);
    assert_eq!(edits, Ok(json!([])));
    client.replace("lib.fn", "one = (((\n");
    let rejected = client.request("textDocument/formatting", &document);
    let found = client.diagnostics("lib.fn");
    let message = rejected.unwrap_err()["message"].clone();
    let shown = found[0]["message"].as_str().unwrap();
    assert!(shown.starts_with(message.as_str().unwrap()), "{message}");
}

/// The titles of the actions at `code`, and the text after each.
fn actions(client: &mut Client, text: &str, code: &str, only: &Value) -> Vec<(String, String)> {
    let place = at(text, code, 0);
    let range = json!({ "start": place.position(), "end": place.position() });
    let more = json!({ "range": range, "context": { "only": only } });
    let found = client.ask("codeAction", "lib.fn", place, &more).unwrap();
    let uri = client.uri("lib.fn");
    let found = found.as_array().unwrap().iter().map(|action| {
        let edits = &action["edit"]["changes"][&uri];
        let title = action["title"].as_str().unwrap();
        (title.to_owned(), edited(text, edits))
    });
    found.collect()
}

#[test]
fn a_lint_is_shown_and_fixed() {
    let mut client = Client::new();
    let text = "export {closed, shut}\n\n# é𝄞\nclosed : Bool -> Bool\nclosed(open) -> open.not()\n\n\
                shut : Bool -> Bool\nshut(ajar) -> ajar.not()\n";
    client.open("lib.fn", text);
    let found = client.diagnostics("lib.fn");
    assert_eq!(found.len(), 2, "{found:?}");
    assert_eq!(found[0]["source"], "faun-lint");
    assert_eq!(covered(text, &found[0]["range"]), "open.not()");

    let closed = text.replace("open.not()", "!open");
    let both = closed.replace("ajar.not()", "!ajar");
    let every = "Fix every lint in this file".to_owned();
    let offered = [("Write `!open`".to_owned(), closed), (every, both)];
    assert_eq!(
        actions(&mut client, text, "open.not", &Value::Null),
        offered
    );
    let quick = json!(["quickfix"]);
    assert_eq!(actions(&mut client, text, "open.not", &quick), offered[..1]);
    let on_save = json!(["source.fixAll"]);
    assert_eq!(actions(&mut client, text, "export", &on_save), offered[1..]);
    assert_eq!(actions(&mut client, text, "export", &quick), []);

    // The fixes asked for just after an edit are of the text it left.
    let moved = format!("# Another line\n{text}");
    client.replace("lib.fn", &moved);
    let found = actions(&mut client, &moved, "open.not", &quick);
    assert_eq!(found[0].1, moved.replace("open.not()", "!open"));
}

#[test]
fn an_error_leaves_no_fix_for_the_text_before_it() {
    let mut client = Client::new();
    let text = "closed : Bool -> Bool\nclosed(open) -> open.not()\n";
    client.open("lib.fn", text);
    assert_eq!(
        actions(&mut client, text, "open.not", &Value::Null).len(),
        2
    );
    let broken = format!("{text}wrong : Nat\nwrong = \"\"\n");
    client.replace("lib.fn", &broken);
    assert_eq!(actions(&mut client, &broken, "open.not", &Value::Null), []);
}
