# fast-code-parsers

This Rust crate owns the Tree-sitter grammars, source detection, iterative
tree walk and declaration rules shared by LEIO's index, graph and Arrow
ingestion. It has no dependency on the CLI, storage, models or Arrow.

```rust
use fast_code_parsers::{CodeParser, ParseStatus, detect_source};
use std::path::Path;

let text = "fn calculate() {}";
let language = detect_source(Path::new("job.anything"), text);
let mut parser = CodeParser::default();
let status = parser.declarations(language, text, |declaration| {
    assert_eq!(declaration.name, "calculate");
    assert_eq!(&text[declaration.byte_start..declaration.byte_end], text);
    Ok::<(), ()>(())
}).unwrap();
assert_eq!(status, ParseStatus::Clean);
```

Reuse a parser per worker. The visitor receives borrowed names, one-based
lines and half-open UTF-8 byte ranges in source order. It can stop the walk
by returning an error. A recovered tree may contain incomplete declarations.
The source must fit the Tree-sitter byte index and the caller's memory budget.

`detect_language` uses the existing index path rules. `detect_source` adds
script interpreters, case-insensitive suffixes and a few recognizable code
prefixes for unknown names. Callers with authoritative language metadata can
pass a `SourceLanguage` directly. Unknown text has no declarations.

`ts_language` exposes grammars for Rust, Python, JavaScript, TypeScript,
TSX, C#, Go, C, C++, Bash, Java, HTML, CSS and Swift. Declaration coverage
depends on grammar node fields. The index and graph can use `parser_source`
to project Razor onto C# with preserved line numbers. The byte-range visitor
declines that projection because synthetic class wrappers change offsets.

Run `cargo test -p fast-code-parsers --locked` in this workspace.
