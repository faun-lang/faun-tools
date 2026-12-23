# faun-tools

Tools for [Faun](https://github.com/faun-lang/faun) source code. They read it with the compiler's own frontend, so they agree with `faun` on what a program means.

| Tool                              | Does                                                        |
| --------------------------------- | ----------------------------------------------------------- |
| [`faun-fmt`](src/fmt/README.md)   | writes source in one layout                                 |
| [`faun-lint`](src/lint/README.md) | finds code with a plainly better spelling, and can write it |
| [`faun-lsp`](src/lsp/README.md)   | serves an editor: diagnostics, completion, rename and more  |

```console
$ nix run github:faun-lang/faun-tools#faun-lint -- main.fn
$ cargo install --git https://github.com/faun-lang/faun-tools --locked faun-lint
```

## Which Faun they understand

A build understands one revision of Faun: its syntax, its types and the standard library, which is built in. `--version` prints it.

[`Cargo.lock`](Cargo.lock) has the revision. Code that needs a newer Faun than that is reported as an error, even where your `faun` accepts it. `just update` moves the tools to Faun's newest `main`.

## Changing them

```console
$ nix develop
$ just test    # `just test -p faun-lint` for one tool
$ just check
$ just bless   # write what the tests expect, then read the diff
```

To try a change to Faun with the tools before it is pushed, name your checkout in `.cargo/config.toml`, which git ignores:

```toml
[patch."https://github.com/faun-lang/faun"]
faun-driver = { path = "../faun/src/driver" }
faun-fetch = { path = "../faun/src/fetch" }
faun-frontend = { path = "../faun/src/frontend" }
faun-machine = { path = "../faun/src/machine" }
faun-syntax = { path = "../faun/src/syntax" }
faun-wasm32 = { path = "../faun/src/targets/wasm32" }
```

Cargo then takes the revision out of `Cargo.lock`, and `--version` has none. Restore the file before you commit.
