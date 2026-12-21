/// Defines the kinds once: the enum, each kind's stable name, and the table
/// that turns a raw number from the syntax tree back into a kind.
macro_rules! syntax_kinds {
    ($($(#[$meta:meta])* $name:ident => $text:literal,)+) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
        #[repr(u16)]
        pub enum SyntaxKind {
            $($(#[$meta])* $name,)+
        }

        impl SyntaxKind {
            /// Every kind, in declaration order, so a kind's number is its index.
            pub const ALL: &'static [SyntaxKind] = &[$(SyntaxKind::$name,)+];

            pub const fn as_str(self) -> &'static str {
                match self {
                    $(Self::$name => $text,)+
                }
            }
        }
    };
}

syntax_kinds! {
    // Trivia & special
    Whitespace => "WHITESPACE",
    LineComment => "LINE_COMMENT",
    BlockComment => "BLOCK_COMMENT",
    Error => "ERROR",

    // Identifiers, keywords & literals
    Ident => "IDENT",
    Keyword => "KEYWORD",
    IntLit => "INT_LIT",
    FloatLit => "FLOAT_LIT",
    InvalidPrefixNum => "INVALID_PREFIX_NUM",
    StringLit => "STRING_LIT",
    RawStringLit => "RAW_STRING_LIT", // r"…"
    BlockStringLit => "BLOCK_STRING_LIT", // """…"""
    TemplateString => "TEMPLATE_STRING",
    CharLit => "CHAR_LIT",

    // Multi-char Nitpick operators
    DropOp => "OP_DROP", // _?
    RawOp => "OP_RAW", // _!
    DiscardOp => "OP_DISCARD", // _~
    RelayOp => "OP_RELAY", // _^
    BorrowMut => "OP_BORROW_MUT", // $$m
    BorrowImm => "OP_BORROW_IMM", // $$i
    TrapPanic => "OP_TRAP_PANIC", // !!!
    TrapUnwrap => "OP_TRAP_UNWRAP", // ?!
    DefaultUnwrap => "OP_DEFAULT_UNWRAP", // ?|
    CastUnchecked => "OP_CAST_UNCHECKED", // =>!
    CastWide => "OP_CAST_WIDE", // =>
    DerefOp => "OP_DEREF", // <-
    FatPtr => "OP_FAT_PTR", // ->
    DotDotDot => "DOT_DOT_DOT", // ...
    DotDot => "DOT_DOT", // ..
    DotDotStar => "DOT_DOT_STAR", // ..* (variadic parameter)
    DotDotCaret => "DOT_DOT_CARET", // ..^ (spread)
    EqEq => "EQ_EQ",
    BangEq => "BANG_EQ",
    LtEq => "LT_EQ",
    GtEq => "GT_EQ",
    AmpAmp => "AMP_AMP",
    PipePipe => "PIPE_PIPE",
    Shl => "SHL",
    Shr => "SHR",
    ShlEq => "SHL_EQ",
    ShrEq => "SHR_EQ",
    PlusEq => "PLUS_EQ",
    MinusEq => "MINUS_EQ",
    StarEq => "STAR_EQ",
    SlashEq => "SLASH_EQ",
    PercentEq => "PERCENT_EQ",
    AmpEq => "AMP_EQ",
    PipeEq => "PIPE_EQ",
    CaretEq => "CARET_EQ", // Single-char punctuation & operators
    PlusPlus => "PLUS_PLUS", // ++ (removed from the language, still one token)
    MinusMinus => "MINUS_MINUS", // -- (removed from the language, still one token)
    PlusWrap => "PLUS_WRAP", // +%
    MinusWrap => "MINUS_WRAP", // -%
    StarWrap => "STAR_WRAP", // *%
    PlusWrapEq => "PLUS_WRAP_EQ", // +%=
    MinusWrapEq => "MINUS_WRAP_EQ", // -%=
    StarWrapEq => "STAR_WRAP_EQ", // *%=
    Spaceship => "SPACESHIP", // <=>
    QuestionDot => "QUESTION_DOT", // ?.
    QuestionQuestion => "QUESTION_QUESTION", // ??
    QuestionQuestionBang => "QUESTION_QUESTION_BANG", // ??!
    PipeFwd => "PIPE_FWD", // |>
    PipeBack => "PIPE_BACK", // <|

    // Single-char punctuation & operators
    LParen => "L_PAREN",
    RParen => "R_PAREN",
    LBrace => "L_BRACE",
    RBrace => "R_BRACE",
    LBracket => "L_BRACKET",
    RBracket => "R_BRACKET",
    LAngle => "L_ANGLE",
    RAngle => "R_ANGLE",
    Semi => "SEMI",
    Colon => "COLON",
    Comma => "COMMA",
    Dot => "DOT",
    Eq => "EQ",
    Plus => "PLUS",
    Minus => "MINUS",
    Star => "STAR",
    Slash => "SLASH",
    Percent => "PERCENT",
    Bang => "BANG",
    Question => "QUESTION",
    Amp => "AMP",
    Pipe => "PIPE",
    Caret => "CARET",
    Tilde => "TILDE",
    At => "AT",
    Dollar => "DOLLAR",
    Hash => "HASH",

    // Composite CST nodes
    SourceFile => "SOURCE_FILE",
    ModDecl => "MOD_DECL",
    UseDecl => "USE_DECL",
    ErrorDecl => "ERROR_DECL",
    RulesDecl => "RULES_DECL",
    FuncDecl => "FUNC_DECL",
    StructDecl => "STRUCT_DECL",
    EnumDecl => "ENUM_DECL",
    TraitDecl => "TRAIT_DECL",
    ImplDecl => "IMPL_DECL",
    ExternDecl => "EXTERN_DECL",
    UnitDecl => "UNIT_DECL",
    MacroDecl => "MACRO_DECL",
    ParamList => "PARAM_LIST",
    ContractClause => "CONTRACT_CLAUSE",
    Block => "BLOCK",
    PickStmt => "PICK_STMT",
    PickArm => "PICK_ARM",
    LoopStmt => "LOOP_STMT",
    IfStmt => "IF_STMT",
    DeferStmt => "DEFER_STMT",
    Stmt => "STMT",
}

impl From<SyntaxKind> for rowan::SyntaxKind {
    fn from(kind: SyntaxKind) -> Self {
        Self(kind as u16)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct NitpickLanguage;

impl rowan::Language for NitpickLanguage {
    type Kind = SyntaxKind;

    fn kind_from_raw(raw: rowan::SyntaxKind) -> Self::Kind {
        SyntaxKind::ALL
            .get(usize::from(raw.0))
            .copied()
            .unwrap_or(SyntaxKind::Error)
    }

    fn kind_to_raw(kind: Self::Kind) -> rowan::SyntaxKind {
        kind.into()
    }
}

pub type SyntaxNode = rowan::SyntaxNode<NitpickLanguage>;
pub type SyntaxTokenNode = rowan::SyntaxToken<NitpickLanguage>;

impl SyntaxKind {
    pub const fn is_trivia(self) -> bool {
        matches!(
            self,
            Self::Whitespace | Self::LineComment | Self::BlockComment
        )
    }

    /// Any of the string literal forms: plain, raw, block or template.
    pub const fn is_string_literal(self) -> bool {
        matches!(
            self,
            Self::StringLit | Self::RawStringLit | Self::BlockStringLit | Self::TemplateString
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rowan::Language;

    #[test]
    fn every_kind_round_trips_through_its_raw_number_and_has_a_unique_name() {
        let mut names = std::collections::BTreeSet::new();
        for (index, kind) in SyntaxKind::ALL.iter().enumerate() {
            assert_eq!(*kind as usize, index);
            let raw = NitpickLanguage::kind_to_raw(*kind);
            assert_eq!(NitpickLanguage::kind_from_raw(raw), *kind);
            assert!(
                names.insert(kind.as_str()),
                "duplicate name {}",
                kind.as_str()
            );
        }
        assert_eq!(
            NitpickLanguage::kind_from_raw(rowan::SyntaxKind(u16::MAX)),
            SyntaxKind::Error
        );
    }
}
