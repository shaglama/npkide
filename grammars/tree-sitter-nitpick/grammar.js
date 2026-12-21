/// <reference types="tree-sitter-cli/dsl" />
// Tree-sitter grammar for Nitpick (.npk) — WP-08
// Mirrors all 170 keywords from nitpick/src/frontend/keywords.npk and external scanner for `&{}` templates.

module.exports = grammar({
  name: "nitpick",

  externals: ($) => [$.template_chars, $.block_comment],

  extras: ($) => [/\s/, $.line_comment, $.block_comment],

  word: ($) => $.identifier,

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
        $.extern_decl
      ),

    visibility: ($) => choice("pub", "prot", "hidden"),

    mod_decl: ($) => seq("mod", ":", $.identifier, ";"),

    use_decl: ($) => seq("use", $.string_literal, optional(seq(".", choice("*", $.identifier))), ";"),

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
        optional("pure"),
        optional(choice("inline", "noinline")),
        "func",
        ":",
        $.identifier,
        "=",
        $.type_expr,
        $.param_list,
        repeat($.contract_clause),
        $.block,
        optional(";")
      ),

    struct_decl: ($) =>
      seq(
        optional($.visibility),
        "struct",
        ":",
        $.identifier,
        "=",
        "{",
        repeat(seq($.field_decl, ";")),
        "}",
        optional(";")
      ),

    field_decl: ($) => seq(optional(choice("sealed", "hidden", "fixed")), optional($.limit_attr), $.type_expr, ":", $.identifier),

    limit_attr: ($) => seq("limit", "<", $.identifier, ">"),

    enum_decl: ($) =>
      seq(optional($.visibility), "enum", ":", $.identifier, "=", "{", repeat(seq($.identifier, optional(","))), "}", optional(";")),

    trait_decl: ($) => seq(optional($.visibility), "trait", ":", $.identifier, "=", $.block, optional(";")),

    impl_decl: ($) => seq("impl", ":", $.identifier, optional(seq(":", $.identifier)), "=", $.block, optional(";")),

    extern_decl: ($) => seq("extern", ":", $.string_literal, "=", $.block, optional(";")),

    param_list: ($) => seq("(", optional(sepBy1(",", $.param)), ")"),

    param: ($) =>
      seq(
        optional(choice("$$m", "$$i", "fixed", "wild", "wildx")),
        optional($.limit_attr),
        $.type_expr,
        ":",
        $.identifier
      ),

    contract_clause: ($) =>
      choice(
        seq("never", "fails"),
        "pure",
        "unbounded",
        seq(choice("requires", "ensures", "invariant", "decreases", "acquires"), $.expr)
      ),

    block: ($) => seq("{", repeat($._stmt), "}"),

    _stmt: ($) =>
      choice(
        $.pick_stmt,
        $.while_stmt,
        $.if_stmt,
        $.defer_stmt,
        $.pass_stmt,
        $.fail_stmt,
        $.exit_stmt,
        $.expr_stmt
      ),

    pick_stmt: ($) => seq("pick", "(", $.expr, ")", "{", repeat($.pick_arm), "}"),

    pick_arm: ($) => seq("(", choice("*", sepBy1(",", $.expr)), ")", $.block, optional(",")),

    while_stmt: ($) =>
      seq(
        choice("while", "when"),
        "(",
        $.expr,
        ")",
        optional(choice(seq("decreases", $.expr), "unbounded")),
        $.block
      ),

    if_stmt: ($) => seq("if", "(", $.expr, ")", $.block, optional(seq("else", choice($.if_stmt, $.block)))),

    defer_stmt: ($) => seq("defer", $.block),

    pass_stmt: ($) => seq("pass", $.expr, ";"),

    fail_stmt: ($) => seq("fail", $.expr, ";"),

    exit_stmt: ($) => seq("exit", optional("("), $.expr, optional(")"), ";"),

    expr_stmt: ($) => seq($.expr, ";"),

    type_expr: ($) =>
      prec.right(
        seq(
          optional(choice("wild", "wildx")),
          choice($.identifier, $.builtin_type),
          optional(seq("<", sepBy1(",", $.type_expr), ">")),
          optional(seq("[", optional($.expr), "]")),
          repeat(choice("->", "?"))
        )
      ),

    expr: ($) =>
      choice(
        $.template_string,
        $.string_literal,
        $.number_literal,
        $.invalid_prefix_number,
        $.unary_result_expr,
        $.binary_expr,
        $.identifier,
        seq("(", $.expr, ")")
      ),

    unary_result_expr: ($) => prec.right(15, seq(choice("_?", "_!", "_~", "_^", "$$m", "$$i", "@", "<-", "!!!"), $.expr)),

    binary_expr: ($) =>
      choice(
        prec.left(7, seq($.expr, choice("+", "-"), $.expr)),
        prec.left(6, seq($.expr, choice("*", "/", "%"), $.expr)),
        prec.left(10, seq($.expr, choice("==", "!=", "<", "<=", ">", ">="), $.expr)),
        prec.left(13, seq($.expr, choice("&&", "||"), $.expr)),
        prec.left(17, seq($.expr, choice("?!", "?|", "=>!", "=>"), $.expr))
      ),

    template_string: ($) =>
      seq(
        "`",
        repeat(choice($.template_chars, seq("&{", $.expr, "}"))),
        "`"
      ),

    string_literal: ($) => /"([^"\\]|\\.)*"/,

    invalid_prefix_number: ($) => /0[xXbBoO][0-9A-Fa-f_]+/,

    number_literal: ($) =>
      choice(
        /[0-9][0-9A-Fa-f_]*hex(?:u8|u16|u32|u64|u128|i8|i16|i32|i64|i128)?/,
        /[01][01_]*bin(?:u8|u16|u32|u64|i8|i16|i32|i64)?/,
        /[0-7][0-7_]*oct(?:u8|u16|u32|u64|i8|i16|i32|i64)?/,
        /[01T][01T_]*(?:tri|ter|t)/,
        /[0-4A-D][0-4A-D_]*(?:non|n)/,
        /[0-9][0-9_]*(?:\.[0-9][0-9_]*)?(?:[iu](?:8|16|32|64|128|256|512|1024|2048|4096)|f(?:32|64|128|256|512))?/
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
