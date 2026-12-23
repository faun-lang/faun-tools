# faun-tools

Read [README.md](README.md) first, and a tool's own README before changing it.

- **Follow Faun.** [Its style guide](https://github.com/faun-lang/faun/blob/main/docs/STYLE.md) says how Faun code and documentation are written, and [its note on diagnostics](https://github.com/faun-lang/faun/blob/main/docs/diagnostics.md) how a message is worded. Commits are as [there](https://github.com/faun-lang/faun/blob/main/AGENTS.md#commits-and-pull-requests).
- **Never decide what a program means here.** Parsing, names and types are the frontend's. Where it does not say what a tool needs, change it there first, and document what becomes public as being for tools.
- **A tool is a crate in `src`,** with a library that prints nothing and a small command. What commands share is in [`src/command`](src/command/src/lib.rs).
- **Commit no `[patch]`,** and no `Cargo.lock` written with one.
- **Prefer fewer commands, scripts and files.** No settings: a rule or a layout that needs one is not good enough.
