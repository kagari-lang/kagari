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
    engine::source::{
        analysis_error,
        inputs::{append_source_text, source_error},
    },
    error::EmbeddingError,
};
use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity, observe};
use kagari_sema::db::SemanticDb;
use kagari_source::source::{MAX_SOURCE_DOCUMENT_BYTES, SourceFile};
use kagari_syntax::{
    ast::visit::{ElementRef, NodeRef},
    kind::SyntaxKind,
    parser::{Parse, ParseLimits, ParseOptions, parse},
};

use std::{str, sync::Arc};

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
    parsed: &Parse,
    output: &mut Vec<u8>,
    cancel: &CancellationToken,
) -> CompileResult<()> {
    let start = output.len();
    check(cancel)?;
    let canonical;
    let parsed = if parsed.options().limits == ParseLimits::default() {
        parsed
    } else {
        canonical = parse(parsed.source(), ParseOptions::default(), cancel)
            .map_err(|_| EmbeddingError::Cancelled)?;
        &canonical
    };
    emit(parsed, cancel, &mut |part| {
        if part.len() > u32::MAX as usize - (output.len() - start) {
            return Err(invalid("syntax tree exceeds frame length"));
        }
        output
            .try_reserve(part.len())
            .map_err(|_| invalid("cannot reserve syntax frame"))?;
        output.extend_from_slice(part);
        Ok(())
    })
}

fn emit(
    parsed: &Parse,
    cancel: &CancellationToken,
    write: &mut impl FnMut(&[u8]) -> CompileResult<()>,
) -> CompileResult<()> {
    let _stage = observe::span("pairs.syntax");
    if !parsed.diagnostics().is_empty() {
        return Err(invalid("document did not parse"));
    }
    let module = parsed.module();
    let root = NodeRef::ModuleBody(module.body());
    let mut stack = vec![(ElementRef::Node(root), None, 1)];
    let mut rendered = 0usize;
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
                let count = u32::try_from(children.len())
                    .map_err(|_| invalid("child count exceeds record width"))?;
                write(&(node.kind() as u16).to_le_bytes())?;
                write(&count.to_le_bytes())?;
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
        rendered = document_length(rendered, text.len(), rendered != 0 && !joint)?;
        let tag = role | kind as u16 | if joint { JOINT } else { 0 };
        write(&tag.to_le_bytes())?;
        match spelling::fixed(kind as u16)? {
            None => {
                write(&(text.len() as u32).to_le_bytes())?;
                for chunk in text.as_bytes().chunks(64 * 1024) {
                    check(cancel)?;
                    write(chunk)?;
                }
            }
            Some(expected) if text != expected => return Err(invalid("unexpected token spelling")),
            Some(_) => {}
        }
    }
    check(cancel)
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

pub(super) fn decode(
    bytes: &[u8],
    uri: String,
    owner: ModuleIdentity,
    db: &mut SemanticDb,
    cancel: &CancellationToken,
) -> CompileResult<Arc<SourceFile>> {
    check(cancel)?;
    let mut input = bytes;
    let mut text = String::new();
    let mut remaining = vec![1];
    let mut pending = 1usize;
    while let Some(children) = remaining.last_mut() {
        if *children == 0 {
            remaining.pop();
            continue;
        }
        check(cancel)?;
        *children -= 1;
        pending -= 1;
        let tag = u16::from_le_bytes(read(&mut input)?);
        let kind = tag & !FLAGS;
        if tag & FLAGS == 0 {
            if !(SyntaxKind::SourceFile as u16..SyntaxKind::Error as u16).contains(&kind)
                || remaining.len() > ParseLimits::default().max_tree_depth
            {
                return Err(invalid("invalid node kind or depth"));
            }
            let count = count(&mut input)?;
            // Even the shortest possible child consumes a two-byte tag.
            pending = pending
                .checked_add(count)
                .filter(|count| *count <= input.len() / 2)
                .ok_or_else(|| invalid("truncated record"))?;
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
        let length = document_length(text.len(), spelling.len(), separate)?;
        text.try_reserve(length - text.len())
            .map_err(|_| invalid("cannot reserve virtual document"))?;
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
    let source = SourceFile::new_in_module(uri, text, owner)
        .map_err(|error| source_error(error.to_string()))?;
    let _stage = observe::span("pairs.canonical");
    let source = Arc::new(source);
    let parsed = db
        .parse_document(&source, ParseLimits::default(), cancel)
        .map_err(analysis_error)?;
    let mut expected = bytes;
    emit(&parsed, cancel, &mut |part| {
        expected = expected
            .strip_prefix(part)
            .ok_or_else(|| invalid("noncanonical syntax tree"))?;
        Ok(())
    })?;
    if !expected.is_empty() {
        return Err(invalid("noncanonical syntax tree"));
    }
    Ok(source)
}

fn document_length(current: usize, spelling: usize, separate: bool) -> CompileResult<usize> {
    current
        .checked_add(spelling)
        .and_then(|length| length.checked_add(usize::from(separate)))
        .filter(|length| *length <= MAX_SOURCE_DOCUMENT_BYTES)
        .ok_or_else(|| invalid("virtual document too large"))
}
