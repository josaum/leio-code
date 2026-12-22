//! Sounio grammar for [tree-sitter](https://tree-sitter.github.io).
//!
//! Pass [`LANGUAGE`] to a tree-sitter `Parser`:
//!
//! ```
//! let mut parser = tree_sitter::Parser::new();
//! parser
//!     .set_language(&tree_sitter_sounio::LANGUAGE.into())
//!     .expect("the Sounio grammar should load");
//! let tree = parser
//!     .parse("fn main() -> i64 with IO { 0 }", None)
//!     .expect("parsing without a timeout always returns a tree");
//! assert!(!tree.root_node().has_error());
//! ```

use tree_sitter_language::LanguageFn;

unsafe extern "C" {
    fn tree_sitter_sounio() -> *const ();
}

/// The tree-sitter [`LanguageFn`] for Sounio.
pub const LANGUAGE: LanguageFn = unsafe { LanguageFn::from_raw(tree_sitter_sounio) };

/// The content of `node-types.json`: every node kind and its fields.
pub const NODE_TYPES: &str = include_str!("../../src/node-types.json");

/// The syntax highlighting query.
pub const HIGHLIGHTS_QUERY: &str = include_str!("../../queries/highlights.scm");

/// The symbol tagging query.
pub const TAGS_QUERY: &str = include_str!("../../queries/tags.scm");

#[cfg(test)]
mod tests {
    #[test]
    fn queries_match_the_grammar() {
        let language = super::LANGUAGE.into();
        for query in [super::HIGHLIGHTS_QUERY, super::TAGS_QUERY] {
            tree_sitter::Query::new(&language, query).expect("the query should compile");
        }
    }
}
