//! Tokenization preserving the original input's byte ranges and trivia.
//!
//! This layer recognizes spellings, not expression grouping. In particular, angle
//! tokens remain separate so the parser can choose generic delimiters or combined
//! shift operators. Invalid lexemes are retained as [`TokenKind::Unknown`]; the
//! parser is responsible for reporting syntax diagnostics.

use smallvec::SmallVec;

#[cfg(test)]
use crate::tests::cancellation::{Checkpoint, checkpoint};

mod string;
use {
    kagari_common::{
        cancellation::{CancellationToken, Cancelled},
        identifier::Keyword,
        span::Span,
    },
    kagari_source::literal,
};

use crate::{
    TokenBuffer,
    token::{Token, TokenKind},
};

const CANCELLATION_CHECK_BYTES: usize = 4 * 1024;

/// Tokenizes UTF-8 text, retaining trivia and appending an empty EOF token.
///
/// Token spans are half-open byte ranges into `input`; token objects do not own
/// the spelling. Unrecognized/malformed input becomes `Unknown`, not a returned
/// error. Numeric/string classification does not establish semantic type validity.
/// Use [`lex_with_cancellation`] to abandon a long scan cooperatively.
///
/// # Examples
///
/// ```
/// use kagari_syntax::{lexer::lex, token::TokenKind};
/// let source = "val x = 42;";
/// let tokens = lex(source);
/// let number = tokens.iter().find(|token| token.kind == TokenKind::Number)
///     .expect("the example contains an integer");
/// assert_eq!(&source[number.span.start..number.span.end], "42");
/// assert_eq!(tokens.last().map(|token| &token.kind), Some(&TokenKind::Eof));
/// ```
pub fn lex(input: &str) -> TokenBuffer {
    lex_with_cancellation(input, &CancellationToken::default()).expect("fresh cancellation token")
}

/// Tokenizes as [`lex`], polling cancellation during scanning and before return.
/// Long character scans share a coarse byte-progress checkpoint, including nested
/// comment/string scanners. Entry and final checks are immediate; this is cooperative
/// cancellation with no elapsed-time deadline. Partial scanning is not resumable.
///
/// # Errors
///
/// Returns [`Cancelled`] when cancellation is observed. The partial token buffer
/// is discarded, so an error never publishes truncated input as a completed scan.
pub fn lex_with_cancellation(
    input: &str,
    cancel: &CancellationToken,
) -> Result<TokenBuffer, Cancelled> {
    cancel.check()?;
    // All nested scanners advance this iterator. Poll once per source chunk,
    // rather than independently at every character and scanner layer.
    let mut next_check = CANCELLATION_CHECK_BYTES;
    let mut chars = input
        .char_indices()
        .take_while(|(offset, _)| {
            if *offset < next_check {
                return true;
            }
            next_check = offset.saturating_add(CANCELLATION_CHECK_BYTES);
            let keep_scanning = cancel.check().is_ok();
            #[cfg(test)]
            checkpoint(Checkpoint::Lex, *offset);
            keep_scanning
        })
        .peekable();
    let mut tokens = SmallVec::new();

    while let Some((index, ch)) = chars.peek().copied() {
        if ch == '"'
            || (ch == 'r' && input[index + 1..].starts_with(['#', '"']))
            || (ch == 'b'
                && (input[index + 1..].starts_with('"')
                    || input[index + 1..]
                        .strip_prefix('r')
                        .is_some_and(|rest| rest.starts_with(['#', '"']))))
        {
            string::scan(input, index, &mut chars, &mut tokens, cancel)?;
            continue;
        }
        if ch == 'f' && input[index..].starts_with("f\"") {
            chars.next();
            tokens.push(token(TokenKind::Unknown, index, index + 1));
            continue;
        }
        if ch.is_whitespace() {
            let mut end = index;
            while let Some((next_index, next)) = chars.peek().copied() {
                if !next.is_whitespace() {
                    break;
                }
                end = next_index + next.len_utf8();
                chars.next();
            }
            tokens.push(token(TokenKind::Whitespace, index, end));
            continue;
        }

        match ch {
            '(' => {
                chars.next();
                tokens.push(token(TokenKind::LParen, index, index + 1));
            }
            ')' => {
                chars.next();
                tokens.push(token(TokenKind::RParen, index, index + 1));
            }
            '[' => {
                chars.next();
                tokens.push(token(TokenKind::LBracket, index, index + 1));
            }
            ']' => {
                chars.next();
                tokens.push(token(TokenKind::RBracket, index, index + 1));
            }
            '{' => {
                chars.next();
                tokens.push(token(TokenKind::LBrace, index, index + 1));
            }
            '}' => {
                chars.next();
                tokens.push(token(TokenKind::RBrace, index, index + 1));
            }
            ',' => {
                chars.next();
                tokens.push(token(TokenKind::Comma, index, index + 1));
            }
            ':' => {
                chars.next();
                if let Some((end, ':')) = chars.peek().copied() {
                    chars.next();
                    tokens.push(token(TokenKind::ColonColon, index, end + 1));
                } else {
                    tokens.push(token(TokenKind::Colon, index, index + 1));
                }
            }
            ';' => {
                chars.next();
                tokens.push(token(TokenKind::Semi, index, index + 1));
            }
            '#' => {
                chars.next();
                tokens.push(token(TokenKind::Hash, index, index + 1));
            }
            '.' => {
                chars.next();
                if let Some((dot, '.')) = chars.peek().copied() {
                    chars.next();
                    if let Some((equal, '=')) = chars.peek().copied() {
                        chars.next();
                        tokens.push(token(TokenKind::DotDotEq, index, equal + 1));
                    } else {
                        tokens.push(token(TokenKind::DotDot, index, dot + 1));
                    }
                } else {
                    tokens.push(token(TokenKind::Dot, index, index + 1));
                }
            }
            '+' => {
                chars.next();
                if let Some((end, '=')) = chars.peek().copied() {
                    chars.next();
                    tokens.push(token(TokenKind::PlusEq, index, end + 1));
                } else {
                    tokens.push(token(TokenKind::Plus, index, index + 1));
                }
            }
            '=' => {
                chars.next();
                match chars.peek().copied() {
                    Some((end, '=')) => {
                        chars.next();
                        if let Some((last, '=')) = chars.peek().copied() {
                            chars.next();
                            tokens.push(token(TokenKind::IdentityEq, index, last + 1));
                        } else {
                            tokens.push(token(TokenKind::EqEq, index, end + 1));
                        }
                    }
                    Some((end, '>')) => {
                        chars.next();
                        tokens.push(token(TokenKind::FatArrow, index, end + 1));
                    }
                    _ => {
                        tokens.push(token(TokenKind::Eq, index, index + 1));
                    }
                }
            }
            '-' => {
                chars.next();
                if let Some((end, '>')) = chars.peek().copied() {
                    chars.next();
                    tokens.push(token(TokenKind::Arrow, index, end + 1));
                } else {
                    if let Some((end, '=')) = chars.peek().copied() {
                        chars.next();
                        tokens.push(token(TokenKind::MinusEq, index, end + 1));
                    } else {
                        tokens.push(token(TokenKind::Minus, index, index + 1));
                    }
                }
            }
            '*' => {
                chars.next();
                if let Some((end, '=')) = chars.peek().copied() {
                    chars.next();
                    tokens.push(token(TokenKind::StarEq, index, end + 1));
                } else {
                    tokens.push(token(TokenKind::Star, index, index + 1));
                }
            }
            '/' => {
                chars.next();
                if chars.peek().is_some_and(|(_, ch)| *ch == '/') {
                    let mut end = index + 1;
                    while let Some((next_index, next)) = chars.peek().copied() {
                        if matches!(next, '\r' | '\n') {
                            break;
                        }
                        end = next_index + next.len_utf8();
                        chars.next();
                    }
                    tokens.push(token(TokenKind::LineComment, index, end));
                    continue;
                }
                if chars.peek().is_some_and(|(_, ch)| *ch == '*') {
                    let (star, _) = chars.next().expect("block comment opener");
                    let mut end = star + 1;
                    let mut depth = 1usize;
                    while let Some((next_index, next)) = chars.next() {
                        end = next_index + next.len_utf8();
                        if next == '/' && chars.peek().is_some_and(|(_, ch)| *ch == '*') {
                            let (star, _) = chars.next().expect("nested comment opener");
                            end = star + 1;
                            depth += 1;
                        } else if next == '*' && chars.peek().is_some_and(|(_, ch)| *ch == '/') {
                            let (slash, _) = chars.next().expect("block comment closer");
                            end = slash + 1;
                            depth -= 1;
                            if depth == 0 {
                                break;
                            }
                        }
                    }
                    let kind = if depth == 0 {
                        TokenKind::BlockComment
                    } else {
                        TokenKind::Unknown
                    };
                    tokens.push(token(kind, index, end));
                    continue;
                }
                if let Some((end, '=')) = chars.peek().copied() {
                    chars.next();
                    tokens.push(token(TokenKind::SlashEq, index, end + 1));
                } else {
                    tokens.push(token(TokenKind::Slash, index, index + 1));
                }
            }
            '%' => {
                chars.next();
                if matches!(chars.peek(), Some((_, '='))) {
                    chars.next();
                    tokens.push(token(TokenKind::PercentEq, index, index + 2));
                } else {
                    tokens.push(token(TokenKind::Percent, index, index + 1));
                }
            }
            '?' => {
                tokens.push(token(TokenKind::Question, index, index + 1));
                chars.next();
            }
            '!' => {
                chars.next();
                if let Some((end, '=')) = chars.peek().copied() {
                    chars.next();
                    if let Some((last, '=')) = chars.peek().copied() {
                        chars.next();
                        tokens.push(token(TokenKind::IdentityNotEq, index, last + 1));
                    } else {
                        tokens.push(token(TokenKind::NotEq, index, end + 1));
                    }
                } else {
                    tokens.push(token(TokenKind::Bang, index, index + 1));
                }
            }
            '<' => {
                chars.next();
                if let Some((end, '=')) = chars.peek().copied() {
                    chars.next();
                    tokens.push(token(TokenKind::Le, index, end + 1));
                } else {
                    tokens.push(token(TokenKind::Lt, index, index + 1));
                }
            }
            '>' => {
                chars.next();
                if let Some((end, '=')) = chars.peek().copied() {
                    chars.next();
                    tokens.push(token(TokenKind::Ge, index, end + 1));
                } else {
                    tokens.push(token(TokenKind::Gt, index, index + 1));
                }
            }
            '&' | '|' | '^' => {
                chars.next();
                let kind = if chars.peek().is_some_and(|(_, next)| *next == '=') {
                    chars.next();
                    match ch {
                        '&' => TokenKind::AmpEq,
                        '|' => TokenKind::PipeEq,
                        _ => TokenKind::CaretEq,
                    }
                } else if ch != '^' && chars.peek().is_some_and(|(_, next)| *next == ch) {
                    chars.next();
                    if ch == '&' {
                        TokenKind::AmpAmp
                    } else {
                        TokenKind::PipePipe
                    }
                } else {
                    match ch {
                        '&' => TokenKind::Amp,
                        '|' => TokenKind::Pipe,
                        _ => TokenKind::Caret,
                    }
                };
                let end = chars.peek().map(|(i, _)| *i).unwrap_or(input.len());
                tokens.push(token(kind, index, end));
            }
            '\'' | 'b' if ch == '\'' || input[index..].starts_with("b'") => {
                let byte = ch == 'b';
                chars.next();
                if byte {
                    chars.next();
                }
                let mut end = index + 1 + usize::from(byte);
                let mut escaped = false;
                let mut closed = false;
                while let Some((next_index, next)) = chars.peek().copied() {
                    if matches!(next, '\r' | '\n') {
                        break;
                    }
                    chars.next();
                    end = next_index + next.len_utf8();
                    if escaped {
                        escaped = false;
                    } else if next == '\\' {
                        escaped = true;
                    } else if next == '\'' {
                        closed = true;
                        break;
                    }
                }
                let valid = closed
                    && if byte {
                        literal::decode_byte_char_literal(&input[index..end]).is_ok()
                    } else {
                        literal::decode_char_literal(&input[index..end]).is_ok()
                    };
                let kind = match (valid, byte) {
                    (true, true) => TokenKind::ByteChar,
                    (true, false) => TokenKind::Char,
                    (false, _) => TokenKind::Unknown,
                };
                tokens.push(token(kind, index, end));
            }

            '0'..='9' => {
                chars.next();
                let mut end = index + 1;
                if ch == '0'
                    && chars
                        .peek()
                        .is_some_and(|(_, ch)| matches!(ch, 'b' | 'o' | 'x'))
                {
                    let (prefix, _) = chars.next().expect("integer base prefix");
                    end = prefix + 1;
                    while let Some((next_index, next)) = chars.peek().copied() {
                        if !(next.is_ascii_alphanumeric() || next == '_') {
                            break;
                        }
                        chars.next();
                        end = next_index + 1;
                    }
                    let kind = if literal::is_integer_literal(&input[index..end]) {
                        TokenKind::Number
                    } else {
                        TokenKind::Unknown
                    };
                    tokens.push(token(kind, index, end));
                    continue;
                }
                while let Some((next_index, next)) = chars.peek().copied() {
                    if !(next.is_ascii_digit() || next == '_') {
                        break;
                    }
                    chars.next();
                    end = next_index + 1;
                }
                let mut kind = TokenKind::Number;
                if chars.peek().is_some_and(|(dot, next)| {
                    *next == '.'
                        && input
                            .as_bytes()
                            .get(dot + 1)
                            .is_some_and(u8::is_ascii_digit)
                }) {
                    let (dot, _) = chars.next().expect("fraction dot");
                    end = dot + 1;
                    kind = TokenKind::Float;
                    while let Some((next_index, next)) = chars.peek().copied() {
                        if !(next.is_ascii_digit() || next == '_') {
                            break;
                        }
                        chars.next();
                        end = next_index + 1;
                    }
                }
                if chars.peek().is_some_and(|(_, ch)| matches!(ch, 'e' | 'E')) {
                    let (exponent, _) = chars.next().expect("exponent marker");
                    end = exponent + 1;
                    kind = TokenKind::Float;
                    if chars.peek().is_some_and(|(_, ch)| matches!(ch, '+' | '-')) {
                        let (sign, _) = chars.next().expect("exponent sign");
                        end = sign + 1;
                    }
                    if !chars.peek().is_some_and(|(_, ch)| ch.is_ascii_digit()) {
                        kind = TokenKind::Unknown;
                    }
                    while let Some((next_index, next)) = chars.peek().copied() {
                        if !(next.is_ascii_digit() || next == '_') {
                            break;
                        }
                        chars.next();
                        end = next_index + 1;
                    }
                }
                while let Some((next_index, next)) = chars.peek().copied() {
                    if !(next.is_ascii_alphanumeric() || next == '_') {
                        break;
                    }
                    chars.next();
                    end = next_index + next.len_utf8();
                }
                let (_, suffix) = literal::numeric_literal_parts(&input[index..end]);
                if suffix.is_some_and(|suffix| suffix.starts_with('f')) {
                    kind = TokenKind::Float;
                }
                if kind == TokenKind::Number && !literal::is_integer_literal(&input[index..end]) {
                    kind = TokenKind::Unknown;
                }
                tokens.push(token(kind, index, end));
            }
            '_' | 'a'..='z' | 'A'..='Z' => {
                let mut end = index;
                while let Some((next_index, next)) = chars.peek().copied() {
                    if !(next == '_' || next.is_ascii_alphanumeric()) {
                        break;
                    }
                    end = next_index;
                    chars.next();
                }

                let kind = identifier_kind(&input[index..end + 1]);
                tokens.push(token(kind, index, end + 1));
            }
            _ => {
                chars.next();
                tokens.push(token(TokenKind::Unknown, index, index + ch.len_utf8()));
            }
        }
    }

    let eof = input.len();
    tokens.push(token(TokenKind::Eof, eof, eof));
    cancel.check()?;
    Ok(tokens)
}

fn identifier_kind(ident: &str) -> TokenKind {
    let Some(keyword) = Keyword::from_spelling(ident) else {
        return TokenKind::Ident;
    };
    match keyword {
        Keyword::As => TokenKind::AsKw,
        Keyword::Crate => TokenKind::CrateKw,
        Keyword::For => TokenKind::ForKw,
        Keyword::In => TokenKind::InKw,
        Keyword::Async => TokenKind::AsyncKw,
        Keyword::Await => TokenKind::AwaitKw,
        Keyword::Native => TokenKind::NativeKw,
        Keyword::Fn => TokenKind::FnKw,
        Keyword::Impl => TokenKind::ImplKw,
        Keyword::Mod => TokenKind::ModKw,
        Keyword::Pub => TokenKind::PubKw,
        Keyword::SelfType => TokenKind::SelfTypeKw,
        Keyword::SelfValue => TokenKind::SelfKw,
        Keyword::Super => TokenKind::SuperKw,
        Keyword::Trait => TokenKind::TraitKw,
        Keyword::Type => TokenKind::TypeKw,
        Keyword::Use => TokenKind::UseKw,
        Keyword::Where => TokenKind::WhereKw,
        Keyword::Const => TokenKind::ConstKw,
        Keyword::Static => TokenKind::StaticKw,
        Keyword::Val => TokenKind::ValKw,
        Keyword::Var => TokenKind::VarKw,
        Keyword::Struct => TokenKind::StructKw,
        Keyword::Enum => TokenKind::EnumKw,
        Keyword::Return => TokenKind::ReturnKw,
        Keyword::If => TokenKind::IfKw,
        Keyword::Else => TokenKind::ElseKw,
        Keyword::Match => TokenKind::MatchKw,
        Keyword::While => TokenKind::WhileKw,
        Keyword::Loop => TokenKind::LoopKw,
        Keyword::Break => TokenKind::BreakKw,
        Keyword::Continue => TokenKind::ContinueKw,
        Keyword::True => TokenKind::TrueKw,
        Keyword::False => TokenKind::FalseKw,
    }
}

/// Constructs a token range in the original input; no spelling is copied.
fn token(kind: TokenKind, start: usize, end: usize) -> Token {
    Token {
        kind,
        span: Span::new(start, end),
    }
}
