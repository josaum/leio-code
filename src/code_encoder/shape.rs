//! Optional structural view. These are syntactic observations, not evidence
//! that a custom Serialize implementation uses a particular representation.
//! Keep all 29 shapes distinct, including tuples vs sequences and bytes vs text.
use crate::model::SourceLanguage;
use crate::parser_support::{parser_source, ts_language, walk_named};
use std::collections::HashMap;
use tree_sitter::{Node, Parser};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
#[repr(u8)]
pub enum Kind {
    Bool,
    I8,
    I16,
    I32,
    I64,
    I128,
    U8,
    U16,
    U32,
    U64,
    U128,
    F32,
    F64,
    Char,
    Str,
    Bytes,
    Option,
    Unit,
    UnitStruct,
    UnitVariant,
    NewtypeStruct,
    NewtypeVariant,
    Seq,
    Tuple,
    TupleStruct,
    TupleVariant,
    Map,
    Struct,
    StructVariant,
}
pub const COUNT: usize = Kind::StructVariant as usize + 1;
pub type Counts = [u16; COUNT];

fn primitive(text: &str) -> Option<Kind> {
    Some(match text {
        "bool" | "boolean" => Kind::Bool,
        "i8" | "int8" => Kind::I8,
        "i16" | "int16" => Kind::I16,
        "i32" | "int32" => Kind::I32,
        "i64" | "int64" => Kind::I64,
        "i128" => Kind::I128,
        "u8" | "uint8" => Kind::U8,
        "u16" | "uint16" => Kind::U16,
        "u32" | "uint32" => Kind::U32,
        "u64" | "uint64" => Kind::U64,
        "u128" => Kind::U128,
        "f32" | "float32" => Kind::F32,
        "f64" | "float64" => Kind::F64,
        "char" => Kind::Char,
        "string" | "str" | "String" => Kind::Str,
        _ => return None,
    })
}

fn constructor(name: &str) -> Option<Kind> {
    if let Some(kind) = primitive(name) {
        return Some(kind);
    }
    Some(match name {
        "Vec" | "VecDeque" | "list" | "List" | "Sequence" | "ArrayList" | "Array" | "HashSet"
        | "BTreeSet" => Kind::Seq,
        "HashMap" | "BTreeMap" | "Map" | "Dictionary" | "Mapping" | "dict" | "Dict" => Kind::Map,
        "Option" | "Optional" => Kind::Option,
        "Tuple" | "tuple" => Kind::Tuple,
        "Bytes" | "bytes" => Kind::Bytes,
        _ => return None,
    })
}

fn serializer_method(name: &str) -> Option<Kind> {
    let method = name.strip_prefix("serialize_")?;
    if let Some(kind) = primitive(method) {
        return Some(kind);
    }
    Some(match method {
        "bytes" => Kind::Bytes,
        "none" | "some" => Kind::Option,
        "unit" => Kind::Unit,
        "unit_struct" => Kind::UnitStruct,
        "unit_variant" => Kind::UnitVariant,
        "newtype_struct" => Kind::NewtypeStruct,
        "newtype_variant" => Kind::NewtypeVariant,
        "seq" => Kind::Seq,
        "tuple" => Kind::Tuple,
        "tuple_struct" => Kind::TupleStruct,
        "tuple_variant" => Kind::TupleVariant,
        "map" => Kind::Map,
        "struct" => Kind::Struct,
        "struct_variant" => Kind::StructVariant,
        _ => return None,
    })
}

fn record(node: Node<'_>, variant: bool) -> Kind {
    let Some(fields) = node.child_by_field_name("body") else {
        return if variant {
            Kind::UnitVariant
        } else {
            Kind::UnitStruct
        };
    };
    if fields.kind() == "ordered_field_declaration_list" {
        let mut c = fields.walk();
        let n = fields.children_by_field_name("type", &mut c).count();
        match (variant, n) {
            (false, 1) => Kind::NewtypeStruct,
            (true, 1) => Kind::NewtypeVariant,
            (false, _) => Kind::TupleStruct,
            (true, _) => Kind::TupleVariant,
        }
    } else if variant {
        Kind::StructVariant
    } else {
        Kind::Struct
    }
}
fn observe(lang: SourceLanguage, node: Node<'_>, src: &str) -> Option<Kind> {
    let text = || src.get(node.byte_range()).unwrap_or("");
    Some(match node.kind() {
        "struct_item" => record(node, false),
        "enum_variant" => record(node, true),
        "unit_type" | "unit_expression" => Kind::Unit,
        "primitive_type" | "predefined_type" | "type_identifier" | "builtin_type" => {
            return constructor(text());
        }
        "field_identifier" if lang == SourceLanguage::Rust => return serializer_method(text()),
        "class_definition"
        | "class_declaration"
        | "struct_type"
        | "record_declaration"
        | "struct_specifier"
        | "interface_declaration"
        | "object_type" => Kind::Struct,
        "map_type" | "dictionary" | "dictionary_comprehension" | "object" => Kind::Map,
        "tuple_expression" | "tuple_type" | "tuple" => Kind::Tuple,
        "array_type" | "array_expression" if lang == SourceLanguage::Rust => Kind::Tuple,
        "slice_type"
        | "array_type"
        | "array"
        | "list"
        | "list_comprehension"
        | "array_creation_expression" => Kind::Seq,
        "true" | "false" | "boolean_literal" | "True" | "False" => Kind::Bool,
        "char_literal" | "character_literal" => Kind::Char,
        "none" | "null" | "nil" | "optional_type" | "nullable_type" => Kind::Option,
        "string_literal" | "string" | "raw_string_literal" => {
            if matches!(lang, SourceLanguage::Rust | SourceLanguage::Python)
                && text().starts_with('b')
            {
                Kind::Bytes
            } else {
                Kind::Str
            }
        }
        _ => return None,
    })
}

#[derive(Default)]
pub struct Projector {
    parsers: HashMap<SourceLanguage, Parser>,
}
impl Projector {
    pub fn counts(&mut self, lang: SourceLanguage, source: &[u8]) -> Counts {
        let source = String::from_utf8_lossy(source);
        self.project(lang, &source, |_, _| Ok(()))
            .unwrap_or([0; COUNT])
    }

    /// Share the tree with the graph walk when the two source ranges agree.
    pub fn project(
        &mut self,
        lang: SourceLanguage,
        source: &str,
        visitor: impl FnOnce(Option<Node<'_>>, &str) -> anyhow::Result<()>,
    ) -> anyhow::Result<Counts> {
        let mut counts = [0u16; COUNT];
        let Some(grammar) = ts_language(lang) else {
            visitor(None, source)?;
            return Ok(counts);
        };
        let parser = self.parsers.entry(lang).or_default();
        parser.set_language(&grammar)?;
        let src = parser_source(lang, source);
        let tree = parser
            .parse(src.as_bytes(), None)
            .ok_or_else(|| anyhow::anyhow!("missing code tree"))?;
        visitor(Some(tree.root_node()), &src)?;
        walk_named(tree.root_node(), (), |node, ()| {
            if !node.is_missing()
                && !node.is_error()
                && let Some(k) = observe(lang, node, &src)
            {
                counts[k as usize] = counts[k as usize].saturating_add(1);
            }
        });
        Ok(counts)
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn record_forms_and_bytes_do_not_collapse_to_json_objects_or_strings() {
        let row = Projector::default().counts(
            SourceLanguage::Rust,
            br#"
            struct One(u32);
            struct Two(u32, u8);
            struct Three;
            struct Four { a: Option<Vec<u8>>, b: std::collections::BTreeMap<String, i32> }
            enum Item { A, B(i8), C(i16, i64), D { x: i128 } }
            fn show<S>(s:S) { s.serialize_bytes(b"test"); s.serialize_str("text"); }
        "#,
        );
        for k in [
            Kind::UnitStruct,
            Kind::NewtypeStruct,
            Kind::TupleStruct,
            Kind::Struct,
            Kind::UnitVariant,
            Kind::NewtypeVariant,
            Kind::TupleVariant,
            Kind::StructVariant,
            Kind::Option,
            Kind::Seq,
            Kind::Map,
            Kind::Bytes,
            Kind::Str,
            Kind::I128,
        ] {
            assert!(row[k as usize] > 0, "missing {k:?} from {row:?}");
        }
        assert_eq!(COUNT, 29);
    }
    #[test]
    fn python_collection_shapes_remain_distinct() {
        let mut p = Projector::default();
        let v = p.counts(
            SourceLanguage::Python,
            b"item = {'a': [1, (2, 3)], 'b': None}\n",
        );
        for k in [Kind::Seq, Kind::Tuple, Kind::Map, Kind::Option] {
            assert!(v[k as usize] > 0, "{k:?}");
        }
        assert_eq!(p.counts(SourceLanguage::Sql, b"select true"), [0; COUNT]);
    }
}
