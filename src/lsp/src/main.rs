//! `faun-lsp`: serves an editor over standard input and output.

use std::io::{self, BufReader};
use std::process::ExitCode;

use bpaf::{OptionParser, Parser};
use faun_fetch::{Downloaded, cache_directory};
use faun_frontend::{Diagnostic, Platform};

fn options() -> OptionParser<Platform> {
    faun_command::target()
        .to_options()
        .descr("Serve an editor over standard input and output, by the Language Server Protocol")
}

fn main() -> ExitCode {
    let platform = faun_command::parse(options());
    faun_driver::load_standard();
    faun_command::run(move || serve(platform))
}

fn serve(platform: Platform) -> Result<ExitCode, Diagnostic> {
    let cache = cache_directory()?;
    let options = faun_lsp::Options {
        platform,
        standard: cache.join("library"),
        fetch: Box::new(Downloaded::under(cache)),
    };
    faun_lsp::serve(BufReader::new(io::stdin()), io::stdout().lock(), options)
        .map_err(|error| Diagnostic::new(format!("cannot write standard output: {error}")))
}
