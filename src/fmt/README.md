# The formatter

`faun-fmt` writes Faun source in one layout, with no options. `faun_fmt::format`
is the same for an editor: text in, formatted text or an error out.

```console
$ faun-fmt                    # format every source below this folder
$ faun-fmt src/main.fn std    # format a file, and a folder's sources
$ faun-fmt --check            # name the files that would change, and exit 1
$ faun-fmt - < main.fn        # write the formatted text, for an editor
```

A folder's hidden entries are left out. A file with a syntax error is reported
and left as it is.

## The layout

**A line has 88 columns.** A column is one Unicode scalar.

- **Between commas,** the width alone decides. The contents of a bracket are on
  its line if they fit there, and otherwise together on a line of their own.
  Where that is too long, each has a line, with a comma after the last. Numbers
  and characters, tuples of them, and the names in an `import` or an `export` fill
  lines instead.
- **A call holds on to what it ends with.** A lambda, a record, a list or a block
  that is its last argument opens on the line of the call and closes with it, if
  the text before fits there. A lambda's body that is none of these goes below
  its bars, and the `)` on a line of its own:

  ```faun
  main!(Host({
    stdin: Stdin,
    stdout: Stdout,
  }))

  sums = rows.fold(0, |sum, row|
    sum + row.width * row.height
  )
  ```

- **A bracket that contains only another** takes no lines of its own: `Ok(walk(`
  opens both, and `))` closes them.
- **A comma before a closing bracket,** as in `[a, b,]`, keeps the elements apart
  though they would fit.
- **A block of two lines or more** has a line for each, and so have arms.
- **Your break stays** outside commas: after an operator, an arrow, `=`, `then`,
  `else` or a lambda's bars, and before an operator, a `.`, `if`, `then` or
  `else`. Any other is removed.
- **Indentation** is two spaces more than the line it belongs to: the one with
  the open bracket, or the one where the expression began. A case of a choice
  lines up with its first `if`.
- **At most one blank line** stands between lines, and none just inside a
  bracket.
- **A comment** on its own line has the indentation of the line below it. One
  after code stands two spaces from it, in one column where neighbouring lines
  have one each. A comment has no part in how wide its line is.

It changes nothing else: no order, no spelling, no text of a comment or string.

### A table laid out by hand

What is between these two comments stays as it is, to the byte. Without `on`,
that is the rest of the file.

```faun
length_table = [
  # fmt: off
  (3, 0),  (4, 0),  (5, 0),  (6, 0),
  (11, 1), (13, 1), (15, 1), (17, 1),
  # fmt: on
]
```

Each has a line of its own, between two definitions or two elements of the same
brackets.

### A line that is too wide

Each step is taken only where the line, or what is left of it, is still too wide:

1. **What follows `->`, `then`, `else`, a lambda's bars or a signature's `:`** goes
   on the next line, if that is enough. A clause's `if`, a signature's `where`
   and the `else` of `else return` go there too.
2. **A choice** gets a line for each case, and begins on a line of its own after
   `=`, `->` or a lambda's bars.
3. **The loosest operators** each end a line: `&` and `|`, then a comparison, then
   `+` and `-`. A comparison does only if its right side then fits.
4. **A chain** of two calls or more on the result of another gets a line for each.
5. **The first bracket that does not fit** is broken, as above, unless its
   contents are under ten columns. A call holds on to a tuple only if that is too
   long for a line of its own, and to a record or a list only if no other argument
   is a tuple, a record or a list. A chain in a bracket stays on its line if one
   of its calls holds on to an argument and the chain is too long for a line of
   its own.

A string, and a line with none of these, stays as wide as it is.

## How it works

The layout is decided by a Faun program, in [`faun`](faun). `tokens` splits the
source, `structure` finds what each token is for, `measure` finds how far the
text after each reaches before it may break, `layout` writes them with the space
between, and `notes` places the comments that follow code. Each is a walk or two
over a list. There is no syntax tree: in Faun's grammar the token before and the
bracket around say what a token does. So a file nests as deeply as it likes, and
the time is linear.

The Rust around it compares the tokens and comments of the result with those of
the source, and parses it, before anything is written. A mistake in the program
is an error message and never a changed source.

[`build.rs`](build.rs) compiles the program to WebAssembly with the Faun that
`Cargo.lock` has, and an interpreter in the binary runs it.

## Why

- **Why 88 columns?** At 80, tables that fit at 88, such as rows of four 64-bit
  words, break in the middle of a row, and far more of Faun's own code has to
  break. The number is `limit` in [`layout.fn`](faun/layout.fn).
- **Why join lines?** Code that two people break differently is then the same, and
  a line does not stay broken after what made it long is gone. The few tables
  whose rows mean something say so with a comment.
- **Why WebAssembly?** It is the same on every machine, also on those that Faun
  does not compile for, and needs no file or process of its own. Compiled for
  the machine the program is faster, but a source is small.
- **Why in Faun?** It is a program of some size that everyone who writes Faun runs,
  so what the language lacks shows here first.
