; Later patterns win, so the general ones come first.

(identifier) @variable

(type_identifier) @type

(primitive_type) @type.builtin

(self_type) @type.builtin

(knowledge_type
  "Knowledge" @type.builtin)

(field_identifier) @property

((identifier) @constant
  (#match? @constant "^[A-Z][A-Z0-9_]+$"))

((identifier) @constructor
  (#match? @constructor "^[A-Z][A-Za-z0-9]*[a-z]"))

; Functions

(function_item
  name: (identifier) @function)

(function_signature_item
  name: (identifier) @function)

(handler_clause
  operation: (identifier) @function)

(call_expression
  function: (identifier) @function)

(call_expression
  function: (scoped_identifier
    name: (identifier) @function))

(call_expression
  function: (field_expression
    field: (field_identifier) @function.method))

(generic_function
  function: (identifier) @function)

(generic_function
  function: (scoped_identifier
    name: (identifier) @function))

(generic_function
  function: (field_expression
    field: (field_identifier) @function.method))

(parameter
  name: (identifier) @variable.parameter)

(closure_parameter
  name: (identifier) @variable.parameter)

(named_argument
  name: (identifier) @variable.parameter)

(self) @variable.builtin

; Effects

(effect
  name: (identifier) @type)

(handle_expression
  effect: (type_identifier) @type)

(provenance) @type.builtin

(validity_condition
  kind: _ @type.builtin)

; Modules

(module_declaration
  name: (identifier) @module)

(scoped_identifier
  path: (identifier) @module)

(scoped_type_identifier
  path: (identifier) @module)

; Literals

(string_literal) @string

(char_literal) @string

(boolean_literal) @constant.builtin

(unknown_uncertainty) @constant.builtin

(unit_literal) @constant.builtin

[
  (integer_literal)
  (float_literal)
  (quantity_literal)
] @number

; Comments

[
  (line_comment)
  (block_comment)
] @comment

((line_comment) @comment.documentation
  (#match? @comment.documentation "^//[/!]"))

((block_comment) @comment.documentation
  (#match? @comment.documentation "^/\\*[*!]"))

; Keywords

[
  "affine"
  "algebra"
  "as"
  "async"
  "audit"
  "await"
  "break"
  "causal"
  "claim"
  "class"
  "const"
  "contest"
  "decide"
  "disjoint"
  "effect"
  "else"
  "enum"
  "export"
  "extern"
  "fn"
  "for"
  "from"
  "graph"
  "handle"
  "hypothesis"
  "if"
  "impl"
  "import"
  "in"
  "kernel"
  "let"
  "linear"
  "loop"
  "match"
  "models"
  "module"
  "mut"
  "on"
  "ontology"
  "over"
  "perform"
  "property"
  "pub"
  "reaction"
  "recv"
  "relevant"
  "require"
  "resume"
  "return"
  "role"
  "send"
  "session"
  "spawn"
  "step"
  "struct"
  "study"
  "subclass_of"
  "trait"
  "type"
  "under"
  "unit"
  "use"
  "validation"
  "var"
  "where"
  "while"
  "with"
  "within"
] @keyword

(policy_item
  kind: _ @keyword)

(continue_expression) @keyword

; Operators and punctuation

[
  "!"
  "!="
  "%"
  "%="
  "&"
  "&!"
  "&&"
  "*"
  "*="
  "+"
  "++"
  "+-"
  "+="
  "-"
  "-="
  "->"
  ".."
  "..="
  "/"
  "/="
  "<"
  "<->"
  "<<"
  "<="
  "="
  "=="
  "=>"
  ">"
  ">="
  ">>"
  "^"
  "|"
  "||"
  "~"
] @operator

[
  "("
  ")"
  "["
  "]"
  "{"
  "}"
] @punctuation.bracket

(type_arguments
  [
    "<"
    ">"
  ] @punctuation.bracket)

(type_parameters
  [
    "<"
    ">"
  ] @punctuation.bracket)

[
  ","
  "."
  ":"
  "::"
  ";"
] @punctuation.delimiter
