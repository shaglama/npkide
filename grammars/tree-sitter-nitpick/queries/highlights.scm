(line_comment) @comment
(block_comment) @comment
(string_literal) @string
(raw_string) @string
(block_string) @string
(char_literal) @character
(template_string) @string.special
(number_literal) @number
(invalid_prefix_number) @error
(boolean_literal) @boolean
(constant_literal) @constant.builtin
(atomic_ordering) @constant.builtin
(builtin_type) @type.builtin
(concurrency_type) @type.builtin
(func_decl (identifier) @function)
(macro_decl (identifier) @function.macro)
(unit_decl (identifier) @type)
(struct_decl (identifier) @type)
(enum_decl (identifier) @type)
(trait_decl (identifier) @type)
(error_decl (identifier) @constant)
(rules_decl (identifier) @type.definition)
["wild" "wildx" "fixed" "stack" "arena" "shared_arena" "move" "nodrop" "sealed" "opaque" "atomic" "simd"] @keyword.storage
["if" "else" "pick" "while" "when" "for" "loop" "till" "then" "end" "break" "continue" "pass" "fail" "relay" "return" "exit" "defer" "drop" "raw" "discard" "fall" "give" "gives" "never" "fails" "is_err"] @keyword.control
["Rules" "limit" "requires" "ensures" "invariant" "decreases" "unbounded" "prove" "assert_static" "pure" "comptime"] @keyword.directive
["async" "await" "thread" "joins" "acquires"] @keyword.coroutine
["mod" "use" "pub" "prot" "hidden" "func" "struct" "enum" "trait" "impl" "error" "extern" "derive" "defaults" "assoc" "macro" "inline" "noinline" "where" "with" "as" "in" "is" "on" "cfg" "dyn" "any"] @keyword
["_?" "_!" "_~" "_^" "$$m" "$$i" "!!!" "?!" "??!" "?|" "??" "?." "=>!" "=>" "<-" "->" "@" "::" ".." "..." "..*" "..^" "<<" ">>" "<<=" ">>=" "+%" "-%" "*%" "+%=" "-%=" "*%=" "<=>" "|>" "<|" "++" "--"] @operator
