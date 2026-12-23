//! Shared source projections, grammars and declaration recognition.

use std::borrow::Cow;

use tree_sitter::{Language, Node};

use serde::{Deserialize, Serialize};
use std::path::Path;

mod parse;
pub use parse::{CodeParser, Declaration, ParseStatus, detect_source};

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum SourceLanguage {
    Rust,
    Python,
    JavaScript,
    TypeScript,
    Tsx,
    CSharp,
    Razor,
    Go,
    C,
    Cpp,
    Bash,
    Java,
    Kotlin,
    Html,
    Css,
    Swift,
    Json,
    Toml,
    Yaml,
    Sql,
    Env,
    Text,
    /// Makefile-style recipes (`Makefile`, `makefile`, `GNUmakefile`). Used by
    /// `cross_language::makefile` to attribute script-invocation edges.
    Make,
    /// `package.json` script entries. Used by `cross_language::npm_scripts` to
    /// attribute script-invocation edges; the underlying file is still JSON.
    NpmScript,
    /// RDF / OWL documents (`.ttl`, `.owl`, `.jsonld`, `.rdf`, `.nt`, `.nq`,
    /// `.trig`, `.n3`). Schema terms are extracted by the consuming ontology reader.
    Rdf,
    Sounio,
}

impl SourceLanguage {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Rust => "rust",
            Self::Python => "python",
            Self::JavaScript => "javascript",
            Self::TypeScript => "typescript",
            Self::Tsx => "tsx",
            Self::CSharp => "csharp",
            Self::Razor => "razor",
            Self::Go => "go",
            Self::C => "c",
            Self::Cpp => "cpp",
            Self::Bash => "bash",
            Self::Java => "java",
            Self::Kotlin => "kotlin",
            Self::Html => "html",
            Self::Css => "css",
            Self::Swift => "swift",
            Self::Json => "json",
            Self::Toml => "toml",
            Self::Yaml => "yaml",
            Self::Sql => "sql",
            Self::Env => "env",
            Self::Text => "text",
            Self::Make => "make",
            Self::NpmScript => "npm_script",
            Self::Rdf => "rdf",
            Self::Sounio => "sounio",
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, Hash)]
#[serde(rename_all = "snake_case")]
pub enum SymbolKind {
    Function,
    Class,
    Struct,
    Enum,
    Trait,
    Interface,
    TypeAlias,
    Module,
    Constant,
    Method,
    Variable,
    /// RDF/OWL property (`owl:ObjectProperty`, `owl:DatatypeProperty`,
    /// `rdf:Property`, …).
    Property,
}

impl SymbolKind {
    pub fn as_str(self) -> &'static str {
        match self {
            Self::Function => "function",
            Self::Class => "class",
            Self::Struct => "struct",
            Self::Enum => "enum",
            Self::Trait => "trait",
            Self::Interface => "interface",
            Self::TypeAlias => "type_alias",
            Self::Module => "module",
            Self::Constant => "constant",
            Self::Method => "method",
            Self::Variable => "variable",
            Self::Property => "property",
        }
    }
}

pub fn detect_language(path: &Path) -> SourceLanguage {
    let name = path
        .file_name()
        .and_then(|value| value.to_str())
        .unwrap_or_default();
    if matches!(name, ".env" | ".env.example" | ".env.local") {
        return SourceLanguage::Env;
    }
    if name == "Dockerfile" {
        return SourceLanguage::Text;
    }
    if matches!(name, "Makefile" | "makefile" | "GNUmakefile") {
        return SourceLanguage::Make;
    }
    if name == "package.json" {
        return SourceLanguage::NpmScript;
    }
    match path.extension().and_then(|value| value.to_str()) {
        Some("rs") => SourceLanguage::Rust,
        Some("sio") => SourceLanguage::Sounio,
        Some("py") => SourceLanguage::Python,
        Some("ts" | "mts" | "cts") => SourceLanguage::TypeScript,
        Some("tsx") => SourceLanguage::Tsx,
        Some("cs" | "csx") => SourceLanguage::CSharp,
        Some("razor" | "cshtml") => SourceLanguage::Razor,
        Some("go") => SourceLanguage::Go,
        Some("c") => SourceLanguage::C,
        Some("h") => SourceLanguage::C,
        Some("cc" | "cpp" | "cxx" | "hpp" | "hh" | "hxx") => SourceLanguage::Cpp,
        Some("sh" | "bash") => SourceLanguage::Bash,
        Some("java") => SourceLanguage::Java,
        Some("kt" | "kts") => SourceLanguage::Kotlin,
        Some("html" | "htm") => SourceLanguage::Html,
        Some("css") => SourceLanguage::Css,
        Some("swift") => SourceLanguage::Swift,
        Some("js" | "jsx" | "mjs" | "cjs") => SourceLanguage::JavaScript,
        Some("json") => SourceLanguage::Json,
        Some("toml") => SourceLanguage::Toml,
        Some("yaml" | "yml") => SourceLanguage::Yaml,
        Some("sql") => SourceLanguage::Sql,
        Some("env") => SourceLanguage::Env,
        Some("ttl" | "owl" | "jsonld" | "rdf" | "nt" | "nq" | "trig" | "n3") => SourceLanguage::Rdf,
        _ => SourceLanguage::Text,
    }
}

/// Visit named syntax nodes in source order with one cursor for the tree.
/// The value returned by the visitor applies only to the node's descendants.
/// Keep ancestor state on the heap so deeply nested input uses no Rust
/// recursion, and siblings always recover their common parent's scope.
pub fn walk_named<'tree, S: Copy>(
    root: Node<'tree>,
    initial: S,
    mut visit: impl FnMut(Node<'tree>, S) -> S,
) {
    let Ok(()) = try_walk_named(root, initial, |node, state| {
        Ok::<_, std::convert::Infallible>(visit(node, state))
    });
}

fn try_walk_named<'tree, S: Copy, E>(
    root: Node<'tree>,
    initial: S,
    mut visit: impl FnMut(Node<'tree>, S) -> Result<S, E>,
) -> Result<(), E> {
    let mut cursor = root.walk();
    let mut parents = Vec::new();
    let mut scope = initial;
    loop {
        let node = cursor.node();
        let child_scope = if node.is_named() {
            visit(node, scope)?
        } else {
            scope
        };
        if cursor.goto_first_child() {
            parents.push(scope);
            scope = child_scope;
            continue;
        }
        while !cursor.goto_next_sibling() {
            if !cursor.goto_parent() {
                return Ok(());
            }
            scope = parents.pop().expect("each cursor descent saves its scope");
        }
    }
}

pub fn ts_language(language: SourceLanguage) -> Option<Language> {
    match language {
        SourceLanguage::Rust => Some(tree_sitter_rust::LANGUAGE.into()),
        SourceLanguage::Sounio => Some(tree_sitter_sounio::LANGUAGE.into()),
        SourceLanguage::Python => Some(tree_sitter_python::LANGUAGE.into()),
        SourceLanguage::JavaScript => Some(tree_sitter_javascript::LANGUAGE.into()),
        SourceLanguage::TypeScript => Some(tree_sitter_typescript::LANGUAGE_TYPESCRIPT.into()),
        SourceLanguage::Tsx => Some(tree_sitter_typescript::LANGUAGE_TSX.into()),
        SourceLanguage::CSharp => Some(tree_sitter_c_sharp::LANGUAGE.into()),
        SourceLanguage::Razor => Some(tree_sitter_c_sharp::LANGUAGE.into()),
        SourceLanguage::Go => Some(tree_sitter_go::LANGUAGE.into()),
        SourceLanguage::C => Some(tree_sitter_c::LANGUAGE.into()),
        SourceLanguage::Cpp => Some(tree_sitter_cpp::LANGUAGE.into()),
        SourceLanguage::Bash => Some(tree_sitter_bash::LANGUAGE.into()),
        SourceLanguage::Java => Some(tree_sitter_java::LANGUAGE.into()),
        SourceLanguage::Html => Some(tree_sitter_html::LANGUAGE.into()),
        SourceLanguage::Css => Some(tree_sitter_css::LANGUAGE.into()),
        SourceLanguage::Swift => Some(tree_sitter_swift::LANGUAGE.into()),
        _ => None,
    }
}

/// Identify a declaration without changing its enclosing call or name scope.
pub fn declaration<'s>(
    language: SourceLanguage,
    node: Node<'_>,
    source: &'s str,
) -> Option<(SymbolKind, &'s str)> {
    let mut kind = symbol_kind(language, node.kind())?;
    let name = symbol_name_node(language, node)?
        .utf8_text(source.as_bytes())
        .ok()?
        .trim();
    if node.kind() == "function_signature_item"
        && node
            .parent()
            .and_then(|body| body.parent())
            .is_some_and(|owner| owner.kind() == "trait_item")
    {
        kind = SymbolKind::Method;
    }
    (!name.is_empty()).then_some((kind, name))
}

fn symbol_name_node<'a>(language: SourceLanguage, node: Node<'a>) -> Option<Node<'a>> {
    if let Some(name) = node.child_by_field_name("name") {
        return Some(name);
    }
    if matches!(language, SourceLanguage::C | SourceLanguage::Cpp)
        && node.kind() == "function_definition"
    {
        let declarator = node.child_by_field_name("declarator")?;
        return declarator
            .child_by_field_name("declarator")
            .or_else(|| declarator.child_by_field_name("name"));
    }
    None
}

/// Maps a declaration node to a symbol kind.
///
/// Sounio has more kinds of declaration than [`SymbolKind`] has variants. An
/// effect is a set of operations without bodies, so it is an interface; the
/// scientific declarations are values fixed at compile time, so they are
/// constants.
fn sounio_symbol_kind(node_kind: &str) -> Option<SymbolKind> {
    match node_kind {
        "function_item" | "function_signature_item" => Some(SymbolKind::Function),
        "struct_item" => Some(SymbolKind::Struct),
        "enum_item" => Some(SymbolKind::Enum),
        "trait_item" => Some(SymbolKind::Trait),
        "effect_item" | "session_item" => Some(SymbolKind::Interface),
        "type_item" | "unit_item" | "algebra_item" => Some(SymbolKind::TypeAlias),
        "ontology_class" => Some(SymbolKind::Class),
        "ontology_role" | "ontology_property" => Some(SymbolKind::Property),
        "module_declaration" | "ontology_item" | "study_item" => Some(SymbolKind::Module),
        "const_item"
        | "let_item"
        | "models_item"
        | "policy_item"
        | "transition_protocol_item"
        | "alternative_frontier_item"
        | "validation_item"
        | "audit_item"
        | "claim_item"
        | "causal_graph_item"
        | "reaction_item"
        | "study_hypothesis"
        | "transition_step"
        | "frontier_candidate" => Some(SymbolKind::Constant),
        "var_item" => Some(SymbolKind::Variable),
        _ => None,
    }
}

fn symbol_kind(language: SourceLanguage, node_kind: &str) -> Option<SymbolKind> {
    match language {
        SourceLanguage::Sounio => sounio_symbol_kind(node_kind),
        SourceLanguage::Rust => match node_kind {
            "function_item" | "function_signature_item" => Some(SymbolKind::Function),
            "struct_item" => Some(SymbolKind::Struct),
            "enum_item" => Some(SymbolKind::Enum),
            "trait_item" => Some(SymbolKind::Trait),
            "mod_item" => Some(SymbolKind::Module),
            "const_item" | "static_item" => Some(SymbolKind::Constant),
            "type_item" => Some(SymbolKind::TypeAlias),
            _ => None,
        },
        SourceLanguage::Python => match node_kind {
            "function_definition" => Some(SymbolKind::Function),
            "class_definition" => Some(SymbolKind::Class),
            _ => None,
        },
        SourceLanguage::JavaScript | SourceLanguage::TypeScript | SourceLanguage::Tsx => {
            match node_kind {
                "function_declaration" => Some(SymbolKind::Function),
                "class_declaration" => Some(SymbolKind::Class),
                "method_definition" => Some(SymbolKind::Method),
                "interface_declaration" => Some(SymbolKind::Interface),
                "type_alias_declaration" => Some(SymbolKind::TypeAlias),
                "enum_declaration" => Some(SymbolKind::Enum),
                "lexical_declaration" | "variable_declarator" => Some(SymbolKind::Variable),
                _ => None,
            }
        }
        SourceLanguage::CSharp | SourceLanguage::Razor => match node_kind {
            "method_declaration" | "constructor_declaration" | "local_function_statement" => {
                Some(SymbolKind::Method)
            }
            "class_declaration" => Some(SymbolKind::Class),
            "struct_declaration" => Some(SymbolKind::Struct),
            "interface_declaration" => Some(SymbolKind::Interface),
            "enum_declaration" => Some(SymbolKind::Enum),
            "record_declaration" => Some(SymbolKind::Struct),
            "delegate_declaration" => Some(SymbolKind::TypeAlias),
            "property_declaration" | "event_declaration" => Some(SymbolKind::Property),
            "namespace_declaration" => Some(SymbolKind::Module),
            _ => None,
        },
        SourceLanguage::Go => match node_kind {
            "function_declaration" => Some(SymbolKind::Function),
            "method_declaration" => Some(SymbolKind::Method),
            "type_declaration" | "type_spec" => Some(SymbolKind::TypeAlias),
            _ => None,
        },
        SourceLanguage::C | SourceLanguage::Cpp => match node_kind {
            "function_definition" => Some(SymbolKind::Function),
            "preproc_def" => Some(SymbolKind::Constant),
            "struct_specifier" => Some(SymbolKind::Struct),
            "class_specifier" => Some(SymbolKind::Class),
            "enum_specifier" => Some(SymbolKind::Enum),
            "type_definition" => Some(SymbolKind::TypeAlias),
            _ => None,
        },
        SourceLanguage::Bash => match node_kind {
            "function_definition" => Some(SymbolKind::Function),
            _ => None,
        },
        SourceLanguage::Java => match node_kind {
            "method_declaration" | "constructor_declaration" => Some(SymbolKind::Method),
            "class_declaration" => Some(SymbolKind::Class),
            "interface_declaration" => Some(SymbolKind::Interface),
            "enum_declaration" => Some(SymbolKind::Enum),
            _ => None,
        },
        SourceLanguage::Kotlin => match node_kind {
            "function_declaration" => Some(SymbolKind::Function),
            "class_declaration" | "object_declaration" => Some(SymbolKind::Class),
            "property_declaration" => Some(SymbolKind::Property),
            _ => None,
        },
        SourceLanguage::Html => match node_kind {
            "element" => Some(SymbolKind::Class),
            _ => None,
        },
        SourceLanguage::Css => match node_kind {
            "class_selector" | "id_selector" => Some(SymbolKind::Class),
            "declaration" => Some(SymbolKind::Property),
            _ => None,
        },
        SourceLanguage::Swift => match node_kind {
            "function_declaration" => Some(SymbolKind::Function),
            "class_declaration" => Some(SymbolKind::Class),
            "struct_declaration" => Some(SymbolKind::Struct),
            "enum_declaration" => Some(SymbolKind::Enum),
            _ => None,
        },
        _ => None,
    }
}

/// Return source suitable for tree-sitter while preserving line positions.
///
/// Razor is intentionally conservative: markup is masked, while `@code` and
/// `@functions` blocks are wrapped in synthetic classes so ordinary C#
/// declarations remain visible to the shared symbol/graph walkers.
pub fn parser_source<'a>(language: SourceLanguage, source: &'a str) -> Cow<'a, str> {
    match language {
        SourceLanguage::Razor => Cow::Owned(razor_csharp_projection(source)),
        _ => Cow::Borrowed(source),
    }
}

fn spaces_preserving_newline(line: &str) -> String {
    line.chars()
        .map(|ch| if ch == '\n' || ch == '\r' { ch } else { ' ' })
        .collect()
}

fn copy_braced_tail(line: &str, start: usize, depth: &mut i32, out: &mut String) {
    for ch in line[start..].chars() {
        match ch {
            '{' => *depth += 1,
            '}' => *depth -= 1,
            _ => {}
        }
        out.push(ch);
    }
}

fn razor_csharp_projection(source: &str) -> String {
    let mut output = String::with_capacity(source.len());
    let mut in_block = false;
    let mut depth = 0_i32;
    let mut class_id = 0_u32;

    for line in source.split_inclusive('\n') {
        if in_block {
            copy_braced_tail(line, 0, &mut depth, &mut output);
            if depth <= 0 {
                in_block = false;
                depth = 0;
            }
            continue;
        }

        let trimmed = line.trim_start();
        let is_code_block = trimmed.starts_with("@code") || trimmed.starts_with("@functions");
        if is_code_block {
            let Some(open_rel) = line.find('{') else {
                output.push_str(&spaces_preserving_newline(line));
                continue;
            };
            let indent_len = line.len() - line.trim_start().len();
            let mut prefix = " ".repeat(indent_len);
            let class_name = format!("class __RazorCode{class_id} ");
            class_id += 1;
            prefix.push_str(&class_name);
            output.push_str(&prefix);
            let mut tail = String::new();
            copy_braced_tail(line, open_rel, &mut depth, &mut tail);
            output.push_str(&tail);
            in_block = depth > 0;
            continue;
        }

        if (trimmed.starts_with("@using ") || trimmed.starts_with("@namespace "))
            && let Some(at) = line.find('@')
        {
            output.push_str(&spaces_preserving_newline(&line[..at]));
            output.push(' ');
            output.push_str(&line[at + 1..]);
            continue;
        }

        // Markup, directives, and component attributes are not C#.
        output.push_str(&spaces_preserving_newline(line));
    }

    output
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cursor_restores_scopes_across_siblings_and_deep_expressions() {
        let depth = 4096;
        let source = format!(
            "function first() {{ let child = {}value{}; }} function second() {{}}",
            "(".repeat(depth),
            ")".repeat(depth)
        );
        let mut parser = tree_sitter::Parser::new();
        parser
            .set_language(&ts_language(SourceLanguage::JavaScript).unwrap())
            .unwrap();
        let tree = parser.parse(&source, None).unwrap();
        assert!(!tree.root_node().has_error());
        let mut seen = Vec::new();
        walk_named(tree.root_node(), 0, |node, level| {
            assert!(node.is_named());
            if node.kind() == "identifier" {
                seen.push((node.utf8_text(source.as_bytes()).unwrap(), level));
            }
            level + usize::from(node.kind() == "parenthesized_expression")
        });
        assert_eq!(
            seen,
            [("first", 0), ("child", 0), ("value", depth), ("second", 0)]
        );
    }

    #[test]
    fn razor_projection_keeps_code_lines_and_masks_markup() {
        let source = "<h1>Hello</h1>\n@code {\n    public void Save() {}\n}\n";
        let projected = parser_source(SourceLanguage::Razor, source);
        assert_eq!(projected.lines().count(), source.lines().count());
        assert!(projected.contains("class __RazorCode0"));
        assert!(projected.contains("public void Save"));
        assert!(projected.lines().next().unwrap().trim().is_empty());
    }
}
