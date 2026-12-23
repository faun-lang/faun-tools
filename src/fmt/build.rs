//! Compiles the formatter in `faun` to a WebAssembly module.

use std::path::{Path, PathBuf};
use std::{env, fs, thread};

use faun_machine::targets::SymbolTable;
use faun_wasm32::Wasm32Wasi;

/// What the compiler needs for deeply nested source.
const STACK: usize = 512 << 20;

fn main() {
    println!("cargo::rerun-if-changed=build.rs");
    println!("cargo::rerun-if-changed=faun");
    let module = thread::Builder::new()
        .stack_size(STACK)
        .spawn(compile)
        .expect("the compiler's thread starts")
        .join()
        .expect("the compiler does not panic");
    let out = PathBuf::from(env::var_os("OUT_DIR").expect("cargo sets OUT_DIR"));
    fs::write(out.join("formatter.wasm"), module).expect("OUT_DIR is writable");
}

fn compile() -> Vec<u8> {
    faun_driver::load_standard();
    let platform = faun_driver::platform(&Wasm32Wasi);
    faun_frontend::lower_to_barb(Path::new("faun/main.fn"), &platform)
        .and_then(|barb| faun_driver::compile_barb(barb, &Wasm32Wasi, SymbolTable::Omitted))
        .unwrap_or_else(|error| panic!("the formatter failed to compile: {error}"))
}
