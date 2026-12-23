//! Runs the formatter, a filter from standard input to standard output that
//! was compiled to WebAssembly when this crate was built.

use std::sync::LazyLock;

use wasmi::{Caller, Engine, Error, Linker, Module, Store};

static MODULE: &[u8] = include_bytes!(concat!(env!("OUT_DIR"), "/formatter.wasm"));

/// The program, translated once for the process.
struct Program {
    module: Module,
    linker: Linker<Streams>,
}

/// What one run reads and writes.
#[derive(Default)]
struct Streams {
    input: Vec<u8>,
    read: usize,
    output: Vec<u8>,
    errors: Vec<u8>,
}

/// Why a run wrote no result.
#[derive(Debug)]
pub(crate) enum Failure {
    /// A `# fmt:` comment stands where it may not, on this line from 1.
    MisplacedMarker(usize),
    Other(String),
}

/// What the program writes for `source`.
pub(crate) fn run(source: &str) -> Result<String, Failure> {
    static PROGRAM: LazyLock<Program> =
        LazyLock::new(|| Program::load(MODULE).expect("the embedded formatter loads"));
    let (status, streams) = PROGRAM
        .run(source.as_bytes())
        .map_err(|error| Failure::Other(error.to_string()))?;
    let Streams { output, errors, .. } = streams;
    if status == 0 {
        return String::from_utf8(output).map_err(|error| Failure::Other(error.to_string()));
    }
    let said = String::from_utf8_lossy(&errors).into_owned();
    Err(match said.parse() {
        Ok(line) if status == 2 => Failure::MisplacedMarker(line),
        _ => Failure::Other(said),
    })
}

impl Program {
    fn load(module: &[u8]) -> Result<Self, Error> {
        let engine = Engine::default();
        let module = Module::new(&engine, module)?;
        let mut linker = Linker::new(&engine);
        let host = "wasi_snapshot_preview1";
        linker.func_wrap(host, "fd_read", read)?;
        linker.func_wrap(host, "fd_write", write)?;
        // Tells how much there is to read, which the program can do without.
        linker.func_wrap(host, "fd_filestat_get", |_: i32, _: i32| NOT_SUPPORTED)?;
        linker.func_wrap(host, "proc_exit", |status: i32| -> Result<(), Error> {
            Err(Error::i32_exit(status))
        })?;
        Ok(Self { module, linker })
    }

    /// Runs the program to its end and returns its exit status, and its streams
    /// with what it wrote.
    fn run(&self, input: &[u8]) -> Result<(i32, Streams), Error> {
        let streams = Streams {
            input: input.to_vec(),
            ..Streams::default()
        };
        let mut store = Store::new(self.module.engine(), streams);
        let status = self.start(&mut store)?;
        Ok((status, store.into_data()))
    }

    fn start(&self, store: &mut Store<Streams>) -> Result<i32, Error> {
        let instance = self
            .linker
            .instantiate_and_start(&mut *store, &self.module)?;
        let start = instance.get_typed_func::<(), ()>(&mut *store, "_start")?;
        match start.call(store, ()) {
            Ok(()) => Ok(0),
            Err(error) => error.i32_exit_status().ok_or(error),
        }
    }
}

const SUCCESS: i32 = 0;
const NOT_SUPPORTED: i32 = 58;
const STANDARD_ERROR: i32 = 2;

fn read(
    mut caller: Caller<'_, Streams>,
    _: i32,
    vectors: u32,
    count: u32,
    total: u32,
) -> Result<i32, Error> {
    transfer(&mut caller, (vectors, count), total, |streams, buffer| {
        let left = &streams.input[streams.read..];
        let size = left.len().min(buffer.len());
        buffer[..size].copy_from_slice(&left[..size]);
        streams.read += size;
        size
    })
}

fn write(
    mut caller: Caller<'_, Streams>,
    descriptor: i32,
    vectors: u32,
    count: u32,
    total: u32,
) -> Result<i32, Error> {
    transfer(&mut caller, (vectors, count), total, |streams, buffer| {
        let stream = if descriptor == STANDARD_ERROR {
            &mut streams.errors
        } else {
            &mut streams.output
        };
        stream.extend_from_slice(buffer);
        buffer.len()
    })
}

/// Passes `each` the buffers that `count` pairs of an address and a size at
/// `vectors` name, and writes at `total` how many bytes it moved.
fn transfer(
    caller: &mut Caller<'_, Streams>,
    (vectors, count): (u32, u32),
    total: u32,
    mut each: impl FnMut(&mut Streams, &mut [u8]) -> usize,
) -> Result<i32, Error> {
    let memory = caller
        .get_export("memory")
        .and_then(wasmi::Extern::into_memory)
        .ok_or_else(|| Error::new("the formatter exports no memory"))?;
    let (bytes, streams) = memory.data_and_store_mut(caller);
    let mut moved = 0;
    for index in 0..count {
        let pair = vectors + index * 8;
        let (start, size) = (word(bytes, pair)?, word(bytes, pair + 4)?);
        moved += each(streams, slice(bytes, start, size)?);
    }
    let moved = u32::try_from(moved).map_err(|error| Error::new(error.to_string()))?;
    slice(bytes, total, 4)?.copy_from_slice(&moved.to_le_bytes());
    Ok(SUCCESS)
}

fn word(bytes: &mut [u8], at: u32) -> Result<u32, Error> {
    let mut word = [0; 4];
    word.copy_from_slice(slice(bytes, at, 4)?);
    Ok(u32::from_le_bytes(word))
}

fn slice(bytes: &mut [u8], start: u32, size: u32) -> Result<&mut [u8], Error> {
    let range = usize::try_from(start)
        .ok()
        .zip(usize::try_from(size).ok())
        .and_then(|(start, size)| Some(start..start.checked_add(size)?));
    range
        .and_then(|range| bytes.get_mut(range))
        .ok_or_else(|| Error::new("the formatter named memory it does not have"))
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    use faun_machine::targets::SymbolTable;
    use faun_wasm32::Wasm32Wasi;

    use super::Program;

    #[test]
    fn the_formatters_own_expectations_hold() {
        faun_driver::load_standard();
        let platform = faun_driver::platform(&Wasm32Wasi);
        let source = Path::new("faun/main.fn");
        let tests = faun_frontend::lower_tests_to_barb(source, &platform)
            .unwrap_or_else(|error| panic!("{error}"));
        assert!(!tests.expectations.is_empty());
        let module =
            faun_driver::compile_barb(tests.barb.clone(), &Wasm32Wasi, SymbolTable::Omitted)
                .unwrap_or_else(|error| panic!("{error}"));
        let (status, streams) = Program::load(&module).unwrap().run(&[]).unwrap();
        let results = tests.parse_output(&streams.output).unwrap();
        let failed: Vec<_> = (results.failed.iter())
            .map(|&index| &tests.expectations[index].source)
            .collect();
        assert!(failed.is_empty(), "{failed:#?}");
        assert_eq!(status, 0, "{}", String::from_utf8_lossy(&streams.errors));
    }
}
