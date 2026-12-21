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
            45 => SyntaxKind::LParen,
            46 => SyntaxKind::RParen,
            47 => SyntaxKind::LBrace,
            48 => SyntaxKind::RBrace,
            49 => SyntaxKind::LBracket,
            50 => SyntaxKind::RBracket,
            51 => SyntaxKind::LAngle,
            52 => SyntaxKind::RAngle,
            53 => SyntaxKind::Semi,
            54 => SyntaxKind::Colon,
            55 => SyntaxKind::Comma,
            56 => SyntaxKind::Dot,
            57 => SyntaxKind::Eq,
            58 => SyntaxKind::Plus,
            59 => SyntaxKind::Minus,
            60 => SyntaxKind::Star,
            61 => SyntaxKind::Slash,
            62 => SyntaxKind::Percent,
            63 => SyntaxKind::Bang,
            64 => SyntaxKind::Question,
            65 => SyntaxKind::Amp,
            66 => SyntaxKind::Pipe,
            67 => SyntaxKind::Caret,
            68 => SyntaxKind::Tilde,
            69 => SyntaxKind::At,
            70 => SyntaxKind::Dollar,
            71 => SyntaxKind::Hash,
            72 => SyntaxKind::Backslash,
            73 => SyntaxKind::SourceFile,
            74 => SyntaxKind::ModDecl,
            75 => SyntaxKind::UseDecl,
            76 => SyntaxKind::ErrorDecl,
            77 => SyntaxKind::RulesDecl,
            78 => SyntaxKind::FuncDecl,
            79 => SyntaxKind::StructDecl,
            80 => SyntaxKind::EnumDecl,
            81 => SyntaxKind::TraitDecl,
            82 => SyntaxKind::ImplDecl,
            83 => SyntaxKind::ExternDecl,
            84 => SyntaxKind::ParamList,
            85 => SyntaxKind::ContractClause,
            86 => SyntaxKind::Block,
            87 => SyntaxKind::PickStmt,
            88 => SyntaxKind::PickArm,
            89 => SyntaxKind::LoopStmt,
            90 => SyntaxKind::IfStmt,
            91 => SyntaxKind::DeferStmt,
            92 => SyntaxKind::Stmt,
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
