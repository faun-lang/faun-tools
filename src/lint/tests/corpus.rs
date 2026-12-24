//! Lints Faun's own programs, at the revision `Cargo.lock` has: a rule that is
//! wrong about one of them is not good enough.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::{env, fs};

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

fn programs(directory: &Path, found: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(directory).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            programs(&path, found);
        } else if path.extension().is_some_and(|extension| extension == "fn") {
            found.push(path);
        }
    }
}

/// Whether the package at `path` checks, and what lints it has.
fn lints(faun: &Path, target: &str, path: &Path) -> Option<String> {
    let output = Command::new(env!("CARGO_BIN_EXE_faun-lint"))
        .args(["--target", target])
        .arg(path)
        .env("FAUN_LIBRARY", faun.join("library"))
        .current_dir(faun)
        .output()
        .unwrap();
    let said = String::from_utf8(output.stderr).unwrap();
    (output.status.success() || said.starts_with("lint: ")).then_some(said)
}

#[test]
fn the_standard_library_has_no_lints() {
    let faun = faun();
    let library = lints(&faun, "x86_64-linux", &faun.join("library/faun.fn"));
    assert_eq!(library.as_deref(), Some(""));
    for target in fs::read_dir(faun.join("library/targets")).unwrap() {
        let target = target.unwrap();
        let host = target.path().join("host.fn");
        if host.is_file() {
            let name = target.file_name().into_string().unwrap();
            assert_eq!(lints(&faun, &name, &host).as_deref(), Some(""), "{name}");
        }
    }
}

#[test]
fn the_examples_have_no_lints() {
    let faun = faun();
    let mut examples = Vec::new();
    programs(&faun.join("examples"), &mut examples);
    // Odd spellings are what this one is for, and the package it is in has it.
    examples.retain(|path| !path.ends_with("syntax/main.fn") && !path.ends_with("syntax/weird.fn"));
    let mut checked = 0;
    for example in &examples {
        // Some are for another target, or are part of a package.
        if let Some(said) = lints(&faun, "x86_64-linux", example) {
            assert_eq!(said, "", "{}", example.display());
            checked += 1;
        }
    }
    assert!(
        checked * 4 > examples.len() * 3,
        "{checked} programs checked"
    );
}
