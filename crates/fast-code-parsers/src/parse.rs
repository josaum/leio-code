use std::path::Path;
use tree_sitter::{Node, Parser};

use crate::{
    SourceLanguage, SymbolKind, declaration, detect_language, try_walk_named, ts_language,
};

/// Resolve a grammar hint. A script interpreter can override a misleading suffix.
/// Keep unknown inputs as text instead of guessing from punctuation alone.
pub fn detect_source(path: &Path, prefix: &str) -> SourceLanguage {
    use SourceLanguage::*;
    let first = prefix
        .trim_start_matches('\u{feff}')
        .trim_start()
        .lines()
        .next()
        .unwrap_or("");
    if let Some(command) = first.strip_prefix("#!") {
        for part in command.split_ascii_whitespace() {
            match part.rsplit('/').next().unwrap_or("") {
                "env" | "-S" => continue,
                "bash" | "sh" => return Bash,
                "node" | "nodejs" | "bun" => return JavaScript,
                "deno" | "ts-node" => return TypeScript,
                "swift" => return Swift,
                s if s.starts_with("python") => return Python,
                _ => break,
            }
        }
    }
    let known = detect_language(path);
    if known != Text {
        return known;
    }
    if let Some(name) = path.file_name().and_then(|s| s.to_str())
        && name.bytes().any(|b| b.is_ascii_uppercase())
    {
        let lower = detect_language(Path::new(&name.to_ascii_lowercase()));
        if lower != Text {
            return lower;
        }
    }
    if first.starts_with("fn ")
        || first.starts_with("pub fn ")
        || first.starts_with("use std::")
        || first.starts_with("pub struct ")
    {
        Rust
    } else if first.starts_with("def ") || first.starts_with("async def ") {
        Python
    } else if first.starts_with("#include <") {
        C
    } else if first.starts_with("package ") && !first.ends_with(';') {
        Go
    } else if first.starts_with("export function ") || first.starts_with("function ") {
        JavaScript
    } else {
        Text
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParseStatus {
    Clean,
    /// Tree-sitter recovered from syntax errors. Declarations can be incomplete.
    Recovered,
    Unsupported,
    Failed,
}

#[derive(Debug, Clone, Copy)]
pub struct Declaration<'a> {
    pub name: &'a str,
    pub kind: SymbolKind,
    /// Half-open range enclosing the whole declaration in the original UTF-8.
    pub byte_start: usize,
    pub byte_end: usize,
    pub line: usize,
}

/// Reuse one parser per worker. Trees and names do not accumulate between files.
pub struct CodeParser {
    parser: Parser,
    active: Option<SourceLanguage>,
}

impl Default for CodeParser {
    fn default() -> Self {
        Self {
            parser: Parser::new(),
            active: None,
        }
    }
}

// HTML and CSS expose identifiers through named children, without a
// Tree-sitter "name" field. Keep the range on the declaring attribute or
// selector and the borrowed name on the identifier inside it.
fn syntax_name<'s>(
    language: SourceLanguage,
    node: Node<'_>,
    source: &'s str,
) -> Option<(SymbolKind, &'s str)> {
    let child = |kind: &str| {
        let mut cursor = node.walk();
        node.named_children(&mut cursor).find(|n| n.kind() == kind)
    };
    let (kind, name) = match (language, node.kind()) {
        (SourceLanguage::Html, "attribute") => {
            let key = child("attribute_name")?.utf8_text(source.as_bytes()).ok()?;
            if !key.eq_ignore_ascii_case("id") && !key.eq_ignore_ascii_case("name") {
                return None;
            }
            let value = child("attribute_value")
                .or_else(|| child("quoted_attribute_value")?.named_child(0))?;
            (SymbolKind::Property, value)
        }
        (SourceLanguage::Css, "class_selector") => (SymbolKind::Class, child("class_name")?),
        (SourceLanguage::Css, "id_selector") => (SymbolKind::Class, child("id_name")?),
        (SourceLanguage::Css, "declaration") => (SymbolKind::Property, child("property_name")?),
        _ => return declaration(language, node, source),
    };
    let name = name.utf8_text(source.as_bytes()).ok()?.trim();
    (!name.is_empty()).then_some((kind, name))
}

impl CodeParser {
    /// Visit declarations in source order. Stop immediately on consumer failure.
    /// Razor's C# projection changes byte offsets, so it is line-only via
    /// `parser_source` and intentionally has no byte-range visitor.
    pub fn declarations<'s, E>(
        &mut self,
        language: SourceLanguage,
        source: &'s str,
        mut emit: impl FnMut(Declaration<'s>) -> Result<(), E>,
    ) -> Result<ParseStatus, E> {
        if language == SourceLanguage::Razor {
            return Ok(ParseStatus::Unsupported);
        }
        if self.active != Some(language) {
            let Some(grammar) = ts_language(language) else {
                return Ok(ParseStatus::Unsupported);
            };
            if self.parser.set_language(&grammar).is_err() {
                return Ok(ParseStatus::Failed);
            }
            self.active = Some(language);
        }
        if source.len() > u32::MAX as usize {
            return Ok(ParseStatus::Failed);
        }
        let Some(tree) = self.parser.parse(source, None) else {
            return Ok(ParseStatus::Failed);
        };
        let root = tree.root_node();
        try_walk_named(root, (), |node, ()| {
            if let Some((kind, name)) = syntax_name(language, node, source) {
                emit(Declaration {
                    name,
                    kind,
                    byte_start: node.start_byte(),
                    byte_end: node.end_byte(),
                    line: node.start_position().row + 1,
                })?;
            }
            Ok(())
        })?;
        Ok(if root.has_error() {
            ParseStatus::Recovered
        } else {
            ParseStatus::Clean
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn switches_grammars_preserving_utf8_byte_offsets_and_recovers_syntax() {
        let mut parser = CodeParser::default();
        for (path, source, expected) in [
            (
                "task",
                "#!/usr/bin/env python3\n# α\ndef hello(): pass",
                "hello",
            ),
            ("any.random", "pub fn café() {}", "café"),
            ("demo.sio", "fn orbit() -> i32 { 3 }", "orbit"),
            ("unit.JS", "function greet() {}", "greet"),
            ("prog.go", "package main\nfunc main() {}\n", "main"),
        ] {
            let mut rows = Vec::new();
            let lang = detect_source(Path::new(path), source);
            let status = parser
                .declarations(lang, source, |d| {
                    assert!(source[d.byte_start..d.byte_end].contains(d.name));
                    rows.push(d.name);
                    Ok::<_, ()>(())
                })
                .unwrap();
            assert_eq!(status, ParseStatus::Clean);
            assert_eq!(rows, [expected]);
        }
        let broken = parser
            .declarations(SourceLanguage::Rust, "fn foo( {", |_| Ok::<_, ()>(()))
            .unwrap();
        assert_eq!(broken, ParseStatus::Recovered);
        assert_eq!(
            parser
                .declarations(SourceLanguage::Text, "plain", |_| Ok::<_, ()>(()))
                .unwrap(),
            ParseStatus::Unsupported
        );
    }

    #[test]
    fn stops_after_consumer_error() {
        let mut n = 0;
        let result = CodeParser::default().declarations(
            SourceLanguage::Rust,
            "fn one() {} fn two() {}",
            |_| {
                n += 1;
                Err("closed")
            },
        );
        assert_eq!(result, Err("closed"));
        assert_eq!(n, 1);
    }

    #[test]
    fn every_grammar_reports_the_target_name_with_an_original_byte_range() {
        let mut parser = CodeParser::default();
        for (ext, source, target) in [
            ("rs", "fn alpha() {}", "alpha"),
            ("py", "def beta(): return 1\n", "beta"),
            ("js", "function gamma() {}", "gamma"),
            (
                "ts",
                "export function delta(): number { return 4; }",
                "delta",
            ),
            ("tsx", "function View() { return <div/>; }", "View"),
            ("cs", "class Circle { public void Draw() {} }", "Circle"),
            ("go", "package main\nfunc calc() {}\n", "calc"),
            ("c", "int square(int x) {return x*x;}", "square"),
            ("cpp", "class Box {public: int v;};", "Box"),
            ("bash", "amount() { echo 1; }\n", "amount"),
            ("java", "class Sort { int key() {return 1;} }", "Sort"),
            ("html", r#"<h1 id="title">Sample</h1>"#, "title"),
            ("css", ".button { margin: 0; }", "button"),
            ("swift", "func echo() -> Int { return 10 }\n", "echo"),
        ] {
            let lang = detect_language(Path::new(&format!("sample.{ext}")));
            let mut count = 0;
            let status = parser
                .declarations(lang, source, |decl| {
                    assert!(source[decl.byte_start..decl.byte_end].contains(decl.name));
                    count += usize::from(decl.name == target);
                    Ok::<_, ()>(())
                })
                .unwrap();
            assert_eq!(status, ParseStatus::Clean, "{ext}");
            assert_eq!(count, 1, "{ext}");
        }
    }
}
