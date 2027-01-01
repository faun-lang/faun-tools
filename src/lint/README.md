# The linter

`faun-lint` finds code with a plainly better spelling, and `--fix` writes it
where that keeps what the program means. `faun_lint::lint` is the same for an
editor: it takes a checked package and reads no files.

A rule is here only if it is right nearly every time. There are no settings,
levels or comments that turn one off, so a rule that needs an exception is
narrowed or dropped. The compiler's warnings are not repeated, and layout is
the formatter's.

| Rule                   | Finds                                                 | Better                            | Why                                    |
| ---------------------- | ----------------------------------------------------- | --------------------------------- | -------------------------------------- |
| `negated_comparison`   | `!(a == b)`                                           | `a != b`                          | one operator says it                   |
| `boolean_comparison`   | `test == True`                                        | `test`                            | a `Bool` is already a test             |
| `boolean_choice`       | `if a then True else False`, `if a then b else False` | `a`, `a & b`                      | the same, with `is` for a match        |
| `named_operator`       | `test.not()`, `f(n.mul(10))`                          | `!test`, `f(n * 10)`              | an operator is read faster             |
| `literal_alternatives` | `k == 0 \| k == 4 \| k == 9`                          | `k is (0 \| 4 \| 9)`              | the value is named once                |
| `range_test`           | `n >= 1 & n <= 9`                                     | `n is 1..9`                       | the two ends stand side by side        |
| `tested_tuple`         | `(p, q) is (Ok(x), Ok(y))`                            | `p is Ok(x) & q is Ok(y)`         | each value stands beside its pattern   |
| `literal_guard`        | `f(b, d) if d == 0 then b`, `f(b, d) -> if d == 0 …`  | `f(b, 0) -> b`                    | the pattern shows the case             |
| `same_result`          | `f(23) -> Busy`, then `f(24) -> Busy`                 | `f(23 \| 24) -> Busy`             | the result is written once             |
| `needless_lambda`      | `\|x\| f(x)`, `\|x\| x.size()`                        | `f`, `.size()`                    | the parameter's name adds nothing      |
| `library_method`       | `xs.map(f).flatten()`, `xs.size() == 0`               | `xs.flat_map(f)`, `xs.is_empty()` | the name says what the calls add up to |
| `written_walk`         | `f([], s) -> s`, `f([x, *xs], s) -> f(xs, s + x)`     | `xs.fold(s, Nat.add)`             | the name says what the clauses do      |
| `written_equals`       | an `equals` that compares each field                  | its signature alone               | a new field cannot be left out         |
| `rebuilt_value`        | `Ok(x?)`, `n = x?` then `Ok(n)`, such a match         | `x`                               | nothing is changed                     |
| `passed_error`         | `Error(e) then Error(e)`                              | `?` or `map`                      | only the other case is left to read    |
| `replaced_error`       | `x is Ok(n) else return Error(Missing)`               | `n = x.set_error(Missing)?`       | only the new error is left to read     |
| `mapped_success`       | `Ok(Price(parse(text)?))`                             | `parse(text).map(Price)`          | nothing is unwrapped to be wrapped     |
| `block_of_one_if`      | `else (if a then b else c)`                           | `if a then b else c`              | conditions are tried in order          |
| `early_return`         | `if bad then Error(e) else ( … )`                     | `if bad return Error(e)`          | the lines that go on are not nested    |
| `negated_return`       | `if !test return x`                                   | `test else return x`              | what holds from there on stands first  |
| `named_effect`         | `r = read!(f)`, then a line `r is …`                  | `read!(f) is …`                   | the name says no more than the call    |
| `unread_success`       | `Ok(0)`, where each caller writes `_ = check(x)?`     | `Ok({})`                          | the value looks as if it mattered      |
| `same_definition`      | a function that another module also defines           | one of them, imported             | a change to one misses the other       |
| `ignored_unit`         | `_ = check(order)?`                                   | `check(order)?`                   | there is nothing to ignore             |
| `copied_fields`        | `{x: 0, y: p.y, z: p.z}`                              | `{x: 0, *p}`                      | what changes stands out                |
| `old_value`            | `{hits: run.hits + 1, *run}`                          | `{hits: .add(1), *run}`           | the field is named once                |
| `ignored_fields`       | `{x, y: _, z: _}` where the type is declared          | `{x, *}`                          | the type has the other names           |
| `needless_rest`        | `[x, *_]`                                             | `[x, *]`                          | `*` alone ignores the rest             |
| `repeated_field`       | `{x: x}`                                              | `{x}`                             | one name is enough                     |
| `boolean_number`       | `if test then 1 else 0`                               | `test.to_nat()`                   | a `Bool` has a number                  |
| `direct_conversion`    | `Int.of_nat(word.to_nat())`                           | `word.to_int()`                   | one step says it                       |
| `plain_literal`        | `U64.wrap(1) << n` where a `U64` is needed            | `1 << n`                          | the program fixes the type already     |
| `interpolated_text`         | `name.concat(": ").concat(n.inspect())`               | `"${name}: ${n}"`                 | the text reads as it will look         |
| `needless_interpolation`      | `"${text}"`, `"${n.inspect()}"`                       | `text`, `"${n}"`                  | an interpolation calls `inspect` itself        |
| `printed_newline`      | `host.print!("done\n")`                               | `host.println!("done")`           | the name says that the line ends       |
| `needless_parentheses` | `f((x))`                                              | `f(x)`                            | they group nothing                     |
| `needless_prefix`      | the methods `get_size`, `as_str`                      | `size`, `to_str`                  | [properties and conversions][style]    |
| `prefix_and_type`      | `is_x` that returns no `Bool`, `T.from_x` no `Result` | `T.of_x`                          | [the prefix promises the type][style]  |

An `expect` is not linted, since it may show on purpose what a spelling gives.
A rule that needs a type asks the checker: `size() == 0` is found on a type of
the standard library, which has an `is_empty`, and on no other.

`library_method` knows the chains, and the folds, that one method or two short
ones write: `!xs.any(f)` for `xs.keep_if(f).is_empty()`, `xs.map2(ys, f)` for a
`zip` and a `map` of each pair, `n.times(start, f)` for a fold over
`List.range(n)` that ignores the index, `xs.slice(at, n)` for a `drop` and a
`keep`, `a.distance(b)` for the larger less the smaller. It also knows a map built by a `fold`,
a list built of one value, and a range of bytes with a name of its own, such as
`is_ascii_digit`. It says nothing where the two differ,
however alike they look.
`xs.keep_if(p).first()` and `xs.find(p)` have different errors, so it needs an
`ok_or` or a test that drops the error. Of equal keys, `sort_on(k).last()` is
the last and `max_on(k)` the first.

It writes a list out where `concat` adds several elements, or where two or more
calls of `append` and `prepend` do: `[*xs, a, b]` for `xs.append(a).append(b)`.
It leaves a chain that joins more than one list, and one that would take more lines.

`literal_guard` also finds the test where it is the first `if` of a clause, or its
first early return, and then writes a clause for the literal before the others. A
parameter that a clause no longer reads becomes `_`.

`rebuilt_value` and `mapped_success` know that a function can return a `Result` with
fewer errors than its signature lists, so `Ok(x?)` is not needed to add one.

`same_result` joins cases only where the function then has that result once, so
a table in order stays in order.

`written_walk` knows the exact clauses of `fold`, `try_fold`, `all`, `any`,
`drop_while` and `Nat.times`, and leaves the rewriting to you.

`named_operator` leaves a method that would need parentheses as an operator:
`value.mul(10).add(digit)` stays a chain.

`old_value` finds a chain of calls on the field's old value, and a `+` of a number.
It leaves a formula such as `{x: p.x + p.vx * dt, *p}` with its operators, and
`{left: run.left - 1, *run}` too.

`plain_literal` asks the checker too, since only that knows what fixes a type.
`faun_lint::plain_literals` has the package checked again with all of these
literals plain, and compares the type of every expression. If one has changed,
it tries fewer. This takes about as long as another `faun check`, or several
where a literal has to keep its type, so the language server leaves it out.

[style]: https://github.com/faun-lang/faun/blob/main/docs/STYLE.md
