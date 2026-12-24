//! A name that several packages use, from each of them.

use serde_json::json;

use crate::client::{Client, Place, at, covered, edited};

const SHAPES: &str = "export {Shape, area, size}

Shape = {side : Nat}

area : Shape -> Nat
area({side}) -> squared(side)

size : Shape -> Nat
size(shape) -> area(shape)

squared : Nat -> Nat
squared(side) -> side * side
";

/// It has a name for `size`, and writes `area` as two things.
const DRAWN: &str = "package {uses: {shapes: \"../../lib/shapes\"}}

import shapes {area, size: extent}

# The area of a tile.
total : {area : Nat} -> Nat
total(tile) -> area({side: tile.area}) + extent({side: 1})
";

const LIBRARY: &str = "lib/shapes.fn";
const DRAWING: &str = "app/src/draw.fn";

/// An editor of a folder with the library and a package that uses it.
fn workspace() -> Client {
    let client = Client::new();
    client.write(LIBRARY, SHAPES);
    client.write(DRAWING, DRAWN);
    client
}

/// The file and line of each reference.
pub(crate) fn references(client: &mut Client, name: &str, place: Place<'_>) -> Vec<String> {
    let found = client.at("references", name, place);
    let folder = client.uri("");
    let found = found.as_array().unwrap().iter().map(|found| {
        let file = found["uri"].as_str().unwrap().replace(&folder, "");
        let line = found["range"]["start"]["line"].as_u64().unwrap() + 1;
        format!("{file}:{line}")
    });
    found.collect()
}

/// The files that a rename edits, with the texts it leaves, or why there are
/// none.
pub(crate) fn rename(
    client: &mut Client,
    name: &str,
    place: Place<'_>,
    new: &str,
    texts: &[(&str, &str)],
) -> Result<Vec<String>, String> {
    let renamed = client.ask("rename", name, place, &json!({ "newName": new }));
    let renamed = renamed.map_err(|error| error["message"].as_str().unwrap().to_owned())?;
    let changes = renamed["changes"].as_object().unwrap();
    assert_eq!(changes.len(), texts.len(), "{renamed}");
    let written = texts
        .iter()
        .map(|(name, text)| edited(text, &changes[&client.uri(name)]));
    Ok(written.collect())
}

#[test]
fn references_are_found_from_each_package() {
    let mut client = workspace();
    client.open(LIBRARY, SHAPES);
    let expected = [
        "app/src/draw.fn:3",
        "app/src/draw.fn:7",
        "lib/shapes.fn:1",
        "lib/shapes.fn:5",
        "lib/shapes.fn:6",
        "lib/shapes.fn:9",
    ];
    assert_eq!(
        references(&mut client, LIBRARY, at(SHAPES, "area", 1)),
        expected
    );
    client.open(DRAWING, DRAWN);
    assert_eq!(
        references(&mut client, DRAWING, at(DRAWN, "area({", 0)),
        expected
    );

    // The import's own name for it is a reference too.
    let expected = [
        "app/src/draw.fn:3",
        "app/src/draw.fn:3",
        "app/src/draw.fn:7",
        "lib/shapes.fn:1",
        "lib/shapes.fn:8",
        "lib/shapes.fn:9",
    ];
    assert_eq!(
        references(&mut client, LIBRARY, at(SHAPES, "size", 1)),
        expected
    );
}

#[test]
fn a_public_name_is_renamed_from_each_package() {
    let mut client = workspace();
    client.open(LIBRARY, SHAPES);
    let texts = [(LIBRARY, SHAPES), (DRAWING, DRAWN)];
    let expected = [
        SHAPES.replace("area", "cells"),
        DRAWN
            .replace("{area,", "{cells,")
            .replace("area({", "cells({"),
    ];
    let renamed = rename(&mut client, LIBRARY, at(SHAPES, "area", 1), "cells", &texts);
    assert_eq!(renamed.unwrap(), expected);

    client.open(DRAWING, DRAWN);
    let place = at(DRAWN, "area({", 0);
    client
        .ask("prepareRename", DRAWING, place, &json!({}))
        .unwrap();
    let renamed = rename(&mut client, DRAWING, place, "cells", &texts);
    assert_eq!(renamed.unwrap(), expected);
}

#[test]
fn a_name_that_an_import_gives_is_another() {
    let mut client = workspace();
    client.open(LIBRARY, SHAPES);
    let texts = [(LIBRARY, SHAPES), (DRAWING, DRAWN)];
    let renamed = rename(&mut client, LIBRARY, at(SHAPES, "size", 1), "width", &texts);
    let expected = [
        SHAPES.replace("size", "width"),
        DRAWN.replace("size:", "width:"),
    ];
    assert_eq!(renamed.unwrap(), expected);

    client.open(DRAWING, DRAWN);
    let texts = [(DRAWING, DRAWN)];
    let renamed = rename(
        &mut client,
        DRAWING,
        at(DRAWN, "extent", 1),
        "width",
        &texts,
    );
    assert_eq!(renamed.unwrap(), [DRAWN.replace("extent", "width")]);
}

#[test]
fn a_method_is_renamed_where_no_import_names_it() {
    let mut client = Client::new();
    let library = "export {Tile, tile}

Tile : [Tile(Nat)].(
cells : Tile -> Nat
cells(Tile(side)) -> side * side)

tile : Nat -> Tile
tile(side) -> Tile(side)
";
    // A package between the two, which passes the type on.
    let between = "package {uses: {tiles: \"../lib/tiles\"}}

import tiles {tile}

export {small}

small = tile(1)
";
    let user = "package {uses: {between: \"../between/main\"}}

import between {small}

one = small.cells()
";
    client.write("lib/tiles.fn", library);
    client.write("between/main.fn", between);
    client.write("user/main.fn", user);
    client.open("lib/tiles.fn", library);
    let texts = [("lib/tiles.fn", library), ("user/main.fn", user)];
    let place = at(library, "cells", 0);
    let renamed = rename(&mut client, "lib/tiles.fn", place, "area", &texts);
    let expected = [
        library.replace("cells", "area"),
        user.replace("cells", "area"),
    ];
    assert_eq!(renamed.unwrap(), expected);
}

/// `Tile : Nat` declares a type and a constructor.
const TILES: &str = "export {Tile.*}

Tile : Nat.(
cells : Tile -> Nat
cells(Tile(side)) -> side * side)
";

/// The import takes both.
const TILED: &str = "package {uses: {tiles: \"../lib/tiles\"}}

import tiles {Tile}

one : Tile
one = Tile(1)
";

/// The import takes the constructor as `Tile`, and the type as another name.
const PAVED: &str = "package {uses: {tiles: \"../lib/tiles\"}}

import tiles {Tile.*: Slab}

two : Slab
two = Tile(2)
";

const TILE_FILES: [(&str, &str); 3] = [
    ("lib/tiles.fn", TILES),
    ("paved/main.fn", PAVED),
    ("tiled/main.fn", TILED),
];

fn tiles() -> Client {
    let mut client = Client::new();
    for (file, text) in TILE_FILES {
        client.write(file, text);
        client.open(file, text);
    }
    client
}

/// Where the type or its constructor is written `Tile`.
const fn tile_places() -> [(&'static str, Place<'static>); 5] {
    [
        ("lib/tiles.fn", at(TILES, "Tile :", 0)),
        ("lib/tiles.fn", at(TILES, "Tile(side", 0)),
        ("paved/main.fn", at(PAVED, "Tile(2", 0)),
        ("tiled/main.fn", at(TILED, "Tile}", 0)),
        ("tiled/main.fn", at(TILED, "Tile(1", 0)),
    ]
}

#[test]
fn a_type_and_its_constructor_are_found_together() {
    let mut client = tiles();
    for (file, place) in tile_places() {
        let expected = [
            "lib/tiles.fn:1",
            "lib/tiles.fn:3",
            "lib/tiles.fn:4",
            "lib/tiles.fn:5",
            "paved/main.fn:3",
            "paved/main.fn:3",
            "paved/main.fn:5",
            "paved/main.fn:6",
            "tiled/main.fn:3",
            "tiled/main.fn:5",
            "tiled/main.fn:6",
        ];
        assert_eq!(references(&mut client, file, place), expected, "{file}");
    }
    let found = client.at("definition", "tiled/main.fn", at(TILED, "Tile(1", 0));
    assert_eq!(covered(TILES, &found["range"]), "Tile");
}

#[test]
fn a_type_and_its_constructor_are_renamed_together() {
    let mut client = tiles();
    let expected = TILE_FILES.map(|(_, text)| text.replace("Tile", "Square"));
    for (file, place) in tile_places() {
        let written = rename(&mut client, file, place, "Square", &TILE_FILES);
        assert_eq!(written.unwrap(), expected, "{file}");
    }
    let texts = [("paved/main.fn", PAVED)];
    let place = at(PAVED, "Slab", 1);
    let written = rename(&mut client, "paved/main.fn", place, "Paving", &texts);
    assert_eq!(written.unwrap(), [PAVED.replace("Slab", "Paving")]);
}

/// Of several constructors, only the one with the type's name is renamed.
#[test]
fn a_type_with_a_constructor_of_its_name_keeps_the_others() {
    let mut client = Client::new();
    let library = "export {Shape.*}

Shape : [Shape(Nat), Round]

one : Shape
one = Shape(1)

round = Round
";
    client.write("lib/shapes.fn", library);
    client.open("lib/shapes.fn", library);
    let texts = [("lib/shapes.fn", library)];
    for index in 0..5 {
        let place = at(library, "Shape", index);
        let renamed = rename(&mut client, "lib/shapes.fn", place, "Form", &texts);
        assert_eq!(renamed.unwrap(), [library.replace("Shape", "Form")]);
        // Both could not be `Round`.
        rename(&mut client, "lib/shapes.fn", place, "Round", &[]).unwrap_err();
    }
    let place = at(library, "Round", 1);
    let renamed = rename(&mut client, "lib/shapes.fn", place, "Disc", &texts);
    assert_eq!(renamed.unwrap(), [library.replace("Round", "Disc")]);
}

#[test]
fn a_constructor_that_is_imported_by_itself_is_renamed() {
    let mut client = Client::new();
    let library = "export {Shape.*}\n\nShape : [Square(Nat), Dot]\n";
    let user = "package {uses: {shapes: \"../lib/shapes\"}}

import shapes {Shape, Square, Dot: Point}

both : List(Shape)
both = [Square(1), Point]
";
    client.write("lib/shapes.fn", library);
    client.write("user/main.fn", user);
    client.open("lib/shapes.fn", library);
    let place = at(library, "Square", 0);
    let expected = ["lib/shapes.fn:3", "user/main.fn:3", "user/main.fn:6"];
    assert_eq!(references(&mut client, "lib/shapes.fn", place), expected);
    let texts = [("lib/shapes.fn", library), ("user/main.fn", user)];
    for (old, new) in [("Square", "Block"), ("Dot", "Pixel")] {
        let place = at(library, old, 0);
        let written = rename(&mut client, "lib/shapes.fn", place, new, &texts);
        let expected = [library.replace(old, new), user.replace(old, new)];
        assert_eq!(written.unwrap(), expected);
    }
}

/// A dependent that writes neither the type nor the constructor has both, by
/// another name's `.*`.
#[test]
fn a_constructor_that_is_not_written_can_clash() {
    let mut client = Client::new();
    let library = "export {Tile.*}\n\nTile : Nat\n";
    let between = "package {uses: {tiles: \"../lib/tiles\"}}

import tiles {Tile.*: Slab}

export {Slab.*}
";
    let user = "package {uses: {between: \"../between/main\"}}

import between {Slab.*}

Card : [Heart, Spade]

one : Slab -> Card
one(_) -> Heart
";
    client.write("lib/tiles.fn", library);
    client.write("between/main.fn", between);
    client.write("user/main.fn", user);
    client.open("lib/tiles.fn", library);
    let place = at(library, "Tile", 1);
    let texts = [("lib/tiles.fn", library), ("between/main.fn", between)];
    rename(&mut client, "lib/tiles.fn", place, "Square", &texts).unwrap();
    let error = rename(&mut client, "lib/tiles.fn", place, "Heart", &[]).unwrap_err();
    let expected = "`Heart` cannot be used in `user/main.fn:";
    assert!(error.starts_with(expected), "{error}");
}

#[test]
fn the_unsaved_text_of_a_dependent_is_renamed() {
    let mut client = workspace();
    client.write(DRAWING, "one = 1\n");
    client.open(LIBRARY, SHAPES);
    let unsaved = format!("# Not saved yet.\n{DRAWN}");
    client.open(DRAWING, &unsaved);
    let texts = [(LIBRARY, SHAPES), (DRAWING, &unsaved)];
    let place = at(SHAPES, "area", 1);
    let renamed = rename(&mut client, LIBRARY, place, "cells", &texts);
    let expected = unsaved
        .replace("{area,", "{cells,")
        .replace("area({", "cells({");
    assert_eq!(renamed.unwrap()[1], expected);

    // Nor is a use on disk that the editor no longer has.
    client.write(DRAWING, DRAWN);
    client.replace(DRAWING, "one = 1\n");
    let texts = [(LIBRARY, SHAPES)];
    rename(&mut client, LIBRARY, place, "cells", &texts).unwrap();
}

#[test]
fn a_clash_in_a_dependent_rejects_the_rename() {
    let mut client = workspace();
    client.open(LIBRARY, SHAPES);
    let place = at(SHAPES, "area", 1);
    let error = rename(&mut client, LIBRARY, place, "total", &[]).unwrap_err();
    let expected = "`total` cannot be used in `app/src/draw.fn:";
    assert!(error.starts_with(expected), "{error}");

    // The types would be right, and the function called another one.
    let captured = "package {uses: {shapes: \"../../lib/shapes\"}}

import shapes {Shape, area}

both : (Shape -> Nat, Shape) -> Nat
both(measure, shape) -> measure(shape) + area(shape)
";
    client.open(DRAWING, captured);
    let error = rename(&mut client, LIBRARY, place, "measure", &[]).unwrap_err();
    let expected = "`measure` already means something else in `app/src/draw.fn`";
    assert_eq!(error, expected);
}

#[test]
fn an_error_in_a_dependent_rejects_what_it_could_hide() {
    let mut client = workspace();
    client.open(LIBRARY, SHAPES);
    let place = at(SHAPES, "area", 1);
    // Whose `area` this is depends on the type of what is missing.
    let hidden = format!("{DRAWN}\nwrong = missing.area\n");
    client.open(DRAWING, &hidden);
    let error = rename(&mut client, LIBRARY, place, "cells", &[]).unwrap_err();
    assert_eq!(
        error,
        "`area` cannot be renamed while `app/src/draw.fn:9` has an error: unknown name `missing`"
    );
    let found = references(&mut client, LIBRARY, place);
    assert!(found.contains(&"app/src/draw.fn:7".to_owned()), "{found:?}");

    // Each use is known, so the error hides none.
    let plain = "package {uses: {shapes: \"../../lib/shapes\"}}

import shapes {area}

one = area({side: 1})
wrong = missing
";
    client.replace(DRAWING, plain);
    let texts = [(LIBRARY, SHAPES), (DRAWING, plain)];
    let renamed = rename(&mut client, LIBRARY, place, "cells", &texts).unwrap();
    assert_eq!(renamed[1], plain.replace("area", "cells"));

    // A dependent that does not load at all.
    let unloaded = DRAWN
        .replace("size: extent", "gone")
        .replace("extent", "area");
    client.replace(DRAWING, &unloaded);
    let error = rename(&mut client, LIBRARY, place, "cells", &[]).unwrap_err();
    assert!(
        error.contains("while `app/src/draw.fn:3` has an error"),
        "{error}"
    );
}

/// A package that would reject a public name says whether it was read.
#[test]
fn a_private_name_is_renamed_in_its_own_package() {
    let mut client = workspace();
    client.open(LIBRARY, SHAPES);
    let broken = DRAWN.replace("extent({side: 1})", "missing.squared");
    client.write(DRAWING, &broken);
    let texts = [(LIBRARY, SHAPES)];
    let renamed = rename(
        &mut client,
        LIBRARY,
        at(SHAPES, "squared", 1),
        "times",
        &texts,
    );
    assert_eq!(renamed.unwrap(), [SHAPES.replace("squared", "times")]);
    let public = SHAPES.replace("size}", "size, squared}");
    client.replace(LIBRARY, &public);
    let place = at(&public, "squared", 1);
    rename(&mut client, LIBRARY, place, "times", &[]).unwrap_err();
}

#[test]
fn programs_that_share_a_module_are_each_renamed() {
    let mut client = Client::new();
    let shared = "export {one}\n\none = 1\n";
    let program = "import shared {one}\n\nmain! : {} => {}\nmain!({}) -> {}\n\ntwo = one + one\n";
    client.write("shared.fn", shared);
    client.write("first.fn", program);
    client.write("second.fn", program);
    client.open("second.fn", program);
    let texts = [
        ("shared.fn", shared),
        ("first.fn", program),
        ("second.fn", program),
    ];
    let renamed = rename(
        &mut client,
        "second.fn",
        at(program, "one", 1),
        "unit",
        &texts,
    );
    let expected = [shared, program, program].map(|text| text.replace("one", "unit"));
    assert_eq!(renamed.unwrap(), expected);
}

#[test]
fn folders_that_a_tool_fills_are_not_searched() {
    let mut client = workspace();
    for folder in ["target", "node_modules", ".git", ".claude"] {
        client.write(&format!("{folder}/app/draw.fn"), DRAWN);
    }
    client.open(LIBRARY, SHAPES);
    let found = references(&mut client, LIBRARY, at(SHAPES, "area", 1));
    assert_eq!(found.len(), 6, "{found:?}");
}
