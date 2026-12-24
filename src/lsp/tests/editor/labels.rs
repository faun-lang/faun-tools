//! Fields of records and tags of unions, which no declaration names.

use serde_json::{Value, json};

use crate::client::{Client, Place, at, covered};
use crate::packages::{references, rename};

const SHAPES: &str = "export {Tile, area, widened}

Tile = {side: Nat, name: Str}

area : Tile -> Nat
area({side, *}) -> side * side

widened : Tile -> Tile
widened(tile) -> {side: tile.side + 1, *tile}

Border = {side: Nat}

lined : Border -> Nat
lined(border) -> border.side
expect lined({side: 1}) == 1
";

/// It writes `side` as a tile's field and as another's.
const DRAWN: &str = "package {uses: {shapes: \"../../lib/shapes\"}}

import shapes {area, widened}

total : Nat -> Nat
total(side) -> area(widened({side, name: \"a\"})) + other({side: 2})

other : {side: Nat} -> Nat
other(it) -> it.side
";

const LIBRARY: &str = "lib/shapes.fn";
const DRAWING: &str = "app/src/draw.fn";

fn rejection(client: &mut Client, name: &str, place: Place<'_>, new: &str) -> String {
    rename(client, name, place, new, &[]).unwrap_err()
}

#[test]
fn a_field_is_renamed_where_its_record_goes() {
    let mut client = Client::new();
    client.write(LIBRARY, SHAPES);
    client.write(DRAWING, DRAWN);
    client.open(LIBRARY, SHAPES);
    client.open(DRAWING, DRAWN);
    let shapes = SHAPES
        .replace("{side: Nat, name", "{edge: Nat, name")
        .replace("area({side, *})", "area({edge: side, *})")
        .replace("{side: tile.side + 1", "{edge: tile.edge + 1");
    let drawn = DRAWN.replace("{side, name", "{edge: side, name");
    let texts = [(LIBRARY, SHAPES), (DRAWING, DRAWN)];
    for (name, place) in [
        (LIBRARY, at(SHAPES, "side: Nat, name", 0)),
        (LIBRARY, at(SHAPES, "side + 1", 0)),
    ] {
        let renamed = rename(&mut client, name, place, "edge", &texts);
        assert_eq!(renamed.as_ref(), Ok(&vec![shapes.clone(), drawn.clone()]));
        let found = references(&mut client, name, place);
        let lines = [
            "app/src/draw.fn:6",
            "lib/shapes.fn:3",
            "lib/shapes.fn:6",
            "lib/shapes.fn:9",
            "lib/shapes.fn:9",
        ];
        assert_eq!(found, lines);
    }
    // The cursor in `{side}` is on the local.
    let local = rename(
        &mut client,
        LIBRARY,
        at(SHAPES, "side, *", 0),
        "edge",
        &[(LIBRARY, SHAPES)],
    );
    let expected = SHAPES.replace(
        "area({side, *}) -> side * side",
        "area({side: edge, *}) -> edge * edge",
    );
    assert_eq!(local, Ok(vec![expected]));
}

const PATTERNS: &str = "export {Bad, Problem, parse, shown}

Bad = [Bad({at: Nat, problem: Problem})]

Problem = [Empty, Long]

parse : Str -> Result(Str, Bad)
parse(text) -> (
  if text.is_empty() then Error(Bad({at: 0, problem: Empty}))
  if text.size() > 9 then Error(Bad({at: 9, problem: Long}))
  else Ok(text)
)

shown : Bad -> Str
shown(Bad({at, problem: Empty})) -> \"empty at ${at}\"
shown(Bad({at, problem: Long})) -> \"long at ${at}\"

located : Str -> [Bad(Nat), Good]
located(text) -> if text.is_empty() then Bad(0) else Good
";

const READER: &str = "package {uses: {patterns: \"../../lib/patterns\"}}

import patterns {Bad, parse, shown}

read : Str -> Result(Str, Bad)
read(text) -> parse(text)

told : Str -> Str
told(text) -> read(text) is (
  Ok(read) then read
  Error(Bad({problem: Empty, *})) then \"nothing\"
  Error(bad) then shown(bad)
)
";

const PARSING: &str = "lib/patterns.fn";
const READING: &str = "app/src/read.fn";

#[test]
fn a_tag_is_renamed_where_its_union_goes() {
    let mut client = Client::new();
    client.write(PARSING, PATTERNS);
    client.write(READING, READER);
    client.open(PARSING, PATTERNS);
    client.open(READING, READER);
    let texts = [(PARSING, PATTERNS), (READING, READER)];
    let places = [
        (PARSING, at(PATTERNS, "Empty, Long", 0)),
        (READING, at(READER, "Empty, *", 0)),
    ];
    for (name, place) in places {
        let renamed = rename(&mut client, name, place, "Nothing", &texts);
        let expected = [PATTERNS, READER].map(|text| text.replace("Empty", "Nothing"));
        assert_eq!(renamed, Ok(expected.to_vec()));
    }
}

/// `Bad = [Bad(…)]` is one name, as is a type and its constructor.
#[test]
fn a_tag_is_renamed_with_the_alias_of_its_name() {
    let mut client = Client::new();
    client.write(PARSING, PATTERNS);
    client.write(READING, READER);
    client.open(PARSING, PATTERNS);
    client.open(READING, READER);
    let texts = [(PARSING, PATTERNS), (READING, READER)];
    // The last function's tag is of another union.
    let (one, other) = PATTERNS.split_once("located").unwrap();
    let patterns = format!("{}located{other}", one.replace("Bad", "Wrong"));
    let expected = vec![patterns, READER.replace("Bad", "Wrong")];
    let places = [
        (PARSING, at(PATTERNS, "Bad = ", 0)),
        (PARSING, at(PATTERNS, "Bad({at: Nat", 0)),
        (READING, at(READER, "Bad, parse", 0)),
        (READING, at(READER, "Bad({problem", 0)),
    ];
    for (name, place) in places {
        let renamed = rename(&mut client, name, place, "Wrong", &texts);
        assert_eq!(renamed.as_ref(), Ok(&expected), "{}", place.code);
        assert_eq!(
            references(&mut client, name, place).len(),
            12,
            "{}",
            place.code
        );
    }
    let place = at(PATTERNS, "Bad(0)", 0);
    let renamed = rename(&mut client, PARSING, place, "Wrong", &texts[..1]);
    let expected = format!("{one}located{}", other.replace("Bad", "Wrong"));
    assert_eq!(renamed, Ok(vec![expected]));
}

/// Neither library knows of the other, and the program does not write the
/// field.
#[test]
fn a_program_can_make_two_labels_one() {
    let mut client = Client::new();
    let sizes = "export {size}\n\nsize : Nat -> {wide: Nat}\nsize(n) -> {wide: n}\n";
    let areas = "export {area}\n\narea : {wide: Nat} -> Nat\narea({wide}) -> wide * wide\n";
    let main = "package {uses: {sizes: \"../../sizes/main\", areas: \"../../areas/main\"}}

import sizes {size}
import areas {area}

four : Nat
four = area(size(2))
";
    client.write("sizes/main.fn", sizes);
    client.write("areas/main.fn", areas);
    client.write("app/src/main.fn", main);
    client.open("sizes/main.fn", sizes);
    let place = at(sizes, "wide: Nat", 0);
    let texts = [("areas/main.fn", areas), ("sizes/main.fn", sizes)];
    let renamed = rename(&mut client, "sizes/main.fn", place, "across", &texts);
    let areas = areas.replace("wide: Nat", "across: Nat");
    let areas = areas.replace("({wide})", "({across: wide})");
    assert_eq!(renamed, Ok(vec![areas, sizes.replace("wide", "across")]));
}

#[test]
fn a_label_that_is_not_the_users_own_is_not_renamed() {
    let mut client = Client::new();
    let text = "main!(host) -> (
  said = read([72, 105]).else(\"?\")
  host.stdout.write_line!(said)
  host.exit!(0)
)

read : List(U8) -> Result(Str, [NotUtf8])
read(bytes) -> Str.from_utf8(bytes)
";
    client.open("main.fn", text);
    let expected = "the standard library has this name too";
    let place = at(text, "NotUtf8", 0);
    assert_eq!(rejection(&mut client, "main.fn", place, "Odd"), expected);
    let prepared = client.ask("prepareRename", "main.fn", place, &json!({}));
    assert_eq!(prepared.unwrap_err()["message"], expected);
    let place = at(text, "stdout", 0);
    assert_eq!(rejection(&mut client, "main.fn", place, "out"), expected);
}

#[test]
fn a_new_name_that_another_label_has_is_rejected() {
    let mut client = Client::new();
    let text = "Pair = {left: Nat, right: Nat}

sum : Pair -> Nat
sum(pair) -> pair.left + pair.right

Mark : [Here]
marked : [Gone] -> Mark
marked(Gone) -> Here

either(is_left) -> if is_left then First else Second
";
    client.open("lib.fn", text);
    let place = at(text, "left: ", 0);
    let rejected = rejection(&mut client, "lib.fn", place, "right");
    assert!(
        rejected.starts_with("`right` cannot be used here: "),
        "{rejected}"
    );
    let place = at(text, "Gone]", 0);
    let rejected = rejection(&mut client, "lib.fn", place, "Here");
    assert!(
        rejected.starts_with("`Here` cannot be used here: "),
        "{rejected}"
    );
    let place = at(text, "First", 0);
    let rejected = rejection(&mut client, "lib.fn", place, "Second");
    assert_eq!(rejected, "`Second` already means something else here");
    let place = at(text, "First", 0);
    let rejected = rejection(&mut client, "lib.fn", place, "first");
    let expected = "the names of types, constructors and tags are capitalised, and no others";
    assert_eq!(rejected, expected);
}

#[test]
fn an_error_that_could_hide_a_label_rejects_the_rename() {
    let mut client = Client::new();
    client.write(LIBRARY, SHAPES);
    client.open(LIBRARY, SHAPES);
    // The error's package has no other `name`.
    let broken = DRAWN.replace("it.side", "it.size");
    client.write(DRAWING, &broken);
    let place = at(SHAPES, "name: Str", 0);
    let texts = [(LIBRARY, SHAPES), (DRAWING, broken.as_str())];
    let renamed = rename(&mut client, LIBRARY, place, "title", &texts);
    let expected = [SHAPES, &broken].map(|text| text.replace("name:", "title:"));
    assert_eq!(renamed, Ok(expected.to_vec()));
    // It has another `side`, whose record the error is in.
    let place = at(SHAPES, "side: Nat, name", 0);
    let rejected = rejection(&mut client, LIBRARY, place, "edge");
    let expected = "`side` cannot be renamed while `app/src/draw.fn:9` has an error: ";
    assert!(rejected.starts_with(expected), "{rejected}");
}

#[test]
fn a_label_is_followed_to_the_one_type_that_lists_it() {
    let mut client = Client::new();
    client.write(PARSING, PATTERNS);
    client.write(READING, READER);
    client.open(READING, READER);
    for (code, listed) in [
        ("Empty, *", "Empty, Long"),
        ("problem: Empty", "problem: P"),
    ] {
        let found = client.at("definition", READING, at(READER, code, 0));
        let line = PATTERNS.lines().position(|line| line.contains(listed));
        assert_eq!(found["range"]["start"]["line"], line.unwrap(), "{found}");
        assert!(code.starts_with(covered(PATTERNS, &found["range"])));
    }

    // Two types list the field of a record that is both.
    let text = "One = {x: Nat}\nTwo = {x: Nat}\nboth : One -> Two\nboth(one) -> one\nx(it) -> both({x: it})\n";
    client.open("lib.fn", text);
    let found = client.at("definition", "lib.fn", at(text, "x: it", 0));
    assert_eq!(found, Value::Null);
}

#[test]
fn hover_shows_a_label_as_its_type_lists_it() {
    let mut client = Client::new();
    client.write(PARSING, PATTERNS);
    client.write(READING, READER);
    client.open(READING, READER);
    client.open(PARSING, PATTERNS);
    let mut hover = |name, text, code| client.hover(name, at(text, code, 0));
    let problem = "```faun\nproblem : Problem\n```";
    assert_eq!(hover(READING, READER, "problem: Empty"), problem);
    assert_eq!(hover(PARSING, PATTERNS, "problem: Empty}"), problem);
    assert_eq!(hover(PARSING, PATTERNS, "problem: Problem"), problem);
    let bad = "```faun\nBad({at: Nat, problem: Problem})\n```";
    assert_eq!(hover(READING, READER, "Bad({problem"), bad);
    assert_eq!(hover(READING, READER, "Empty, *"), "```faun\nEmpty\n```");
    // No declared type lists this one.
    let located = hover(PARSING, PATTERNS, "Bad(0)");
    assert_eq!(located, "```faun\n[Bad(Nat), Good]\n```");
}
