//! What Sounio syntax means to the index and the code graph.
//!
//! The grammar is `crates/tree-sitter-sounio`. This module holds the rules that
//! are not syntax: which declarations are symbols, which file an import names,
//! and which function a call reaches. They follow the default compiler engine,
//! Madaros (`self-hosted/compiler/module_frontend.sio` and
//! `private_fn_identity.sio` in Sounio-lang/sounio).
//!
//! A module is a file. Its `module a::b` header names it for readers and has no
//! effect on lookup.

use std::cell::{OnceCell, RefCell};
use std::collections::{BTreeSet, HashMap, HashSet};

use serde::{Deserialize, Serialize};
use tree_sitter::Node;

use crate::model::SymbolKind;

/// The compiler tries at most this many directories above the importing file.
const MAX_ANCESTORS: usize = 8;

/// Methods the compiler answers itself for its own `Seq` and `Knowledge`, also
/// where a module declares a type of that name (`lower_method_call_expr_ref`
/// in `self-hosted/ir/lower.sio`).
const INTRINSIC_METHODS: [(&str, &[&str]); 2] = [
    ("Knowledge", &["unwrap"]),
    (
        "Seq",
        &["count", "get", "len", "push", "push_uncertain", "set"],
    ),
];

/// The compiler loads at most this many modules for one program: its module
/// graph saturates there (`node_count >= 256` in `module_frontend.sio`).
const MAX_LOADED_MODULES: usize = 256;

/// Calls the compiler's lowering always answers itself. A function declared
/// under one of these names is accepted and never runs; `str_slice` is taken
/// over only with three arguments, which a callee's text does not show.
const LOWERED_CALLS: [&str; 11] = [
    "Some",
    "birge_of",
    "covariance_of",
    "en_of",
    "f128_from_limbs",
    "f128_to_hi",
    "f128_to_lo",
    "meet",
    "meet_birge",
    "neff_of",
    "str_slice",
];

/// Names the compiler answers itself (`bsh_name_is_intercepted_builtin` in
/// `private_fn_identity.sio`). A call reaches a user function of such a name
/// only from the module that declares it, or from one that imports it straight
/// from that module.
const INTERCEPTED_BUILTINS: [&str; 62] = [
    "Knowledge",
    "acknowledge",
    "acquisition_reason",
    "admit_action",
    "alternative_count",
    "alternative_option",
    "alternative_reason",
    "assert",
    "commit_alternative",
    "correlate",
    "cos",
    "defer_action",
    "deferral_reason",
    "exp",
    "gpu_barrier",
    "gpu_barrier_sync",
    "gpu_block_dim_x",
    "gpu_block_dim_y",
    "gpu_block_dim_z",
    "gpu_block_id_x",
    "gpu_block_id_y",
    "gpu_block_id_z",
    "gpu_sync_threads",
    "gpu_thread_id_x",
    "gpu_thread_id_y",
    "gpu_thread_id_z",
    "hessian_of",
    "lift_knowledge",
    "log",
    "measure",
    "observe_transition",
    "plan_acquisition",
    "plan_recourse",
    "pow",
    "print",
    "print_char",
    "print_f64",
    "print_int",
    "println",
    "propose_alternatives",
    "prove_robust",
    "recourse_reason",
    "require_confidence",
    "rollback_transition",
    "second_order_mean",
    "sensitivity_of",
    "seq_count",
    "seq_get",
    "seq_len",
    "seq_new",
    "seq_push",
    "seq_set",
    "sin",
    "slice_len",
    "sqrt",
    "str_eq",
    "syscall6",
    "transition_reason",
    "transition_step_count",
    "uncertainty_of",
    "validate_manifest",
    "variance_of",
];

/// Maps a declaration node to a symbol kind.
///
/// Sounio has more kinds of declaration than [`SymbolKind`] has variants. An
/// effect is a set of operations without bodies, so it is an interface; the
/// scientific declarations are values fixed at compile time, so they are
/// constants.
pub(crate) fn symbol_kind(node_kind: &str) -> Option<SymbolKind> {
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

/// The type whose methods `node` declares, as a call names it: `impl Vec<T>`
/// and `impl a::Vec` both declare the methods of `Vec`.
pub(crate) fn method_scope(node: Node<'_>, source: &str) -> Option<String> {
    let name = match node.kind() {
        "impl_item" => {
            let implemented = node.child_by_field_name("type")?;
            match type_name(implemented, source) {
                Some(name) => return Some(name.to_string()),
                // `impl Show for [T; 3]` has no name; the text keeps its
                // methods apart from free functions.
                None => implemented,
            }
        }
        "trait_item" | "effect_item" => node.child_by_field_name("name")?,
        _ => return None,
    };
    let text = name.utf8_text(source.as_bytes()).ok()?.trim();
    (!text.is_empty()).then(|| text.to_string())
}

/// The name method lookup knows a type by: no reference, type arguments or
/// module path.
fn type_name<'a>(node: Node<'_>, source: &'a str) -> Option<&'a str> {
    let (node, _) = named_type(node)?;
    if node.kind() == "knowledge_type" {
        return Some("Knowledge");
    }
    let text = source.get(node.byte_range())?.trim();
    (!text.is_empty()).then_some(text)
}

/// The name of the type a function says it returns, or a module-level
/// `let`, `var` or `const` is declared with.
pub(crate) fn stated_type<'a>(node: Node<'_>, source: &'a str) -> Option<&'a str> {
    let field = match node.kind() {
        "let_item" | "var_item" | "const_item" => "type",
        _ => "return_type",
    };
    let declared = node.child_by_field_name(field)?;
    // `LIMIT.bits()` on a module-level number calls a function `bits`.
    if field == "type" && is_primitive(declared) {
        return None;
    }
    type_name(declared, source)
}

/// Whether a glob import of the module brings a declaration into scope.
///
/// The compiler also lets a named import reach a bare `extern fn` that has no
/// `pub`; that one case counts as private here, which loses the edge.
pub(crate) fn is_public(node: Node<'_>) -> bool {
    fn has_modifier(node: Node<'_>) -> bool {
        let mut cursor = node.walk();
        node.children(&mut cursor)
            .any(|child| child.kind() == "visibility_modifier")
    }
    if has_modifier(node) {
        return true;
    }
    // `pub export fn` and `pub extern fn` carry the modifier on the wrapper,
    // and the functions of an `extern { .. }` block need none.
    let mut in_block = false;
    let mut wrapper = node.parent();
    while let Some(parent) = wrapper {
        match parent.kind() {
            "declaration_list" => in_block = true,
            "extern_item" if in_block || has_modifier(parent) => return true,
            "export_item" if has_modifier(parent) => return true,
            "extern_item" | "export_item" => in_block = false,
            _ => break,
        }
        wrapper = parent.parent();
    }
    false
}

/// Whether variables bound inside `node_kind` go out of scope after it.
///
/// The compiler opens a scope for a function body and for a block, and for
/// nothing else: a variable bound by a `match` arm, an `if let` or a `for`
/// stays bound until the block around it ends (`lower_match_arm_ref` and
/// `lower_for_in_expr_ref` in `self-hosted/ir/lower.sio`). Its type checker ends
/// them with the arm. Until the block ends the two disagree about such a name,
/// so it is kept bound and a call through it stays unresolved.
pub(crate) fn opens_block(node_kind: &str) -> bool {
    matches!(
        node_kind,
        "function_item"
            | "function_signature_item"
            | "impl_item"
            | "trait_item"
            | "closure_expression"
            | "block"
            | "while_expression"
            | "handler_clause"
            | "handler_return_clause"
    )
}

/// What a walk knows about the variable a call starts from.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Receiver {
    /// The call does not start from a local variable.
    #[default]
    None,
    /// A local variable whose type is not written where it is bound.
    Untyped,
    /// A local variable of this type.
    Typed(String),
    /// A local variable bound to `T::new(..)`: a `T` if `new` says it returns one.
    Constructed(String),
    /// A local variable of this type, bound where the compiler does not use
    /// the type to find a method: it calls a function of the method's name if
    /// the program has one.
    Loose(String),
}

/// The variables in scope during a walk. A variable hides a function of its
/// name, and a method call is resolved through the type of its receiver.
#[derive(Default)]
pub(crate) struct Locals<'a> {
    bound: Vec<(&'a str, Option<Known<'a>>)>,
    /// Where each bound name stands in `bound`, innermost last. Most callees
    /// are not variables, and this answers them without a search.
    slots: HashMap<&'a str, Vec<usize>>,
    /// The type parameters in scope. A variable of such a type has the type
    /// its caller chose.
    generics: Vec<&'a str>,
}

/// A point to return to with [`Locals::truncate`].
#[derive(Clone, Copy)]
pub(crate) struct Mark {
    bound: usize,
    generics: usize,
}

/// How the type of a variable is known.
#[derive(Clone, Copy)]
enum Known<'a> {
    /// Written at the binding, or the value is a struct literal.
    Declared(&'a str),
    /// The value is `T::new(..)`.
    Constructed(&'a str),
    /// Written at the binding, where the compiler does not dispatch on it.
    Loose(&'a str),
}

impl<'a> Locals<'a> {
    pub(crate) fn mark(&self) -> Mark {
        Mark {
            bound: self.bound.len(),
            generics: self.generics.len(),
        }
    }

    pub(crate) fn truncate(&mut self, mark: Mark) {
        for (name, _) in self.bound.drain(mark.bound.min(self.bound.len())..) {
            if let Some(slots) = self.slots.get_mut(name) {
                slots.pop();
                if slots.is_empty() {
                    self.slots.remove(name);
                }
            }
        }
        self.generics.truncate(mark.generics);
    }

    /// Call before the children of `node` are visited.
    pub(crate) fn enter(&mut self, node: Node<'_>, source: &'a str) {
        match node.kind() {
            // The compiler binds the variable of `for x in a..b` before it
            // reads `b`.
            "match_arm" | "for_expression" => {
                if let Some(pattern) = node.child_by_field_name("pattern") {
                    self.bind_pattern(pattern, source);
                }
            }
            "function_item" | "function_signature_item" => {
                let Some(parameters) = node.child_by_field_name("type_parameters") else {
                    return;
                };
                let mut cursor = parameters.walk();
                for parameter in parameters.named_children(&mut cursor) {
                    let name = parameter.child_by_field_name("name");
                    self.generics
                        .extend(name.and_then(|name| source.get(name.byte_range())));
                }
            }
            _ => {}
        }
    }

    /// Call after the children of `node` were visited and its own block, if it
    /// opened one, was closed. In `let mean = mean(xs)` the call still reaches
    /// the function.
    pub(crate) fn leave(&mut self, node: Node<'_>, source: &'a str) {
        let kind = node.kind();
        let field = match kind {
            "self_parameter" => {
                let declared = node.child_by_field_name("type");
                let type_name = declared.and_then(|declared| type_name(declared, source));
                return self.bind("self", type_name.map(Known::Declared));
            }
            "parameter" | "closure_parameter" | "var_declaration" => "name",
            "let_declaration" | "let_condition" => "pattern",
            _ => return,
        };
        let Some(pattern) = node.child_by_field_name(field) else {
            return;
        };
        if pattern.kind() != "identifier" || kind == "let_condition" {
            return self.bind_pattern(pattern, source);
        }
        let known = match node.child_by_field_name("type") {
            Some(declared) => self.stated(declared, kind, source),
            None => node
                .child_by_field_name("value")
                .and_then(|value| constructed_type(value, source)),
        };
        if let Some(name) = source.get(pattern.byte_range()) {
            self.bind(name, known);
        }
    }

    /// What a written type says about a variable bound by a `binding` node.
    /// Measured on the compiler's lowering, which is where a call is decided.
    fn stated(&self, declared: Node<'_>, binding: &str, source: &'a str) -> Option<Known<'a>> {
        let name = type_name(declared, source)?;
        if self.generics.contains(&name) {
            return None;
        }
        let local = matches!(binding, "let_declaration" | "var_declaration");
        if local && is_primitive(declared) {
            // A local of a narrower number is lowered as an i64 or an f64.
            return matches!(name, "i64" | "f64").then_some(Known::Declared(name));
        }
        let loose = binding == "closure_parameter"
            || is_refined(declared)
            || (binding == "parameter" && name == "Self");
        Some(match loose {
            true => Known::Loose(name),
            false => Known::Declared(name),
        })
    }

    /// What is known about the variable that the call `callee` starts from.
    pub(crate) fn receiver(&self, callee: &str) -> Receiver {
        let name = match Callee::parse(callee) {
            Some(Callee::Function(name)) => name,
            Some(Callee::Method(receiver, _)) => receiver,
            _ => return Receiver::None,
        };
        let slot = self.slots.get(name).and_then(|slots| slots.last());
        match slot.and_then(|at| self.bound.get(*at)) {
            Some((_, Some(Known::Declared(type_name)))) => {
                Receiver::Typed((*type_name).to_string())
            }
            Some((_, Some(Known::Constructed(type_name)))) => {
                Receiver::Constructed((*type_name).to_string())
            }
            Some((_, Some(Known::Loose(type_name)))) => Receiver::Loose((*type_name).to_string()),
            Some((_, None)) => Receiver::Untyped,
            None => Receiver::None,
        }
    }

    fn bind(&mut self, name: &'a str, known: Option<Known<'a>>) {
        self.slots.entry(name).or_default().push(self.bound.len());
        self.bound.push((name, known));
    }

    fn bind_pattern(&mut self, pattern: Node<'_>, source: &'a str) {
        let mut pending = vec![pattern];
        while let Some(node) = pending.pop() {
            match node.kind() {
                "identifier" | "field_identifier" => {
                    if let Some(name) = source.get(node.byte_range()) {
                        self.bind(name, None);
                    }
                }
                // `E::red` names a variant and binds nothing.
                "scoped_identifier" => {}
                // In `P { x: a }` the field is `x` and the variable is `a`.
                "field_pattern" => pending.extend(
                    node.child_by_field_name("pattern")
                        .or_else(|| node.child_by_field_name("name")),
                ),
                _ => {
                    let constructor = node.child_by_field_name("type");
                    let mut cursor = node.walk();
                    pending.extend(
                        node.named_children(&mut cursor)
                            .filter(|child| Some(*child) != constructor),
                    );
                }
            }
        }
    }
}

/// The node [`type_name`] reads the name from, and whether a refinement was
/// passed on the way.
fn named_type(mut node: Node<'_>) -> Option<(Node<'_>, bool)> {
    let mut refined = false;
    loop {
        node = match node.kind() {
            "refinement_type" => {
                refined = true;
                node.child_by_field_name("type")?
            }
            "reference_type" | "pointer_type" | "generic_type" => {
                node.child_by_field_name("type")?
            }
            "scoped_type_identifier" => node.child_by_field_name("name")?,
            "parenthesized_type" => node.named_child(0)?,
            "knowledge_type" | "type_identifier" | "primitive_type" | "self_type" => {
                return Some((node, refined));
            }
            _ => return None,
        };
    }
}

fn is_primitive(declared: Node<'_>) -> bool {
    named_type(declared).is_some_and(|(node, _)| node.kind() == "primitive_type")
}

fn is_refined(declared: Node<'_>) -> bool {
    named_type(declared).is_some_and(|(_, refined)| refined)
}

/// The type of `T { .. }` and of `T::new(..)`. Any other value has a type only
/// the compiler knows.
fn constructed_type<'a>(value: Node<'_>, source: &'a str) -> Option<Known<'a>> {
    let name = match value.kind() {
        "struct_expression" => {
            let name = value.child_by_field_name("name")?;
            let path = strip_turbofish(source.get(name.byte_range())?.trim());
            // The compiler refuses a module path here, so `Shape::Circle { .. }`
            // is the variant `Circle` of the enum `Shape`.
            let mut segments = path.rsplit("::");
            let last = segments.next()?;
            Known::Declared(segments.next().unwrap_or(last).trim())
        }
        "call_expression" => {
            let callee = source.get(value.child_by_field_name("function")?.byte_range())?;
            match Callee::parse(callee)? {
                Callee::Path(prefix, "new") => {
                    Known::Constructed(prefix.rsplit("::").next()?.trim())
                }
                _ => return None,
            }
        }
        _ => return None,
    };
    let (Known::Declared(text) | Known::Constructed(text) | Known::Loose(text)) = name;
    (!text.is_empty() && text.chars().all(is_word)).then_some(name)
}

/// One `use` or `import` statement; the two keywords mean the same.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Import {
    /// `a::b::c`, or the text of a string literal.
    pub(crate) specifier: String,
    pub(crate) names: ImportedNames,
    /// `pub use` hands the imported names on to importers of this file.
    pub(crate) public: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum ImportedNames {
    /// `use a::b` names a module, or an item inside the module `a`. Only a file
    /// lookup can tell which.
    Path,
    /// `use a::b::*`
    All,
    /// `use a::b::{c, d}`
    Listed(Vec<String>),
}

impl Import {
    /// Parses the source text of a `use_declaration` node.
    pub(crate) fn parse(raw: &str) -> Option<Self> {
        let raw = strip_comments(raw);
        let mut rest = raw.trim();
        let public = match rest.strip_prefix("pub") {
            Some(after) if after.starts_with(|c: char| c.is_whitespace() || c == '(') => {
                rest = after.trim_start();
                if let Some(scope) = rest.strip_prefix('(') {
                    rest = scope.split_once(')')?.1.trim_start();
                }
                true
            }
            _ => false,
        };
        rest = rest
            .strip_prefix("use")
            .or_else(|| rest.strip_prefix("import"))
            .filter(|after| after.starts_with(|c: char| c.is_whitespace() || c == '"'))?;

        if let Some(quoted) = rest.trim().strip_prefix('"') {
            return Some(Self {
                specifier: quoted.strip_suffix('"')?.to_string(),
                names: ImportedNames::Path,
                public,
            });
        }

        let path: String = rest.chars().filter(|c| !c.is_whitespace()).collect();
        let (specifier, names) = if let Some(path) = path.strip_suffix("::*") {
            (path, ImportedNames::All)
        } else if let Some((path, list)) = path.split_once("::{") {
            let names = list
                .trim_end_matches('}')
                .split(',')
                .filter(|name| !name.is_empty())
                .map(ToOwned::to_owned)
                .collect();
            (path, ImportedNames::Listed(names))
        } else {
            (path.as_str(), ImportedNames::Path)
        };
        (!specifier.is_empty()).then(|| Self {
            specifier: specifier.to_string(),
            names,
            public,
        })
    }

    /// The names this statement spells out.
    pub(crate) fn imported_names(&self) -> Vec<String> {
        match &self.names {
            ImportedNames::All => Vec::new(),
            ImportedNames::Listed(names) => names.clone(),
            ImportedNames::Path => self
                .specifier
                .rsplit("::")
                .next()
                .map(ToOwned::to_owned)
                .into_iter()
                .collect(),
        }
    }
}

fn strip_comments(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut rest = raw;
    let mut depth = 0usize;
    while let Some(c) = rest.chars().next() {
        if depth == 0 && rest.starts_with("//") {
            rest = rest.find('\n').map_or("", |end| &rest[end..]);
        } else if rest.starts_with("/*") {
            // A comment separates what stands on either side of it.
            if depth == 0 {
                out.push(' ');
            }
            depth += 1;
            rest = &rest[2..];
        } else if depth > 0 && rest.starts_with("*/") {
            depth -= 1;
            rest = &rest[2..];
        } else {
            if depth == 0 {
                out.push(c);
            }
            rest = &rest[c.len_utf8()..];
        }
    }
    out
}

/// The file an import names.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ImportTarget {
    pub(crate) path: String,
    /// Set when the last segment is an item of that file rather than a module.
    pub(crate) item: Option<String>,
}

/// Finds the file `specifier` names from `owner_path`.
///
/// Every candidate for the whole path comes before the reading of the last
/// segment as an item, and only one segment is ever dropped, so a module file
/// always wins over an item of the same name.
pub(crate) fn resolve_import(
    files: &BTreeSet<String>,
    owner_path: &str,
    specifier: &str,
) -> Option<ImportTarget> {
    // `import "../a.sio"` parses but the compiler cannot load it. The intent is
    // plain, so the edge is worth having.
    if specifier.ends_with(".sio") {
        let path = [parent(owner_path), Some("")]
            .into_iter()
            .flatten()
            .filter_map(|base| join_relative(base, specifier))
            .find(|path| files.contains(path))?;
        return Some(ImportTarget { path, item: None });
    }

    let mut segments: Vec<&str> = specifier.split("::").collect();
    if segments.iter().any(|segment| segment.is_empty()) {
        return None;
    }
    let mut base = parent(owner_path).unwrap_or("");
    while segments.len() > 1 && segments[0] == "super" {
        base = parent(base)?;
        segments.remove(0);
    }

    if let Some(path) = find_module(files, base, &segments) {
        return Some(ImportTarget { path, item: None });
    }
    let (item, module) = segments.split_last()?;
    if module.is_empty() {
        return None;
    }
    Some(ImportTarget {
        path: find_module(files, base, module)?,
        item: Some((*item).to_string()),
    })
}

/// The compiler's candidate order: every `.sio` file first, then directories.
fn find_module(files: &BTreeSet<String>, base: &str, segments: &[&str]) -> Option<String> {
    let module = segments.join("/");
    let found = |path: String| files.contains(&path).then_some(path);

    let mut directory = Some(base);
    for _ in 0..=MAX_ANCESTORS {
        let Some(current) = directory else { break };
        if let Some(path) = found(join(current, &format!("{module}.sio"))) {
            return Some(path);
        }
        directory = parent(current);
    }

    // `epistemic_core::knowledge` is packages/epistemic-core/src/knowledge.sio.
    let package = format!("packages/{}/src", segments[0].replace('_', "-"));
    let in_package = segments[1..].join("/");
    let package_file = if in_package.is_empty() {
        format!("{package}/lib.sio")
    } else {
        format!("{package}/{in_package}.sio")
    };
    let package_directory = if in_package.is_empty() {
        format!("{package}/lib/mod.sio")
    } else {
        format!("{package}/{in_package}/mod.sio")
    };

    let beside = (segments.len() == 1).then(|| join(base, &format!("{module}/mod.sio")));
    [
        Some(format!("{module}.sio")),
        Some(format!("stdlib/{module}.sio")),
        Some(format!("self-hosted/{module}.sio")),
        Some(package_file),
        beside,
        Some(format!("{module}/mod.sio")),
        Some(format!("stdlib/{module}/mod.sio")),
        Some(format!("stdlib/{module}/lib.sio")),
        Some(format!("self-hosted/{module}/mod.sio")),
        Some(package_directory),
    ]
    .into_iter()
    .flatten()
    .find_map(found)
}

/// The directory above `path`; the repository root is `""` and has none.
fn parent(path: &str) -> Option<&str> {
    if path.is_empty() {
        return None;
    }
    Some(path.rsplit_once('/').map_or("", |(directory, _)| directory))
}

fn join(directory: &str, name: &str) -> String {
    if directory.is_empty() {
        name.to_string()
    } else {
        format!("{directory}/{name}")
    }
}

/// Joins a path that may hold `.` and `..`; `None` if it leaves the repository.
fn join_relative(base: &str, relative: &str) -> Option<String> {
    let mut parts: Vec<&str> = base.split('/').filter(|part| !part.is_empty()).collect();
    for part in relative.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            part => parts.push(part),
        }
    }
    Some(parts.join("/"))
}

/// A function or method, as [`CallScopes`] needs to see it.
pub(crate) struct Callable<'a> {
    pub(crate) iri: &'a str,
    pub(crate) name: &'a str,
    /// `name`, or `Type::name` for a method.
    pub(crate) qual_name: &'a str,
    pub(crate) kind: SymbolKind,
    pub(crate) public: bool,
    /// The name of the type a function says it returns, or a module-level
    /// variable is declared with.
    pub(crate) stated_type: Option<&'a str>,
}

struct Module<'a> {
    functions: HashMap<&'a str, Vec<&'a Callable<'a>>>,
    /// Module-level variables and constants, with the type they state.
    globals: HashMap<&'a str, Option<&'a str>>,
    imports: Vec<ModuleImport>,
    /// The imports that name an item, by their place in `imports`.
    naming: HashMap<String, Vec<usize>>,
    /// What the compiler loads for a program that starts in this module.
    /// `None` when that is more than it can load.
    program: OnceCell<Option<Program<'a>>>,
    /// What a bare name called in this module was found to mean.
    bare: RefCell<HashMap<String, Option<&'a str>>>,
}

impl Module<'_> {
    /// The imports that name `item`, in the order written.
    fn naming(&self, item: &str) -> impl Iterator<Item = &ModuleImport> {
        let places = self.naming.get(item).map(Vec::as_slice).unwrap_or_default();
        places.iter().map(|place| &self.imports[*place])
    }
}

/// The modules of one program.
struct Program<'a> {
    /// In the order the compiler loads them: the module the program starts
    /// in, its imports as written, then theirs. `None` stands for a module
    /// outside the index.
    order: Vec<Option<&'a str>>,
    loaded: HashSet<&'a str>,
}

struct ModuleImport {
    specifier: String,
    /// `None` when the module is not in the index.
    target: Option<String>,
    public: bool,
    /// `use a::*`
    glob: bool,
    /// `use a::b` where `b` is a module, or cannot be told from one.
    whole: bool,
    /// `use a::b` where `b` is an item of the module `a`.
    item: bool,
}

impl ModuleImport {
    /// Whether `q::f()` goes through this import. `use a::b` allows `b::f()`
    /// and `a::b::f()` and nothing between.
    fn qualifies(&self, qualifier: &str) -> bool {
        self.specifier == qualifier
            || (!qualifier.contains("::") && self.specifier.rsplit("::").next() == Some(qualifier))
    }
}

struct Method<'a> {
    module: &'a str,
    callable: &'a Callable<'a>,
}

/// Resolves calls the way the compiler binds names
/// (`self-hosted/compiler/private_fn_identity.sio`). It keeps one function
/// per name for a whole program, the one it loaded first, and settles a
/// module's use of a name others declare too by that module's own imports:
/// its own declaration, then an import that names the function, then a glob
/// of a module that declares it. Any other use means the first one loaded,
/// which is known only where the program is: in a module that no other
/// imports. A method is found through the type of its receiver.
///
/// A call stays unresolved when these rules do not decide it, when the answer
/// may lie in a module outside the index, or in a type only the compiler
/// knows. A missing edge says "look here"; a wrong one says "stop looking".
pub(crate) struct CallScopes<'a> {
    modules: HashMap<&'a str, Module<'a>>,
    /// Methods by name, then by the type they belong to.
    methods: HashMap<&'a str, HashMap<&'a str, Vec<Method<'a>>>>,
    /// The functions some module exports, each with the one module that does
    /// (`None` when several do). Most calls name a builtin or a local helper,
    /// and need no walk through the imports.
    exported: HashMap<&'a str, Option<&'a str>>,
    /// The modules that another module imports. One that none imports starts
    /// a program of its own.
    imported: HashSet<&'a str>,
}

impl<'a> CallScopes<'a> {
    /// `modules` pairs each Sounio file with its callables and the source text
    /// of its imports.
    pub(crate) fn new(
        files: &BTreeSet<String>,
        modules: impl IntoIterator<Item = (&'a str, &'a [Callable<'a>], Vec<&'a str>)>,
    ) -> Self {
        let mut methods: HashMap<_, HashMap<_, Vec<_>>> = HashMap::new();
        let mut exported: HashMap<&str, Option<&str>> = HashMap::new();
        let modules: HashMap<_, _> = modules
            .into_iter()
            .map(|(path, callables, imports)| {
                let mut functions: HashMap<_, Vec<_>> = HashMap::new();
                let mut globals = HashMap::new();
                for callable in callables {
                    match callable.kind {
                        SymbolKind::Constant | SymbolKind::Variable => {
                            globals.insert(callable.name, callable.stated_type);
                        }
                        SymbolKind::Function => {
                            functions.entry(callable.name).or_default().push(callable);
                            if callable.public {
                                let sole = exported.entry(callable.name).or_insert(Some(path));
                                if *sole != Some(path) {
                                    *sole = None;
                                }
                            }
                        }
                        SymbolKind::Method => {
                            let scope = callable
                                .qual_name
                                .strip_suffix(callable.name)
                                .and_then(|scope| scope.strip_suffix("::"));
                            if let Some(type_name) = scope {
                                let named = methods.entry(callable.name).or_default();
                                named.entry(type_name).or_default().push(Method {
                                    module: path,
                                    callable,
                                });
                            }
                        }
                        _ => {}
                    }
                }
                let mut naming: HashMap<String, Vec<usize>> = HashMap::new();
                let mut resolved = Vec::new();
                for import in imports.into_iter().filter_map(Import::parse) {
                    let target = resolve_import(files, path, &import.specifier);
                    let item = target.as_ref().and_then(|target| target.item.clone());
                    let path_form = import.names == ImportedNames::Path;
                    let glob = import.names == ImportedNames::All;
                    let names = match import.names {
                        ImportedNames::Listed(names) => names,
                        ImportedNames::All => Vec::new(),
                        // `use a::b` with no module b imports the item b.
                        // Without the module it is not known which it is,
                        // so `b` counts as named either way.
                        ImportedNames::Path if target.is_some() => Vec::from_iter(item.clone()),
                        ImportedNames::Path => {
                            let last = import.specifier.rsplit("::").next();
                            Vec::from_iter(last.map(str::to_string))
                        }
                    };
                    for name in names {
                        naming.entry(name).or_default().push(resolved.len());
                    }
                    resolved.push(ModuleImport {
                        glob,
                        whole: path_form && item.is_none(),
                        item: item.is_some(),
                        specifier: import.specifier,
                        target: target.map(|target| target.path),
                        public: import.public,
                    });
                }
                let module = Module {
                    functions,
                    globals,
                    imports: resolved,
                    naming,
                    program: OnceCell::new(),
                    bare: RefCell::default(),
                };
                (path, module)
            })
            .collect();
        let mut imported = HashSet::new();
        for (path, module) in &modules {
            let targets = module
                .imports
                .iter()
                .filter_map(|import| import.target.as_deref());
            for (target, _) in targets.filter_map(|target| modules.get_key_value(target)) {
                if target != path {
                    imported.insert(*target);
                }
            }
        }
        Self {
            modules,
            methods,
            exported,
            imported,
        }
    }

    /// The symbol a call in `path` reaches, given the callee's source text,
    /// the qualified name of the function that makes the call, and what
    /// [`Locals::receiver`] said about the callee.
    pub(crate) fn resolve(
        &self,
        path: &str,
        owner_qual_name: Option<&str>,
        callee: &str,
        receiver: &Receiver,
    ) -> Option<&'a str> {
        let (path, module) = self.modules.get_key_value(path)?;
        let path = *path;
        let own_type = owner_qual_name.and_then(|name| Some(name.rsplit_once("::")?.0));
        match Callee::parse(callee)? {
            // A variable holds a closure or a function passed in.
            Callee::Function(name) => match receiver {
                Receiver::None => self.function(path, module, name),
                _ => None,
            },
            Callee::Path(prefix, name) => {
                let prefix = match own_type {
                    Some(own_type) if prefix == "Self" => own_type,
                    _ => prefix,
                };
                let type_name = prefix.rsplit("::").next().unwrap_or(prefix);
                if let Some(method) = self.method_of(path, module, type_name, name) {
                    return Some(method.iri);
                }
                self.qualified(path, module, prefix, name)
            }
            Callee::Method(variable, name) => {
                let type_name = match receiver {
                    Receiver::Typed(type_name)
                    | Receiver::Constructed(type_name)
                    | Receiver::Loose(type_name)
                        if type_name != "Self" =>
                    {
                        type_name.as_str()
                    }
                    _ if variable == "self" => own_type?,
                    Receiver::Typed(_) | Receiver::Constructed(_) | Receiver::Loose(_) => own_type?,
                    Receiver::Untyped => return None,
                    // A module-level variable, or `State.get()`, which performs
                    // an operation of the effect `State`.
                    Receiver::None if variable.chars().all(is_word) => {
                        match module.globals.get(variable) {
                            Some(stated) => (*stated)?,
                            None => variable,
                        }
                    }
                    // The value of an expression: only the compiler knows its type.
                    Receiver::None => return None,
                };
                match receiver {
                    // `Factory::new()` may hand back a `Product`.
                    Receiver::Constructed(_) => {
                        let new = self.method_of(path, module, type_name, "new")?;
                        let returns = new.stated_type?;
                        if returns != type_name && returns != "Self" {
                            return None;
                        }
                    }
                    Receiver::Loose(_)
                        if module.functions.contains_key(name)
                            || self.exported.contains_key(name) =>
                    {
                        return None;
                    }
                    _ => {}
                }
                Some(self.method_of(path, module, type_name, name)?.iri)
            }
        }
    }

    fn function(&self, path: &'a str, module: &Module<'a>, name: &str) -> Option<&'a str> {
        if LOWERED_CALLS.contains(&name) {
            return None;
        }
        if let Some(own) = module.functions.get(name) {
            return Some(only(own.iter().copied())?.iri);
        }
        if !self.exported.contains_key(name) {
            return None;
        }
        if let Some(known) = module.bare.borrow().get(name) {
            return *known;
        }
        let found = self.imported_function(path, module, name);
        let found = found.map(|callable| callable.iri);
        module.bare.borrow_mut().insert(name.to_string(), found);
        found
    }

    /// What a bare `name` means in a module that does not declare it.
    fn imported_function(
        &self,
        path: &'a str,
        module: &Module<'a>,
        name: &str,
    ) -> Option<&'a Callable<'a>> {
        if INTERCEPTED_BUILTINS.contains(&name) {
            // Only the module that declares the function can hand it on. If
            // an import names the function, the globs do not count.
            let mut naming = module.naming(name).peekable();
            let named = naming.peek().is_some();
            let globs = module.imports.iter();
            let globs = globs.filter(|import| !named && import.glob);
            let mut found = Vec::new();
            for import in naming.chain(globs) {
                found.extend(self.declared(import.target.as_deref()?, name)?);
            }
            return only(found);
        }
        // An import that names the function decides, if it leads to one. Two
        // that lead to different functions are refused by the compiler.
        let mut named: Option<&Callable<'_>> = None;
        for import in module.naming(name) {
            let target = import.target.as_deref()?;
            let Some(found) = self.named(target, name, &mut Vec::new())? else {
                continue;
            };
            if named.is_some_and(|first| first.iri != found.iri) {
                return None;
            }
            named = Some(found);
        }
        if named.is_some() {
            return named;
        }
        // Then a glob of a module that declares the function. A glob of a
        // module that only hands it on decides nothing.
        let mut globs: Vec<(&str, &Callable<'_>)> = Vec::new();
        let mut outside = Vec::new();
        for import in module.imports.iter().filter(|import| import.glob) {
            match import.target.as_deref() {
                None => outside.push(import.specifier.as_str()),
                Some(target) => {
                    if let Some(declared) = self.declared(target, name)?
                        && globs.iter().all(|(_, known)| known.iri != declared.iri)
                    {
                        globs.push((target, declared));
                    }
                }
            }
        }
        match (globs.as_slice(), outside.is_empty()) {
            ([(_, only)], true) => Some(only),
            // No import decides: it is the first one the program loads, and
            // the compiler asks only that some import brings the name in.
            ([], true) => self
                .first_loaded(path, module, name)
                .filter(|_| self.sees(module, name)),
            // A module outside the index may declare it, and then it decides.
            ([], false) => None,
            // Of several globs the compiler takes the one whose module it
            // loaded first, and refuses the program when the first of all is
            // none of them. Where the program starts, the imports are loaded
            // in the order written.
            _ if self.imported.contains(path) => None,
            _ => {
                let first = module.imports.iter().find_map(|import| {
                    let target = import.target.as_deref();
                    let glob = globs.iter().find(|(module, _)| Some(*module) == target);
                    let unknown = target.is_none() && outside.contains(&import.specifier.as_str());
                    (glob.is_some() || unknown).then_some(glob.map(|(_, declared)| *declared))
                })??;
                let order = &self.program(path, module)?.order;
                let mut loaded = None;
                for module in order.iter().flatten() {
                    loaded = self.declared(module, name)?;
                    if loaded.is_some() {
                        break;
                    }
                }
                (loaded?.iri == first.iri).then_some(first)
            }
        }
    }

    /// `q::f()`: the function `f` of the module that an import calls `q`.
    fn qualified(
        &self,
        path: &'a str,
        module: &Module<'a>,
        qualifier: &str,
        name: &str,
    ) -> Option<&'a str> {
        // `lib::meet(..)` is answered by the lowering like `meet(..)`, and the
        // compiler refuses `lib::sqrt(..)`. Only a method of such a name runs,
        // and the caller has looked for one.
        if LOWERED_CALLS.contains(&name) || INTERCEPTED_BUILTINS.contains(&name) {
            return None;
        }
        // After `use a::T`, `T::f()` can only be a method.
        let imports = module.imports.iter();
        let mut imports = imports.filter(|import| !import.item && import.qualifies(qualifier));
        let target = imports.next()?.target.as_deref()?;
        if imports.any(|other| other.target.as_deref() != Some(target)) {
            return None;
        }
        match self.declared(target, name)? {
            Some(declared) => Some(declared.iri),
            // The module only hands the name on. The compiler does not follow
            // it there: the call means the first function of that name it
            // loaded, also one this module does not import.
            None if module.functions.contains_key(name) => None,
            None => Some(self.first_loaded(path, module, name)?.iri),
        }
    }

    /// The public function `name` that the module at `path` declares itself.
    /// `None` when it declares more than one.
    fn declared(&self, path: &str, name: &str) -> Option<Option<&'a Callable<'a>>> {
        let own = self
            .modules
            .get(path)
            .and_then(|module| module.functions.get(name));
        let mut public = own.into_iter().flatten().copied();
        let mut public = public
            .by_ref()
            .filter(|callable| callable.public)
            .peekable();
        match public.peek() {
            Some(_) => Some(Some(only(public)?)),
            None => Some(None),
        }
    }

    /// What an import that names `name` from the module at `path` brings in.
    /// The compiler takes the module's own function; else follows a `pub use`
    /// that lists the name; else takes a `pub use x::*` of a module that
    /// declares it. It follows no other glob and no `pub use x`.
    /// `Some(None)` when that ends in nothing: the import then decides nothing.
    fn named(
        &self,
        path: &str,
        name: &str,
        seen: &mut Vec<&'a str>,
    ) -> Option<Option<&'a Callable<'a>>> {
        let Some((path, module)) = self.modules.get_key_value(path) else {
            return Some(None);
        };
        if let Some(declared) = self.declared(path, name)? {
            return Some(Some(declared));
        }
        if seen.contains(path) {
            return Some(None);
        }
        seen.push(path);
        if seen.len() > MAX_LOADED_MODULES {
            return None;
        }
        for import in module.naming(name).filter(|import| import.public) {
            if let Some(found) = self.named(import.target.as_deref()?, name, seen)? {
                return Some(Some(found));
            }
        }
        let mut found: Option<&Callable<'_>> = None;
        let globs = module.imports.iter();
        for import in globs.filter(|import| import.public && import.glob) {
            let Some(declared) = self.declared(import.target.as_deref()?, name)? else {
                continue;
            };
            // Of several the compiler hands on the one it loaded first.
            if found.is_some_and(|first| first.iri != declared.iri) {
                return None;
            }
            found = Some(declared);
        }
        Some(found)
    }

    /// Whether some import of the module brings `name` in: the compiler's
    /// check behind `E-NOT-IMPORTED`, read generously. A glob, a whole-module
    /// import and an import that lists the name count, and so does what their
    /// module re-exports the same way.
    fn sees(&self, module: &Module<'a>, name: &str) -> bool {
        let mut seen = HashSet::new();
        let mut pending = vec![(module, false)];
        while let Some((module, public_only)) = pending.pop() {
            let listed = module.naming.get(name);
            for (place, import) in module.imports.iter().enumerate() {
                let brings = import.glob
                    || import.whole
                    || listed.is_some_and(|places| places.contains(&place));
                if !brings || (public_only && !import.public) {
                    continue;
                }
                let target = import.target.as_deref();
                let Some((target, next)) = target.and_then(|path| self.modules.get_key_value(path))
                else {
                    return true;
                };
                let own = next.functions.get(name).into_iter().flatten();
                if own.into_iter().any(|callable| callable.public) {
                    return true;
                }
                if seen.insert(*target) {
                    pending.push((next, true));
                }
            }
        }
        false
    }

    /// The first public function `name` the compiler loads for the program
    /// that starts at `path`. A module that others import is part of programs
    /// not known here; each of them loads what the module imports, so there
    /// the answer is a function that no other module declares.
    fn first_loaded(
        &self,
        path: &'a str,
        module: &Module<'a>,
        name: &str,
    ) -> Option<&'a Callable<'a>> {
        let program = self.program(path, module)?;
        if self.imported.contains(path) {
            let sole = (*self.exported.get(name)?)?;
            let certain = program.loaded.contains(sole) && !program.order.contains(&None);
            return certain.then(|| self.declared(sole, name))??;
        }
        for loaded in &program.order {
            // A module outside the index may be the one that declares it.
            if let Some(declared) = self.declared((*loaded)?, name)? {
                return Some(declared);
            }
        }
        None
    }

    fn program<'m>(&'m self, path: &'a str, module: &'m Module<'a>) -> Option<&'m Program<'a>> {
        let program = module.program.get_or_init(|| {
            let mut order = vec![Some(path)];
            let mut loaded = HashSet::from([path]);
            let mut next = 0;
            while let Some(module) = order.get(next).copied() {
                next += 1;
                let imports = module.and_then(|path| self.modules.get(path));
                for import in imports.into_iter().flat_map(|module| &module.imports) {
                    let target = import.target.as_deref();
                    match target.and_then(|path| self.modules.get_key_value(path)) {
                        Some((target, _)) => {
                            if loaded.insert(*target) {
                                if loaded.len() > MAX_LOADED_MODULES {
                                    return None;
                                }
                                order.push(Some(*target));
                            }
                        }
                        None => order.push(None),
                    }
                }
            }
            Some(Program { order, loaded })
        });
        program.as_ref()
    }

    /// Methods are found through their type, not through an import, so every
    /// module the compiler loads counts.
    fn method_of(
        &self,
        path: &'a str,
        module: &Module<'a>,
        type_name: &str,
        name: &str,
    ) -> Option<&'a Callable<'a>> {
        // Most receivers are not a type of the repository.
        let of_type = self.methods.get(name)?.get(type_name)?;
        let mut intrinsic = INTRINSIC_METHODS.iter();
        if intrinsic.any(|(of, names)| *of == type_name && names.contains(&name)) {
            return None;
        }
        // `use gone::{Circle}`: the type is declared outside the index, and a
        // `Circle` found elsewhere is another type.
        if module
            .naming(type_name)
            .any(|import| import.target.is_none())
        {
            return None;
        }
        let loaded = &self.program(path, module)?.loaded;
        only(
            of_type
                .iter()
                .filter(|method| loaded.contains(method.module))
                .map(|method| method.callable),
        )
    }
}

/// The one distinct candidate, if there is exactly one.
fn only<'a>(candidates: impl IntoIterator<Item = &'a Callable<'a>>) -> Option<&'a Callable<'a>> {
    let mut candidates = candidates.into_iter();
    let first = candidates.next()?;
    candidates
        .all(|other| other.iri == first.iri)
        .then_some(first)
}

#[derive(Debug, PartialEq, Eq)]
enum Callee<'a> {
    Function(&'a str),
    /// `prefix::name`, where the prefix is a type or a module.
    Path(&'a str, &'a str),
    /// `receiver.name`
    Method(&'a str, &'a str),
}

impl<'a> Callee<'a> {
    /// Reads the source text of the expression before the parenthesis.
    fn parse(expr: &'a str) -> Option<Self> {
        let expr = strip_turbofish(unwrap_parentheses(expr.trim()));
        let start = expr.rfind(|c: char| !is_word(c)).map_or(0, |at| {
            at + expr[at..].chars().next().map_or(0, char::len_utf8)
        });
        let (before, name) = expr.split_at(start);
        if name.is_empty() {
            return None;
        }
        let before = before.trim_end();
        if before.is_empty() {
            Some(Self::Function(name))
        } else if let Some(prefix) = before.strip_suffix("::") {
            Some(Self::Path(strip_turbofish(prefix), name))
        } else {
            let receiver = before.strip_suffix('.')?;
            Some(Self::Method(dereferenced(receiver.trim_end()), name))
        }
    }
}

/// `(f)()` calls `f`. `(s.f)()` calls what the field `f` holds and not a
/// method, so it stays as written and names nothing.
fn unwrap_parentheses(expr: &str) -> &str {
    let mut inner = expr;
    while let Some(next) = inner
        .strip_prefix('(')
        .and_then(|rest| rest.strip_suffix(')'))
    {
        inner = next.trim();
    }
    match inner.contains(['.', '(', ')']) {
        true => expr,
        false => inner,
    }
}

/// `(*c).f()` and `(c).f()` call a method of the variable `c`. `(&c).f()`
/// does not: there the compiler looks for a function `f`.
fn dereferenced(receiver: &str) -> &str {
    let mut inner = receiver;
    loop {
        let unwrapped = inner
            .strip_prefix('(')
            .and_then(|rest| rest.strip_suffix(')'));
        match unwrapped.or_else(|| inner.strip_prefix('*')) {
            Some(next) => inner = next.trim(),
            None => break,
        }
    }
    match !inner.is_empty() && inner.chars().all(is_word) {
        true => inner,
        false => receiver,
    }
}

fn is_word(c: char) -> bool {
    c.is_ascii_alphanumeric() || matches!(c, '_' | 'ε' | '∂' | '∇' | '∞')
}

/// `f::<T>` is `f`.
fn strip_turbofish(expr: &str) -> &str {
    if !expr.ends_with('>') {
        return expr;
    }
    let mut depth = 0usize;
    for (at, c) in expr.char_indices().rev() {
        match c {
            // The arrow of `f::<fn(i64) -> i64>` closes nothing.
            '>' if !expr[..at].ends_with('-') => depth += 1,
            '>' => {}
            '<' => {
                depth = depth.saturating_sub(1);
                if depth == 0 {
                    return expr[..at].trim_end().trim_end_matches("::").trim_end();
                }
            }
            _ => {}
        }
    }
    expr
}

#[cfg(test)]
mod tests {
    use super::*;

    fn files(paths: &[&str]) -> BTreeSet<String> {
        paths.iter().map(ToString::to_string).collect()
    }

    fn resolved(paths: &[&str], owner: &str, specifier: &str) -> Option<(String, Option<String>)> {
        resolve_import(&files(paths), owner, specifier).map(|target| (target.path, target.item))
    }

    #[test]
    fn import_statements_parse_into_path_and_names() {
        let listed =
            |names: &[&str]| ImportedNames::Listed(names.iter().map(ToString::to_string).collect());
        for (raw, specifier, names, public) in [
            ("use math", "math", ImportedNames::Path, false),
            ("import a::b", "a::b", ImportedNames::Path, false),
            ("pub use a::b::*", "a::b", ImportedNames::All, true),
            ("pub(crate) use a", "a", ImportedNames::Path, true),
            ("use a::{b, c,}", "a", listed(&["b", "c"]), false),
            ("use/* why */a::{b}", "a", listed(&["b"]), false),
            (
                "use a::b::{\n    c, // why c\n    /* not /* d */ */\n    e\n}",
                "a::b",
                listed(&["c", "e"]),
                false,
            ),
            (
                "import \"../a.sio\"",
                "../a.sio",
                ImportedNames::Path,
                false,
            ),
        ] {
            assert_eq!(
                Import::parse(raw),
                Some(Import {
                    specifier: specifier.to_string(),
                    names,
                    public,
                }),
                "{raw}"
            );
        }
        assert_eq!(Import::parse("used::a"), None);
    }

    #[test]
    fn modules_resolve_in_the_compiler_order() {
        // The importer's directory, then each ancestor, then the roots.
        let paths = [
            "stdlib/stats/lib.sio",
            "stdlib/stats/mean.sio",
            "stdlib/mean.sio",
            "self-hosted/mean.sio",
            "mean.sio",
        ];
        let at = |owner| resolved(&paths, owner, "mean").map(|(path, _)| path);
        assert_eq!(
            at("stdlib/stats/lib.sio").as_deref(),
            Some("stdlib/stats/mean.sio")
        );
        assert_eq!(at("stdlib/ode/lib.sio").as_deref(), Some("stdlib/mean.sio"));
        assert_eq!(at("tests/a.sio").as_deref(), Some("mean.sio"));
        assert_eq!(
            resolved(&paths[..4], "tests/a.sio", "mean"),
            Some(("stdlib/mean.sio".to_string(), None))
        );
    }

    #[test]
    fn a_file_beats_a_directory_and_mod_beats_lib() {
        let all = ["stdlib/cmp.sio", "stdlib/cmp/mod.sio", "stdlib/cmp/lib.sio"];
        for (skip, expected) in all.iter().enumerate() {
            assert_eq!(
                resolved(&all[skip..], "main.sio", "cmp"),
                Some((expected.to_string(), None))
            );
        }
        // lib.sio is a root only under stdlib, and mod.sio is not looked up in
        // the directories above the importer.
        assert_eq!(
            resolved(&["self-hosted/cmp/lib.sio"], "main.sio", "cmp"),
            None
        );
        assert_eq!(resolved(&["a/cmp/mod.sio"], "a/b/main.sio", "cmp"), None);
        assert_eq!(
            resolved(&["a/cmp/mod.sio"], "a/main.sio", "cmp"),
            Some(("a/cmp/mod.sio".to_string(), None))
        );
    }

    #[test]
    fn the_last_segment_is_an_item_only_when_no_module_has_that_name() {
        assert_eq!(
            resolved(
                &["stdlib/math/pure.sio", "stdlib/math/pure/ln.sio"],
                "a.sio",
                "math::pure::ln"
            ),
            Some(("stdlib/math/pure/ln.sio".to_string(), None))
        );
        assert_eq!(
            resolved(&["stdlib/math/pure.sio"], "a.sio", "math::pure::ln"),
            Some(("stdlib/math/pure.sio".to_string(), Some("ln".to_string())))
        );
        assert_eq!(
            resolved(&["stdlib/math.sio"], "a.sio", "math::pure::ln"),
            None
        );
    }

    #[test]
    fn super_packages_and_string_paths_resolve() {
        assert_eq!(
            resolved(&["a/x.sio"], "a/b/main.sio", "super::x"),
            Some(("a/x.sio".to_string(), None))
        );
        assert_eq!(
            resolved(
                &["packages/epistemic-core/src/lib.sio"],
                "main.sio",
                "epistemic_core"
            ),
            Some(("packages/epistemic-core/src/lib.sio".to_string(), None))
        );
        assert_eq!(
            resolved(&["g/a.sio"], "g/demos/main.sio", "../a.sio"),
            Some(("g/a.sio".to_string(), None))
        );
        assert_eq!(resolved(&["a.sio"], "main.sio", "../a.sio"), None);
        assert_eq!(resolved(&["stdlib/io.sio"], "main.sio", "std::io"), None);
    }

    #[test]
    fn callees_split_into_scope_and_name() {
        for (expr, expected) in [
            ("f", Callee::Function("f")),
            ("f::<Vec<i64>>", Callee::Function("f")),
            ("∂x", Callee::Function("∂x")),
            ("a::b::f", Callee::Path("a::b", "f")),
            ("V::<T>::new", Callee::Path("V", "new")),
            ("self.f", Callee::Method("self", "f")),
            ("a.b(1)\n    .f", Callee::Method("a.b(1)", "f")),
            ("x.f::<T, U>", Callee::Method("x", "f")),
            ("apply::<fn(f64) -> f64>", Callee::Function("apply")),
            ("V::<fn() -> T>::new", Callee::Path("V", "new")),
            ("(f)", Callee::Function("f")),
            ("(*c).f", Callee::Method("c", "f")),
            ("(&!c).f", Callee::Method("(&!c)", "f")),
            ("(&c).f", Callee::Method("(&c)", "f")),
            ("((c)).f", Callee::Method("c", "f")),
            ("(a + b).f", Callee::Method("(a + b)", "f")),
            ("(( a::f ))", Callee::Path("a", "f")),
        ] {
            assert_eq!(Callee::parse(expr), Some(expected), "{expr}");
        }
        assert_eq!(Callee::parse("(|x| x)"), None);
        assert_eq!(
            Callee::parse("(s.f)"),
            None,
            "a field that holds a function"
        );
        assert_eq!(Callee::parse("(f)(x)"), None);
        assert_eq!(Callee::parse("a.b()"), None);
    }

    /// Builds the scopes of a small program. Each callable is `Type::name` for
    /// a method, starts with `pub ` if it is public and ends with ` -> Type`
    /// if it says what it returns. `var name -> Type` is a module-level
    /// variable.
    fn with_program<R>(
        program: &[(&str, &[&str], &[&str])],
        check: impl FnOnce(&CallScopes<'_>) -> R,
    ) -> R {
        let paths = program.iter().map(|(path, _, _)| path.to_string());
        let files: BTreeSet<String> = paths.collect();
        let iris: Vec<Vec<String>> = program
            .iter()
            .map(|(path, names, _)| {
                names
                    .iter()
                    .map(|name| format!("{path}#{}", signature(name).0))
                    .collect()
            })
            .collect();
        let callables: Vec<Vec<Callable<'_>>> = program
            .iter()
            .zip(&iris)
            .map(|((_, names, _), iris)| {
                names
                    .iter()
                    .zip(iris)
                    .map(|(declared, iri)| {
                        let (qual_name, returns) = signature(declared);
                        Callable {
                            iri,
                            name: qual_name.rsplit("::").next().unwrap(),
                            qual_name,
                            kind: if declared.starts_with("var ") {
                                SymbolKind::Variable
                            } else if qual_name.contains("::") {
                                SymbolKind::Method
                            } else {
                                SymbolKind::Function
                            },
                            public: declared.starts_with("pub "),
                            stated_type: returns,
                        }
                    })
                    .collect()
            })
            .collect();
        check(&CallScopes::new(
            &files,
            program
                .iter()
                .zip(&callables)
                .map(|((path, _, imports), callables)| {
                    (*path, callables.as_slice(), imports.to_vec())
                }),
        ))
    }

    fn signature(declared: &str) -> (&str, Option<&str>) {
        let declared = declared.trim_start_matches("pub ");
        let declared = declared.trim_start_matches("var ");
        match declared.split_once(" -> ") {
            Some((name, returns)) => (name, Some(returns)),
            None => (declared, None),
        }
    }

    const FREE: &Receiver = &Receiver::None;

    #[test]
    fn a_function_name_is_looked_up_scope_by_scope() {
        with_program(
            &[
                ("a.sio", &["pub f", "pub g", "pub h", "hidden"], &[]),
                ("b.sio", &["pub f", "pub g", "pub h"], &[]),
                (
                    "main.sio",
                    &["f"],
                    &["use a::{g}", "use a::*", "use b::*", "use a::hidden"],
                ),
                ("other.sio", &[], &[]),
                ("c.sio", &["pub only_c", "pub h"], &[]),
                ("plain.sio", &[], &["use c", "use a", "use b::*"]),
            ],
            |scopes| {
                let call = |name| scopes.resolve("main.sio", Some("f"), name, FREE);
                assert_eq!(call("f"), Some("main.sio#f"), "own declaration first");
                assert_eq!(call("g"), Some("a.sio#g"), "a named import beats a glob");
                assert_eq!(call("h"), Some("a.sio#h"), "the first glob wins");
                let plain = |name| scopes.resolve("plain.sio", None, name, FREE);
                assert_eq!(plain("h"), Some("b.sio#h"), "a glob beats `use a`");
                assert_eq!(plain("only_c"), Some("c.sio#only_c"));
                assert_eq!(plain("f"), Some("b.sio#f"));
                assert_eq!(call("hidden"), None, "private to a.sio");
                assert_eq!(call("println"), None, "a builtin has no declaration");
                assert_eq!(
                    scopes.resolve("other.sio", None, "g", FREE),
                    None,
                    "nothing is imported"
                );
                let variable = Receiver::Untyped;
                assert_eq!(
                    scopes.resolve("main.sio", Some("f"), "g", &variable),
                    None,
                    "a variable called g hides the function"
                );
            },
        );
    }

    #[test]
    fn only_public_imports_are_followed() {
        with_program(
            &[
                ("leaf.sio", &["pub f", "pub g"], &[]),
                ("facade.sio", &[], &["pub use leaf::{f}", "use leaf::{g}"]),
                (
                    "loop_a.sio",
                    &[],
                    &["pub use loop_b::*", "pub use facade::*"],
                ),
                ("loop_b.sio", &[], &["pub use loop_a::*"]),
                ("main.sio", &[], &["use loop_b"]),
            ],
            |scopes| {
                let call = |name| scopes.resolve("main.sio", None, name, FREE);
                assert_eq!(call("f"), Some("leaf.sio#f"));
                assert_eq!(call("g"), None);
                assert_eq!(call("loop_b::f"), Some("leaf.sio#f"));
            },
        );
    }

    #[test]
    fn a_module_outside_the_index_leaves_the_call_open() {
        with_program(
            &[
                ("a.sio", &["pub f", "pub g", "pub h"], &[]),
                ("b.sio", &["pub k"], &[]),
                ("open.sio", &[], &["pub use lost::*", "pub use a::*"]),
                ("after.sio", &[], &["use gone::inner", "use b", "use a::*"]),
                ("late.sio", &[], &["use open::*"]),
                // `gone` and `lost` are not indexed.
                ("facade.sio", &[], &["pub use gone::{h}", "pub use a::*"]),
                ("plain.sio", &[], &["pub use lost", "pub use b"]),
                ("via.sio", &[], &["use plain::{k}"]),
                (
                    "main.sio",
                    &[],
                    &[
                        "use gone::{f}",
                        "use a::*",
                        "use lost::*",
                        "use facade::{h}",
                        "use b",
                        "use gone::inner",
                    ],
                ),
            ],
            |scopes| {
                let call = |name| scopes.resolve("main.sio", None, name, FREE);
                assert_eq!(call("f"), None, "f is the one in `gone`, not the glob's");
                assert_eq!(call("g"), Some("a.sio#g"), "`a` comes before `lost`");
                assert_eq!(call("k"), None, "`lost` comes before `b` and may declare k");
                assert_eq!(
                    scopes.resolve("late.sio", None, "g", FREE),
                    None,
                    "`open` may hand on the g of `lost`"
                );
                assert_eq!(call("h"), None, "the facade hands on the h of `gone`");
                assert_eq!(
                    scopes.resolve("via.sio", None, "k", FREE),
                    None,
                    "`plain` may hand on the k of `lost`"
                );
                assert_eq!(call("b::k"), Some("b.sio#k"));
                assert_eq!(call("inner::k"), None);
                let after = |name| scopes.resolve("after.sio", None, name, FREE);
                assert_eq!(
                    after("g"),
                    Some("a.sio#g"),
                    "a glob beats `use gone::inner`"
                );
                assert_eq!(after("k"), None, "`inner` may be a module that declares k");
            },
        );
    }

    // The programs of the next six tests were run through `souc run`; the
    // comments give what each printed.

    #[test]
    fn a_glob_decides_only_for_a_module_that_declares_the_name() {
        with_program(
            &[
                ("a.sio", &["pub f"], &[]),
                ("b.sio", &["pub f", "pub g"], &[]),
                ("c.sio", &["pub g"], &[]),
                ("hands_on_b.sio", &[], &["pub use b::*"]),
                ("hands_on_c.sio", &[], &["pub use c::*"]),
                // `f()` printed a's and `g()` b's; with the first two lines
                // swapped, `g()` printed c's.
                (
                    "main.sio",
                    &[],
                    &["use hands_on_b::*", "use hands_on_c::*", "use a::*"],
                ),
                (
                    "swapped.sio",
                    &[],
                    &["use hands_on_c::*", "use hands_on_b::*", "use a::*"],
                ),
                // `f()` printed 1 and `g()` 10: p's, though q's `f` is listed.
                ("p.sio", &["pub f", "pub g"], &[]),
                ("q.sio", &["pub f", "pub g"], &[]),
                ("facade.sio", &[], &["pub use p::*", "pub use q::{f}"]),
                ("through_glob.sio", &[], &["use facade::*"]),
                // Printed 2 and 10.
                ("by_name.sio", &[], &["use facade::{f, g}"]),
                // `f()` printed 3: r's, though s declares one and r is
                // imported for another name only.
                ("r.sio", &["pub f", "pub only_r"], &[]),
                ("s.sio", &["pub f"], &["pub use r::*"]),
                ("hands_on_s.sio", &[], &["pub use s::*"]),
                (
                    "own_hidden.sio",
                    &[],
                    &["use r::{only_r}", "use hands_on_s::*"],
                ),
            ],
            |scopes| {
                let call = |path, name| scopes.resolve(path, None, name, FREE);
                assert_eq!(call("main.sio", "f"), Some("a.sio#f"));
                assert_eq!(call("main.sio", "g"), Some("b.sio#g"), "loaded first");
                assert_eq!(call("swapped.sio", "g"), Some("c.sio#g"), "loaded first");
                assert_eq!(call("through_glob.sio", "f"), Some("p.sio#f"));
                assert_eq!(call("through_glob.sio", "g"), Some("p.sio#g"));
                assert_eq!(call("by_name.sio", "f"), Some("q.sio#f"));
                assert_eq!(call("by_name.sio", "g"), Some("p.sio#g"));
                assert_eq!(call("own_hidden.sio", "f"), Some("r.sio#f"));
            },
        );
    }

    #[test]
    fn an_import_by_name_follows_only_what_the_compiler_follows() {
        with_program(
            &[
                ("a.sio", &["pub f"], &[]),
                ("b.sio", &["pub f"], &[]),
                ("mid.sio", &[], &["pub use b::*"]),
                ("top.sio", &[], &["pub use mid::*"]),
                // Printed 1: a glob of a glob is not followed.
                ("two_globs.sio", &[], &["use a::*", "use top::{f}"]),
                // Printed 2.
                ("one_glob.sio", &[], &["use a::*", "use mid::{f}"]),
                // Printed 1: `pub use b` hands nothing on by name.
                ("whole.sio", &[], &["pub use b"]),
                ("through_whole.sio", &[], &["use a::*", "use whole::{f}"]),
            ],
            |scopes| {
                let call = |path| scopes.resolve(path, None, "f", FREE);
                assert_eq!(call("two_globs.sio"), Some("a.sio#f"));
                assert_eq!(call("one_glob.sio"), Some("b.sio#f"));
                assert_eq!(call("through_whole.sio"), Some("a.sio#f"));
            },
        );
    }

    #[test]
    fn a_whole_module_import_does_not_choose_a_function() {
        with_program(
            &[
                ("a.sio", &["pub f", "pub g"], &[]),
                ("b.sio", &["pub f", "pub from_b"], &["pub use a::*"]),
                // `f()` printed 1: a is loaded first, for `g`.
                ("main.sio", &[], &["use a::{g}", "use b"]),
                // Refused by the compiler: c's `f` is loaded first, and
                // neither glob names c.
                ("c.sio", &["pub f"], &[]),
                ("refused.sio", &[], &["use c", "use a::*", "use b::*"]),
                ("accepted.sio", &[], &["use b::*", "use a::*"]),
            ],
            |scopes| {
                let call = |path, name| scopes.resolve(path, None, name, FREE);
                assert_eq!(call("main.sio", "f"), Some("a.sio#f"));
                assert_eq!(call("main.sio", "b::from_b"), Some("b.sio#from_b"));
                assert_eq!(call("b.sio", "f"), Some("b.sio#f"), "its own");
                assert_eq!(call("refused.sio", "f"), None);
                assert_eq!(call("accepted.sio", "f"), Some("b.sio#f"), "loaded first");
            },
        );
    }

    #[test]
    fn only_where_a_program_starts_is_the_first_function_loaded_known() {
        with_program(
            &[
                ("a.sio", &["pub f"], &[]),
                ("b.sio", &["pub f", "pub only_b"], &[]),
                // `call_m()` printed 2 both times: main loads b before m.
                ("m.sio", &["pub call_m"], &["use a::*", "use b::*"]),
                ("m2.sio", &["pub call_m2"], &["use a", "use b"]),
                (
                    "main.sio",
                    &[],
                    &["use b::{only_b}", "use m::{call_m}", "use m2::{call_m2}"],
                ),
                // `f()` printed 1 in both, and `x()` 102.
                ("c.sio", &["pub x"], &["use b::*"]),
                ("globs.sio", &[], &["use c::{x}", "use a::*", "use b::*"]),
                ("wholes.sio", &[], &["use c::{x}", "use a", "use b"]),
            ],
            |scopes| {
                let call = |path| scopes.resolve(path, None, "f", FREE);
                assert_eq!(call("m.sio"), None, "a's in a program that starts at m");
                assert_eq!(call("m2.sio"), None);
                assert_eq!(call("globs.sio"), Some("a.sio#f"));
                assert_eq!(call("wholes.sio"), Some("a.sio#f"));
                assert_eq!(call("c.sio"), Some("b.sio#f"), "its one glob");
            },
        );
    }

    #[test]
    fn a_module_others_import_reaches_what_only_one_module_declares() {
        with_program(
            &[
                ("d.sio", &["pub only_d", "pub twice"], &[]),
                ("e.sio", &["pub twice"], &[]),
                ("facade.sio", &[], &["pub use d::*"]),
                ("lib.sio", &["pub go"], &["use facade::*"]),
                ("open.sio", &["pub go_open"], &["use facade::*", "use lost"]),
                ("blind.sio", &["pub go_blind"], &["use facade::{twice}"]),
                (
                    "main.sio",
                    &[],
                    &[
                        "use lib::{go}",
                        "use open::{go_open}",
                        "use blind::{go_blind}",
                    ],
                ),
            ],
            |scopes| {
                let call = |path, name| scopes.resolve(path, None, name, FREE);
                assert_eq!(call("lib.sio", "only_d"), Some("d.sio#only_d"));
                assert_eq!(call("lib.sio", "twice"), None, "e's, if e is loaded first");
                assert_eq!(call("open.sio", "only_d"), None, "`lost` may declare one");
                assert_eq!(call("blind.sio", "only_d"), None, "no import brings it in");
                assert_eq!(call("blind.sio", "twice"), Some("d.sio#twice"), "named");
            },
        );
    }

    // The compiler's own `tests/run-pass/string_search_*.sio`.
    #[test]
    fn a_string_search_reaches_a_function_only_when_it_is_imported() {
        with_program(
            &[
                ("lib.sio", &["pub str_index_of", "pub str_new"], &[]),
                ("export.sio", &[], &["pub use lib::{str_index_of}"]),
                ("private.sio", &["str_index_of", "pub probe"], &[]),
                ("whole.sio", &[], &["use lib"]),
                ("reexport.sio", &[], &["use export::{str_index_of}"]),
                ("unimported.sio", &[], &["use lib::{str_new}"]),
                ("scope.sio", &[], &["use private::*"]),
            ],
            |scopes| {
                let call = |path| scopes.resolve(path, None, "str_index_of", FREE);
                assert_eq!(call("whole.sio"), Some("lib.sio#str_index_of"));
                assert_eq!(call("reexport.sio"), Some("lib.sio#str_index_of"));
                assert_eq!(call("unimported.sio"), None, "the prelude's search");
                assert_eq!(call("scope.sio"), None, "the prelude's search");
            },
        );
    }

    #[test]
    fn a_qualified_call_goes_through_the_import_it_names() {
        with_program(
            &[
                ("a.sio", &["pub f", "pub g"], &[]),
                ("b.sio", &["pub f"], &[]),
                ("dir/sub/m.sio", &["pub f"], &[]),
                ("facade.sio", &[], &["pub use b::{f}"]),
                // `facade::f()` printed 1, `m::f()` and `dir::sub::m::f()` 2,
                // `sub::m::f()` 1.
                (
                    "main.sio",
                    &[],
                    &["use a::{g}", "use facade", "use dir::sub::m"],
                ),
                // `facade::f()` printed 9 here: z's, which lib never imports.
                ("z.sio", &["pub f", "pub only_z"], &[]),
                ("lib.sio", &["pub call_lib"], &["use facade"]),
                (
                    "other.sio",
                    &[],
                    &["use z::{only_z}", "use lib::{call_lib}"],
                ),
            ],
            |scopes| {
                let call = |path, name| scopes.resolve(path, None, name, FREE);
                assert_eq!(call("main.sio", "facade::f"), Some("a.sio#f"));
                assert_eq!(call("main.sio", "m::f"), Some("dir/sub/m.sio#f"));
                assert_eq!(call("main.sio", "dir::sub::m::f"), Some("dir/sub/m.sio#f"));
                assert_eq!(
                    call("main.sio", "sub::m::f"),
                    None,
                    "no import is called that"
                );
                assert_eq!(call("main.sio", "a::g"), Some("a.sio#g"));
                assert_eq!(call("lib.sio", "facade::f"), None, "the program decides");
            },
        );
    }

    #[test]
    fn a_call_the_lowering_answers_itself_has_no_edge() {
        with_program(
            &[
                // Printed `he`, 0 and nan: none of the three functions ran.
                // `lib::meet(..)` printed nan too, and `T::meet(..)` 333.
                (
                    "lib.sio",
                    &[
                        "pub str_slice",
                        "pub covariance_of",
                        "pub en_of",
                        "pub meet",
                    ],
                    &[],
                ),
                (
                    "main.sio",
                    &["meet", "T::meet"],
                    &["use lib::{str_slice, covariance_of, en_of}", "use lib"],
                ),
            ],
            |scopes| {
                let call = |name| scopes.resolve("main.sio", None, name, FREE);
                for name in ["str_slice", "covariance_of", "en_of", "meet", "lib::meet"] {
                    assert_eq!(call(name), None, "{name}");
                }
                assert_eq!(call("T::meet"), Some("main.sio#T::meet"), "a method runs");
            },
        );
    }

    #[test]
    fn a_builtin_name_reaches_a_function_only_through_its_own_module() {
        with_program(
            &[
                ("pure.sio", &["pub sqrt", "pub exp", "pub cbrt", "log"], &[]),
                ("other.sio", &["pub exp"], &[]),
                ("facade.sio", &[], &["pub use pure::*"]),
                ("direct.sio", &[], &["use pure::*", "use other::{exp}"]),
                ("named.sio", &[], &["use pure::sqrt"]),
                ("indirect.sio", &[], &["use facade::*"]),
                ("whole.sio", &[], &["use pure"]),
            ],
            |scopes| {
                let call = |path, name| scopes.resolve(path, None, name, FREE);
                // The compiler refuses both with E266.
                assert_eq!(call("whole.sio", "pure::sqrt"), None);
                assert_eq!(call("indirect.sio", "facade::sqrt"), None);
                assert_eq!(call("whole.sio", "pure::cbrt"), Some("pure.sio#cbrt"));
                assert_eq!(call("pure.sio", "log"), Some("pure.sio#log"));
                assert_eq!(call("direct.sio", "sqrt"), Some("pure.sio#sqrt"));
                assert_eq!(call("direct.sio", "exp"), Some("other.sio#exp"));
                assert_eq!(call("direct.sio", "log"), None, "private: the builtin");
                assert_eq!(call("named.sio", "sqrt"), Some("pure.sio#sqrt"));
                assert_eq!(call("indirect.sio", "sqrt"), None, "the builtin");
                assert_eq!(call("indirect.sio", "cbrt"), Some("pure.sio#cbrt"));
                assert_eq!(call("whole.sio", "sqrt"), None, "the builtin");
                assert_eq!(call("whole.sio", "cbrt"), Some("pure.sio#cbrt"));
            },
        );
    }

    #[test]
    fn a_named_import_of_a_builtin_name_settles_the_call() {
        with_program(
            &[
                ("pure.sio", &["pub sqrt"], &[]),
                ("facade.sio", &[], &["pub use pure::{sqrt}"]),
                // `gone` is not indexed.
                ("unknown.sio", &[], &["use gone::{sqrt}", "use pure::*"]),
                ("both.sio", &[], &["use gone::{sqrt}", "use pure::{sqrt}"]),
                ("through.sio", &[], &["use facade::{sqrt}", "use pure::*"]),
            ],
            |scopes| {
                for path in ["unknown.sio", "both.sio", "through.sio"] {
                    assert_eq!(scopes.resolve(path, None, "sqrt", FREE), None, "{path}");
                }
            },
        );
    }

    /// As the compiler does: `souc run` prints the result of `a.sio`'s `f`.
    #[test]
    fn a_path_that_ends_in_no_module_imports_from_the_module_before() {
        with_program(
            &[
                ("a.sio", &["pub f"], &[]),
                ("glob.sio", &[], &["use a::Color::*"]),
                ("named.sio", &[], &["use a::missing::{f}"]),
            ],
            |scopes| {
                for path in ["glob.sio", "named.sio"] {
                    let found = scopes.resolve(path, None, "f", FREE);
                    assert_eq!(found, Some("a.sio#f"), "{path}");
                }
            },
        );
    }

    #[test]
    fn a_constructor_types_its_variable_only_if_it_returns_the_type() {
        with_program(
            &[(
                "main.sio",
                &[
                    "Factory::new -> Product",
                    "Factory::run",
                    "Product::run",
                    "Shape::new -> Shape",
                    "Shape::run",
                    "Own::new -> Self",
                    "Own::run",
                    "Quiet::new",
                    "Quiet::run",
                ],
                &[],
            )],
            |scopes| {
                let run = |made: &str| {
                    let receiver = Receiver::Constructed(made.to_string());
                    scopes.resolve("main.sio", None, "x.run", &receiver)
                };
                assert_eq!(run("Factory"), None, "x is a Product");
                assert_eq!(run("Shape"), Some("main.sio#Shape::run"));
                assert_eq!(run("Own"), Some("main.sio#Own::run"));
                assert_eq!(run("Quiet"), None, "new does not say what it returns");
                assert_eq!(run("Gone"), None, "no such type here");
            },
        );
    }

    #[test]
    fn a_method_the_compiler_answers_itself_has_no_edge() {
        with_program(
            &[(
                "main.sio",
                &[
                    "Seq::get",
                    "Seq::describe",
                    "Knowledge::unwrap",
                    "Knowledge::grade",
                ],
                &[],
            )],
            |scopes| {
                let call = |of: &str, callee| {
                    let receiver = Receiver::Typed(of.to_string());
                    scopes.resolve("main.sio", None, callee, &receiver)
                };
                assert_eq!(call("Seq", "s.get"), None, "the compiler's own sequence");
                assert_eq!(call("Seq", "s.describe"), Some("main.sio#Seq::describe"));
                assert_eq!(call("Knowledge", "k.unwrap"), None);
                assert_eq!(
                    call("Knowledge", "k.grade"),
                    Some("main.sio#Knowledge::grade")
                );
            },
        );
    }

    #[test]
    fn a_type_the_compiler_does_not_dispatch_on_gives_way_to_a_function() {
        with_program(
            &[
                ("lib.sio", &["pub width"], &[]),
                ("main.sio", &["A::tag", "A::width", "A::run"], &[]),
            ],
            |scopes| {
                let call = |callee, of: &str| {
                    let receiver = Receiver::Loose(of.to_string());
                    scopes.resolve("main.sio", Some("A::run"), callee, &receiver)
                };
                assert_eq!(call("o.tag", "A"), Some("main.sio#A::tag"));
                assert_eq!(call("o.tag", "Self"), Some("main.sio#A::tag"));
                assert_eq!(
                    call("o.width", "A"),
                    None,
                    "the program has a function `width`"
                );
            },
        );
    }

    #[test]
    fn a_module_level_variable_is_not_a_type() {
        with_program(
            &[(
                "main.sio",
                &[
                    "A::size",
                    "Counter::get",
                    "Other::get",
                    "var G -> A",
                    "var H",
                    "var Counter -> Other",
                ],
                &[],
            )],
            |scopes| {
                let call = |callee| scopes.resolve("main.sio", None, callee, FREE);
                assert_eq!(call("G.size"), Some("main.sio#A::size"));
                assert_eq!(call("H.size"), None, "no type is written for H");
                assert_eq!(call("Counter.get"), Some("main.sio#Other::get"));
                assert_eq!(call("Counter::get"), Some("main.sio#Counter::get"));
            },
        );
    }

    #[test]
    fn a_type_imported_from_outside_the_index_has_no_methods_here() {
        with_program(
            &[
                ("shapes.sio", &["Circle::area", "Square::area"], &[]),
                ("main.sio", &[], &["use gone::{Circle}", "use shapes::*"]),
            ],
            |scopes| {
                let area = |of: &str| {
                    let receiver = Receiver::Typed(of.to_string());
                    scopes.resolve("main.sio", None, "x.area", &receiver)
                };
                assert_eq!(area("Circle"), None, "the Circle of `gone`");
                assert_eq!(area("Square"), Some("shapes.sio#Square::area"));
            },
        );
    }

    #[test]
    fn a_program_larger_than_the_compiler_loads_has_no_method_edges() {
        let count = MAX_LOADED_MODULES + 40;
        let paths: Vec<String> = (0..count).map(|at| format!("m{at}.sio")).collect();
        let imports: Vec<String> = (1..=count).map(|at| format!("use m{at}")).collect();
        let imports: Vec<[&str; 1]> = imports.iter().map(|import| [import.as_str()]).collect();
        let program: Vec<(&str, &[&str], &[&str])> = (0..count)
            .map(|at| {
                let callables: &[&str] = if at + 1 == count { &["T::size"] } else { &[] };
                let imports: &[&str] = if at + 1 == count { &[] } else { &imports[at] };
                (paths[at].as_str(), callables, imports)
            })
            .collect();
        with_program(&program, |scopes| {
            let size = |from: &str| {
                let receiver = Receiver::Typed("T".to_string());
                scopes.resolve(from, None, "x.size", &receiver)
            };
            let last = format!("m{}.sio#T::size", count - 1);
            assert_eq!(size("m0.sio"), None, "a chain the compiler cannot load");
            assert_eq!(size("m100.sio"), Some(last.as_str()));
        });
    }

    #[test]
    fn methods_are_found_through_their_type() {
        with_program(
            &[
                (
                    "types.sio",
                    &["A::new", "B::new", "A::size", "State::get", "pub make"],
                    &[],
                ),
                ("far.sio", &["Far::size"], &[]),
                ("mid.sio", &[], &["use types::{A}"]),
                (
                    "main.sio",
                    &["C::new", "C::run"],
                    &["use mid::*", "use types::A"],
                ),
            ],
            |scopes| {
                let call = |callee, receiver: &Receiver| {
                    scopes.resolve("main.sio", Some("C::run"), callee, receiver)
                };
                let typed = |name: &str| Receiver::Typed(name.to_string());
                assert_eq!(call("A::new", FREE), Some("types.sio#A::new"));
                assert_eq!(call("B::<T>::new", FREE), Some("types.sio#B::new"));
                assert_eq!(call("Self::new", FREE), Some("main.sio#C::new"));
                assert_eq!(call("self.new", FREE), Some("main.sio#C::new"));
                assert_eq!(call("self.new", &typed("Self")), Some("main.sio#C::new"));
                assert_eq!(
                    call("self.new", &Receiver::Untyped),
                    Some("main.sio#C::new")
                );
                assert_eq!(call("self.size", FREE), None, "C has no such method");
                assert_eq!(call("State.get", FREE), Some("types.sio#State::get"));
                assert_eq!(
                    call("State.get", &Receiver::Untyped),
                    None,
                    "a variable called State"
                );
                assert_eq!(call("x.size", &typed("A")), Some("types.sio#A::size"));
                assert_eq!(call("x.size", &typed("Self")), None);
                assert_eq!(call("x.size", &typed("Far")), None, "far.sio is not loaded");
                for unknown in [FREE, &Receiver::Untyped] {
                    assert_eq!(
                        call("x.size", unknown),
                        None,
                        "the only method called size is still a guess"
                    );
                }
                assert_eq!(call("make().size", FREE), None);
                assert_eq!(
                    call("A::make", FREE),
                    None,
                    "A is a type of `types`, not a module"
                );
            },
        );
    }
}
