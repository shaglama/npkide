#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
#[repr(u16)]
pub enum SyntaxKind {
    // Trivia & special
    Whitespace = 0,
    LineComment,
    BlockComment,
    Error,

    // Identifiers, keywords & literals
    Ident,
    Keyword,
    IntLit,
    FloatLit,
    InvalidPrefixNum,
    StringLit,
    TemplateString,
    CharLit,

    // Multi-char Nitpick operators
    DropOp,        // _?
    RawOp,         // _!
    DiscardOp,     // _~
    RelayOp,       // _^
    BorrowMut,     // $$m
    BorrowImm,     // $$i
    TrapPanic,     // !!!
    TrapUnwrap,    // ?!
    DefaultUnwrap, // ?|
    CastUnchecked, // =>!
    CastWide,      // =>
    DerefOp,       // <-
    FatPtr,        // ->
    DotDotDot,     // ...
    DotDot,        // ..
    EqEq,
    BangEq,
    LtEq,
    GtEq,
    AmpAmp,
    PipePipe,
    Shl,
    Shr,
    ShlEq,
    ShrEq,
    PlusEq,
    MinusEq,
    StarEq,
    SlashEq,
    PercentEq,
    AmpEq,
    PipeEq,
    CaretEq,
    PlusPercentEq,  // +%=
    MinusPercentEq, // -%=
    StarPercentEq,  // *%=
    PlusPercent,    // +%
    MinusPercent,   // -%
    StarPercent,    // *%
    DotDotStar,     // ..*
    DotDotCaret,    // ..^
    Spaceship,      // <=>
    CoalesceTrap,   // ??!
    Coalesce,       // ??
    QuestionDot,    // ?.
    PipeRight,      // |>
    PipeLeft,       // <|
    PlusPlus,       // ++
    MinusMinus,     // --

    // Single-char punctuation & operators
    LParen,
    RParen,
    LBrace,
    RBrace,
    LBracket,
    RBracket,
    LAngle,
    RAngle,
    Semi,
    Colon,
    Comma,
    Dot,
    Eq,
    Plus,
    Minus,
    Star,
    Slash,
    Percent,
    Bang,
    Question,
    Amp,
    Pipe,
    Caret,
    Tilde,
    At,
    Dollar,
    Hash,
    Backslash,

    // Composite CST nodes
    SourceFile,
    ModDecl,
    UseDecl,
    ErrorDecl,
    RulesDecl,
    FuncDecl,
    StructDecl,
    EnumDecl,
    TraitDecl,
    ImplDecl,
    ExternDecl,
    UnitDecl,
    MacroDecl,
    ParamList,
    ContractClause,
    Block,
    PickStmt,
    PickArm,
    LoopStmt,
    IfStmt,
    DeferStmt,
    Stmt,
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
        match raw.0 {
            0 => SyntaxKind::Whitespace,
            1 => SyntaxKind::LineComment,
            2 => SyntaxKind::BlockComment,
            3 => SyntaxKind::Error,
            4 => SyntaxKind::Ident,
            5 => SyntaxKind::Keyword,
            6 => SyntaxKind::IntLit,
            7 => SyntaxKind::FloatLit,
            8 => SyntaxKind::InvalidPrefixNum,
            9 => SyntaxKind::StringLit,
            10 => SyntaxKind::TemplateString,
            11 => SyntaxKind::CharLit,
            12 => SyntaxKind::DropOp,
            13 => SyntaxKind::RawOp,
            14 => SyntaxKind::DiscardOp,
            15 => SyntaxKind::RelayOp,
            16 => SyntaxKind::BorrowMut,
            17 => SyntaxKind::BorrowImm,
            18 => SyntaxKind::TrapPanic,
            19 => SyntaxKind::TrapUnwrap,
            20 => SyntaxKind::DefaultUnwrap,
            21 => SyntaxKind::CastUnchecked,
            22 => SyntaxKind::CastWide,
            23 => SyntaxKind::DerefOp,
            24 => SyntaxKind::FatPtr,
            25 => SyntaxKind::DotDotDot,
            26 => SyntaxKind::DotDot,
            27 => SyntaxKind::EqEq,
            28 => SyntaxKind::BangEq,
            29 => SyntaxKind::LtEq,
            30 => SyntaxKind::GtEq,
            31 => SyntaxKind::AmpAmp,
            32 => SyntaxKind::PipePipe,
            33 => SyntaxKind::Shl,
            34 => SyntaxKind::Shr,
            35 => SyntaxKind::ShlEq,
            36 => SyntaxKind::ShrEq,
            37 => SyntaxKind::PlusEq,
            38 => SyntaxKind::MinusEq,
            39 => SyntaxKind::StarEq,
            40 => SyntaxKind::SlashEq,
            41 => SyntaxKind::PercentEq,
            42 => SyntaxKind::AmpEq,
            43 => SyntaxKind::PipeEq,
            44 => SyntaxKind::CaretEq,
            45 => SyntaxKind::PlusPercentEq,
            46 => SyntaxKind::MinusPercentEq,
            47 => SyntaxKind::StarPercentEq,
            48 => SyntaxKind::PlusPercent,
            49 => SyntaxKind::MinusPercent,
            50 => SyntaxKind::StarPercent,
            51 => SyntaxKind::DotDotStar,
            52 => SyntaxKind::DotDotCaret,
            53 => SyntaxKind::Spaceship,
            54 => SyntaxKind::CoalesceTrap,
            55 => SyntaxKind::Coalesce,
            56 => SyntaxKind::QuestionDot,
            57 => SyntaxKind::PipeRight,
            58 => SyntaxKind::PipeLeft,
            59 => SyntaxKind::PlusPlus,
            60 => SyntaxKind::MinusMinus,
            61 => SyntaxKind::LParen,
            62 => SyntaxKind::RParen,
            63 => SyntaxKind::LBrace,
            64 => SyntaxKind::RBrace,
            65 => SyntaxKind::LBracket,
            66 => SyntaxKind::RBracket,
            67 => SyntaxKind::LAngle,
            68 => SyntaxKind::RAngle,
            69 => SyntaxKind::Semi,
            70 => SyntaxKind::Colon,
            71 => SyntaxKind::Comma,
            72 => SyntaxKind::Dot,
            73 => SyntaxKind::Eq,
            74 => SyntaxKind::Plus,
            75 => SyntaxKind::Minus,
            76 => SyntaxKind::Star,
            77 => SyntaxKind::Slash,
            78 => SyntaxKind::Percent,
            79 => SyntaxKind::Bang,
            80 => SyntaxKind::Question,
            81 => SyntaxKind::Amp,
            82 => SyntaxKind::Pipe,
            83 => SyntaxKind::Caret,
            84 => SyntaxKind::Tilde,
            85 => SyntaxKind::At,
            86 => SyntaxKind::Dollar,
            87 => SyntaxKind::Hash,
            88 => SyntaxKind::Backslash,
            89 => SyntaxKind::SourceFile,
            90 => SyntaxKind::ModDecl,
            91 => SyntaxKind::UseDecl,
            92 => SyntaxKind::ErrorDecl,
            93 => SyntaxKind::RulesDecl,
            94 => SyntaxKind::FuncDecl,
            95 => SyntaxKind::StructDecl,
            96 => SyntaxKind::EnumDecl,
            97 => SyntaxKind::TraitDecl,
            98 => SyntaxKind::ImplDecl,
            99 => SyntaxKind::ExternDecl,
            100 => SyntaxKind::UnitDecl,
            101 => SyntaxKind::MacroDecl,
            102 => SyntaxKind::ParamList,
            103 => SyntaxKind::ContractClause,
            104 => SyntaxKind::Block,
            105 => SyntaxKind::PickStmt,
            106 => SyntaxKind::PickArm,
            107 => SyntaxKind::LoopStmt,
            108 => SyntaxKind::IfStmt,
            109 => SyntaxKind::DeferStmt,
            110 => SyntaxKind::Stmt,
            _ => SyntaxKind::Error,
        }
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

    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Whitespace => "WHITESPACE",
            Self::LineComment => "LINE_COMMENT",
            Self::BlockComment => "BLOCK_COMMENT",
            Self::Error => "ERROR",
            Self::Ident => "IDENT",
            Self::Keyword => "KEYWORD",
            Self::IntLit => "INT_LIT",
            Self::FloatLit => "FLOAT_LIT",
            Self::InvalidPrefixNum => "INVALID_PREFIX_NUM",
            Self::StringLit => "STRING_LIT",
            Self::TemplateString => "TEMPLATE_STRING",
            Self::CharLit => "CHAR_LIT",
            Self::DropOp => "OP_DROP",
            Self::RawOp => "OP_RAW",
            Self::DiscardOp => "OP_DISCARD",
            Self::RelayOp => "OP_RELAY",
            Self::BorrowMut => "OP_BORROW_MUT",
            Self::BorrowImm => "OP_BORROW_IMM",
            Self::TrapPanic => "OP_TRAP_PANIC",
            Self::TrapUnwrap => "OP_TRAP_UNWRAP",
            Self::DefaultUnwrap => "OP_DEFAULT_UNWRAP",
            Self::CastUnchecked => "OP_CAST_UNCHECKED",
            Self::CastWide => "OP_CAST_WIDE",
            Self::DerefOp => "OP_DEREF",
            Self::FatPtr => "OP_FAT_PTR",
            Self::DotDotDot => "DOT_DOT_DOT",
            Self::DotDot => "DOT_DOT",
            Self::EqEq => "EQ_EQ",
            Self::BangEq => "BANG_EQ",
            Self::LtEq => "LT_EQ",
            Self::GtEq => "GT_EQ",
            Self::AmpAmp => "AMP_AMP",
            Self::PipePipe => "PIPE_PIPE",
            Self::Shl => "SHL",
            Self::Shr => "SHR",
            Self::ShlEq => "SHL_EQ",
            Self::ShrEq => "SHR_EQ",
            Self::PlusEq => "PLUS_EQ",
            Self::MinusEq => "MINUS_EQ",
            Self::StarEq => "STAR_EQ",
            Self::SlashEq => "SLASH_EQ",
            Self::PercentEq => "PERCENT_EQ",
            Self::AmpEq => "AMP_EQ",
            Self::PipeEq => "PIPE_EQ",
            Self::CaretEq => "CARET_EQ",
            Self::PlusPercentEq => "PLUS_PERCENT_EQ",
            Self::MinusPercentEq => "MINUS_PERCENT_EQ",
            Self::StarPercentEq => "STAR_PERCENT_EQ",
            Self::PlusPercent => "PLUS_PERCENT",
            Self::MinusPercent => "MINUS_PERCENT",
            Self::StarPercent => "STAR_PERCENT",
            Self::DotDotStar => "DOT_DOT_STAR",
            Self::DotDotCaret => "DOT_DOT_CARET",
            Self::Spaceship => "SPACESHIP",
            Self::CoalesceTrap => "OP_COALESCE_TRAP",
            Self::Coalesce => "OP_COALESCE",
            Self::QuestionDot => "OP_QUESTION_DOT",
            Self::PipeRight => "OP_PIPE_RIGHT",
            Self::PipeLeft => "OP_PIPE_LEFT",
            Self::PlusPlus => "PLUS_PLUS",
            Self::MinusMinus => "MINUS_MINUS",
            Self::LParen => "L_PAREN",
            Self::RParen => "R_PAREN",
            Self::LBrace => "L_BRACE",
            Self::RBrace => "R_BRACE",
            Self::LBracket => "L_BRACKET",
            Self::RBracket => "R_BRACKET",
            Self::LAngle => "L_ANGLE",
            Self::RAngle => "R_ANGLE",
            Self::Semi => "SEMI",
            Self::Colon => "COLON",
            Self::Comma => "COMMA",
            Self::Dot => "DOT",
            Self::Eq => "EQ",
            Self::Plus => "PLUS",
            Self::Minus => "MINUS",
            Self::Star => "STAR",
            Self::Slash => "SLASH",
            Self::Percent => "PERCENT",
            Self::Bang => "BANG",
            Self::Question => "QUESTION",
            Self::Amp => "AMP",
            Self::Pipe => "PIPE",
            Self::Caret => "CARET",
            Self::Tilde => "TILDE",
            Self::At => "AT",
            Self::Dollar => "DOLLAR",
            Self::Hash => "HASH",
            Self::Backslash => "BACKSLASH",
            Self::SourceFile => "SOURCE_FILE",
            Self::ModDecl => "MOD_DECL",
            Self::UseDecl => "USE_DECL",
            Self::ErrorDecl => "ERROR_DECL",
            Self::RulesDecl => "RULES_DECL",
            Self::FuncDecl => "FUNC_DECL",
            Self::StructDecl => "STRUCT_DECL",
            Self::EnumDecl => "ENUM_DECL",
            Self::TraitDecl => "TRAIT_DECL",
            Self::ImplDecl => "IMPL_DECL",
            Self::ExternDecl => "EXTERN_DECL",
            Self::UnitDecl => "UNIT_DECL",
            Self::MacroDecl => "MACRO_DECL",
            Self::ParamList => "PARAM_LIST",
            Self::ContractClause => "CONTRACT_CLAUSE",
            Self::Block => "BLOCK",
            Self::PickStmt => "PICK_STMT",
            Self::PickArm => "PICK_ARM",
            Self::LoopStmt => "LOOP_STMT",
            Self::IfStmt => "IF_STMT",
            Self::DeferStmt => "DEFER_STMT",
            Self::Stmt => "STMT",
        }
    }
}
