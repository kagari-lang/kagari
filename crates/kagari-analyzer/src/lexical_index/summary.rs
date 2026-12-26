//! Per-physical-file lexer candidates and recovered declaration outlines.

use crate::{
    ide::symbols::{Symbol, parsed_symbols},
    lexical_index::OutlineEntry,
};
use kagari_base::cancellation::{CancellationToken, Cancelled};
use kagari_source::{identity::Revision, source::SourceFile};
use kagari_syntax::{
    parser::{Parse, ParseOptions, parse},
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
        let outline = OutlineEntry::collect(&parsed, cancel)?;
        Ok((summary, outline))
    }
}

impl OutlineEntry {
    /// Collect declarations without building editable-file identifier postings.
    ///
    /// # Errors
    ///
    /// Returns [`Cancelled`] when interrupted.
    pub fn for_document(
        source: &SourceFile,
        cancel: &CancellationToken,
    ) -> Result<Vec<Self>, Cancelled> {
        Self::collect(&parse(source, ParseOptions::default(), cancel)?, cancel)
    }

    fn collect(parsed: &Parse, cancel: &CancellationToken) -> Result<Vec<Self>, Cancelled> {
        let input = parsed.source();
        let mut outline = Vec::new();
        let root: Arc<[Arc<str>]> = Arc::new([]);
        let mut pending: Vec<_> = parsed_symbols(parsed, false, cancel)?
            .into_iter()
            .rev()
            .map(|symbol| (symbol, root.clone()))
            .collect();
        while let Some((
            Symbol {
                name,
                kind,
                selection_range,
                receiver_path,
                children,
                ..
            },
            container,
        )) = pending.pop()
        {
            cancel.check()?;
            let name: Arc<str> = Arc::from(name);
            if !children.is_empty() {
                // Share both path components and the sibling slice. A long
                // module name must not be copied into every method and field.
                let mut path = container.to_vec();
                if receiver_path.is_empty() {
                    path.push(name.clone());
                } else {
                    path.extend(
                        receiver_path
                            .iter()
                            .map(|span| Arc::<str>::from(&input.text()[span.start..span.end])),
                    );
                }
                let path: Arc<[_]> = path.into();
                pending.extend(
                    children
                        .into_iter()
                        .rev()
                        .map(|child| (child, path.clone())),
                );
            }
            outline.push(Self {
                file: input.id(),
                revision: input.revision(),
                name,
                kind,
                span: selection_range,
                container,
            });
        }
        Ok(outline)
    }
}

enum AliasTarget<'a> {
    Spelled(&'a str),
    Contextual,
}
