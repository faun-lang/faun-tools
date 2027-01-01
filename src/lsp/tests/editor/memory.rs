//! What hover shows of what a program does with memory.

use serde_json::Value;

use crate::client::{Client, at};

const PROGRAM: &str = "\
# Moves every number.
raise : (List(Nat), Nat) -> List(Nat)
raise(numbers, by) -> numbers.map(|number| number + by)

# A sorted tree.
Tree : [Leaf, Node(Tree, Nat, Tree)]

grown : (Tree, Nat) -> Tree
grown(Leaf, key) -> Node(Leaf, key, Leaf)
grown(Node(left, key, right), more) -> Node(grown(left, more), key + more, right)

total : Tree -> Nat
total(Leaf) -> 0
total(Node(left, key, right)) -> total(left) + key + total(right)

pair : Nat -> List(Nat)
pair(first) -> (
  numbers = [first, first + 1]
  numbers.append(first * 2)
)

main!(host) -> (
  keys = host.stdin.read_text!().ok_or(\"\").to_utf8().map(.to_nat())
  count = keys.size()
  tree = grown(keys.fold(Leaf, grown), count)
  written = \"${total(tree)}: ${raise(pair(count), count)}\"
  _ = host.stdout.write!(written.to_utf8())
  host.exit!(0)
)
";

const GROWN: &str = "```faun
grown : (Tree, Nat) -> Tree
```

`allocates`
- Tree `owned`
- key `by value`";

/// An editor with `text` open and its memory tags known, of which `code` has
/// some.
fn tagged(text: &str, code: &str) -> Client {
    let mut client = Client::new();
    client.open("main.fn", text);
    client.hover_with_tags("main.fn", at(text, code, 0));
    client
}

#[test]
fn a_function_shows_its_tags_and_those_of_what_it_takes_and_gives() {
    let mut client = tagged(PROGRAM, "raise :");
    let mut hover = |code, index| client.hover("main.fn", at(PROGRAM, code, index));
    let raise = "```faun\nraise : (List(Nat), Nat) -> List(Nat)\n```

`no allocation` `inlined`

Moves every number.";
    for index in 0..3 {
        assert_eq!(hover("raise", index), raise, "{index}");
    }
    // The definition, each clause, and a call, which has no tags of its own.
    for code in ["grown :", "grown(Leaf, key)", "grown(Node", "grown(keys"] {
        assert_eq!(hover(code, 0), GROWN, "{code}");
    }
    assert_eq!(
        hover("total :", 0),
        "```faun\ntotal : Tree -> Nat\n```

`no allocation`
- Tree `borrowed`
- result `by value`"
    );
}

#[test]
fn an_operation_shows_what_it_does_here() {
    let mut client = tagged(PROGRAM, "raise :");
    let mut hover = |code| client.hover("main.fn", at(PROGRAM, code, 0));
    let append = hover("append(first");
    let start = "```faun\nappend : (List(a), a) -> List(a)\n```\n\nhere `in place` `may grow`\n\n";
    assert!(append.starts_with(start), "{append}");
    let node = "```faun\nNode : (Tree, Nat, Tree) -> Tree\n```\n\nhere ";
    let comment = "\n\nA sorted tree.";
    assert_eq!(
        hover("Node(Leaf, key"),
        format!("{node}`allocates`{comment}")
    );
    assert_eq!(
        hover("Node(grown"),
        format!("{node}`in place if unshared`{comment}")
    );
    assert_eq!(hover("\"${total"), "```faun\nStr\n```\n\nhere `allocates`");
    assert_eq!(
        hover("[first, "),
        "```faun\nList(Nat)\n```\n\nhere `allocates`"
    );
    // A pattern does nothing, nor does a constant.
    for code in ["Node(left, key, right), more", "0\ntotal"] {
        let shown = hover(code);
        assert!(!shown.contains("here"), "{shown}");
    }
}

#[test]
fn types_and_parameters_show_how_they_are_held() {
    let mut client = tagged(PROGRAM, "raise :");
    let mut hover = |code, index| client.hover("main.fn", at(PROGRAM, code, index));
    let tree = "```faun\nTree : [Leaf, Node(Tree, Nat, Tree)]\n```

`cell` `32 bytes`

A sorted tree.";
    assert_eq!(hover("Tree :", 0), tree);
    assert_eq!(hover("Tree, Nat) ->", 0), tree);
    let key = "```faun\nkey : Nat\n```\n\n`by value`";
    assert_eq!(hover("key) ->", 0), key);
    assert_eq!(hover("key, Leaf)", 0), key);
    // A part of a parameter and a local are not parameters.
    assert_eq!(hover("left, more", 0), "```faun\nleft : Tree\n```");
    assert_eq!(
        hover("numbers.append", 0),
        "```faun\nnumbers : List(Nat)\n```"
    );
}

#[test]
fn an_edit_hides_tags_until_they_are_of_the_new_text() {
    let mut client = tagged(PROGRAM, "raise :");
    let of_pair = "```faun\npair : Nat -> List(Nat)\n```";
    let shorter = PROGRAM.replace("  numbers.append(first * 2)\n", "  numbers\n");
    client.replace("main.fn", &shorter);
    let place = at(&shorter, "pair :", 0);
    assert_eq!(client.hover("main.fn", place), of_pair);
    assert_eq!(client.diagnostics("main.fn"), [Value::Null; 0]);
    assert_eq!(
        client.hover_with_tags("main.fn", place),
        format!("{of_pair}\n\n`allocates` `inlined`")
    );

    // An error leaves nothing to compile.
    let broken = shorter.replace("[first, first + 1]", "[first, \"\"]");
    client.replace("main.fn", &broken);
    assert!(!client.diagnostics("main.fn").is_empty());
    let place = at(&broken, "pair :", 0);
    assert_eq!(client.hover("main.fn", place), of_pair);

    // The text as it was compiled has its tags at once.
    client.replace("main.fn", &shorter);
    assert_eq!(client.diagnostics("main.fn"), [Value::Null; 0]);
    let place = at(&shorter, "Tree :", 0);
    let tree = client.hover("main.fn", place);
    assert!(tree.contains("\n\n`cell` `32 bytes`\n\n"), "{tree}");
}

const LIBRARY: &str = "\
export {fibonacci, spread, Held.*}

Held : {count: Nat, name: Str}

fibonacci : Nat -> Nat
fibonacci(n) -> if n < 2 then n else fibonacci(n - 1) + fibonacci(n - 2)

spread : (List(Nat), Nat) -> List(Nat)
spread(numbers, 0) -> numbers
spread(numbers, count) -> spread(numbers.append(fibonacci(count)), count - 1)

unused : Held -> Nat
unused(held) -> held.count

# The compiler does not work this out in advance.
expect spread([], 27).size() + unused(Held({count: 0, name: \"\"})) == 27
";

#[test]
fn a_library_says_that_its_expectations_were_compiled() {
    let mut client = tagged(LIBRARY, "spread :");
    let mut hover = |code, index| client.hover("main.fn", at(LIBRARY, code, index));
    assert_eq!(
        hover("fibonacci :", 0),
        "```faun\nfibonacci : Nat -> Nat\n```

`no allocation` *in expectations*
- n `by value`
- result `by value`"
    );
    let append = hover("append", 0);
    let here = "\n\nhere `in place if unshared` `may grow` *in expectations*\n\n";
    assert!(append.contains(here), "{append}");
    assert_eq!(
        hover("n < 2", 0),
        "```faun\nn : Nat\n```\n\n`by value` *in expectations*"
    );
    // That it has no code there says nothing of a program that uses it.
    let unused = hover("unused :", 0);
    assert!(!unused.contains("no code"), "{unused}");
}

#[test]
fn a_function_of_another_package_shows_its_tags_in_all_calls() {
    let text = "main!(host) -> (
  host.stdout.write_some!([])
  host.exit!(0)
)
";
    let mut client = tagged(text, "write_some!");
    let shown = client.hover("main.fn", at(text, "write_some!", 0));
    let tags = "\n\nall calls `no allocation` `calls host` `inlined`\n\n";
    assert!(shown.contains(tags), "{shown}");
}
