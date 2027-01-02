//! Completion from retained syntax and checked facts. Documentation and protocol edits
//! are not part of candidate collection.

pub mod agreement;
mod attributes;
mod choice;
mod context;
mod detail;
mod expected;
mod impl_members;
mod module_names;
mod names;
mod patterns;
pub mod postfix;
mod qualifiers;
mod struct_fields;
mod templates;
mod units;

#[cfg(test)]
mod specialized_tests;
#[cfg(test)]
mod tests;

use self::{
    choice::Decision,
    context::{CompletionSite, NameRole, SiteKind, ValueUse},
    postfix::PostfixPlan,
    qualifiers::Suffix,
};
use crate::{
    file::{FileQueries, SelectedBody},
    ide::{
        imports::{
            self, ImportQuery, ImportRank, ImportSuggestion, Scope as ImportScope, TraitImport,
            leaf::Bindings, shared::Owner, traits::MethodImports,
        },
        signature::semantic,
        visibility::hidden_types,
    },
    lexical_index::LexicalIndex,
    snapshot::SnapshotQueries,
};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::DefinitionKind,
    span::Span,
};
use kagari_sema::{
    aggregates::FieldSignature,
    analysis::error::AnalysisError,
    declarations::{Declaration, DeclarationId},
    typeck::GenericBounds,
    types::{NamedGenericParam, TypeSubstitution as SemanticSubstitution},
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
use std::{
    borrow::Cow,
    collections::{BTreeSet, HashSet},
    fmt::Write,
    path::PathBuf,
    sync::Arc,
};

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
    Snippet,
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

/// Explicit call slots at the insertion site, excluding an implicit receiver.
/// Tuple constructors have slots without being first-class function values.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum CallParameters {
    Named(Vec<String>),
    Positional(usize),
}

impl CallParameters {
    /// Number of arguments the caller supplies.
    pub fn arity(&self) -> usize {
        match self {
            Self::Named(names) => names.len(),
            Self::Positional(arity) => *arity,
        }
    }
}

/// The syntax a client can accept. Templates remain available when only calls are disabled.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum InsertionStyle {
    Plain,
    Templates,
    #[default]
    Parentheses,
    Arguments,
}

impl InsertionStyle {
    fn calls(self) -> bool {
        matches!(self, Self::Parentheses | Self::Arguments)
    }
}

/// Shared inputs traverse module aliases together before projecting items.
pub struct CompletionOptions<'a> {
    pub style: InsertionStyle,
    pub postfix: bool,
    pub shared: Option<Owner<'a>>,
}

impl Default for CompletionOptions<'_> {
    fn default() -> Self {
        Self {
            style: InsertionStyle::default(),
            postfix: true,
            shared: None,
        }
    }
}

/// Exactly one initial edit, selected before agreement or rendering.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Insertion {
    #[default]
    Plain,
    Template(Cow<'static, str>),
    /// A suffix edit and an adjacent receiver deletion agreed as one operation.
    Postfix(Box<PostfixPlan>),
    Invoke(CallParameters),
    /// Explicit arguments required by the selected type declaration.
    Apply(usize),
}

impl Insertion {
    #[cfg(test)]
    fn template(&self) -> Option<&str> {
        match self {
            Self::Template(text) => Some(text),
            _ => None,
        }
    }
}

/// Only generic methods need to finish a receiver substitution against
/// the destination. Discard this evidence after selecting the insertion.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct MethodApplication {
    pub(crate) parameters: Vec<NamedGenericParam>,
    pub(crate) bounds: GenericBounds,
    pub(crate) receiver: SemanticSubstitution,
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
    /// The checked trait needed to make a receiver method available.
    pub trait_import: Option<(Arc<TraitImport>, ImportRank)>,
    pub(crate) bindings: Option<Bindings>,
    pub(crate) application: Option<Box<MethodApplication>>,
    // Struct Type and constructor Value hits share a declaration and display kind.
    unit_constructor: bool,
    /// An authored replacement when the source insertion differs from the label.
    pub insertion: Option<String>,
    pub choice: Insertion,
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
            trait_import: None,
            bindings: None,
            application: None,
            unit_constructor: false,
            choice: Insertion::Plain,
            ty: None,
            detail: None,
            relevance: if matches!(
                kind,
                CompletionKind::Keyword | CompletionKind::Primitive | CompletionKind::Snippet
            ) {
                CompletionRelevance::Implicit
            } else {
                CompletionRelevance::Scope
            },
        }
    }
}

/// File lookup requested by an external module declaration. Owners must
/// agree on the physical directory, exclusions and edit before lookup.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ModuleSlot {
    root: PathBuf,
    parent: String,
    editing: Option<String>,
    declared: BTreeSet<String>,
    external: BTreeSet<String>,
    semicolon: bool,
}

/// Candidates sharing a physical UTF-8 byte replacement range in the requested file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CompletionList {
    /// The whole name token, or the zero-width cursor when there is none.
    pub replacement: Span,
    pub candidates: Vec<CompletionCandidate>,
    /// Optional name lookup for the workspace, with no disk I/O during analysis.
    pub module_slot: Option<ModuleSlot>,
    /// Structurally checked routes in rank, spelling, path and target order.
    pub imports: Vec<ImportSuggestion>,
    continuations: qualifiers::Continuations,
    decision: Decision,
    /// Extending the current prefix could reveal new import or module matches.
    pub deferred_matches: bool,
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
        options: CompletionOptions<'_>,
        cancel: &CancellationToken,
    ) -> Result<Option<CompletionList>, AnalysisError> {
        cancel.check()?;
        let style = options.style;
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
            SiteKind::Names(NameRole::Pattern)
            | SiteKind::Path {
                role: NameRole::Expression | NameRole::Pattern | NameRole::Literal,
                ..
            }
            | SiteKind::StructField(_) => Some(anchor),
            SiteKind::Names(NameRole::Type | NameRole::Bound | NameRole::Literal)
                if !site.prefix.is_empty() =>
            {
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
        let constant = context::in_constant(&site.enclosing);
        let function = expected
            .as_ref()
            .and_then(|destination| match destination.ty.kind() {
                TyKind::Function { params, .. } => Some((&destination.ty, params.len())),
                _ => None,
            });

        let suffix = qualifiers::suffix(&site, cancel)?;
        let value_use = if suffix == Suffix::GenericCall {
            ValueUse::Callee
        } else {
            site.value_use()
        };
        let mut imports = Vec::new();
        let mut deferred_matches = false;
        let mut module_slot = None;
        let mut claimed = HashSet::new();
        let mut candidates = match &site.kind {
            SiteKind::ModuleFile => {
                module_slot = ModuleSlot::at(self.analysis, module, &site, cancel)?;
                deferred_matches = module_slot.is_some() && imports::needs_refresh(site.prefix);
                Vec::new()
            }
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
                deferred_matches =
                    role.import_namespace().is_some() && imports::needs_refresh(site.prefix);
                if !site.prefix.is_empty()
                    && let Some(namespace) = role.import_namespace()
                {
                    let mut occupied = match namespace {
                        NameNamespace::Value => locals.occupied,
                        NameNamespace::Type => candidates
                            .iter()
                            .filter(|item| {
                                item.kind == CompletionKind::TypeParameter
                                    || (item.kind == CompletionKind::Primitive
                                        && item.label != "String")
                            })
                            .map(|item| item.label.as_str())
                            .collect(),
                    };
                    let mut import = ImportQuery {
                        span: site.replacement,
                        spelling: site.prefix,
                        namespace,
                        exact: false,
                    };
                    let scope = if namespace == NameNamespace::Value
                        && matches!(value_use, ValueUse::Operand | ValueUse::Qualifier)
                    {
                        qualifiers::shadowed(&site, &mut occupied, cancel)?;
                        if value_use == ValueUse::Qualifier {
                            import.namespace = NameNamespace::Type;
                            ImportScope::Qualifier(&occupied)
                        } else {
                            ImportScope::Expression(&occupied)
                        }
                    } else {
                        ImportScope::Single(&occupied)
                    };
                    imports = imports::suggestions_at(
                        self.analysis,
                        module,
                        physical.source(),
                        import,
                        imports::Search {
                            lexical,
                            shared: options.shared,
                        },
                        scope,
                        cancel,
                    )?;
                    if matches!(role, NameRole::Literal) {
                        imports.retain(|route| {
                            matches!(
                                route.target.kind(),
                                Some(
                                    DefinitionKind::Struct
                                        | DefinitionKind::TypeAlias
                                        | DefinitionKind::HostType
                                        | DefinitionKind::NativeType
                                )
                            )
                        });
                    }
                    if matches!(role, NameRole::Bound) {
                        imports.retain(|candidate| {
                            candidate.target.kind() == Some(DefinitionKind::Trait)
                        });
                    }
                }
                candidates
            }
            SiteKind::Member(_) => match &query {
                Some(query) => {
                    let methods = value_use != ValueUse::Place;

                    let mut search = MethodImports::new(
                        self.analysis,
                        query.module,
                        physical.source(),
                        site.replacement,
                        site.prefix,
                        options.shared,
                    );
                    let members = self.member_candidates(
                        &site,
                        query,
                        expected.as_ref().map(|destination| &destination.ty),
                        methods.then_some(&mut search),
                        options.postfix && style != InsertionStyle::Plain && !constant,
                        cancel,
                    )?;
                    deferred_matches = search.deferred;
                    claimed = search.claimed;
                    members
                }
                None => Vec::new(),
            },
            SiteKind::Path { role, .. } => {
                let mut items =
                    names::in_path(self.analysis, module, &site, query.as_ref(), None, cancel)?;
                items.retain(|item| role.accepts(item.kind));
                if items.is_empty()
                    && let Some(head) = qualifiers::missing_head(module, &site, cancel)?
                {
                    let locals = query
                        .as_ref()
                        .map(|query| query.bindings_in_scope(anchor, before))
                        .unwrap_or_default();
                    imports = imports::suggestions_at(
                        self.analysis,
                        module,
                        physical.source(),
                        ImportQuery {
                            span: site.replacement,
                            spelling: head,
                            namespace: NameNamespace::Type,
                            exact: true,
                        },
                        imports::Search {
                            lexical,
                            shared: options.shared,
                        },
                        ImportScope::Qualifier(&locals.occupied),
                        cancel,
                    )?;

                    deferred_matches = !imports.is_empty() && imports::needs_refresh(site.prefix);
                }
                items
            }
            SiteKind::StructField(node) => match &query {
                Some(query) => struct_fields::candidates(*node, &site, query, cancel)?,
                None => Vec::new(),
            },
            SiteKind::ImplMember(node) => {
                impl_members::candidates(self.analysis, module, *node, site.replacement, cancel)?
            }
            SiteKind::Attribute { segments } => attributes::candidates(segments, module, &site),
        };
        if let SiteKind::Names(role) | SiteKind::Path { role, .. } = site.kind {
            if role == NameRole::Literal {
                names::literal_heads(module, &site, &mut candidates, cancel)?;
            } else if role.is_value() || role == NameRole::Pattern {
                units::select(
                    self.analysis,
                    &site,
                    value_use,
                    suffix,
                    &mut candidates,
                    cancel,
                )?;
            }
            if role.is_value() {
                candidates.retain(|item| {
                    item.unit_constructor || qualifiers::accepts(value_use, item.kind)
                });
                if suffix == Suffix::GenericCall {
                    qualifiers::generic_calls(self.analysis, &site, &mut candidates, &mut imports);
                }
            }
        }
        patterns::complete(
            self.analysis,
            query.as_ref(),
            &site,
            &mut candidates,
            cancel,
        )?;
        if style != InsertionStyle::Plain
            && let Some((ty, arity)) = function
            && !constant
            && value_use == ValueUse::Operand
            && matches!(site.kind, SiteKind::Names(_))
            && templates::accepts_expression(&site)
        {
            let mut closure = CompletionCandidate::plain("closure", CompletionKind::Snippet);
            closure.choice = Insertion::Template(templates::closure(arity, cancel)?.into());
            closure.detail = Some(module.declarations().display_type(ty));
            closure.ty = Some(ty.clone());
            candidates.push(closure);
        }
        templates::attach(&site, &mut candidates);
        candidates.sort_by(|a, b| (&a.label, a.kind).cmp(&(&b.label, b.kind)));
        candidates.dedup();
        let decision = Decision::new(
            &site,
            module,
            query.as_ref(),
            expected,
            style,
            value_use,
            cancel,
        )?;
        decision.select(self.analysis, &mut candidates, &claimed, cancel)?;
        let replacement = site.replacement;
        let continuations = qualifiers::check(
            self.analysis,
            module,
            site,
            suffix,
            value_use,
            &mut imports,
            cancel,
        )?;
        cancel.check()?;
        Ok(Some(CompletionList {
            replacement,
            candidates,
            module_slot,
            imports,
            continuations,
            decision,
            deferred_matches,
        }))
    }

    fn member_candidates(
        &self,
        site: &CompletionSite<'_>,
        file: &FileQueries<'_>,
        expected: Option<&Ty>,
        methods: Option<&mut MethodImports<'_>>,
        rewrites: bool,
        cancel: &CancellationToken,
    ) -> Result<Vec<CompletionCandidate>, AnalysisError> {
        let SiteKind::Member(anchor) = site.kind else {
            return Ok(Vec::new());
        };
        let Some((owner, receiver)) = file.member_receiver(anchor) else {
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
        candidates.extend(postfix::await_candidate(site, file, &receiver));
        if rewrites {
            postfix::candidates(
                self.analysis,
                site,
                file,
                &catalog,
                expected,
                cancel,
                &mut candidates,
            )?;
        }
        if let Some((fields, receiver)) = fields {
            let substitution =
                TypeSubstitution::for_owner(receiver.declaration.clone(), &receiver.arguments);
            for field in fields {
                cancel.check()?;
                if field.visibility.allows(field.owner.module(), module) {
                    let mut item = candidate(&field.declaration, CompletionKind::Field);
                    match substitution.apply(&field.ty, cancel) {
                        Ok(ty) => {
                            let hidden = hidden_types(file.module, [&ty], cancel)?;
                            item.detail = Some(semantic::display_type(self.analysis, &ty, &hidden));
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
        let Some(import) = methods else {
            return Ok(candidates);
        };
        for mut method in file.methods_for(&catalog, &receiver, owner, Some(import), cancel)? {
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
