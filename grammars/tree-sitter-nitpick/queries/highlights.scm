(line_comment) @comment
(block_comment) @comment
(string_literal) @string
(template_string) @string.special
(number_literal) @number
(invalid_prefix_number) @error
(builtin_type) @type.builtin
(func_decl (identifier) @function)
(struct_decl (identifier) @type)
(enum_decl (identifier) @type)
(trait_decl (identifier) @type)
(error_decl (identifier) @constant)
(rules_decl (identifier) @type.definition)
["wild" "wildx" "fixed" "stack" "arena" "shared_arena" "move" "nodrop" "sealed" "opaque" "NULL"] @keyword.storage
["if" "else" "pick" "while" "when" "for" "loop" "till" "then" "end" "break" "continue" "pass" "fail" "relay" "return" "exit" "defer" "drop" "raw" "discard" "never" "fails"] @keyword.control
["Rules" "limit" "requires" "ensures" "invariant" "decreases" "unbounded" "prove" "assert_static" "old" "result" "pure" "comptime"] @keyword.directive
["async" "await" "thread" "joins" "acquires" "Mutex" "RwLock" "Guard" "RGuard" "Barrier" "Channel" "CondVar" "Future"] @keyword.coroutine
["mod" "use" "pub" "prot" "hidden" "func" "struct" "enum" "trait" "impl" "error" "extern" "derive" "defaults" "assoc" "macro" "inline" "noinline" "where" "with" "as" "in" "is" "on" "cfg" "dyn" "Self" "any"] @keyword
["_?" "_!" "_~" "_^" "$$m" "$$i" "!!" "!!!" "?!" "?|" "=>!" "=>" "<-" "->" "@"] @operator
