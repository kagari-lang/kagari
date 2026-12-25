//! Per-physical-file lexer candidates and recovered declaration outlines.

use crate::{
    ide::symbols::{Symbol, parsed_symbols},
    lexical_index::OutlineEntry,
};
use kagari_base::cancellation::{CancellationToken, Cancelled};
use kagari_source::{identity::Revision, source::SourceFile};
use kagari_syntax::{
    parser::{ParseOptions, parse},
    token::TokenKind,
};
use std::{collections::BTreeSet, sync::Arc};

#[derive(Debug)]
pub(super) struct FileSummary {
    pub(super) revision: Revision,
    pub(super) identifiers: Box<[Arc<str>]>,
    pub(super) aliases: BTreeSet<(Arc<str>, Arc<str>)>,
    pub(super) contextual_aliases: BTreeSet<Arc<str>>,
    pub(super) has_glob: bool,
    pub(super) outline_names: BTreeSet<Arc<str>>,
}

impl FileSummary {
    pub(super) fn prepare(
        input: &SourceFile,
        cancel: &CancellationToken,
    ) -> Result<(Self, Vec<OutlineEntry>), Cancelled> {
        let parsed = parse(input, ParseOptions::default(), cancel)?;
        let mut summary = Self {
            revision: input.revision(),
            identifiers: Box::default(),
            aliases: BTreeSet::new(),
            contextual_aliases: BTreeSet::new(),
            has_glob: false,
            outline_names: BTreeSet::new(),
        };
        let mut previous = None;
        let mut target = None;
        let mut after_separator = false;
        let mut identifiers = BTreeSet::new();
        for token in parsed.tokens() {
            cancel.check()?;
            let kind = token.lexical_kind();
            if kind.is_trivia() {
                continue;
            }
            summary.has_glob |= after_separator && kind == TokenKind::Star;
            after_separator = kind == TokenKind::ColonColon;
            if let Some(name) = target.take()
                && kind == TokenKind::Ident
            {
                match name {
                    AliasTarget::Spelled(target) => {
                        summary
                            .aliases
                            .insert((Arc::from(target), Arc::from(token.text())));
                    }
                    AliasTarget::Contextual => {
                        summary.contextual_aliases.insert(Arc::from(token.text()));
                    }
                }
            }
            // This intentionally records lexical `as` pairs independently of
            // grammar recovery. Casts can add harmless candidates; comments and
            // string text cannot impersonate lexical tokens.
            previous = match kind {
                TokenKind::Ident => {
                    identifiers.insert(token.text());
                    Some(AliasTarget::Spelled(token.text()))
                }
                TokenKind::CrateKw
                | TokenKind::SelfKw
                | TokenKind::SelfTypeKw
                | TokenKind::SuperKw => {
                    identifiers.insert(token.text());
                    Some(AliasTarget::Contextual)
                }
                TokenKind::AsKw => {
                    target = previous;
                    None
                }
                _ => None,
            };
        }
        summary.identifiers = identifiers
            .into_iter()
            .map(|name| {
                cancel.check()?;
                Ok(Arc::from(name))
            })
            .collect::<Result<_, Cancelled>>()?;
        let mut outline = Vec::new();
        let mut pending: Vec<_> = parsed_symbols(&parsed, false, cancel)?
            .into_iter()
            .rev()
            .map(|symbol| (symbol, None))
            .collect();
        while let Some((
            Symbol {
                name,
                kind,
                selection_range,
                children,
                ..
            },
            container,
        )) = pending.pop()
        {
            cancel.check()?;
            let name: Arc<str> = Arc::from(name);
            summary.outline_names.insert(name.clone());
            pending.extend(
                children
                    .into_iter()
                    .rev()
                    .map(|child| (child, Some(name.clone()))),
            );
            outline.push(OutlineEntry {
                file: input.id(),
                revision: input.revision(),
                name,
                kind,
                span: selection_range,
                container,
            });
        }
        Ok((summary, outline))
    }
}

enum AliasTarget<'a> {
    Spelled(&'a str),
    Contextual,
}
