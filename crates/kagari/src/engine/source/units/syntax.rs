//! Physical module syntax for a compiler-matched library unit.
//!
//! Each node records its grammar kind and the number of direct children in
//! declaration/evaluation order. A child is a subtree, a lexical token, or a
//! parser-selected operator. The compiler identity in the enclosing unit
//! owns the SyntaxKind numbering. No offsets or process-local IDs cross it.

mod spelling;

#[cfg(test)]
mod tests;

use crate::{
    CompileResult,
    engine::source::inputs::{append_source_text, copy_source_text, source_error},
    error::EmbeddingError,
};
use kagari_base::cancellation::CancellationToken;
use kagari_package::modules::ModuleLimits;
use kagari_source::source::SourceFile;
use kagari_syntax::{
    ast::visit::{ElementRef, NodeRef},
    kind::SyntaxKind,
    lexer::lex_with_cancellation,
    parser::{ParseLimits, ParseOptions, parse},
};

use std::str;

// Per physical document. The unit owns aggregate limits. At most two
// lexical pieces per operator and one separating space per element, with
// room for EOF because the root contributes no token. Each wire element
// costs at most a u16 tag and a u32 count in addition to its text.
const MAX_ELEMENTS: usize = 256 * 1024;
const MAX_TOKENS: usize = 3 * MAX_ELEMENTS;
const MAX_HEADERS: usize = 6 * MAX_ELEMENTS;
const TOKEN: u16 = 1 << 15;
const OPERATOR: u16 = 1 << 14;
const JOINT: u16 = 1 << 13;
const FLAGS: u16 = TOKEN | OPERATOR | JOINT;

fn invalid(reason: &str) -> EmbeddingError {
    source_error(format!("invalid library syntax: {reason}"))
}

fn check(cancel: &CancellationToken) -> CompileResult<()> {
    cancel.check().map_err(|_| EmbeddingError::Cancelled)
}

pub(super) fn encode(
    source: &SourceFile,
    cancel: &CancellationToken,
) -> CompileResult<(Vec<u8>, usize)> {
    check(cancel)?;
    let max_text = ModuleLimits::default().max_file_bytes;
    if source.text().len() > max_text {
        return Err(invalid("document too large"));
    }
    // A forged literal could expand to many lexical records before the AST
    // can be compared. Bound parsing independently of the wire child counts.
    if source.text().len() >= MAX_TOKENS
        && lex_with_cancellation(source.text(), cancel)
            .map_err(|_| EmbeddingError::Cancelled)?
            .len()
            > MAX_TOKENS
    {
        return Err(invalid("too many tokens"));
    }
    let parsed =
        parse(source, ParseOptions::default(), cancel).map_err(|_| EmbeddingError::Cancelled)?;
    if !parsed.diagnostics().is_empty() {
        return Err(invalid("document did not parse"));
    }
    let module = parsed.module();
    let root = NodeRef::ModuleBody(module.body());
    let mut stack = vec![(ElementRef::Node(root), None, 1)];
    let mut elements = 1;
    let mut bytes = Vec::new();
    let mut rendered = 0;
    while let Some((element, tight, depth)) = stack.pop() {
        check(cancel)?;
        let (role, kind, text, start) = match element {
            ElementRef::Node(node) => {
                if depth > ParseLimits::default().max_tree_depth || node.kind() == SyntaxKind::Error
                {
                    return Err(invalid("invalid syntax tree"));
                }
                // Interpolation delimiters form one string. HIR also retains
                // exact path spelling for attribute values, including gaps.
                let tight = match node {
                    NodeRef::InterpolatedString(_) => Some(node.body_span().start),
                    NodeRef::AttributeValue(v) if v.path().is_some() => {
                        Some(node.body_span().start)
                    }
                    _ => tight,
                };
                let mut children = node.elements();
                children.retain(|child| {
                    !matches!(child, ElementRef::Token(t)
                    if t.kind() == SyntaxKind::Eof || (t.kind().is_trivia() && tight.is_none()))
                });
                elements += children.len();
                if elements > MAX_ELEMENTS {
                    return Err(invalid("too many elements"));
                }
                bytes.extend((node.kind() as u16).to_le_bytes());
                bytes.extend((children.len() as u32).to_le_bytes());
                stack.extend(
                    children
                        .into_iter()
                        .rev()
                        .map(|child| (child, tight, depth + 1)),
                );
                continue;
            }
            ElementRef::Token(t) => (TOKEN, t.kind(), t.text(), t.span().start),
            ElementRef::Operator(op) => (
                OPERATOR,
                op.kind(),
                op.text(),
                op.first_token().span().start,
            ),
            ElementRef::Missing { .. } => return Err(invalid("missing grammar element")),
        };
        let joint = tight.is_some_and(|first| start > first);
        rendered += text.len() + usize::from(rendered != 0 && !joint);
        if rendered > max_text {
            return Err(invalid("virtual document too large"));
        }
        let tag = role | kind as u16 | if joint { JOINT } else { 0 };
        bytes.extend(tag.to_le_bytes());
        match spelling::fixed(kind as u16)? {
            None => {
                bytes.extend((text.len() as u32).to_le_bytes());
                for chunk in text.as_bytes().chunks(64 * 1024) {
                    check(cancel)?;
                    bytes.extend_from_slice(chunk);
                }
            }
            Some(expected) if text != expected => return Err(invalid("unexpected token spelling")),
            Some(_) => {}
        }
    }
    check(cancel)?;
    Ok((bytes, rendered))
}

fn read<const N: usize>(input: &mut &[u8]) -> CompileResult<[u8; N]> {
    let (next, rest) = input
        .split_first_chunk::<N>()
        .ok_or_else(|| invalid("truncated record"))?;
    *input = rest;
    Ok(*next)
}

fn count(input: &mut &[u8]) -> CompileResult<usize> {
    Ok(u32::from_le_bytes(read(input)?) as usize)
}

pub(super) fn decode(bytes: &[u8], cancel: &CancellationToken) -> CompileResult<String> {
    check(cancel)?;
    let max_text = ModuleLimits::default().max_file_bytes;
    if bytes.len() > max_text + MAX_HEADERS {
        return Err(invalid("record too large"));
    }
    let mut input = bytes;
    let mut text = String::new();
    let mut remaining = vec![1];
    let mut budget = MAX_ELEMENTS - 1;
    while let Some(children) = remaining.last_mut() {
        if *children == 0 {
            remaining.pop();
            continue;
        }
        check(cancel)?;
        *children -= 1;
        let tag = u16::from_le_bytes(read(&mut input)?);
        let kind = tag & !FLAGS;
        if tag & FLAGS == 0 {
            if !(SyntaxKind::SourceFile as u16..SyntaxKind::Error as u16).contains(&kind)
                || remaining.len() > ParseLimits::default().max_tree_depth
            {
                return Err(invalid("invalid node kind or depth"));
            }
            let count = count(&mut input)?;
            budget = budget
                .checked_sub(count)
                .ok_or_else(|| invalid("too many elements"))?;
            remaining.push(count);
            continue;
        }
        if !matches!(tag & (TOKEN | OPERATOR), TOKEN | OPERATOR) {
            return Err(invalid("invalid token role"));
        }
        let spelling = match spelling::fixed(kind)? {
            Some(fixed) => fixed,
            None => {
                let len = count(&mut input)?;
                let (spelling, rest) = input
                    .split_at_checked(len)
                    .ok_or_else(|| invalid("truncated token"))?;
                input = rest;
                str::from_utf8(spelling).map_err(|_| invalid("invalid UTF-8"))?
            }
        };
        let separate = !text.is_empty() && tag & JOINT == 0;
        if text.len() + spelling.len() + usize::from(separate) > max_text {
            return Err(invalid("virtual document too large"));
        }
        if separate {
            text.push(' ');
        }
        append_source_text(&mut text, spelling, cancel)?;
    }
    if !input.is_empty() {
        return Err(invalid("trailing records"));
    }
    // Check grouping, grammar roles, spelling and jointness before admitting
    // the virtual document. A valid parse alone would permit forged subtrees.
    let source = SourceFile::new("unit:///document.kgr", text);
    if encode(&source, cancel)?.0 != bytes {
        return Err(invalid("noncanonical syntax tree"));
    }
    copy_source_text(source.text(), cancel)
}
