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

**A line has 88 columns.** A column is one Unicode scalar. The width alone decides
where a line breaks, as in Black: your own breaks are not kept, so a source has one
layout however it was typed. These are kept:

- the comments, and what stands on a line of its own beside them;
- the statements of a block, one to a line;
- a comma before a closing bracket, as in `[a, b,]`, which keeps the elements apart
  though they would fit;
- a blank line between statements, or between definitions where the rule below does
  not decide. More than one is one.

**One blank line is above each definition,** in a file and in a type, over the comment
that touches it. A definition is its signature, its clauses and the examples after
it. Signatures without a definition and values without a signature may stand
together, as may imports. A blank line above an `expect` is yours, since it ends the
examples that the documentation shows. One is between a file's first comment, its
imports and exports, and the rest.

**A comment** on its own line has the indentation of the line below it. One after code
stands two spaces from it. A comment has no part in how wide its line is.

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

The examples are broken as wider ones are.

- **Operators begin a line.** Where an expression does not fit, each operator as loose
  as its loosest has a line, two spaces in. They line up with the first operand where
  that begins a line and a bracket contains nothing else:

  ```faun
  block_size(c, width) -> c.time * width
    + c.time
    + c.kinds * 6

  sign | (
    (U64.wrap(biased - floor - 1) << (fmt.precision - 1))
    + (r >> drop)
    + round_up(r, drop)
  )
  ```

  One that is alone stays before a bracket that can be broken, as in `sign | (`,
  unless what follows it fits on a line of its own.
- **A chain** of two calls or more has a line for each, below the value it works on.
  The call that makes the value stays with it: one after a name with a capital, such
  as `List.range(20)`, or after no `.` at all. So do the names before the first call,
  as in `state.names`:

  ```faun
  see_through = plain
    .keep(33)
    .concat(palette)
    .concat(chunk("tRNS", [128]))
  ```

- **What follows `->`, `then`, `else`, `return`, a lambda's bars or a signature's `:`**
  goes on the next line, if it fits there whole. So does a choice after `=`.
- **A choice** has a line for each case if it has several or does not fit. Arms always
  have. A clause's guard stays on the clause's line if it fits there up to `then`:

  ```faun
  offered(state) if is_drawable(state) & !state.is_offered then
    {is_offered: True, *state}
  ```

- **What a bracket contains** goes together on a line of its own, and where that is too
  long each element has a line, with a comma after the last of several. Numbers and
  characters, and tuples of them, fill lines instead. The names of an `import` or an
  `export` are elements like others.
- **A call holds on to what it ends with.** A lambda, a record, a list or a block that
  is its last argument opens on the line of the call and closes with it, if the text
  before fits there. So does a call that is the only argument: `Ok(walk(` opens both,
  and `))` closes them. A lambda's body that is none of these goes below its bars, and
  the `)` on a line of its own:

  ```faun
  main!(Host({
    stdin: Stdin,
    stdout: Stdout,
  }))

  sums = rows.fold(0, |sum, row|
    sum + row.width * row.height
  )
  ```

  It does not hold on to a tuple that fits on a line of its own, nor to a record or a
  list if another argument is a tuple, a record or a list.

A string, and a line with none of these, stays as wide as it is.

## How it works

The layout is decided by a Faun program, in [`faun`](faun). `tokens` splits the
source, `structure` finds what each token is for, `spacing` puts the blank lines
between definitions, `measure` finds how far the text after each token reaches
before it may break, and `layout` writes them with the space between. Each is a walk
or two over a list. There is no syntax tree: in Faun's grammar the token before and the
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
