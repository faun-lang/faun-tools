//! The `faun-lsp` command, over pipes to its own process.

use std::path::Path;

use crate::client::{Client, faun};

#[test]
fn serves_until_told_to_exit() {
    let mut client = Client::of_command(&[]);
    client.open("main.fn", "one : Nat\none = \"\"\n");
    let found = client.diagnostics("main.fn");
    let message = found[0]["message"].as_str().unwrap();
    assert!(message.starts_with("`one` has the wrong type"), "{message}");
    client.replace("main.fn", "one : Nat\none = 1\n");
    assert!(client.diagnostics("main.fn").is_empty());
    client.shut_down();
}

#[test]
fn downloads_nothing() {
    let mut client = Client::of_command(&[]);
    let hash = "1".repeat(32);
    // Nothing listens there, so a download would fail with another message.
    let url = format!("http://127.0.0.1:9/shapes/1.0.0/{hash}.tar.zst");
    let text =
        format!("package {{\n  uses: {{shapes: \"{url}\"}},\n}}\n\nimport shapes {{area}}\n");
    client.open("main.fn", &text);
    let found = client.diagnostics("main.fn");
    let message = found[0]["message"].as_str().unwrap();
    assert!(
        message.contains("run `faun fetch` to download it"),
        "{message}"
    );
    client.shut_down();
}

/// A standard library being worked on, which `FAUN_LIBRARY` names.
#[test]
fn checks_the_standard_library_as_it_is_edited() {
    let copied = std::env::temp_dir().canonicalize().unwrap();
    let copied = copied.join(format!("faun-lsp-library-{}", std::process::id()));
    copy(&faun().join("library"), &copied);
    let mut client = Client::of_command(&[("FAUN_LIBRARY", &copied)]);
    let name = copied.join("nat.fn");
    let name = name.to_str().unwrap();
    let text = std::fs::read_to_string(name).unwrap();
    client.open(name, &text);
    assert_eq!(client.diagnostics(name).len(), 0);
    let broken = format!("{text}\n_wrong : Nat\n_wrong = \"\"\n");
    client.replace(name, &broken);
    let found = client.diagnostics(name);
    let line = broken.lines().count() - 1;
    assert_eq!(found[0]["range"]["start"]["line"], line, "{found:?}");
    client.shut_down();
    std::fs::remove_dir_all(copied).unwrap();
}

fn copy(from: &Path, to: &Path) {
    std::fs::create_dir(to).unwrap();
    for entry in from.read_dir().unwrap() {
        let path = entry.unwrap().path();
        let to = to.join(path.file_name().unwrap());
        if path.is_dir() {
            copy(&path, &to);
        } else {
            // Not `fs::copy`, which copies that a package is read-only.
            std::fs::write(to, std::fs::read(path).unwrap()).unwrap();
        }
    }
}
