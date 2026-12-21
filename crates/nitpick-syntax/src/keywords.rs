//! Exact 170-keyword table mirrored verbatim from `nitpick/src/frontend/keywords.npk`.

pub const KEYWORDS: [&str; 170] = [
    // len 2 (6)
    "as",
    "fd",
    "if",
    "in",
    "is",
    "on",
    // len 3 (17)
    "ERR",
    "NIL",
    "any",
    "cfg",
    "dyn",
    "end",
    "for",
    "gid",
    "mod",
    "nit",
    "old",
    "pid",
    "pub",
    "raw",
    "tid",
    "uid",
    "use",
    // len 4 (30)
    "NULL",
    "Self",
    "bool",
    "drop",
    "else",
    "enum",
    "exit",
    "fail",
    "fall",
    "func",
    "give",
    "impl",
    "int8",
    "loop",
    "move",
    "nyte",
    "pass",
    "pick",
    "prot",
    "pure",
    "simd",
    "tbb8",
    "then",
    "till",
    "trit",
    "true",
    "unit",
    "when",
    "wild",
    "with",
    // len 5 (42)
    "Guard",
    "Mutex",
    "Rules",
    "arena",
    "array",
    "assoc",
    "async",
    "await",
    "break",
    "char8",
    "defer",
    "error",
    "fails",
    "false",
    "fixed",
    "flt32",
    "flt64",
    "fmode",
    "frac8",
    "gives",
    "int16",
    "int32",
    "int64",
    "joins",
    "limit",
    "macro",
    "never",
    "prove",
    "range",
    "relay",
    "stack",
    "tbb16",
    "tbb32",
    "tbb64",
    "tfp32",
    "tfp64",
    "trait",
    "tryte",
    "uint8",
    "where",
    "while",
    "wildx",
    // len 6 (41)
    "Future",
    "Handle",
    "RGuard",
    "Result",
    "RwLock",
    "atomic",
    "buffer",
    "char16",
    "char32",
    "derive",
    "dim256",
    "extern",
    "flt128",
    "flt256",
    "flt512",
    "frac16",
    "frac32",
    "frac64",
    "hidden",
    "inline",
    "int128",
    "int256",
    "int512",
    "is_err",
    "mflags",
    "nodrop",
    "oflags",
    "opaque",
    "result",
    "return",
    "sealed",
    "string",
    "struct",
    "tbb128",
    "tbb256",
    "tfp128",
    "tfp256",
    "thread",
    "uint16",
    "uint32",
    "uint64",
    // len 7 (19)
    "Barrier",
    "Channel",
    "CondVar",
    "OwnedFd",
    "acq_rel",
    "acquire",
    "complex",
    "cstring",
    "discard",
    "ensures",
    "int1024",
    "int2048",
    "int4096",
    "relaxed",
    "release",
    "seq_cst",
    "uint128",
    "uint256",
    "uint512",
    // len 8 (10)
    "Optional",
    "acquires",
    "comptime",
    "continue",
    "defaults",
    "noinline",
    "requires",
    "uint1024",
    "uint2048",
    "uint4096",
    // len 9 (3)
    "decreases",
    "invariant",
    "unbounded",
    // len 12 (1)
    "shared_arena",
    // len 13 (1)
    "assert_static",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeywordCategory {
    Memory,
    Atomic,
    Control,
    Verify,
    Concurrency,
    Modifier,
    BuiltinType,
}

pub fn is_keyword(text: &str) -> bool {
    KEYWORDS.contains(&text)
}

pub fn keyword_category(text: &str) -> Option<KeywordCategory> {
    if !is_keyword(text) {
        return None;
    }
    let cat = match text {
        "wild" | "wildx" | "fixed" | "stack" | "arena" | "shared_arena" | "move" | "nodrop"
        | "sealed" | "opaque" | "NULL" => KeywordCategory::Memory,
        "atomic" | "relaxed" | "acquire" | "release" | "acq_rel" | "seq_cst" => {
            KeywordCategory::Atomic
        }
        "if" | "else" | "pick" | "while" | "when" | "for" | "loop" | "till" | "then" | "end"
        | "break" | "continue" | "pass" | "fail" | "relay" | "return" | "exit" | "defer"
        | "drop" | "raw" | "discard" | "fall" | "give" | "gives" | "never" | "fails" | "is_err"
        | "ERR" | "NIL" | "true" | "false" => KeywordCategory::Control,
        "Rules" | "limit" | "requires" | "ensures" | "invariant" | "decreases" | "unbounded"
        | "prove" | "assert_static" | "old" | "result" | "pure" | "comptime" => {
            KeywordCategory::Verify
        }
        "async" | "await" | "thread" | "joins" | "acquires" | "Mutex" | "RwLock" | "Guard"
        | "RGuard" | "Barrier" | "Channel" | "CondVar" | "Future" => KeywordCategory::Concurrency,
        "mod" | "use" | "pub" | "prot" | "hidden" | "func" | "struct" | "enum" | "trait"
        | "impl" | "error" | "extern" | "derive" | "defaults" | "assoc" | "macro" | "inline"
        | "noinline" | "where" | "with" | "as" | "in" | "is" | "on" | "cfg" | "dyn" | "Self"
        | "any" => KeywordCategory::Modifier,
        _ => KeywordCategory::BuiltinType,
    };
    Some(cat)
}
