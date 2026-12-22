# tree-sitter-sounio

[Sounio](https://github.com/Sounio-lang/sounio) grammar for
[tree-sitter](https://tree-sitter.github.io). `leio-code` uses it to index
`.sio` files; it also works alone.

```rust
let mut parser = tree_sitter::Parser::new();
parser.set_language(&tree_sitter_sounio::LANGUAGE.into())?;
let tree = parser.parse("fn main() -> i64 with IO { 0 }", None);
```

Node names follow `tree-sitter-rust` where the two languages share a construct
(`function_item`, `impl_item`, `call_expression`). `queries/` holds highlights
and tags.

## What it accepts

The reference is the parser of the default compiler engine, Madaros
(`self-hosted/parser/`), not the language guide, which it sometimes contradicts.
Three of its rules explain most of `src/scanner.c`:

- A newline can end an expression. `(` and `[` continue a call or an index only
  on the same line, and `*` or `&` at the start of a line begins a new statement.
- Block comments nest.
- Some keywords cannot name a variable but can name a function, field or module.
  `reserved` in `grammar.js` lists them.

The grammar is a little more lenient than the compiler: for example, it accepts
Rust-style `vec![..]` and `name!(..)`, and invalid string escapes.

## Changing it

Edit `grammar.js` or `src/scanner.c`, then regenerate with tree-sitter CLI
0.27.3 and run the corpus:

```bash
npx tree-sitter-cli@0.27.3 generate
npx tree-sitter-cli@0.27.3 test
```

Commit the regenerated files in `src/`; the build does not run the CLI. To check
a change against real code, clone Sounio and look for files the compiler accepts
and the grammar does not:

```bash
npx tree-sitter-cli@0.27.3 parse --quiet --stat '../sounio/**/*.sio'
```
