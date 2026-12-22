/**
 * @file Sounio grammar for tree-sitter
 * @license MIT
 *
 * Derived from the default Sounio engine (Madaros): `self-hosted/lexer/*.sio`
 * and `self-hosted/parser/*.sio` in Sounio-lang/sounio. Where the language
 * documentation and that parser disagree, the parser wins.
 *
 * Three properties of Sounio shape this file:
 *
 * 1. Statements need no separator, not even a newline, yet a newline decides
 *    whether `(`, `[`, `*`, `&` continue the previous expression. The external
 *    scanner owns those four tokens and the end of a block-like statement.
 * 2. Almost every keyword is also a legal field, parameter, function or path
 *    segment name. Keyword extraction handles that: a keyword is only a
 *    keyword where the grammar can use one, and an `identifier` elsewhere.
 * 3. Node names follow tree-sitter-rust wherever the construct means the same
 *    thing, so tools that already walk Rust trees need few special cases.
 */

/// <reference types="tree-sitter-cli/dsl" />
// @ts-check

// Binding powers, copied from `infix_prec` in self-hosted/parser/exprs.sio.
// Ranges bind tighter than shifts and comparisons, unlike Rust.
const PREC = {
  or: 2,
  and: 3,
  equality: 4,
  relational: 5,
  bitor: 6,
  bitxor: 7,
  bitand: 8,
  shift: 9,
  range: 10,
  additive: 11,
  multiplicative: 12,
  unary: 13,
  cast: 13,
  postfix: 14,
  type_suffix: 15,
};

// These never head a derived unit, so `x as f64 / 100.0` keeps its division.
const PRIMITIVE_TYPES = [
  'i8', 'i16', 'i32', 'i64', 'i128',
  'u8', 'u16', 'u32', 'u64', 'u128',
  'isize', 'usize',
  'f32', 'f64', 'f128', 'f256',
  'bool', 'char', 'str', 'string',
];

const POLICY_KINDS = [
  'policy',
  'acquisition_policy',
  'recourse_policy',
  'transition_policy',
  'monitoring_policy',
  'alternative_policy',
  'decision_policy',
  'deferral_policy',
];

const DIGITS = /[0-9](_?[0-9])*/;
const EXPONENT = /[eE][+-]?[0-9](_?[0-9])*/;
const INT_SUFFIX = choice('u8', 'u16', 'u32', 'u64', 'i8', 'i16', 'i32', 'i64');
const FLOAT_SUFFIX = choice('f32', 'f64', 'f128', 'f256');

const FLOAT = choice(
  seq(DIGITS, '.', DIGITS, optional(EXPONENT), optional(choice(FLOAT_SUFFIX, INT_SUFFIX))),
  seq(DIGITS, EXPONENT, optional(choice(FLOAT_SUFFIX, INT_SUFFIX))),
  seq(DIGITS, FLOAT_SUFFIX),
  seq(
    /0[xX][0-9a-fA-F_]+/,
    optional(/\.[0-9a-fA-F_]+/),
    /[pP][+-]?[0-9]+/,
    optional(FLOAT_SUFFIX),
  ),
);

/** @param {RuleOrLiteral} separator @param {RuleOrLiteral} rule */
const sepBy1 = (separator, rule) => seq(rule, repeat(seq(separator, rule)));

/** @param {RuleOrLiteral} separator @param {RuleOrLiteral} rule */
const sepBy = (separator, rule) => optional(sepBy1(separator, rule));

/** Comma separated, trailing comma allowed. @param {RuleOrLiteral} rule */
const list = rule => optional(seq(sepBy1(',', rule), optional(',')));

/** The comma is optional between entries. @param {RuleOrLiteral} rule */
const looseList = rule => repeat(seq(rule, optional(',')));

/**
 * A name in a position where the compiler takes any word, keyword or not:
 * declared names, fields, and path segments after `::`.
 * @param {GrammarSymbols<string>} $
 */
const anyName = $ => reserved('none', $.identifier);

/**
 * The right side of an infix operator. A newline after a block-like one closes
 * it, so in `10 + if a { 1 } else { 2 }` a `* 3` on the next line multiplies the
 * sum.
 * @param {GrammarSymbols<string>} $ @param {string} name
 */
const rightOperand = ($, name) => choice(
  field(name, $._operand),
  seq(field(name, $._block_like_expression), $._block_break),
);

/** @param {GrammarSymbols<string>} $ */
const anyTypeName = $ => alias(anyName($), $.type_identifier);

/** @param {GrammarSymbols<string>} $ */
const anyFieldName = $ => alias(anyName($), $.field_identifier);

module.exports = grammar({
  name: 'sounio',

  word: $ => $.identifier,

  extras: $ => [/[ \t\r\n]/, $.line_comment, $.block_comment],

  // Words the compiler refuses as a variable. Every other keyword is a plain
  // name wherever the grammar has no use for it as a keyword.
  reserved: {
    global: _ => [
      'fn', 'if', 'in', 'as', 'use', 'let', 'mut', 'pub', 'for', 'with', 'else',
      'type', 'impl', 'loop', 'true', 'false', 'enum', 'struct', 'const',
      'trait', 'match', 'while', 'where', 'break', 'continue', 'return',
      'async', 'await', 'spawn', 'import', 'export', 'extern', 'perform',
      'resume', 'algebra', 'ontology',
    ],
    none: _ => [],
  },

  // Order must match `enum TokenType` in src/scanner.c.
  externals: $ => [
    $.block_comment,
    $._call_open,
    $._index_open,
    $._infix_star,
    $._infix_amp,
    $._infix_audit,
    $._block_break,
    $._line_break,
    $._body_open,
    $._error_sentinel,
  ],

  supertypes: $ => [
    $._item,
    $._type,
    $._statement,
    $._pattern,
    $._expression,
    $._literal,
  ],

  conflicts: $ => [
    // `let x = P { a }` is a struct literal, but `let x = p` may also be followed
    // by a block. (In the head of if/while/match/for the scanner decides.)
    [$._path_expression, $.struct_expression],
    [$._postfix_operand, $.struct_expression],
    // `cb: fn(i64) -> i64 with IO, Mut, x: i64`: only the `:` after a name
    // shows that a comma left the effect list.
    [$.effect_clause],
    // Likewise in a study: `primary: bp, secondary: hr, rr`.
    [$.setting],
    [$.ontology_class],
  ],

  rules: {
    source_file: $ => repeat(choice(';', $._item)),

    // ------------------------------------------------------------------ items

    _item: $ => choice(
      $.module_declaration,
      $.use_declaration,
      $.function_item,
      $.struct_item,
      $.enum_item,
      $.impl_item,
      $.trait_item,
      $.type_item,
      $.const_item,
      $.let_item,
      $.var_item,
      $.unit_item,
      $.effect_item,
      $.session_item,
      $.extern_item,
      $.export_item,
      $.algebra_item,
      $.ontology_item,
      $.study_item,
      $.models_item,
      $.policy_item,
      $.transition_protocol_item,
      $.alternative_frontier_item,
      $.validation_item,
      $.audit_item,
      $.claim_item,
      $.causal_graph_item,
      $.reaction_item,
    ),

    visibility_modifier: $ => prec.right(seq(
      'pub',
      optional(seq('(', field('scope', $._path), ')')),
    )),

    item_modifiers: _ => repeat1(choice(
      'linear', 'affine', 'relevant', 'kernel', 'async',
    )),

    // `const` is a modifier only right before `fn`. Before anything else it
    // declares a constant, whose name may be a word like `linear`.
    _const_modifiers: _ => seq(
      repeat(choice('linear', 'affine', 'relevant', 'kernel', 'async')),
      'const',
    ),

    module_declaration: $ => seq(
      optional($.visibility_modifier),
      'module',
      field('name', $._declared_path),
    ),

    use_declaration: $ => seq(
      optional($.visibility_modifier),
      choice('use', 'import'),
      field('argument', choice(
        $._declared_path,
        $.scoped_use_list,
        $.use_wildcard,
        // Not a documented form: the parser never checks the first path token,
        // and examples/graphics relies on it.
        $.string_literal,
      )),
    ),

    // A path right after `use` or `module`, whose first segment may be a keyword
    // too: `use ontology::core`.
    _declared_path: $ => choice(
      anyName($),
      alias($._declared_scoped_identifier, $.scoped_identifier),
    ),

    _declared_scoped_identifier: $ => prec(PREC.postfix, seq(
      field('path', $._declared_path),
      '::',
      field('name', anyName($)),
    )),

    scoped_use_list: $ => seq(
      field('path', $._declared_path),
      '::',
      field('list', $.use_list),
    ),

    use_list: $ => seq('{', list(anyName($)), '}'),

    use_wildcard: $ => seq(field('path', $._declared_path), '::', '*'),

    function_item: $ => prec.right(seq(
      $._function_header,
      field('body', $.block),
      // `fn f() -> i64 { 6 } with Mut` is legal.
      field('effects', optional($.effect_clause)),
    )),

    // A method without a default, an effect operation or a foreign function.
    function_signature_item: $ => $._function_header,

    _function_header: $ => prec.right(seq(
      optional($.visibility_modifier),
      optional(choice($.item_modifiers, alias($._const_modifiers, $.item_modifiers))),
      'fn',
      field('name', anyName($)),
      field('type_parameters', optional($.type_parameters)),
      field('parameters', $.parameters),
      optional(seq('->', field('return_type', $._type))),
      field('effects', optional($.effect_clause)),
    )),

    parameters: $ => seq(
      '(',
      list(choice($.self_parameter, $.parameter)),
      ')',
    ),

    self_parameter: $ => seq($.self, optional(seq(':', field('type', $._type)))),

    parameter: $ => seq(
      field('name', anyName($)),
      ':',
      field('type', $._type),
    ),

    type_parameters: $ => seq('<', list($.type_parameter), '>'),

    type_parameter: $ => seq(
      optional('const'),
      field('name', anyTypeName($)),
      optional(seq(':', field('bounds', sepBy1('+', $._type)))),
    ),

    effect_clause: $ => seq('with', sepBy1(',', $.effect)),

    effect: $ => prec.right(seq(
      field('name', $.identifier),
      optional(seq('(', field('payload', $._type_argument), ')')),
    )),

    struct_item: $ => seq(
      optional($.visibility_modifier),
      optional($.item_modifiers),
      'struct',
      field('name', anyTypeName($)),
      field('type_parameters', optional($.type_parameters)),
      field('body', $.field_declaration_list),
    ),

    field_declaration_list: $ => seq('{', looseList($.field_declaration), '}'),

    field_declaration: $ => seq(
      optional($.visibility_modifier),
      field('name', anyFieldName($)),
      ':',
      field('type', $._type),
    ),

    enum_item: $ => seq(
      optional($.visibility_modifier),
      optional($.item_modifiers),
      'enum',
      field('name', anyTypeName($)),
      field('type_parameters', optional($.type_parameters)),
      field('body', $.enum_variant_list),
    ),

    enum_variant_list: $ => seq('{', looseList($.enum_variant), '}'),

    enum_variant: $ => seq(
      field('name', anyName($)),
      field('body', optional(choice(
        $.field_declaration_list,
        $.ordered_field_declaration_list,
      ))),
    ),

    ordered_field_declaration_list: $ => seq('(', list($._type), ')'),

    impl_item: $ => seq(
      optional($.visibility_modifier),
      'impl',
      optional(seq(field('trait', $._type), 'for')),
      field('type', $._type),
      field('body', $.declaration_list),
    ),

    trait_item: $ => seq(
      optional($.visibility_modifier),
      'trait',
      field('name', anyTypeName($)),
      field('body', $.declaration_list),
    ),

    declaration_list: $ => seq(
      '{',
      repeat(choice(';', $.function_item, $.function_signature_item)),
      '}',
    ),

    type_item: $ => seq(
      optional($.visibility_modifier),
      optional($.item_modifiers),
      'type',
      field('name', anyTypeName($)),
      '=',
      field('type', $._type),
    ),

    const_item: $ => seq(
      optional($.visibility_modifier),
      'const',
      field('name', anyName($)),
      optional(seq(':', field('type', $._type))),
      '=',
      field('value', $._expression),
    ),

    let_item: $ => seq(
      optional($.visibility_modifier),
      'let',
      field('name', anyName($)),
      optional(seq(':', field('type', $._type))),
      '=',
      field('value', $._expression),
    ),

    var_item: $ => seq(
      optional($.visibility_modifier),
      'var',
      field('name', anyName($)),
      optional(seq(':', field('type', $._type))),
      optional(seq('=', field('value', $._expression))),
    ),

    unit_item: $ => seq(
      optional($.visibility_modifier),
      'unit',
      field('name', anyTypeName($)),
      optional(seq('=', field('value', alias($._unit_definition, $.unit_expression)))),
    ),

    // Unlike a unit in type position, a definition may scale by a number.
    _unit_definition: $ => sepBy1(choice('/', alias($._infix_star, '*')), choice(
      $.float_literal,
      $.primitive_type,
      $._unit_factor,
    )),

    effect_item: $ => seq(
      optional($.visibility_modifier),
      'effect',
      field('name', anyTypeName($)),
      field('body', alias($._operation_list, $.declaration_list)),
    ),

    _operation_list: $ => seq('{', repeat(choice(';', ',', $.function_signature_item)), '}'),

    _signature_list: $ => seq('{', repeat(choice(';', $.function_signature_item)), '}'),

    session_item: $ => seq(
      optional($.visibility_modifier),
      'session',
      field('name', anyTypeName($)),
      '{',
      repeat(choice(';', ',', $.session_step)),
      '}',
    ),

    session_step: $ => choice(
      seq(choice('send', 'recv'), field('type', $._type)),
      'close',
    ),

    extern_item: $ => prec.right(seq(
      optional($.visibility_modifier),
      'extern',
      field('abi', optional($.string_literal)),
      optional(seq('from', field('library', optional($.string_literal)))),
      choice(
        $.function_signature_item,
        field('body', alias($._signature_list, $.declaration_list)),
      ),
    )),

    export_item: $ => seq(
      optional($.visibility_modifier),
      'export',
      field('abi', optional($.string_literal)),
      choice($.function_item, $.extern_item),
    ),

    // ------------------------------------------------- scientific declarations

    algebra_item: $ => seq(
      optional($.visibility_modifier),
      'algebra',
      field('name', anyTypeName($)),
      optional(seq('over', field('field', $._type))),
      '{',
      repeat(choice(';', $.algebra_property)),
      '}',
    ),

    algebra_property: $ => seq(
      field('name', anyName($)),
      ':',
      field('value', sepBy1(',', $.identifier)),
    ),

    ontology_item: $ => seq(
      optional($.visibility_modifier),
      'ontology',
      field('name', anyTypeName($)),
      field('body', $.ontology_body),
    ),

    ontology_body: $ => seq(
      '{',
      repeat(choice(
        ';',
        ',',
        $.ontology_class,
        $.ontology_role,
        $.ontology_disjoint,
        $.ontology_axiom,
      )),
      '}',
    ),

    ontology_class: $ => seq(
      'class',
      field('name', anyTypeName($)),
      optional(seq(
        'subclass_of',
        field('superclass', sepBy1(',', alias($.identifier, $.type_identifier))),
      )),
      optional(seq('{', repeat(choice(';', ',', $.ontology_property)), '}')),
    ),

    ontology_property: $ => seq(
      'property',
      field('name', anyName($)),
      ':',
      field('type', $._type),
      optional(seq('where', $.knowledge_constraint)),
    ),

    ontology_role: $ => prec.right(seq(
      'role',
      field('name', anyName($)),
      repeat(choice(
        seq('domain', field('domain', alias($.identifier, $.type_identifier))),
        seq('range', field('range', alias($.identifier, $.type_identifier))),
        seq('inverse_of', field('inverse', $.identifier)),
        'transitive',
        'symmetric',
        'functional',
      )),
    )),

    ontology_disjoint: $ => seq(
      'disjoint',
      alias($.identifier, $.type_identifier),
      ',',
      alias($.identifier, $.type_identifier),
    ),

    // OWL functional syntax: arguments are separated by whitespace only.
    ontology_axiom: $ => seq(
      field('name', anyName($)),
      '(',
      repeat($._ontology_argument),
      ')',
    ),

    _ontology_argument: $ => choice(
      $.identifier,
      $.ontology_prefixed_name,
      $.ontology_axiom,
    ),

    ontology_prefixed_name: $ => seq($.identifier, ':', $.identifier),

    study_item: $ => seq(
      optional($.visibility_modifier),
      'study',
      field('name', optional($.identifier)),
      field('body', $.study_body),
    ),

    study_body: $ => seq(
      '{',
      repeat(choice(
        ';',
        ',',
        $.function_item,
        $.study_hypothesis,
        $.study_section,
        $.setting,
      )),
      '}',
    ),

    study_section: $ => seq(field('name', anyName($)), field('body', $.study_body)),

    study_hypothesis: $ => seq(
      'hypothesis',
      field('name', optional($.identifier)),
      '{',
      repeat(choice(';', ',', $.setting)),
      '}',
    ),

    setting: $ => seq(
      field('name', anyName($)),
      ':',
      field('value', sepBy1(',', $._setting_value)),
    ),

    _setting_value: $ => choice(
      $._number,
      $.string_literal,
      $.boolean_literal,
      $._path,
    ),

    models_item: $ => seq(
      optional($.visibility_modifier),
      'models',
      field('name', anyName($)),
      '=',
      '[',
      list($._path),
      ']',
    ),

    policy_item: $ => seq(
      optional($.visibility_modifier),
      field('kind', choice(...POLICY_KINDS)),
      field('name', anyName($)),
      'for',
      field('type', $._type),
      repeat($.policy_attribute),
      field('body', $.policy_body),
    ),

    policy_attribute: $ => seq(
      choice('level', 'scope', 'objective', 'route', 'strategy', 'frontier'),
      $.identifier,
    ),

    policy_body: $ => seq(
      '{',
      repeat(choice(
        ';',
        $.policy_requirement,
        $.policy_objective,
        $.policy_limit,
      )),
      '}',
    ),

    policy_requirement: $ => seq(
      'require',
      field('name', anyName($)),
      choice('<', '<=', '>', '>=', '=='),
      field('value', choice($._number, $.boolean_literal, $.identifier)),
    ),

    policy_objective: $ => seq(
      'objective',
      choice('maximize', 'minimize'),
      $.identifier,
    ),

    policy_limit: $ => choice(
      seq(choice('max_steps', 'max_options'), $.integer_literal),
      seq('rollback_route', $.identifier),
    ),

    transition_protocol_item: $ => seq(
      optional($.visibility_modifier),
      'transition_protocol',
      field('name', anyName($)),
      'for',
      field('type', $._type),
      'under',
      field('policy', $.identifier),
      '{',
      repeat(choice(';', $.transition_step)),
      '}',
    ),

    transition_step: $ => seq(
      'step',
      field('name', anyName($)),
      '{',
      repeat(choice(';', ',', $.policy_value, $.policy_requirement)),
      '}',
    ),

    policy_value: $ => seq('value', ':', field('value', $._expression)),

    alternative_frontier_item: $ => seq(
      optional($.visibility_modifier),
      'alternative_frontier',
      field('name', anyName($)),
      'for',
      field('type', $._type),
      'under',
      field('policy', $.identifier),
      '{',
      repeat(choice(';', $.frontier_candidate)),
      '}',
    ),

    frontier_candidate: $ => seq(
      choice(
        seq('candidate', field('name', anyName($)), 'via', field('policy', $.identifier)),
        seq(field('kind', $.identifier), field('name', anyName($))),
      ),
      '{',
      repeat(choice(';', ',', $.policy_value, $.audit_section)),
      '}',
    ),

    validation_item: $ => seq(
      optional($.visibility_modifier),
      'validation',
      field('name', anyName($)),
      'for',
      field('type', $._type),
      '{',
      optional($.opaque_body),
      '}',
    ),

    audit_item: $ => seq(
      optional($.visibility_modifier),
      'audit',
      field('name', anyName($)),
      'for',
      field('type', $._type),
      '{',
      repeat(choice(';', $.audit_section)),
      '}',
    ),

    audit_section: $ => seq(
      field('name', anyName($)),
      '{',
      repeat(choice(';', ',', alias($._single_setting, $.setting))),
      '}',
    ),

    _single_setting: $ => seq(
      field('name', anyName($)),
      ':',
      field('value', $._setting_value),
    ),

    claim_item: $ => seq(
      optional($.visibility_modifier),
      'claim',
      field('name', anyName($)),
      '{',
      repeat(choice(';', ',', $.claim_field)),
      '}',
    ),

    claim_field: $ => seq(
      field('name', anyName($)),
      '=',
      field('value', $._setting_value),
    ),

    causal_graph_item: $ => seq(
      optional($.visibility_modifier),
      'causal',
      'graph',
      field('name', optional($.identifier)),
      '{',
      repeat(choice(';', ',', $.causal_edge, $.identifier)),
      '}',
    ),

    causal_edge: $ => seq(
      field('from', $.identifier),
      choice('->', '<->'),
      field('to', $.identifier),
    ),

    // The only item that takes no visibility. Its body is chemistry, where a
    // `+` glued to a formula is a charge and a spaced one a separator, so it is
    // kept as text.
    reaction_item: $ => seq(
      'reaction',
      field('name', anyName($)),
      '{',
      field('body', optional($.opaque_body)),
      '}',
    ),

    opaque_body: _ => repeat1(choice(
      token(prec(-1, /[^{}\s"\/]+/)),
      token(prec(-1, '/')),
      token(seq('"', repeat(choice(/[^"\\]/, /\\[^\n]/)), '"')),
    )),

    // ------------------------------------------------------------------ types

    _type: $ => choice(
      $.primitive_type,
      $._type_name,
      $.generic_type,
      $.unit_expression,
      $.reference_type,
      $.pointer_type,
      $.array_type,
      $.tuple_type,
      $.parenthesized_type,
      $.unit_type,
      $.never_type,
      $.self_type,
      $.inferred_type,
      $.optional_type,
      $.function_type,
      $.refinement_type,
      $.knowledge_type,
      $.channel_type,
    ),

    primitive_type: _ => choice(...PRIMITIVE_TYPES),

    _type_name: $ => choice(
      alias($.identifier, $.type_identifier),
      alias('chan', $.type_identifier),
      $.scoped_type_identifier,
    ),

    scoped_type_identifier: $ => seq(
      field('path', $._path),
      '::',
      field('name', anyTypeName($)),
    ),

    // A `<` after a type always opens arguments: `x as i64 < y` is refused by
    // the compiler, which reads `y` as a type.
    generic_type: $ => prec(PREC.type_suffix, seq(
      field('type', choice($._type_name, $.primitive_type)),
      field('type_arguments', $.type_arguments),
    )),

    type_arguments: $ => seq(
      '<',
      sepBy1(',', $._type_argument),
      optional($.conditioning_set),
      '>',
    ),

    _type_argument: $ => choice($._type, $._literal),

    // IndepKnowledge<T, A, B | Z>: the bar of P(A, B | Z).
    conditioning_set: $ => seq(
      '|',
      choice(
        sepBy(',', $._type),
        seq('{', '}'),
        seq('{', sepBy1(',', alias($.identifier, $.type_identifier)), '}'),
      ),
    ),

    // Derived units: `m^2`, `mol/cm^3`, `cal/(mol*K)`. In type position the
    // first factor is a plain name; a group may only follow an operator.
    unit_expression: $ => prec.right(PREC.type_suffix, choice(
      alias($._leading_unit_power, $.unit_power),
      $._unit_chain,
    )),

    // Left recursive instead of a `repeat`, so that every further `/` or `*`
    // carries the precedence that keeps it in the type: `x as kg*m/s` casts to
    // one unit, as in the compiler.
    _unit_chain: $ => prec.right(PREC.type_suffix, seq(
      choice(
        alias($.identifier, $.type_identifier),
        alias($._leading_unit_power, $.unit_power),
        $._unit_chain,
      ),
      choice('/', alias($._infix_star, '*')),
      $._unit_factor,
    )),

    _leading_unit_power: $ => prec(PREC.type_suffix, seq(
      alias($.identifier, $.type_identifier), '^', $.integer_literal,
    )),

    _unit_factor: $ => choice(
      $._unit_atom,
      $.unit_power,
    ),

    _unit_atom: $ => choice(
      $._type_name,
      $.integer_literal,
      $.unit_group,
    ),

    unit_group: $ => seq(
      '(',
      sepBy1(choice('/', alias($._infix_star, '*')), choice(
        $._unit_factor,
        // Only in a definition: `unit X = W / (1e-9 * m)`.
        $.float_literal,
      )),
      ')',
    ),

    unit_power: $ => prec(PREC.type_suffix, seq($._unit_atom, '^', $.integer_literal)),

    reference_type: $ => prec(PREC.unary, seq(
      choice('&', '&!'),
      optional($.lifetime),
      field('type', $._type),
    )),

    lifetime: _ => /'[A-Za-z_][A-Za-z0-9_]+/,

    pointer_type: $ => prec(PREC.unary, seq(
      '*',
      optional(choice('mut', 'const')),
      field('type', $._type),
    )),

    array_type: $ => seq(
      '[',
      field('element', $._type),
      optional(seq(';', field('length', $._expression))),
      ']',
    ),

    tuple_type: $ => seq(
      '(',
      $._type_argument,
      ',',
      list($._type_argument),
      ')',
    ),

    parenthesized_type: $ => seq('(', $._type, ')'),

    unit_type: _ => seq('(', ')'),

    never_type: _ => '!',

    self_type: _ => 'Self',

    inferred_type: _ => '_',

    optional_type: $ => prec(PREC.unary, seq('?', $._type)),

    function_type: $ => prec.right(seq(
      'fn',
      field('parameters', alias($._function_type_parameters, $.parameters)),
      optional(seq('->', field('return_type', $._type))),
      // `with ()` spells the empty effect row, and only a type can carry it.
      field('effects', optional(choice(
        $.effect_clause,
        alias($._empty_effect_clause, $.effect_clause),
      ))),
    )),

    _function_type_parameters: $ => seq('(', sepBy(',', $._type), ')'),

    _empty_effect_clause: _ => seq('with', '(', ')'),

    refinement_type: $ => seq(
      '{',
      field('name', optional($.identifier)),
      ':',
      field('type', $._type),
      '|',
      field('predicate', $._expression),
      '}',
    ),

    knowledge_type: $ => seq(
      'Knowledge',
      choice(
        seq('<', $._knowledge_arguments, '>'),
        seq('[', $._knowledge_arguments, ']'),
      ),
    ),

    _knowledge_arguments: $ => seq(
      field('type', $._type),
      optional(seq('where', $.knowledge_constraint_list)),
      repeat(seq(',', choice(
        $.uncertainty_bound,
        $.validity_condition,
        $.provenance,
      ))),
    ),

    uncertainty_bound: $ => seq(
      field('name', $.identifier),
      choice('<', '<=', '>', '>=', '==', '='),
      field('value', choice($._number, $.unknown_uncertainty)),
    ),

    // Knightian ignorance, as in `Knowledge[f64, ε=⊥]`.
    unknown_uncertainty: _ => '⊥',

    validity_condition: $ => seq(
      field('kind', choice('Valid', 'ValidUntil', 'ValidWhile')),
      optional(seq('(', $._expression, ')')),
    ),

    provenance: _ => choice('Derived', 'Computed', 'Measured', 'Input'),

    knowledge_constraint_list: $ => seq(
      '{',
      repeat(seq($.knowledge_constraint, optional(choice(',', ';')))),
      '}',
    ),

    knowledge_constraint: $ => prec.right(choice(
      seq(
        field('name', $.identifier),
        'subclass_of',
        field('superclass', alias($.identifier, $.type_identifier)),
      ),
      seq(
        field('name', $.identifier),
        choice('>=', '>', '<=', '<', '==', '=', '!='),
        optional('-'),
        field('value', choice($._number, $.identifier)),
        optional(seq('<', field('unit', alias($.identifier, $.type_identifier)), '>')),
      ),
    )),

    // `chan` alone is an ordinary type name; before a name it is a channel.
    channel_type: $ => prec(PREC.unary, seq('chan', field('protocol', choice(
      $.primitive_type,
      $._type_name,
      $.generic_type,
    )))),

    // ------------------------------------------------------------- statements

    // A block may not start with `;`, but any number may follow a statement.
    block: $ => seq('{', repeat(seq($._statement, repeat(';'))), '}'),

    // The block after the head of `if`, `while` or `for`. Its brace is a token of
    // its own because a struct literal may not open there: in `if a == b { c }`
    // the braces are never part of `b { c }`.
    _body: $ => seq(
      alias($._body_open, '{'),
      repeat(seq($._statement, repeat(';'))),
      '}',
    ),

    _statement: $ => choice(
      $.let_declaration,
      $.var_declaration,
      $.assignment_statement,
      $.expression_statement,
    ),

    let_declaration: $ => seq(
      'let',
      field('pattern', $._pattern),
      optional(seq(':', field('type', $._type))),
      '=',
      $._value,
    ),

    var_declaration: $ => prec.right(seq(
      'var',
      field('name', anyName($)),
      optional(seq(':', field('type', $._type))),
      optional(seq('=', $._value)),
    )),

    assignment_statement: $ => seq(
      field('left', $._operand),
      field('operator', choice('=', '+=', '-=', '*=', '/=', '%=')),
      $._value_right,
    ),

    expression_statement: $ => choice(
      $._expression,
      seq($._expression, $._line_break),
      seq($._block_like_expression, $._block_break),
    ),

    // After a block-like expression a newline ends the statement, so that
    // `if a { return 1 }` followed by `-1` is two statements. `_line_break` is
    // the scanner's word for a newline that a block comment hid from `(`, `[`,
    // `*x` or `&x`, which then start a statement of their own.
    _value: $ => choice(
      field('value', $._expression),
      seq(field('value', $._expression), $._line_break),
      seq(field('value', $._block_like_expression), $._block_break),
    ),

    _value_right: $ => choice(
      field('right', $._expression),
      seq(field('right', $._expression), $._line_break),
      seq(field('right', $._block_like_expression), $._block_break),
    ),

    // --------------------------------------------------------------- patterns

    _pattern: $ => choice(
      $.or_pattern,
      $._single_pattern,
    ),

    or_pattern: $ => seq($._single_pattern, repeat1(seq('|', $._single_pattern))),

    _single_pattern: $ => choice(
      $.identifier,
      // `let var = m2 - mu * mu` binds a variable called `var`.
      alias('var', $.identifier),
      $.wildcard_pattern,
      $.mutable_pattern,
      $.scoped_identifier,
      $.literal_pattern,
      $.tuple_pattern,
      $.tuple_struct_pattern,
      $.struct_pattern,
    ),

    wildcard_pattern: _ => '_',

    mutable_pattern: $ => seq('var', $.identifier),

    literal_pattern: $ => choice(
      seq(optional('-'), $.integer_literal),
      $.string_literal,
      $.boolean_literal,
    ),

    tuple_pattern: $ => seq('(', list($._pattern), ')'),

    tuple_struct_pattern: $ => seq(
      field('type', $._path),
      '(',
      list($._pattern),
      ')',
    ),

    struct_pattern: $ => seq(
      field('type', $._path),
      '{',
      list(choice($.field_pattern, $.remaining_field_pattern)),
      '}',
    ),

    field_pattern: $ => seq(
      field('name', anyFieldName($)),
      optional(seq(':', field('pattern', $._pattern))),
    ),

    remaining_field_pattern: _ => '..',

    // ------------------------------------------------------------ expressions

    // `_expression` is anything; `_operand` can stand beside an infix operator;
    // `_postfix_operand` can take a call, an index or a field. Keeping `return`,
    // closures and half-open ranges out of `_operand` is what lets the scanner
    // own infix `*` and `&`: after `return` only the prefix forms are possible.
    _expression: $ => choice(
      $._operand,
      $.return_expression,
      $.break_expression,
      $.continue_expression,
      $.closure_expression,
      alias($._block_closure, $.closure_expression),
      alias($._half_open_range, $.range_expression),
      alias($._diverging_expression, $.binary_expression),
    ),

    _operand: $ => choice(
      $._postfix_operand,
      $._block_like_expression,
      $.unary_expression,
      $.reference_expression,
      $.binary_expression,
      $.range_expression,
      $.type_cast_expression,
      $.handle_expression,
      $.contest_expression,
      $.decide_expression,
    ),

    _postfix_operand: $ => choice(
      $._literal,
      $.self,
      $._path_expression,
      $.generic_function,
      $.call_expression,
      alias($._print_call, $.call_expression),
      $.index_expression,
      $.field_expression,
      $.await_expression,
      $.audit_expression,
      $.struct_expression,
      $.parenthesized_expression,
      $.tuple_expression,
      $.unit_literal,
      $.array_expression,
      $.async_block,
      $.perform_expression,
      $.resume_expression,
    ),

    _block_like_expression: $ => choice(
      $.block,
      $.if_expression,
      $.match_expression,
      $.while_expression,
      $.loop_expression,
      $.for_expression,
      $.spawn_block,
      alias($._format_call, $.call_expression),
    ),

    // What a `(` or `[` on the same line can follow.
    _callee: $ => choice(
      $._postfix_operand,
      $._block_like_expression,
      $.type_cast_expression,
      alias($._block_closure, $.closure_expression),
    ),

    self: _ => 'self',

    _path_expression: $ => choice(
      $._path,
      alias($._contextual_identifier, $.identifier),
      alias($._turbofish_path, $.scoped_identifier),
    ),

    // Words that open an expression form in one context and are ordinary names
    // in every other.
    _contextual_identifier: $ => choice('handle', 'contest', 'decide', $._print),

    _print: _ => choice('print', 'println'),

    _path: $ => choice($.identifier, $.scoped_identifier),

    scoped_identifier: $ => prec(PREC.postfix, seq(
      field('path', $._path),
      '::',
      field('name', anyName($)),
    )),

    // Type::<T>::method
    _turbofish_path: $ => prec(PREC.postfix, seq(
      field('path', choice(
        $.generic_function,
        alias($._turbofish_path, $.scoped_identifier),
      )),
      '::',
      field('name', anyName($)),
    )),

    // Type arguments in an expression always need the turbofish.
    generic_function: $ => prec(PREC.postfix, seq(
      field('function', choice($._path, $.field_expression)),
      '::',
      field('type_arguments', $.type_arguments),
    )),

    call_expression: $ => prec(PREC.postfix, seq(
      field('function', $._callee),
      field('arguments', $.arguments),
    )),

    arguments: $ => seq(
      alias($._call_open, '('),
      list(choice($._expression, $.named_argument)),
      ')',
    ),

    // `println("{}", x)` becomes a block in the compiler, so unlike any other
    // call it ends its statement at a newline. With one argument it does not.
    _print_call: $ => prec(PREC.postfix, seq(
      field('function', alias($._print, $.identifier)),
      field('arguments', alias($._print_arguments, $.arguments)),
    )),

    _format_call: $ => prec(PREC.postfix, seq(
      field('function', alias($._print, $.identifier)),
      field('arguments', alias($._format_arguments, $.arguments)),
    )),

    _print_arguments: $ => seq(
      alias($._call_open, '('),
      optional(seq(choice($._expression, $.named_argument), optional(','))),
      ')',
    ),

    _format_arguments: $ => seq(
      alias($._call_open, '('),
      choice($._expression, $.named_argument),
      repeat1(seq(',', choice($._expression, $.named_argument))),
      optional(','),
      ')',
    ),

    named_argument: $ => seq(
      field('name', $.identifier),
      choice(':', '='),
      field('value', $._expression),
    ),

    index_expression: $ => prec(PREC.postfix, seq(
      field('value', $._callee),
      alias($._index_open, '['),
      field('index', choice(
        $._expression,
        alias($._prefix_range, $.range_expression),
      )),
      ']',
    )),

    _prefix_range: $ => seq(choice('..', '..='), optional($._operand)),

    field_expression: $ => prec(PREC.postfix, seq(
      field('value', choice($._postfix_operand, $._block_like_expression)),
      '.',
      field('field', choice(
        anyFieldName($),
        $.integer_literal,
      )),
    )),

    await_expression: $ => prec(PREC.postfix, seq(
      choice($._postfix_operand, $._block_like_expression),
      '.',
      'await',
    )),

    // `x audit Name`, on one line only.
    audit_expression: $ => prec(PREC.postfix, seq(
      field('value', $._callee),
      alias($._infix_audit, 'audit'),
      field('audit', $.identifier),
    )),

    struct_expression: $ => prec.dynamic(1, seq(
      field('name', choice($._path, $.generic_function)),
      field('body', $.field_initializer_list),
    )),

    field_initializer_list: $ => seq(
      '{',
      looseList(choice($.field_initializer, $.shorthand_field_initializer)),
      '}',
    ),

    field_initializer: $ => seq(
      field('field', anyFieldName($)),
      ':',
      field('value', $._expression),
    ),

    shorthand_field_initializer: $ => $.identifier,

    parenthesized_expression: $ => seq('(', $._expression, ')'),

    tuple_expression: $ => seq('(', $._expression, ',', list($._expression), ')'),

    unit_literal: _ => seq('(', ')'),

    array_expression: $ => seq(
      '[',
      choice(
        list($._expression),
        seq(field('value', $._expression), ';', field('length', $._expression)),
      ),
      ']',
    ),

    // Left associative so that `-x as T` is `(-x) as T`, as in the compiler.
    unary_expression: $ => prec.left(PREC.unary, seq(
      field('operator', choice('-', '!', '~', '*')),
      rightOperand($, 'argument'),
    )),

    reference_expression: $ => prec.left(PREC.unary, seq(
      field('operator', choice('&', '&!')),
      rightOperand($, 'value'),
    )),

    binary_expression: $ => {
      const table = /** @type {[number, RuleOrLiteral][]} */ ([
        [PREC.or, '||'],
        [PREC.and, '&&'],
        [PREC.equality, choice('==', '!=')],
        [PREC.relational, choice('<', '<=', '>', '>=')],
        [PREC.bitor, '|'],
        [PREC.bitxor, '^'],
        [PREC.bitand, alias($._infix_amp, '&')],
        [PREC.shift, choice('<<', '>>')],
        [PREC.additive, choice('+', '-', '++', '+-')],
        [PREC.multiplicative, choice(alias($._infix_star, '*'), '/', '%')],
      ]);
      return choice(...table.map(([precedence, operator]) =>
        prec.left(precedence, seq(
          field('left', $._operand),
          field('operator', operator),
          rightOperand($, 'right'),
        )),
      ));
    },

    // `ready || return 0`. Not an operand itself, for the reason given above
    // `_expression`.
    _diverging_expression: $ => prec.right(seq(
      field('left', $._operand),
      choice(
        seq(field('operator', choice('||', '&&')), field('right', $._diverging_operand)),
        // In `a || b && return 0` the `&&` binds first, so the whole right
        // side diverges.
        seq(
          field('operator', '||'),
          field('right', alias($._diverging_and, $.binary_expression)),
        ),
      ),
    )),

    _diverging_and: $ => prec.right(PREC.and, seq(
      field('left', $._operand),
      field('operator', '&&'),
      field('right', $._diverging_operand),
    )),

    _diverging_operand: $ => choice(
      $.return_expression,
      $.break_expression,
      $.continue_expression,
    ),

    range_expression: $ => prec.left(PREC.range, seq(
      $._operand,
      choice('..', '..='),
      choice($._operand, seq($._block_like_expression, $._block_break)),
    )),

    _half_open_range: $ => prec.left(seq($._operand, choice('..', '..='))),

    type_cast_expression: $ => prec.left(PREC.cast, seq(
      field('value', $._operand),
      'as',
      field('type', $._type),
    )),

    if_expression: $ => prec.right(seq(
      'if',
      field('condition', $._condition),
      field('consequence', alias($._body, $.block)),
      optional(field('alternative', $.else_clause)),
    )),

    else_clause: $ => seq('else', choice($.block, $.if_expression)),

    _condition: $ => choice($._operand, $.let_condition),

    let_condition: $ => seq(
      'let',
      field('pattern', $._pattern),
      '=',
      field('value', $._operand),
    ),

    match_expression: $ => seq(
      'match',
      field('value', $._operand),
      field('body', $.match_block),
    ),

    match_block: $ => seq(alias($._body_open, '{'), looseList($.match_arm), '}'),

    match_arm: $ => seq(
      field('pattern', $._pattern),
      optional(seq('if', field('guard', $._operand))),
      '=>',
      choice($._value, field('value', $.assignment_statement)),
    ),

    while_expression: $ => seq(
      'while',
      field('condition', $._condition),
      field('body', alias($._body, $.block)),
    ),

    loop_expression: $ => seq('loop', field('body', $.block)),

    for_expression: $ => seq(
      'for',
      field('pattern', $.identifier),
      'in',
      field('value', $._operand),
      field('body', alias($._body, $.block)),
    ),

    // The operand is taken across newlines, exactly as the compiler does.
    return_expression: $ => prec.right(seq('return', optional($._expression))),

    break_expression: $ => prec.right(seq('break', optional($._expression))),

    continue_expression: _ => 'continue',

    closure_expression: $ => prec.right(seq(
      field('parameters', $.closure_parameters),
      optional(seq('->', field('return_type', $._type))),
      field('effects', optional($.effect_clause)),
      field('body', $._expression),
    )),

    // A body in braces ends at its `}`, so `|x| { x }(1)` calls the closure.
    _block_closure: $ => prec(PREC.postfix + 1, seq(
      field('parameters', $.closure_parameters),
      optional(seq('->', field('return_type', $._type))),
      field('effects', optional($.effect_clause)),
      field('body', $.block),
    )),

    closure_parameters: $ => choice(
      '||',
      seq('|', list($.closure_parameter), '|'),
    ),

    closure_parameter: $ => seq(
      field('name', $.identifier),
      optional(seq(':', field('type', $._type))),
    ),

    async_block: $ => seq('async', $.block),

    spawn_block: $ => seq('spawn', $.block),

    // ------------------------------------------------- effects and evidence

    handle_expression: $ => prec.right(1, seq(
      'handle',
      '<',
      field('effect', alias($.identifier, $.type_identifier)),
      '>',
      field('body', $.block),
      optional(seq('with', field('handlers', $.handler_list))),
    )),

    handler_list: $ => seq(
      '{',
      repeat(seq(choice($.handler_clause, $.handler_return_clause), repeat(';'))),
      '}',
    ),

    handler_clause: $ => seq(
      'on',
      field('operation', $.identifier),
      field('parameters', optional($.handler_parameters)),
      '->',
      field('body', $._expression),
    ),

    handler_return_clause: $ => seq(
      'return',
      field('parameters', optional($.handler_parameters)),
      '->',
      field('body', $._expression),
    ),

    handler_parameters: $ => seq('(', list($.closure_parameter), ')'),

    // Ends after the operation's arguments: `perform E.op(x).y` reads the field
    // `y` of the result. (For a built-in effect such as GPU the compiler takes a
    // whole expression instead, and `perform` means nothing there; the calls in
    // the tree are the same.) The arguments may start on the next line.
    perform_expression: $ => prec.right(PREC.postfix + 1, seq('perform', field('operation', choice(
      alias($._operation, $.field_expression),
      alias($._operation_call, $.call_expression),
    )))),

    _operation: $ => prec(PREC.postfix + 1, seq(
      field('value', $._path),
      '.',
      field('field', anyFieldName($)),
    )),

    _operation_call: $ => prec(PREC.postfix + 2, seq(
      field('function', alias($._operation, $.field_expression)),
      field('arguments', alias($._spanning_arguments, $.arguments)),
    )),

    _spanning_arguments: $ => seq(
      choice(alias($._call_open, '('), '('),
      list(choice($._expression, $.named_argument)),
      ')',
    ),

    resume_expression: $ => seq('resume', alias($._spanning_arguments, $.arguments)),

    contest_expression: $ => prec.right(1, seq(
      'contest',
      alias($._index_open, '['),
      field('models', sepBy(',', $._path)),
      ']',
      'on',
      field('value', $._operand),
    )),

    decide_expression: $ => prec(1, seq(
      'decide',
      field('value', $._operand),
      'for',
      field('population', $.identifier),
      'as',
      field('role', $.identifier),
      'within',
      '[',
      field('lower', $._expression),
      ',',
      field('upper', $._expression),
      ']',
      'under',
      choice('simple', seq('guarded', '(', field('guard', $._expression), ')')),
    )),

    // --------------------------------------------------------------- literals

    _literal: $ => choice(
      $._number,
      $.string_literal,
      $.char_literal,
      $.boolean_literal,
    ),

    _number: $ => choice($.integer_literal, $.float_literal, $.quantity_literal),

    integer_literal: _ => token(seq(
      choice(
        DIGITS,
        /0[xX][0-9a-fA-F_]*/,
        /0[bB][01](_?[01])*/,
        /0[oO][0-7](_?[0-7])*/,
      ),
      optional(INT_SUFFIX),
    )),

    float_literal: _ => token(FLOAT),

    // A float glued to its unit: `10.0<m>` or `500.0_mg`. Any space makes the
    // first a comparison, so the whole thing is one token.
    quantity_literal: _ => token(prec(1, seq(
      FLOAT,
      choice(/<[A-Za-z_][A-Za-z0-9_]*>/, /_[A-Za-z][A-Za-z0-9_]*/),
    ))),

    // One token, so that `//` and `/*` inside a string are never comments.
    // Strings may span lines.
    string_literal: _ => token(seq('"', repeat(choice(/[^"\\]/, /\\[^\n]/)), '"')),

    char_literal: _ => token(seq(
      '\'',
      choice(/[^'\\]/, /\\[ntr0\\'"]/),
      '\'',
    )),

    boolean_literal: _ => choice('true', 'false'),

    // The four non-ASCII letters the lexer accepts are ε, ∂, ∇ and ∞.
    identifier: _ => /[A-Za-z_\u03B5\u2202\u2207\u221E][A-Za-z0-9_\u03B5\u2202\u2207\u221E]*/,

    line_comment: _ => token(seq('//', /[^\n]*/)),
  },
});
