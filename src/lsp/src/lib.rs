//! The Faun language server: what an editor needs of a package being written.
//!
//! [`serve`] handles one message at a time. Diagnostics are a compile's own,
//! with the editor's text in place of the files on disk. Everything else reads
//! a [survey](faun_frontend::survey), which leaves a hole where the code is
//! wrong and is computed when a request first needs it after an edit.

mod analysis;
mod brackets;
mod completion;
mod describe;
mod diagnostics;
mod hints;
mod hover;
mod labels;
mod memory;
mod navigation;
mod packages;
mod paths;
mod probe;
mod protocol;
mod rename;
mod repair;
mod server;
mod sharing;
mod symbols;
mod text;
mod workspace;

use std::path::PathBuf;

use faun_frontend::Platform;
use faun_frontend::packages::Fetch;

pub use server::serve;

/// What the command that starts the server supplies.
pub struct Options {
    pub platform: Platform,
    /// Finds a URL dependency. It is called as the user types, so it should
    /// not download.
    pub fetch: Box<dyn Fetch>,
    /// Where to write a module of the built-in standard library that an
    /// editor opens.
    pub standard: PathBuf,
}

impl std::fmt::Debug for Options {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        formatter
            .debug_struct("Options")
            .field("standard", &self.standard)
            .finish_non_exhaustive()
    }
}
