//! A name that several packages use, from each of them.

use crate::client::{Client, Place, at};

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
fn references(client: &mut Client, name: &str, place: Place<'_>) -> Vec<String> {
    let found = client.at("references", name, place);
    let folder = client.uri("");
    let found = found.as_array().unwrap().iter().map(|found| {
        let file = found["uri"].as_str().unwrap().replace(&folder, "");
        let line = found["range"]["start"]["line"].as_u64().unwrap() + 1;
        format!("{file}:{line}")
    });
    found.collect()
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
fn folders_that_a_tool_fills_are_not_searched() {
    let mut client = workspace();
    for folder in ["target", "node_modules", ".git", ".claude"] {
        client.write(&format!("{folder}/app/draw.fn"), DRAWN);
    }
    client.open(LIBRARY, SHAPES);
    let found = references(&mut client, LIBRARY, at(SHAPES, "area", 1));
    assert_eq!(found.len(), 6, "{found:?}");
}
