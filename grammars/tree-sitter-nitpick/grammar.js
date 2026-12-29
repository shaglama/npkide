/// <reference types="tree-sitter-cli/dsl" />
// Tree-sitter grammar for Nitpick (.npk). The rules follow the compiler's own
// parser (nitpick/src/frontend/parse_*.npk); scripts/check_tree_sitter.py
// holds them to every program at hand. An external scanner reads the text of
// `…&{}…` templates and block comments.

// How tightly each form binds, loosest first, as in parse_expr.npk.
const PREC = {
  fallback: 2, // ?|
  coalesce: 3, // ?? ?! ??!
  or: 4,
  and: 5,
  bitOr: 6,
  bitXor: 7,
  bitAnd: 8,
  equality: 9,
  compare: 10,
  range: 11,
  shift: 12,
  add: 13,
  multiply: 14,
  prefix: 15, // - ! ~ @ <- $$i $$m ..^
  cast: 16,
  pipe: 17,
  result: 18, // raw drop relay await and their sigils
  postfix: 19,
  literal: 20,
};

const WIDTH =
  "(?:[iu](?:8|16|32|64|128|256|512|1024|2048|4096)|f(?:32|64|128)|tbb(?:8|16|32|64|128|256)" +
  "|tfp(?:32|64|128|256)|char(?:8|16|32)|dim256)?";

module.exports = grammar({
  name: "nitpick",

  externals: ($) => [$.template_chars, $.block_comment, $.error_sentinel],

  extras: ($) => [/\s/, $.line_comment, $.block_comment],

  word: ($) => $.identifier,

  conflicts: ($) => [
    // `Name<…>`, `Name[…]` and `(…)` begin a declaration's type and an expression.
    [$.type_expr, $.expr],
    [$.type_expr],
    // `unit` is a type and also begins a unit declaration.
    [$.unit_decl, $.builtin_type],
    [$.type_expr, $.constant_literal],
    // `outer: while` is a label, `Point:p` a declaration.
    [$.type_expr, $.label],
    // `n {` ends an expression before a block, or begins `Point{ x: 1 }`.
    [$.expr, $.struct_literal],
    // `#name();` stands among a macro body's statements and its declarations.
    [$.expr, $.macro_splice],
  ],

  rules: {
    source_file: ($) => repeat($._item),

    _item: ($) =>
      choice(
        $.mod_decl,
        $.use_decl,
        $.error_decl,
        $.rules_decl,
        $.func_decl,
        $.struct_decl,
        $.opaque_decl,
        $.enum_decl,
        $.trait_decl,
        $.impl_decl,
        $.assoc_decl,
        $.extern_decl,
        $.unit_decl,
        $.macro_decl,
        $.macro_splice,
        $.global_decl,
        $.var_decl
      ),

    // The members of a trait, an impl or an inline module.
    item_block: ($) => seq("{", repeat($._item), "}"),

    attribute: ($) =>
      seq("#", "[", name($), optional(seq("(", sepBy(",", $.expr), ")")), "]"),

    // `move` also stands before an expression.
    memory_qualifier: ($) =>
      choice(oneOf("wild", "wildx", "fixed", "stack", "nodrop", "sealed", "hidden"), "move"),

    atomic_ordering: ($) => oneOf("relaxed", "acquire", "release", "acq_rel", "seq_cst"),

    mod_decl: ($) =>
      seq(optional("pub"), "mod", ":", name($), optional(seq("=", $.item_block)), ";"),

    use_decl: ($) =>
      seq(
        optional("pub"),
        "use",
        field("path", choice($.string_literal, $.identifier)),
        repeat(seq(".", $.identifier)),
        optional(
          choice(
            seq(".", "*"),
            seq(".", "{", sepBy1(",", $.identifier), optional(","), "}"),
            seq("as", field("alias", $.identifier))
          )
        ),
        ";"
      ),

    error_decl: ($) =>
      seq(optional("pub"), "error", ":", name($), optional(seq("=", $.expr)), ";"),

    rules_decl: ($) =>
      seq(
        optional("pub"),
        "Rules",
        "<",
        field("type", $.type_expr),
        ">",
        ":",
        name($),
        "=",
        "{",
        sepBy(",", choice($.limit_attr, $.expr)),
        optional(","),
        "}",
        ";"
      ),

    generic_params: ($) => seq("<", sepBy(",", $.generic_param), ">"),

    generic_param: ($) =>
      choice(
        seq("comptime", field("type", $.type_expr), ":", name($)),
        seq(name($), optional(seq(":", sepBy1("&", $.type_expr))))
      ),

    func_decl: ($) =>
      seq(
        repeat($.attribute),
        optional("pub"),
        // In any order: `thread async func:` as well as `async thread func:`.
        repeat(choice("async", "comptime", "thread", "inline", "noinline")),
        "func",
        ":",
        name($),
        optional($.generic_params),
        "=",
        field("result", qualified($)),
        $.param_list,
        repeat($.contract_clause),
        // A trait's method may be a signature alone.
        choice(seq(field("body", $.block), optional(";")), ";")
      ),

    struct_decl: ($) =>
      seq(
        repeat($.attribute),
        optional("pub"),
        "struct",
        ":",
        name($),
        optional($.generic_params),
        "=",
        "{",
        repeat(choice(seq($.field_decl, ";"), $.macro_splice)),
        "}",
        optional(";")
      ),

    opaque_decl: ($) => seq(optional("pub"), "opaque", "struct", ":", name($), ";"),

    field_decl: ($) =>
      seq(
        repeat($.memory_qualifier),
        optional($.limit_attr),
        field("type", $.type_expr),
        ":",
        name($),
        optional(seq("=", $.expr))
      ),

    limit_attr: ($) =>
      seq("limit", "<", $.identifier, optional(seq(".", $.identifier)), ">"),

    enum_decl: ($) =>
      seq(
        repeat($.attribute),
        optional("pub"),
        "enum",
        ":",
        name($),
        optional($.generic_params),
        "=",
        "{",
        repeat(choice($.enum_variant, $.macro_splice)),
        "}",
        optional(";")
      ),

    enum_variant: ($) =>
      seq(
        name($),
        optional(choice(seq("(", sepBy(",", qualified($)), ")"), seq("=", $.expr))),
        ";"
      ),

    trait_decl: ($) =>
      seq(
        repeat($.attribute),
        optional("pub"),
        "trait",
        ":",
        name($),
        optional($.generic_params),
        "=",
        optional(seq(sepBy1("&", $.type_expr), optional("&"))),
        $.item_block,
        optional(";")
      ),

    impl_decl: ($) =>
      seq(
        repeat($.attribute),
        optional("pub"),
        "impl",
        ":",
        optional(seq($.generic_params, ":")),
        field("type", $.type_expr),
        optional(seq(":", field("trait", $.type_expr))),
        "=",
        $.item_block,
        optional(";")
      ),

    assoc_decl: ($) => seq("assoc", ":", name($), optional(seq("=", qualified($))), ";"),

    extern_decl: ($) =>
      seq(
        optional("pub"),
        "extern",
        ":",
        optional($.string_literal),
        "=",
        "{",
        repeat(choice($.extern_fn, $.opaque_decl)),
        "}",
        optional(";")
      ),

    extern_fn: ($) =>
      seq(
        "func",
        ":",
        name($),
        "=",
        field("result", qualified($)),
        "(",
        optional(choice("..*", seq(sepBy1(",", $.param), optional(seq(",", "..*"))))),
        ")",
        optional(
          choice(
            seq("never", "fails"),
            seq("fails", "on", $.expr, optional(seq("with", $.identifier)))
          )
        ),
        ";"
      ),

    unit_decl: ($) =>
      seq(optional("pub"), "unit", ":", name($), "=", $.expr, ";"),

    macro_decl: ($) =>
      seq(
        repeat($.attribute),
        optional("pub"),
        "macro",
        ":",
        name($),
        "=",
        "(",
        sepBy(",", field("parameter", $.identifier)),
        ")",
        choice($.block, $.macro_items),
        optional(";")
      ),

    // A macro's body is statements, or declarations, and never both.
    macro_items: ($) =>
      seq(
        "{",
        repeat1(
          choice(
            $.mod_decl,
            $.use_decl,
            $.error_decl,
            $.rules_decl,
            $.func_decl,
            $.struct_decl,
            $.enum_decl,
            $.trait_decl,
            $.impl_decl,
            $.extern_decl,
            $.macro_splice
          )
        ),
        "}"
      ),

    macro_splice: ($) => seq($.builtin_expr, ";"),

    param_list: ($) => seq("(", sepBy(",", choice($.param, $.variadic_param)), ")"),

    variadic_param: ($) => seq("..*", field("type", $.type_expr), ":", name($)),

    param: ($) =>
      seq(
        repeat($.memory_qualifier),
        optional($.limit_attr),
        field("type", $.type_expr),
        ":",
        optional("_~"),
        name($)
      ),

    contract_clause: ($) =>
      choice(
        seq("never", "fails"),
        "pure",
        "gives",
        seq("acquires", optional("<="), $.expr),
        seq(choice("requires", "ensures", "decreases", "joins"), $.expr)
      ),

    // What a loop promises, written before its body.
    loop_contract: ($) =>
      choice(seq("decreases", $.expr), "unbounded", seq("invariant", sepBy1(",", $.expr))),

    block: ($) => seq("{", repeat($._stmt), "}"),

    _stmt: ($) =>
      choice(
        $.block,
        $.var_decl,
        $.pick_stmt,
        $._loop,
        seq($.label, $._loop),
        $.if_stmt,
        $.defer_stmt,
        $.pass_stmt,
        $.fail_stmt,
        $.return_stmt,
        $.exit_stmt,
        $.break_stmt,
        $.continue_stmt,
        $.fall_stmt,
        $.give_stmt,
        $.prove_stmt,
        $.assign_stmt,
        $.expr_stmt
      ),

    _loop: ($) => choice($.while_stmt, $.when_stmt, $.for_stmt, $.loop_stmt, $.till_stmt),

    label: ($) => seq(name($), ":"),

    global_decl: ($) =>
      seq(
        "pub",
        repeat($.memory_qualifier),
        field("type", $.type_expr),
        ":",
        name($),
        optional(seq("=", field("value", $.expr))),
        ";"
      ),

    var_decl: ($) =>
      seq(
        repeat($.attribute),
        repeat($.memory_qualifier),
        optional($.limit_attr),
        field("type", $.type_expr),
        ":",
        optional("_~"),
        name($),
        optional(seq("=", field("value", $.expr))),
        ";"
      ),

    // At the start of a statement `pick` is always the statement.
    pick_stmt: ($) => prec(1, seq("pick", "(", $.expr, ")", "{", repeat($.pick_arm), "}")),

    pick_expr: ($) => seq("pick", "(", $.expr, ")", "{", repeat($.pick_arm), "}"),

    pick_arm: ($) =>
      choice(
        seq("ERR", ":", $.block, optional(",")),
        seq(
          optional($.label),
          "(",
          choice("*", $.struct_pattern, sepBy1(",", $.expr)),
          ")",
          optional(seq("where", "(", $.expr, ")")),
          $.block,
          optional(",")
        )
      ),

    struct_pattern: ($) =>
      seq($.identifier, "{", sepBy(",", $.identifier), optional(","), "}"),

    while_stmt: ($) => seq("while", "(", $.expr, ")", repeat($.loop_contract), $.block),

    when_stmt: ($) =>
      prec.right(
        seq(
          "when",
          "(",
          $.expr,
          ")",
          repeat($.loop_contract),
          $.block,
          optional(seq("then", $.block)),
          optional(seq("end", $.block))
        )
      ),

    for_stmt: ($) =>
      seq(
        "for",
        "(",
        field("type", $.type_expr),
        ":",
        name($),
        "in",
        $.expr,
        ")",
        repeat($.loop_contract),
        $.block
      ),

    loop_stmt: ($) =>
      seq("loop", "(", sepBy1(",", $.expr), ")", repeat($.loop_contract), $.block),

    till_stmt: ($) =>
      seq("till", "(", sepBy1(",", $.expr), ")", repeat($.loop_contract), $.block),

    if_stmt: ($) =>
      // An `else` belongs to the nearest `if`.
      prec.right(
        seq("if", "(", $.expr, ")", $.block, optional(seq("else", choice($.if_stmt, $.block))))
      ),

    defer_stmt: ($) => seq("defer", $.block),

    pass_stmt: ($) => seq("pass", optional($.expr), ";"),

    fail_stmt: ($) => seq("fail", $.expr, ";"),

    return_stmt: ($) => seq("return", optional($.expr), ";"),

    exit_stmt: ($) => seq("exit", $.expr, ";"),

    break_stmt: ($) => seq("break", optional(field("label", $.identifier)), ";"),

    continue_stmt: ($) => seq("continue", optional(field("label", $.identifier)), ";"),

    // The arm of a `pick` that runs next.
    fall_stmt: ($) => seq("fall", field("label", $.identifier), ";"),

    // The value of a `pick` that is an expression.
    give_stmt: ($) => seq("give", $.expr, ";"),

    prove_stmt: ($) => seq(choice("prove", "assert_static"), "(", $.expr, ")", ";"),

    // Not an expression, so it does not chain.
    assign_stmt: ($) =>
      seq(
        field("left", $.expr),
        choice("=", $.compound_assign),
        field("right", $.expr),
        ";"
      ),

    compound_assign: ($) =>
      oneOf("+=", "-=", "*=", "/=", "%=", "&=", "|=", "^=", "<<=", ">>=", "+%=", "-%=", "*%="),

    expr_stmt: ($) => seq($.expr, ";"),

    type_expr: ($) => {
      const suffix = choice("->", "?", seq("[", optional($.expr), "]"), seq(".", $.identifier));
      const word = choice(
        $.builtin_type,
        $.concurrency_type,
        "Self",
        "any",
        "arena",
        "shared_arena",
        "atomic",
        "simd"
      );
      return choice(
        // A bare name has no associativity: before `:` it may also be a label.
        $.identifier,
        prec.right(seq($.identifier, $.type_args, repeat(suffix))),
        prec.right(seq($.identifier, repeat1(suffix))),
        prec.right(seq(word, optional($.type_args), repeat(suffix))),
        prec.right(seq("dyn", sepBy1("&", $.type_expr))),
        prec.right(seq("(", qualified($), ")", repeat(suffix))),
        prec.right(
          seq(
            "func",
            qualified($),
            "(",
            sepBy(",", qualified($)),
            ")",
            optional(seq("never", "fails")),
            repeat(suffix)
          )
        )
      );
    },

    // Types, and compile-time values such as the level in `Mutex<Config, 2>`.
    type_args: ($) => seq("<", sepBy(",", choice(qualified($), $.const_arg, $.builtin_expr)), ">"),

    const_arg: ($) =>
      choice($.number_literal, $.boolean_literal, seq("-", $.number_literal), seq("(", $.expr, ")")),

    expr: ($) =>
      choice(
        $.template_string,
        $.block_string,
        $.raw_string,
        $.string_literal,
        $.char_literal,
        $.number_literal,
        $.dimensioned_literal,
        $.invalid_prefix_number,
        $.boolean_literal,
        $.constant_literal,
        $.atomic_ordering,
        $.checked_value,
        $.struct_literal,
        $.result_literal,
        $.array_literal,
        $.unary_result_expr,
        $.binary_expr,
        $.cast_expr,
        $.conditional_expr,
        $.comptime_expr,
        $.builtin_expr,
        $.pick_expr,
        $.call_expr,
        $.generic_call,
        $.member_expr,
        $.index_expr,
        $.identifier,
        seq("(", $.expr, ")")
      ),

    boolean_literal: ($) => choice("true", "false"),

    constant_literal: ($) => choice(oneOf("NIL", "NULL", "old", "result"), "ERR", "Self"),

    // `$`: the value a rule or a counted loop speaks of.
    checked_value: ($) => "$",

    struct_literal: ($) =>
      seq(field("type", $.identifier), "{", sepBy1(",", $.field_init), optional(","), "}"),

    result_literal: ($) =>
      prec(PREC.literal, seq("Result", "{", sepBy(",", $.field_init), optional(","), "}")),

    field_init: ($) => seq(name($), ":", field("value", $.expr)),

    array_literal: ($) => seq("[", sepBy(",", $.expr), optional(","), "]"),

    unary_result_expr: ($) =>
      choice(
        prec.right(
          PREC.prefix,
          seq(choice("$$m", "$$i", "@", "<-", "!!!", "!", "-", "~", "..^"), $.expr)
        ),
        prec.right(
          PREC.result,
          seq(
            choice(
              "_?",
              "_!",
              "_~",
              "_^",
              "await",
              "relay",
              "move",
              "drop",
              "raw",
              "discard",
              "is_err"
            ),
            $.expr
          )
        )
      ),

    binary_expr: ($) =>
      choice(
        prec.left(PREC.fallback, seq($.expr, "?|", $.expr)),
        prec.left(PREC.coalesce, seq($.expr, choice("??", "?!", "??!"), $.expr)),
        prec.left(PREC.or, seq($.expr, "||", $.expr)),
        prec.left(PREC.and, seq($.expr, "&&", $.expr)),
        prec.left(PREC.bitOr, seq($.expr, "|", $.expr)),
        prec.left(PREC.bitXor, seq($.expr, "^", $.expr)),
        prec.left(PREC.bitAnd, seq($.expr, "&", $.expr)),
        prec.left(PREC.equality, seq($.expr, choice("==", "!="), $.expr)),
        prec.left(PREC.compare, seq($.expr, choice("<", "<=", ">", ">=", "<=>"), $.expr)),
        prec.left(PREC.range, seq($.expr, choice("..", "..."), $.expr)),
        prec.left(PREC.shift, seq($.expr, choice("<<", ">>"), $.expr)),
        prec.left(PREC.add, seq($.expr, choice("+", "-", "+%", "-%"), $.expr)),
        prec.left(PREC.multiply, seq($.expr, choice("*", "/", "%", "*%"), $.expr)),
        prec.left(PREC.pipe, seq($.expr, choice("|>", "<|"), $.expr))
      ),

    cast_expr: ($) => prec.left(PREC.cast, seq($.expr, choice("=>", "=>!"), field("type", qualified($)))),

    // `is (condition) : then : otherwise`
    conditional_expr: ($) =>
      prec.right(seq("is", "(", $.expr, ")", ":", $.expr, ":", $.expr)),

    comptime_expr: ($) => seq("comptime", "(", $.expr, ")"),

    // `#name<T>(…)`: a compiler builtin or a macro.
    builtin_expr: ($) =>
      prec.right(
        PREC.literal,
        seq("#", name($), optional($.type_args), optional(seq("(", sepBy(",", $.expr), ")")))
      ),

    call_expr: ($) =>
      prec.left(PREC.postfix, seq(field("function", $.expr), "(", sepBy(",", $.expr), ")")),

    // `f::<T>`, before its arguments.
    generic_call: ($) => prec.left(PREC.postfix, seq(field("function", $.expr), "::", $.type_args)),

    member_expr: ($) =>
      prec.left(PREC.postfix, seq($.expr, choice(".", "?."), field("member", $.identifier))),

    index_expr: ($) =>
      prec.left(PREC.postfix, seq($.expr, "[", $.expr, "]")),

    template_string: ($) =>
      seq(
        "`",
        repeat(choice($.template_chars, seq("&{", $.expr, "}"))),
        "`"
      ),

    block_string: ($) => /"""([^"\\]|\\.|"[^"]|""[^"])*"""/,

    // A raw string has no escapes and may span lines.
    raw_string: ($) => /r"[^"]*"/,

    string_literal: ($) => /"([^"\\\n]|\\.)*"/,

    char_literal: ($) => /'([^'\\\n]|\\.)*'/,

    invalid_prefix_number: ($) => /0[xXbBoO][0-9A-Fa-f_]+/,

    number_literal: ($) =>
      choice(
        new RegExp("[0-9][0-9A-Fa-f_]*hex" + WIDTH),
        new RegExp("[01][01_]*bin" + WIDTH),
        new RegExp("[0-7][0-7_]*oct" + WIDTH),
        new RegExp("[01][01Tt_]*(?:tri|ter|t)" + WIDTH),
        new RegExp("[0-4][0-4A-Da-d_]*(?:non|n)" + WIDTH),
        new RegExp("[0-9][0-9_]*[.][0-9][0-9_]*(?:[eE][+-]?[0-9][0-9_]*)?" + WIDTH),
        new RegExp("[0-9][0-9_]*" + WIDTH)
      ),

    // `2.0dim256<Meters>`: a number and its unit.
    dimensioned_literal: ($) =>
      prec(
        PREC.literal,
        seq(
          token(prec(1, /[0-9][0-9_]*([.][0-9][0-9_]*([eE][+-]?[0-9][0-9_]*)?)?dim256</)),
          $.identifier,
          ">"
        )
      ),

    concurrency_type: ($) =>
      oneOf("Mutex", "RwLock", "Guard", "RGuard", "Barrier", "Channel", "CondVar", "Future"),

    // `unit` also begins a declaration.
    builtin_type: ($) =>
      choice(
        oneOf(
          "bool", "char8", "char16", "char32", "string", "cstring", "buffer", "array", "range",
          "complex", "dim256", "fd", "gid", "pid", "tid", "uid", "fmode", "mflags", "oflags", "prot",
          "trit", "tryte", "nit", "nyte", "Handle", "OwnedFd", "Optional",
          "int8", "int16", "int32", "int64", "int128", "int256", "int512", "int1024", "int2048", "int4096",
          "uint8", "uint16", "uint32", "uint64", "uint128", "uint256", "uint512", "uint1024", "uint2048", "uint4096",
          "flt32", "flt64", "flt128", "flt256", "flt512",
          "frac8", "frac16", "frac32", "frac64",
          "tbb8", "tbb16", "tbb32", "tbb64", "tbb128", "tbb256",
          "tfp32", "tfp64", "tfp128", "tfp256"
        ),
        "Result",
        "unit"
      ),

    identifier: ($) => /[A-Za-z_][A-Za-z0-9_]*/,

    line_comment: ($) => token(seq("//", /.*/)),
  },
});

// One token for words that always stand for each other. Each word of a plain
// choice() is a token of its own and widens every row of the parser's tables.
function oneOf(...words) {
  return token(choice(...words));
}

// The name a declaration introduces, or the one a use names.
function name($) {
  return field("name", $.identifier);
}

// A type where no name follows it: a cast's target, a return type, a type argument.
function qualified($) {
  return seq(repeat($.memory_qualifier), $.type_expr);
}

function sepBy(sep, rule) {
  return optional(sepBy1(sep, rule));
}

function sepBy1(sep, rule) {
  return seq(rule, repeat(seq(sep, rule)));
}
