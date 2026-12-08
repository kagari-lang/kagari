//! Completion from retained syntax and checked facts. Documentation and protocol edits
//! are not part of candidate collection.

mod cursor;

#[cfg(test)]
mod tests;

use self::cursor::{CompletionSite, SiteKind, import_namespace};
use crate::{file::FileQueries, snapshot::SnapshotQueries};
use kagari_base::{cancellation::CancellationToken, identity::DefinitionKind, span::Span};
use kagari_sema::{
    aggregates::FieldSignature,
    analysis::error::AnalysisError,
    declarations::{Declaration, DeclarationId},
};
use kagari_source::identity::{FileId, FileSpan};
use kagari_types::{names::NameNamespace, ty::TyKind};

const KEYWORDS: &[&str] = &[
    "Self", "as", "async", "await", "break", "const", "continue", "crate", "else", "enum", "false",
    "fn", "for", "if", "impl", "in", "loop", "match", "mod", "native", "pub", "return", "self",
    "static", "struct", "super", "trait", "true", "type", "use", "val", "var", "where", "while",
];

/// Editor-facing classification of a completion candidate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum CompletionKind {
    Binding,
    Field,
    Function,
    Keyword,
    Method,
}

/// A lightweight insertion candidate scoped to the originating semantic snapshot.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompletionCandidate {
    /// Source spelling to insert.
    pub label: String,
    pub kind: CompletionKind,
    /// Semantic identity for a later documentation lookup in the same view.
    pub declaration: Option<DeclarationId>,
    /// Revision-bearing authored site, when known, for agreement across views.
    pub origin: Option<FileSpan>,
}

/// Candidates sharing a physical UTF-8 byte replacement range in the requested file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompletionList {
    /// The whole name token, or the zero-width cursor when there is none.
    pub replacement: Span,
    pub candidates: Vec<CompletionCandidate>,
    /// Namespace of an unqualified nonempty prefix that can receive an auto-import.
    pub import_namespace: Option<NameNamespace>,
}

impl SnapshotQueries<'_> {
    /// Completes an ordinary name or the member after `.` (even with no name yet).
    /// Qualified paths and auto-import candidates are not collected here.
    ///
    /// Returns `None` for an unavailable file, invalid offset or suppressed cursor
    /// (for example, inside a comment). The offset is in the retained physical file.
    ///
    /// # Errors
    /// Returns a semantic preparation error or cancellation, never a partial list.
    pub fn completion(
        &self,
        file: FileId,
        offset: usize,
        cancel: &CancellationToken,
    ) -> Result<Option<CompletionList>, AnalysisError> {
        cancel.check()?;
        let Some(physical) = self.analysis.module(file) else {
            return Ok(None);
        };
        let syntax = physical.syntax();
        let Some(site) = CompletionSite::at(&syntax, offset, cancel)? else {
            return Ok(None);
        };
        let Some(module) = self.analysis_at(file, offset) else {
            return Ok(None);
        };
        let query = FileQueries::new(module, cancel)?;
        let import_namespace = (matches!(site.kind, SiteKind::Lexical) && !site.prefix.is_empty())
            .then(|| import_namespace(&syntax, site.replacement, cancel))
            .transpose()?;
        let mut candidates = match site.kind {
            SiteKind::Lexical => lexical_candidates(&query, offset, site.prefix, cancel)?,
            SiteKind::Member(anchor) => {
                self.member_candidates(&query, anchor, site.prefix, cancel)?
            }
        };
        candidates.sort_by(|a, b| (&a.label, a.kind).cmp(&(&b.label, b.kind)));
        cancel.check()?;
        Ok(Some(CompletionList {
            replacement: site.replacement,
            candidates,
            import_namespace,
        }))
    }

    fn member_candidates(
        &self,
        file: &FileQueries<'_>,
        anchor: usize,
        prefix: &str,
        cancel: &CancellationToken,
    ) -> Result<Vec<CompletionCandidate>, AnalysisError> {
        let Some(receiver) = file.member_receiver_type(anchor) else {
            return Ok(Vec::new());
        };
        let catalog = file.facts.aggregates.scope(cancel)?;
        let fields: Option<&[FieldSignature]> = match receiver.kind() {
            TyKind::Struct(ty) => catalog
                .structure(&ty.declaration)
                .filter(|owner| owner.generic_params.len() == ty.arguments.len())
                .map(|owner| owner.fields.as_slice()),
            TyKind::NativeObject(ty) => catalog
                .native_type(&ty.declaration)
                .filter(|owner| owner.generic_params.len() == ty.arguments.len())
                .map(|owner| owner.fields.as_slice()),
            TyKind::Host(id) => catalog
                .native_type(id)
                .filter(|owner| owner.generic_params.is_empty())
                .map(|owner| owner.fields.as_slice()),
            _ => None,
        };
        let module = file.module.source().module_identity();
        let mut candidates = Vec::new();
        for field in fields.unwrap_or_default() {
            cancel.check()?;
            if field.name.starts_with(prefix)
                && field.visibility.allows(field.owner.module(), module)
            {
                candidates.push(candidate(&field.declaration, CompletionKind::Field));
            }
        }
        cancel.check()?;
        for method in file.method_completions(anchor) {
            cancel.check()?;
            if method.name.starts_with(prefix) {
                candidates.push(CompletionCandidate {
                    label: method.name,
                    kind: CompletionKind::Method,
                    origin: self
                        .analysis
                        .declaration(&method.declaration)
                        .map(|decl| decl.origin),
                    declaration: Some(method.declaration),
                });
            }
        }
        Ok(candidates)
    }
}

fn lexical_candidates(
    file: &FileQueries<'_>,
    offset: usize,
    prefix: &str,
    cancel: &CancellationToken,
) -> Result<Vec<CompletionCandidate>, AnalysisError> {
    let mut candidates = Vec::new();
    for binding in file.visible_bindings(offset) {
        cancel.check()?;
        let declaration = &binding.declaration;
        if declaration.name.starts_with(prefix) {
            let kind = match &declaration.id {
                DeclarationId::Definition(id) if id.kind() == Some(DefinitionKind::Function) => {
                    CompletionKind::Function
                }
                _ => CompletionKind::Binding,
            };
            candidates.push(candidate(declaration, kind));
        }
    }
    for &keyword in KEYWORDS {
        if keyword.starts_with(prefix) && !candidates.iter().any(|it| it.label == keyword) {
            candidates.push(CompletionCandidate {
                label: keyword.into(),
                kind: CompletionKind::Keyword,
                declaration: None,
                origin: None,
            });
        }
    }
    Ok(candidates)
}

fn candidate(declaration: &Declaration, kind: CompletionKind) -> CompletionCandidate {
    CompletionCandidate {
        label: declaration.name.clone(),
        kind,
        declaration: Some(declaration.id.clone()),
        origin: Some(declaration.origin),
    }
}
