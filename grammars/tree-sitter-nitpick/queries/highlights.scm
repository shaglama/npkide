; Comments and literals

[(line_comment) (block_comment)] @comment

[(string_literal) (raw_string) (block_string)] @string
(template_string) @string
(char_literal) @character
[(number_literal) (dimensioned_literal)] @number
(invalid_prefix_number) @error
(boolean_literal) @boolean
[(constant_literal) (atomic_ordering)] @constant.builtin
(checked_value) @variable.builtin

; Types

(type_expr (identifier) @type)
[(builtin_type) (concurrency_type)] @type.builtin
(type_expr ["Self" "any" "arena" "shared_arena" "atomic" "simd"] @type.builtin)
(struct_literal type: (identifier) @type)
(struct_pattern (identifier) @type)
(result_literal "Result" @type.builtin)
[
  (struct_decl name: (identifier) @type)
  (opaque_decl name: (identifier) @type)
  (enum_decl name: (identifier) @type)
  (trait_decl name: (identifier) @type)
  (assoc_decl name: (identifier) @type)
  (unit_decl name: (identifier) @type)
  (rules_decl name: (identifier) @type)
  (generic_param name: (identifier) @type)
]
(limit_attr (identifier) @type)

; Names

(mod_decl name: (identifier) @module)
(use_decl alias: (identifier) @module)
(error_decl name: (identifier) @constant)
(fail_stmt (expr (identifier) @constant))
(enum_variant name: (identifier) @constant)
(func_decl name: (identifier) @function)
(extern_fn name: (identifier) @function)
(call_expr function: (expr (identifier) @function.call))
(call_expr function: (expr (generic_call function: (expr (identifier) @function.call))))
(call_expr function: (expr (member_expr member: (identifier) @function.method.call)))
(macro_decl name: (identifier) @function.macro)
(builtin_expr "#" @function.macro name: (identifier) @function.macro)
(attribute ["#" "[" "]"] @attribute name: (identifier) @attribute)
(param name: (identifier) @variable.parameter)
(variadic_param name: (identifier) @variable.parameter)
(macro_decl parameter: (identifier) @variable.parameter)
(field_decl name: (identifier) @property)
(field_init name: (identifier) @property)
(member_expr member: (identifier) @property)
(label name: (identifier) @label)
[
  (break_stmt label: (identifier) @label)
  (continue_stmt label: (identifier) @label)
  (fall_stmt label: (identifier) @label)
]

; Keywords

(memory_qualifier) @keyword.storage
["pub" "opaque" "inline" "noinline" "move"] @keyword.modifier
["mod" "struct" "enum" "trait" "impl" "error" "extern" "assoc" "macro" "unit" "Rules" "limit" "where" "with" "as" "in" "is" "on" "dyn"] @keyword
"func" @keyword.function
"use" @keyword.import
["if" "else" "pick" "then" "end" "fall" "give"] @keyword.conditional
["while" "when" "for" "loop" "till" "break" "continue"] @keyword.repeat
["pass" "return" "exit" "relay" "defer"] @keyword.return
["fail" "fails" "never" "is_err" "drop" "raw" "discard"] @keyword.exception
["requires" "ensures" "invariant" "decreases" "unbounded" "prove" "assert_static" "pure" "gives" "comptime"] @keyword.directive
["async" "await" "thread" "joins" "acquires"] @keyword.coroutine

; Operators and punctuation

(compound_assign) @operator
[
  "=" "+" "-" "*" "/" "%" "+%" "-%" "*%"
  "==" "!=" "<=" ">=" "<=>" "&&" "||" "!" "~" "&" "|" "^" "<<" ">>"
  "?" "??" "?!" "??!" "?|" "?." "!!!" "_?" "_!" "_~" "_^"
  "$$m" "$$i" "@" "<-" "->" "=>" "=>!" "|>" "<|" ".." "..." "..*" "..^" "::"
] @operator
(binary_expr ["<" ">"] @operator)
(rules_decl ["<" ">"] @punctuation.bracket)
(limit_attr ["<" ">"] @punctuation.bracket)
(generic_params ["<" ">"] @punctuation.bracket)
(type_args ["<" ">"] @punctuation.bracket)
["(" ")" "[" "]" "{" "}"] @punctuation.bracket
[";" ":" "," "."] @punctuation.delimiter
(template_string "&{" @punctuation.special)
(template_string "}" @punctuation.special)
