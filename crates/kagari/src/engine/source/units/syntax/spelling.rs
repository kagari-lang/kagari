//! Only literal and identifier spellings, string fragments and semantically
//! significant attribute trivia carry byte payloads.

use super::invalid;
use crate::CompileResult;
use kagari_syntax::kind::SyntaxKind;

const VARIABLE: &[u16] = &[
    SyntaxKind::Ident as u16,
    SyntaxKind::Number as u16,
    SyntaxKind::Float as u16,
    SyntaxKind::String as u16,
    SyntaxKind::Char as u16,
    SyntaxKind::ByteChar as u16,
    SyntaxKind::ByteString as u16,
    SyntaxKind::FormatText as u16,
    SyntaxKind::Whitespace as u16,
    SyntaxKind::LineComment as u16,
    SyntaxKind::BlockComment as u16,
];

macro_rules! spellings {
    ($($kind:ident => $value:literal),+ $(,)?) => {{
        let mut table = [""; SyntaxKind::Unknown as usize];
        $(table[SyntaxKind::$kind as usize] = $value;)+
        table
    }};
}

const FIXED: [&str; SyntaxKind::Unknown as usize] = spellings! {
    FormatStart => "\"",
    FormatOpen => "{",
    FormatClose => "}",
    FormatEnd => "\"",
    AsKw => "as",
    CrateKw => "crate",
    ForKw => "for",
    InKw => "in",
    AsyncKw => "async",
    AwaitKw => "await",
    NativeKw => "native",
    FnKw => "fn",
    ImplKw => "impl",
    ModKw => "mod",
    PubKw => "pub",
    SelfKw => "self",
    SelfTypeKw => "Self",
    SuperKw => "super",
    TraitKw => "trait",
    TypeKw => "type",
    UseKw => "use",
    WhereKw => "where",
    ConstKw => "const",
    StaticKw => "static",
    ValKw => "val",
    VarKw => "var",
    StructKw => "struct",
    EnumKw => "enum",
    ReturnKw => "return",
    IfKw => "if",
    ElseKw => "else",
    MatchKw => "match",
    WhileKw => "while",
    LoopKw => "loop",
    BreakKw => "break",
    ContinueKw => "continue",
    TrueKw => "true",
    FalseKw => "false",
    LParen => "(",
    RParen => ")",
    LBracket => "[",
    RBracket => "]",
    LBrace => "{",
    RBrace => "}",
    Comma => ",",
    Colon => ":",
    ColonColon => "::",
    Semi => ";",
    Dot => ".",
    DotDot => "..",
    DotDotEq => "..=",
    Hash => "#",
    Eq => "=",
    Plus => "+",
    PlusEq => "+=",
    Minus => "-",
    MinusEq => "-=",
    Star => "*",
    StarEq => "*=",
    Slash => "/",
    SlashEq => "/=",
    Percent => "%",
    PercentEq => "%=",
    Bang => "!",
    Question => "?",
    EqEq => "==",
    NotEq => "!=",
    IdentityEq => "===",
    IdentityNotEq => "!==",
    Lt => "<",
    Gt => ">",
    Le => "<=",
    Ge => ">=",
    Shl => "<<",
    Shr => ">>",
    ShlEq => "<<=",
    ShrEq => ">>=",
    Amp => "&",
    AmpEq => "&=",
    PipeEq => "|=",
    Caret => "^",
    CaretEq => "^=",
    AmpAmp => "&&",
    Pipe => "|",
    PipePipe => "||",
    Arrow => "->",
    FatArrow => "=>",
};

pub(super) fn fixed(kind: u16) -> CompileResult<Option<&'static str>> {
    if let Some(&value) = FIXED.get(kind as usize).filter(|value| !value.is_empty()) {
        Ok(Some(value))
    } else if VARIABLE.contains(&kind) {
        Ok(None)
    } else {
        Err(invalid("unknown lexical kind"))
    }
}
