# faun-lsp

The Faun language server. It serves an editor over standard input and output, by the [Language Server Protocol](https://microsoft.github.io/language-server-protocol/): the compiler's diagnostics, [the linter's](../lint/README.md) with their fixes, [formatting](../fmt/README.md), hover, definitions and references, symbols, rename, completion, signatures, inferred types and folding.

## Setup

Put `faun-lsp` on the editor's `PATH`. The file type is `*.fn`, and each editor must be told of it.

**Helix**, in `languages.toml`:

```toml
[language-server.faun-lsp]
command = "faun-lsp"

[[language]]
name = "faun"
scope = "source.faun"
file-types = ["fn"]
comment-token = "#"
indent = { tab-width = 2, unit = "  " }
language-servers = ["faun-lsp"]
```

**Neovim** 0.11 or later, in `init.lua`:

```lua
vim.filetype.add({ extension = { fn = "faun" } })
vim.lsp.config("faun", {
  cmd = { "faun-lsp" },
  filetypes = { "faun" },
  root_markers = { ".git" },
})
vim.lsp.enable("faun")
```

**VS Code** starts a server only from an extension. One needs a language with the extension `.fn` in its `package.json`, and a `LanguageClient` from `vscode-languageclient` that runs `faun-lsp` over standard input and output. There is no such extension yet.

**A package for another machine** needs that machine's host, as `faun check` does: `faun-lsp --target wasm32-wasi`.

**A URL dependency** is never downloaded by the server, which would let any folder you open reach the network. Run `faun check PATH` once.

**The version of Faun** is the one the server was built with, standard library included, whatever `faun` is on the `PATH`. [A newer Faun](../../README.md#which-faun-they-understand) may accept code that the server reports as an error. `faun-lsp --version` prints it, and so does the server when an editor starts it.

**To fix lints on save**, have the editor apply the code action `source.fixAll.faun`.

**To edit the standard library**, set `FAUN_LIBRARY` to its folder. Without it, going to a definition in it opens a copy of the built-in source in Faun's cache, and changes to the copy have no effect.

## How it works

One thread reads messages and another handles them in order. The second stores the open files and the last analysis of each package.

- **Diagnostics are a compile's own,** with the open text in place of the files on disk. They are computed once typing pauses for 50 ms, so they say what `faun check` of the same version says. A package whose types are right is linted by the same check, but for `plain_literal`, which needs a check of its own.
- **Everything else reads a survey** ([`survey.rs`](https://github.com/faun-lang/faun/blob/main/src/frontend/src/survey.rs)), which is the frontend's name resolution and inference with a hole wherever the code is wrong. It is computed when a request first needs it after an edit.
- **A line that does not parse is blanked** for the survey, and so is an import that finds nothing. Spaces replace it, so every offset stays right.
- **Completion writes a placeholder at the cursor,** closes what is open, and surveys that. What the survey says of it is what can be written.
- **References and rename look in every package** that could use the name: those in the editor's folders, or with an open file, whose headers lead to it by local paths. They are looked for at each request, and only for a name that its module exports, or a method. Hidden folders, `target` and `node_modules` are skipped.
- **A type and its constructor of the same name are one name** to references and rename: `Email : Str` declares both, and an import of `Email` can take both. So where a type has several constructors, the one with its name is renamed with it, and the others are not. An alias and the tag of its name are one too, where `Bad = [Bad(Nat)]` lists it.
- **A field or a tag is known by where it is written,** since no declaration names it. A second survey, computed only when one is asked about, says which places inference makes one: those in every type, value and pattern of the same record or union, across functions and packages. Two unrelated records that both have `x` stay apart.
- **Rename checks its result.** It compiles and surveys each of those packages as renamed, and rejects the name unless each place still means what it did and nothing else does. A package that depends on the name's and has an error is renamed only if the survey knows what each use of the name there means. Otherwise the whole rename is rejected, and says where the error is. A field or tag must be written in the same places afterwards.
- **Hover shows [the compiler's memory tags](https://github.com/faun-lang/faun/blob/main/docs/memory.md#seeing-what-a-program-does)** under the signature: a function's own, with those of its parameters and result, or a type's or a parameter's. After "here" are those of this call, literal or operator, and after "all calls" those of the costliest call of the function in the program.
- **Tags come from a compile of the package** for `--target`, on a thread of its own, so no request waits for it. It starts when a package is opened, and again once typing has paused for a second, or for as long as the last compile took if that is more. Tags are shown only while every file of the package is as it was compiled, and none are for a package with an error.
- **A library's tags are marked "in expectations",** since without a `main!` it is compiled as its expectations use it, and another caller can make them false. A type's are not marked, being the same for every caller. A function that no expectation runs, or that the compiler works out in advance, has none.
- **A panic** in the compiler fails one request. The last analysis stays in use, its offsets moved past the edits since.

A file's package is found from its folder and those above it: the root module is the one whose imports reach the file, preferring one with a `package` header, then one with `main!`.

## Limits

- A check stops at the first stage with an error, so a syntax error hides type errors elsewhere until it is fixed, and any type error hides the lints.
- A field or tag that the standard library or a URL dependency writes too cannot be renamed, such as `stdout` of the host.
- Renaming a field or tag changes what `inspect` writes for its values, which has the name and orders fields by it. An expectation of that text fails.
- A field or tag is followed to its definition, and hover shows its type, where one declared type lists it. A plain record's type can be written in many signatures, and none of them is its definition.
- References and rename miss a package that is neither in the editor's folders nor open, though it depends on the name's.
- A name of a URL dependency cannot be renamed, nor one of the standard library, except from the folder that `FAUN_LIBRARY` names. References and rename from there leave out the programs that use the library.
- A module reached by no root module is checked as a package of its own.
