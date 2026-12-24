//! Real files cut off or damaged at many places, as they are while written.

use serde_json::{Value, json};

use crate::client::{Client, Place, faun};

/// The programs under a folder of Faun's repository, those of no more than
/// `longest` bytes.
fn files(folder: &str, longest: usize) -> Vec<String> {
    let mut found = Vec::new();
    let mut folders = vec![faun().join(folder)];
    while let Some(folder) = folders.pop() {
        for entry in folder.read_dir().unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                folders.push(path);
            } else if path.extension().is_some_and(|extension| extension == "fn") {
                let text = std::fs::read_to_string(&path).unwrap();
                if text.len() <= longest {
                    found.push(text);
                }
            }
        }
    }
    found.sort_unstable();
    found
}

/// Sends every request about the end of the open file. A panic is an error.
fn request_all(client: &mut Client, text: &str) {
    let end = Place {
        text: &format!("{text}§"),
        code: "§",
        index: 0,
    };
    let more = json!({
        "newName": "another", "context": { "includeDeclaration": true },
        "range": { "start": { "line": 0, "character": 0 }, "end": { "line": 99, "character": 0 } },
    });
    for method in [
        "hover",
        "completion",
        "signatureHelp",
        "references",
        "typeDefinition",
    ] {
        client.ask(method, "main.fn", end, &more).unwrap();
    }
    for method in ["documentSymbol", "inlayHint", "foldingRange"] {
        client.ask(method, "main.fn", end, &more).unwrap();
    }
    if let Err(rejected) = client.ask("rename", "main.fn", end, &more) {
        assert_ne!(rejected["message"], "the server panicked");
    }
}

/// Offsets spread over `text`, each between two characters.
fn cuts(text: &str, count: usize) -> impl Iterator<Item = usize> {
    // Not a divisor of a line's length, so the cuts are at all kinds of token.
    (1..=count).map(move |part| text.floor_char_boundary(text.len() * part * 7 / (count * 7 + 3)))
}

/// Damages one file in `every`, `count` times.
fn damage(folder: &str, every: usize, count: usize) {
    let mut client = Client::new();
    client.open("main.fn", "");
    for text in files(folder, 20_000).into_iter().step_by(every) {
        for cut in cuts(&text, count) {
            let cut_off = &text[..cut];
            client.replace("main.fn", cut_off);
            request_all(&mut client, cut_off);
            // As when code is inserted before what is there already.
            let inserted = format!("{cut_off} x.( \"{}", &text[cut..]);
            client.replace("main.fn", &inserted);
            request_all(&mut client, cut_off);
        }
        client.diagnostics("main.fn");
    }
    client.shut_down();
}

#[test]
fn the_standard_library_cut_off() {
    damage("library", 4, 2);
}

#[test]
fn the_examples_cut_off() {
    damage("examples", 8, 2);
}

#[test]
fn every_prefix_of_a_program() {
    let mut client = Client::new();
    let text = "# é𝄞\nPair(a) : [Pair(a, a)].(\nfirst : Pair(a) -> a\nfirst(Pair(x, _)) -> x)\n\nmain! : {} => {}\nmain!({}) -> (\n  {x, *} = {x: [1, 2], y: \"${1 + 1}𝄞\"}\n  match x.first()\n    Ok(n) if n > 1 then f(|m| m + n)\n    _ then {}\n)\n";
    client.open("main.fn", "");
    for (cut, _) in text.char_indices() {
        client.replace("main.fn", &text[..cut]);
        request_all(&mut client, &text[..cut]);
    }
    client.replace("main.fn", "one = 1\n");
    assert_eq!(client.diagnostics("main.fn"), [Value::Null; 0]);
    client.shut_down();
}
