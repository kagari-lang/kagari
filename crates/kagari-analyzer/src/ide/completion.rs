//! Completion from retained syntax and checked facts. Documentation and protocol edits
//! are not part of candidate collection.

mod attributes;
mod context;
mod detail;
mod expected;
mod impl_members;
mod names;
mod struct_fields;

#[cfg(test)]
mod specialized_tests;
#[cfg(test)]
mod tests;

use self::context::{CompletionSite, NameRole, SiteKind};
use crate::{
    file::{FileQueries, SelectedBody},
    ide::imports::{self, ImportQuery, ImportSuggestion},
    lexical_index::LexicalIndex,
    snapshot::SnapshotQueries,
};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::{DefinitionKind, definition::DefinitionId},
    span::Span,
};
use kagari_sema::{
    aggregates::FieldSignature,
    analysis::error::AnalysisError,
    db::ProjectView,
    declarations::{Declaration, DeclarationId},
};
use kagari_source::identity::{FileId, FileSpan};
use kagari_syntax::{
    ast::{borrow::AstNode, visit::NodeRef},
    token::TokenKind,
};
use kagari_types::{
    names::NameNamespace,
    ty::{
        NominalTy, Ty, TyKind,
        substitution::{TypeSubstitution, TypeTransformError},
    },
};
use std::fmt::Write;

/// Editor-facing classification of a completion candidate.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum CompletionKind {
    Binding,
    Field,
    Function,
    Keyword,
    Method,
    Module,
    Struct,
    Enum,
    Trait,
    Variant,
    Const,
    Static,
    TypeAlias,
    TypeParameter,
    Primitive,
    Attribute,
    Stub,
}

/// Relevance tiers within the available semantic scope, strongest first.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, PartialOrd, Ord)]
pub enum CompletionRelevance {
    ExpectedNamed,
    ExpectedLocal,
    Expected,
    ExpectedCall,
    Local,
    #[default]
    Scope,
    Implicit,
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
    /// An authored replacement when the source insertion differs from the label.
    pub insertion: Option<String>,
    /// Checked value type, including the full function type of a callable.
    pub ty: Option<Ty>,
    /// Display text computed without loading declaration documentation.
    pub detail: Option<String>,
    pub relevance: CompletionRelevance,
}

impl CompletionCandidate {
    pub(crate) fn plain(label: impl Into<String>, kind: CompletionKind) -> Self {
        Self {
            label: label.into(),
            kind,
            declaration: None,
            origin: None,
            insertion: None,
            ty: None,
            detail: None,
            relevance: if matches!(kind, CompletionKind::Keyword | CompletionKind::Primitive) {
                CompletionRelevance::Implicit
            } else {
                CompletionRelevance::Scope
            },
        }
    }

    /// Returns whether a callable requires an argument placeholder.
    pub fn call_arguments(&self) -> Option<bool> {
        match self.callable()? {
            TyKind::Function { params, .. } => Some(!params.is_empty()),
            _ => None,
        }
    }

    fn callable(&self) -> Option<&TyKind> {
        if matches!(self.kind, CompletionKind::Function | CompletionKind::Method) {
            self.ty.as_ref().map(Ty::kind)
        } else {
            None
        }
    }

    fn ranking_type(&self, function_value: bool) -> Option<&Ty> {
        if !function_value && let Some(TyKind::Function { result, .. }) = self.callable() {
            Some(result)
        } else {
            self.ty.as_ref()
        }
    }
}

/// Candidates sharing a physical UTF-8 byte replacement range in the requested file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompletionList {
    /// The whole name token, or the zero-width cursor when there is none.
    pub replacement: Span,
    pub candidates: Vec<CompletionCandidate>,
    /// Suggestions for a site that can receive an auto-import, ordered by label and target.
    pub imports: Vec<ImportSuggestion>,
    /// Whether the written name already has a following argument list.
    pub following_paren: bool,
    /// Calls would change the role of a value or import instead of filling it.
    pub allow_call: bool,
    /// Auto-import providers defer their search until a prefix is present.
    pub deferred_imports: bool,
}

impl CompletionSite<'_> {
    /// Select a real syntax byte for scope lookup, and the declaration prefix
    /// preceding the edit. No semantic span is widened across its closing token.
    fn lexical_position(&self) -> (usize, usize) {
        let offset = self.replacement.start;
        let Some(left) = self.previous.filter(|_| self.replacement.end == offset) else {
            return (offset, offset);
        };
        let start = left.span().start;
        match left.lexical_kind() {
            TokenKind::Pipe
                if let [
                    ..,
                    NodeRef::ClosureExpr(closure),
                    NodeRef::ClosureParamList(_),
                ] = self.enclosing.as_slice() =>
            {
                // A typed body may start after whitespace beyond the closing pipe.
                (
                    start,
                    closure.body().map_or(start, |body| body.body_span().start),
                )
            }
            TokenKind::Semi | TokenKind::RBrace
                if !matches!(self.kind, SiteKind::Names(NameRole::Expression)) =>
            {
                // The terminator can belong to a completed static or block.
                // At EOF the parent can end on it too. Use its opener.
                let anchor = self.enclosing.iter().rev().find_map(|node| {
                    if !matches!(node, NodeRef::BlockExpr(_) | NodeRef::ModuleBody(_)) {
                        return None;
                    }
                    let span = node.body_span();
                    Some(if offset >= span.end {
                        span.start
                    } else {
                        offset
                    })
                });
                (anchor.unwrap_or(offset), offset)
            }
            _ => (start, start),
        }
    }
}

impl SnapshotQueries<'_> {
    /// Completes names, paths, fields and authored constructs using the syntax
    /// and semantic context at the physical cursor.
    /// An optional lexical index narrows the search for accessible imports.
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
        lexical: Option<&LexicalIndex>,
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
        let (anchor, before) = site.lexical_position();
        let Some(module) = self.analysis_at(file, anchor) else {
            return Ok(None);
        };
        let query_offset = match &site.kind {
            SiteKind::Member(anchor) => Some(*anchor),
            SiteKind::Names(role) if role.is_value() => Some(anchor),
            SiteKind::Path {
                role: NameRole::Expression,
                ..
            }
            | SiteKind::StructField(_) => Some(anchor),
            SiteKind::Names(NameRole::Type | NameRole::Bound) if !site.prefix.is_empty() => {
                Some(anchor)
            }
            _ => None,
        };
        let selected = query_offset
            .map(|offset| SelectedBody::at(module, offset, cancel))
            .transpose()?
            .flatten();
        let query = selected.as_ref().map(|body| body.queries(cancel));
        let expected = expected::at(module, &site, query.as_ref(), cancel)?;
        let function_value = expected
            .as_ref()
            .is_some_and(|destination| matches!(destination.ty.kind(), TyKind::Function { .. }));
        let mut imports = Vec::new();
        let mut deferred_imports = false;
        let mut candidates = match &site.kind {
            SiteKind::Names(role) => {
                let role = *role;
                let locals = query
                    .as_ref()
                    .map(|query| query.bindings_in_scope(anchor, before))
                    .unwrap_or_default();
                let candidates = names::in_scope(
                    self.analysis,
                    module,
                    role,
                    &site.enclosing,
                    &locals,
                    cancel,
                )?;
                if site.prefix.is_empty() {
                    deferred_imports = role.import_namespace().is_some();
                } else if let Some(namespace) = role.import_namespace() {
                    let import = ImportQuery {
                        span: site.replacement,
                        spelling: site.prefix,
                        namespace,
                        exact: false,
                    };
                    let mut occupied = locals.occupied;
                    occupied.extend(
                        candidates
                            .iter()
                            .filter(|item| item.kind == CompletionKind::TypeParameter)
                            .map(|item| item.label.as_str()),
                    );
                    imports = imports::suggestions_at(
                        self.analysis,
                        module,
                        physical.source(),
                        import,
                        lexical,
                        &occupied,
                        cancel,
                    )?;
                    if matches!(role, NameRole::Bound) {
                        imports.retain(|candidate| {
                            candidate.target.kind() == Some(DefinitionKind::Trait)
                        });
                    }
                }
                candidates
            }
            SiteKind::Member(anchor) => match &query {
                Some(query) => self.member_candidates(query, *anchor, cancel)?,
                None => Vec::new(),
            },
            SiteKind::Path { role, .. } => {
                let mut items =
                    names::in_path(self.analysis, module, &site, query.as_ref(), cancel)?;
                items.retain(|item| role.accepts(item.kind));
                items
            }
            SiteKind::StructField(node) => match &query {
                Some(query) => struct_fields::candidates(module, *node, &site, query, cancel)?,
                None => Vec::new(),
            },
            SiteKind::ImplMember(node) => {
                impl_members::candidates(self.analysis, module, *node, site.replacement, cancel)?
            }
            SiteKind::Attribute { segments } => attributes::candidates(segments, module, &site),
        };
        candidates.sort_by(|a, b| (&a.label, a.kind).cmp(&(&b.label, b.kind)));
        candidates.dedup();
        for candidate in &mut candidates {
            cancel.check()?;
            detail::enrich(self.analysis, candidate, cancel)?;
            if let Some(expected) = &expected
                && (candidate.ranking_type(function_value) == Some(&expected.ty)
                    || variant_of(candidate, &expected.ty))
            {
                candidate.relevance = if expected.name.as_deref() == Some(&candidate.label) {
                    CompletionRelevance::ExpectedNamed
                } else if !function_value
                    && matches!(
                        candidate.kind,
                        CompletionKind::Function | CompletionKind::Method
                    )
                {
                    CompletionRelevance::ExpectedCall
                } else if candidate.relevance == CompletionRelevance::Local {
                    CompletionRelevance::ExpectedLocal
                } else {
                    CompletionRelevance::Expected
                };
            }
        }
        cancel.check()?;
        Ok(Some(CompletionList {
            replacement: site.replacement,
            candidates,
            imports,
            following_paren: site.following == Some(TokenKind::LParen),
            allow_call: !function_value
                && match site.kind {
                    SiteKind::Names(role) | SiteKind::Path { role, .. } => {
                        role.import_namespace() == Some(NameNamespace::Value)
                    }
                    SiteKind::Member(_) => true,
                    _ => false,
                },
            deferred_imports,
        }))
    }

    fn member_candidates(
        &self,
        file: &FileQueries<'_>,
        anchor: usize,
        cancel: &CancellationToken,
    ) -> Result<Vec<CompletionCandidate>, AnalysisError> {
        let Some(receiver) = file.member_receiver_type(anchor) else {
            return Ok(Vec::new());
        };
        let catalog = file.facts().aggregates.scope(cancel)?;
        let fields: Option<(&[FieldSignature], &NominalTy)> = match receiver.kind() {
            TyKind::Struct(ty) | TyKind::ValueStruct(ty) => catalog
                .structure(&ty.declaration)
                .filter(|owner| owner.generic_params.len() == ty.arguments.len())
                .map(|owner| (owner.fields.as_slice(), ty)),
            TyKind::Host(ty) | TyKind::NativeObject(ty) => catalog
                .native_type(&ty.declaration)
                .filter(|owner| owner.generic_params.len() == ty.arguments.len())
                .map(|owner| (owner.fields.as_slice(), ty)),
            _ => None,
        };
        let module = file.module.source().module_identity();
        let mut candidates = Vec::new();
        if let Some((fields, receiver)) = fields {
            let substitution =
                TypeSubstitution::for_owner(receiver.declaration.clone(), &receiver.arguments);
            for field in fields {
                cancel.check()?;
                if field.visibility.allows(field.owner.module(), module) {
                    let mut item = candidate(&field.declaration, CompletionKind::Field);
                    match substitution.apply(&field.ty, cancel) {
                        Ok(ty) => {
                            item.detail = Some(file.facts().declarations.display_type(&ty));
                            item.ty = Some(ty);
                        }
                        Err(TypeTransformError::Cancelled) => return Err(Cancelled.into()),
                        Err(_) => {}
                    }
                    item.relevance = CompletionRelevance::Local;
                    candidates.push(item);
                }
            }
        }
        cancel.check()?;
        for mut method in file.methods_for(&catalog, &receiver, anchor, cancel)? {
            cancel.check()?;
            if method.origin.is_none()
                && let Some(id) = &method.declaration
            {
                method.origin = self.analysis.declaration(id).map(|decl| decl.origin);
                if method.origin.is_none()
                    && let DeclarationId::Definition(target) = id
                    && let Some(parent) = target.parent()
                    && let Some(owner) = self.analysis.module_by_identity(parent.module())
                    && let Some(request) = owner.declarations().derived_impl(parent)
                {
                    method.origin = owner.source().span(request.site);
                }
            }
            candidates.push(method);
        }
        Ok(candidates)
    }
}

fn variant_of(item: &CompletionCandidate, expected: &Ty) -> bool {
    item.kind == CompletionKind::Variant
        && matches!((&item.declaration, expected.kind()),
            (Some(DeclarationId::Definition(variant)), TyKind::Enum(nominal))
                if variant.parent() == Some(&nominal.declaration))
}

/// Returns the argument placeholder policy for a callable selected by auto-import.
/// This borrows its signature without analyzing the body or loading documentation.
pub fn imported_call_arguments(
    view: &ProjectView,
    id: &DefinitionId,
    cancel: &CancellationToken,
) -> Result<Option<bool>, AnalysisError> {
    if id.kind() != Some(DefinitionKind::Function) {
        return Ok(None);
    }
    let Some(owner) = view.module_by_identity(id.module()) else {
        return Ok(None);
    };
    Ok(detail::function(owner, id, cancel)?.map(|signature| !signature.params.is_empty()))
}

pub(crate) fn candidate(declaration: &Declaration, kind: CompletionKind) -> CompletionCandidate {
    let mut item = CompletionCandidate::plain(&declaration.name, kind);
    item.declaration = Some(declaration.id.clone());
    item.origin = Some(declaration.origin);
    item
}

pub(crate) fn callable_detail<'a>(
    display: impl Fn(&Ty) -> String,
    parameters: impl IntoIterator<Item = (&'a str, &'a Ty)>,
    result: &Ty,
) -> String {
    let mut label = String::from("fn(");
    for (index, (name, ty)) in parameters.into_iter().enumerate() {
        if index != 0 {
            label.push_str(", ");
        }
        if name == "self" {
            label.push_str(name);
        } else {
            if !name.is_empty() {
                label.push_str(name);
                label.push_str(": ");
            }
            label.push_str(&display(ty));
        }
    }
    write!(label, ") -> {}", display(result)).expect("write to String");
    label
}
