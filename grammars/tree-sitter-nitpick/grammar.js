/// <reference types="tree-sitter-cli/dsl" />
// Tree-sitter grammar for Nitpick (.npk)
// Covers all 170 keywords from nitpick/src/frontend/keywords.npk, D-147 literals,
// and an external scanner for `&{}` templates and block comments.

module.exports = grammar({
  name: "nitpick",

  externals: ($) => [$.template_chars, $.block_comment, $.error_sentinel],

  extras: ($) => [/\s/, $.line_comment, $.block_comment],

  word: ($) => $.identifier,

  conflicts: ($) => [
    [$.type_expr, $.expr],
    // `wild`, `wildx` and `dyn` begin a type and also stand before one.
    [$.memory_qualifier, $.type_expr],
    [$.param, $.type_expr],
    [$.field_decl, $.type_expr],
    // `unit` is a type and also begins a unit declaration.
    [$.unit_decl, $.builtin_type],
    [$.type_expr, $.constant_literal],
    [$.exit_stmt, $.expr],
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
        $.enum_decl,
        $.trait_decl,
        $.impl_decl,
        $.extern_decl,
        $.unit_decl,
        $.macro_decl,
        $.var_decl
      ),

    visibility: ($) => choice("pub", "prot", "hidden"),

    memory_qualifier: ($) =>
      choice(
        "wild",
        "wildx",
        "fixed",
        "stack",
        "arena",
        "shared_arena",
        "nodrop",
        "sealed",
        "opaque",
        "atomic",
        "simd"
      ),

    atomic_ordering: ($) =>
      choice("relaxed", "acquire", "release", "acq_rel", "seq_cst"),

    mod_decl: ($) => seq("mod", ":", $.identifier, ";"),

    use_decl: ($) =>
      seq(
        "use",
        $.string_literal,
        optional(seq(".", choice("*", $.identifier))),
        optional(seq("as", $.identifier)),
        ";"
      ),

    error_decl: ($) => seq(optional($.visibility), "error", ":", $.identifier, ";"),

    rules_decl: ($) =>
      seq(
        optional($.visibility),
        "Rules",
        "<",
        $.type_expr,
        ">",
        ":",
        $.identifier,
        "=",
        "{",
        sepBy(",", $.expr),
        "}",
        ";"
      ),

    func_decl: ($) =>
      seq(
        optional($.visibility),
        optional("async"),
        optional("comptime"),
        optional("pure"),
        optional("thread"),
        optional(choice("inline", "noinline")),
        "func",
        ":",
        $.identifier,
        "=",
        $.type_expr,
        $.param_list,
        optional($.where_clause),
        repeat($.contract_clause),
        $.block,
        optional(";")
      ),

    struct_decl: ($) =>
      seq(
        optional($.visibility),
        optional(choice("sealed", "opaque", "simd")),
        "struct",
        ":",
        $.identifier,
        optional(seq("<", sepBy1(",", $.identifier), ">")),
        "=",
        "{",
        repeat(seq($.field_decl, ";")),
        "}",
        optional(seq("derive", "(", sepBy1(",", $.identifier), ")")),
        optional(seq("defaults", $.block)),
        optional(";")
      ),

    field_decl: ($) =>
      seq(
        repeat(choice("sealed", "hidden", "fixed", "nodrop", "wild", "wildx")),
        optional($.limit_attr),
        $.type_expr,
        ":",
        $.identifier,
        optional(seq("=", $.expr))
      ),

    limit_attr: ($) =>
      seq("limit", "<", $.identifier, optional(seq(".", $.identifier)), ">"),

    enum_decl: ($) =>
      seq(
        optional($.visibility),
        "enum",
        ":",
        $.identifier,
        "=",
        "{",
        repeat(seq($.identifier, optional(seq("=", $.expr)), optional(","))),
        "}",
        optional(";")
      ),

    trait_decl: ($) =>
      seq(
        optional($.visibility),
        "trait",
        ":",
        $.identifier,
        "=",
        $.block,
        optional(";")
      ),

    impl_decl: ($) =>
      seq(
        "impl",
        ":",
        $.identifier,
        optional(seq(":", $.identifier)),
        optional($.where_clause),
        "=",
        $.block,
        optional(";")
      ),

    extern_decl: ($) =>
      seq("extern", ":", $.string_literal, "=", $.block, optional(";")),

    unit_decl: ($) =>
      seq(optional($.visibility), "unit", ":", $.identifier, "=", $.expr, ";"),

    macro_decl: ($) =>
      seq(
        optional($.visibility),
        "macro",
        ":",
        $.identifier,
        $.param_list,
        "=",
        $.block,
        optional(";")
      ),

    where_clause: ($) => seq("where", sepBy1(",", $.expr)),

    param_list: ($) => seq("(", optional(sepBy1(",", $.param)), ")"),

    param: ($) =>
      seq(
        repeat(choice("$$m", "$$i", "fixed", "wild", "wildx", "nodrop", "stack", "move")),
        optional($.limit_attr),
        $.type_expr,
        ":",
        optional("_~"),
        $.identifier
      ),

    contract_clause: ($) =>
      choice(
        seq("never", "fails"),
        "pure",
        "unbounded",
        seq(
          choice(
            "requires",
            "ensures",
            "invariant",
            "decreases",
            "acquires",
            "joins",
            "gives",
            "with",
            "on",
            "cfg",
            "assoc"
          ),
          $.expr
        )
      ),

    block: ($) => seq("{", repeat($._stmt), "}"),

    _stmt: ($) =>
      choice(
        $.var_decl,
        $.pick_stmt,
        $.while_stmt,
        $.for_stmt,
        $.loop_stmt,
        $.if_stmt,
        $.defer_stmt,
        $.pass_stmt,
        $.fail_stmt,
        $.relay_stmt,
        $.return_stmt,
        $.exit_stmt,
        $.break_stmt,
        $.continue_stmt,
        $.prove_stmt,
        $.expr_stmt
      ),

    var_decl: ($) =>
      seq(
        repeat($.memory_qualifier),
        optional($.limit_attr),
        $.type_expr,
        ":",
        optional("_~"),
        $.identifier,
        optional(seq("=", $.expr)),
        ";"
      ),

    pick_stmt: ($) => seq("pick", "(", $.expr, ")", "{", repeat($.pick_arm), "}"),

    pick_arm: ($) =>
      seq("(", choice("*", sepBy1(",", $.expr)), ")", $.block, optional(",")),

    while_stmt: ($) =>
      seq(
        choice("while", "when"),
        "(",
        $.expr,
        ")",
        optional(choice(seq("decreases", $.expr), "unbounded")),
        $.block
      ),

    for_stmt: ($) =>
      seq(
        "for",
        "(",
        $.identifier,
        "in",
        $.expr,
        ")",
        optional(choice(seq("decreases", $.expr), "unbounded")),
        $.block
      ),

    loop_stmt: ($) =>
      seq(
        "loop",
        optional(choice(seq("decreases", $.expr), "unbounded")),
        $.block,
        optional(seq("till", "(", $.expr, ")", ";"))
      ),

    if_stmt: ($) =>
      // An `else` belongs to the nearest `if`.
      prec.right(
        seq(
          "if",
          "(",
          $.expr,
          ")",
          optional("then"),
          $.block,
          optional(seq("else", choice($.if_stmt, $.block))),
          optional("end")
        )
      ),

    defer_stmt: ($) => seq("defer", $.block),

    pass_stmt: ($) => seq("pass", $.expr, ";"),

    fail_stmt: ($) => seq("fail", $.expr, ";"),

    relay_stmt: ($) => seq("relay", $.expr, ";"),

    return_stmt: ($) => seq("return", optional($.expr), ";"),

    exit_stmt: ($) => seq("exit", optional("("), $.expr, optional(")"), ";"),

    break_stmt: ($) => seq("break", optional($.expr), ";"),

    continue_stmt: ($) => seq("continue", ";"),

    prove_stmt: ($) =>
      seq(choice("prove", "assert_static", "give", "fall"), $.expr, ";"),

    expr_stmt: ($) => seq($.expr, ";"),

    type_expr: ($) =>
      prec.right(
        seq(
          optional(choice("wild", "wildx", "dyn")),
          choice($.identifier, $.builtin_type, $.concurrency_type, "Self", "any"),
          optional(seq("<", sepBy1(",", $.type_expr), ">")),
          optional(seq("[", optional($.expr), "]")),
          repeat(choice("->", "?"))
        )
      ),

    expr: ($) =>
      choice(
        $.template_string,
        $.block_string,
        $.raw_string,
        $.string_literal,
        $.char_literal,
        $.number_literal,
        $.invalid_prefix_number,
        $.boolean_literal,
        $.constant_literal,
        $.atomic_ordering,
        $.unary_result_expr,
        $.binary_expr,
        $.call_expr,
        $.member_expr,
        $.index_expr,
        $.identifier,
        seq("(", $.expr, ")")
      ),

    boolean_literal: ($) => choice("true", "false"),

    constant_literal: ($) => choice("ERR", "NIL", "NULL", "old", "result", "Self"),

    unary_result_expr: ($) =>
      prec.right(
        14,
        seq(
          choice(
            "_?",
            "_!",
            "_~",
            "_^",
            "$$m",
            "$$i",
            "@",
            "<-",
            "!!!",
            "!",
            "-",
            "~",
            "await",
            "move",
            "drop",
            "raw",
            "discard",
            "is_err"
          ),
          $.expr
        )
      ),

    binary_expr: ($) =>
      choice(
        prec.right(
          1,
          seq(
            $.expr,
            choice(
              "=",
              "+=",
              "-=",
              "*=",
              "/=",
              "%=",
              "&=",
              "|=",
              "^=",
              "<<=",
              ">>=",
              "+%=",
              "-%=",
              "*%="
            ),
            $.expr
          )
        ),
        prec.left(2, seq($.expr, "||", $.expr)),
        prec.left(3, seq($.expr, "&&", $.expr)),
        prec.left(4, seq($.expr, "|", $.expr)),
        prec.left(5, seq($.expr, "^", $.expr)),
        prec.left(6, seq($.expr, "&", $.expr)),
        prec.left(7, seq($.expr, choice("==", "!=", "<=>", "is"), $.expr)),
        prec.left(8, seq($.expr, choice("<", "<=", ">", ">=", "in"), $.expr)),
        prec.left(9, seq($.expr, choice("<<", ">>", "|>", "<|", "..", "...", "..*", "..^"), $.expr)),
        prec.left(10, seq($.expr, choice("+", "-", "+%", "-%", "++", "--"), $.expr)),
        prec.left(11, seq($.expr, choice("*", "/", "%", "*%"), $.expr)),
        prec.left(13, seq($.expr, choice("?!", "??!", "?|", "??", "=>!", "=>", "as"), $.expr))
      ),

    call_expr: ($) =>
      prec.left(15, seq($.expr, "(", sepBy(",", $.expr), ")")),

    member_expr: ($) =>
      prec.left(15, seq($.expr, choice(".", "?.", "::"), $.identifier)),

    index_expr: ($) =>
      prec.left(15, seq($.expr, "[", $.expr, "]")),

    template_string: ($) =>
      seq(
        "`",
        repeat(choice($.template_chars, seq("&{", $.expr, "}"))),
        "`"
      ),

    block_string: ($) => /"""([^"\\]|\\.|"[^"]|""[^"])*"""/,

    raw_string: ($) => choice(/r#"([^"]|"[^#])*"#/, /r"[^"\n]*"/),

    string_literal: ($) => /"([^"\\\n]|\\.)*"/,

    char_literal: ($) => /'([^'\\\n]|\\.)*'/,

    invalid_prefix_number: ($) => /0[xXbBoO][0-9A-Fa-f_]+/,

    number_literal: ($) =>
      choice(
        /[0-9][0-9A-Fa-f_]*hex(?:[iu](?:8|16|32|64|128|256|512|1024|2048|4096))?/,
        /[01][01_]*bin(?:[iu](?:8|16|32|64|128|256|512|1024|2048|4096))?/,
        /[0-7][0-7_]*oct(?:[iu](?:8|16|32|64|128|256|512|1024|2048|4096))?/,
        /[01][01Tt_]*(?:tri|ter|t)/,
        /[0-4][0-4A-Da-d_]*(?:non|n)/,
        /[0-9][0-9_]*(?:\.[0-9][0-9_]*(?:[eE][+-]?[0-9]+)?|[eE][+-]?[0-9]+)(?:(?:f|flt)(?:32|64|128|256|512))?/,
        /[0-9][0-9_]*(?:[iu](?:8|16|32|64|128|256|512|1024|2048|4096)|(?:f|flt)(?:32|64|128|256|512))?/
      ),

    concurrency_type: ($) =>
      choice(
        "Mutex",
        "RwLock",
        "Guard",
        "RGuard",
        "Barrier",
        "Channel",
        "CondVar",
        "Future"
      ),

    builtin_type: ($) =>
      choice(
        "bool", "char8", "char16", "char32", "string", "cstring", "unit", "buffer", "array", "range",
        "complex", "dim256", "fd", "gid", "pid", "tid", "uid", "fmode", "mflags", "oflags",
        "trit", "tryte", "nit", "nyte", "Handle", "OwnedFd", "Optional", "Result",
        "int8", "int16", "int32", "int64", "int128", "int256", "int512", "int1024", "int2048", "int4096",
        "uint8", "uint16", "uint32", "uint64", "uint128", "uint256", "uint512", "uint1024", "uint2048", "uint4096",
        "flt32", "flt64", "flt128", "flt256", "flt512",
        "frac8", "frac16", "frac32", "frac64",
        "tbb8", "tbb16", "tbb32", "tbb64", "tbb128", "tbb256",
        "tfp32", "tfp64", "tfp128", "tfp256"
      ),

    identifier: ($) => /[A-Za-z_][A-Za-z0-9_]*/,

    line_comment: ($) => token(seq("//", /.*/)),
  },
});

function sepBy(sep, rule) {
  return optional(sepBy1(sep, rule));
}

function sepBy1(sep, rule) {
  return seq(rule, repeat(seq(sep, rule)));
}
