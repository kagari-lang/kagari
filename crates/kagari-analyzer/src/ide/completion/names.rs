//! Completion spellings selected by the same scopes and namespaces used by HIR.

use super::{
    CompletionCandidate, CompletionKind, CompletionRelevance, candidate,
    context::{CompletionSite, NameRole, PathOwner, SiteKind, enclosing_loop, in_constant},
    variant_of,
};
use crate::{
    file::{BindingScope, FileQueries, SelectedBody},
    ide::{
        imports::{
            ImportMatcher, ImportSuggestion,
            leaf::{Edit as ImportEdit, Leaf},
        },
        signature::semantic,
        visibility::hidden_types,
    },
    methods::method_detail,
    sites::generics::{starts_generic_scope, type_parameters},
};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identifier::is_identifier,
    identity::{DefinitionKind, definition::DefinitionId},
    span::Span,
};
use kagari_hir::{
    hir::item::Item,
    imports::{
        BindingOrigin, ImportKind, NamespaceId, ResolvedTarget,
        catalog::{LookupContext, LookupHit, LookupResult, NamespaceResult},
    },
};
use kagari_sema::{
    aggregates::{AggregateCatalog, CatalogView, implementations::ImplementationSearchError},
    analysis::error::AnalysisError,
    callable::CallableSignature,
    db::{ModuleView, ProjectView},
    declarations::{Declaration, DeclarationId, Declarations},
    resolver::resolved::ResolvedName,
    typeck::{
        GenericBounds,
        members::{self, MemberQuery},
        table::ResolvedTypeRef,
    },
    types::TypeSubstitution,
};
use kagari_syntax::{
    ast::{borrow::Ast, ty::QualifiedType, visit::NodeRef},
    token::TokenKind,
};
use kagari_types::{
    names::NameNamespace,
    scalar::BuiltinType,
    surface::{builtin_type, builtin_types},
    ty::{GenericParam, NominalTy, Ty, TyKind},
};
use std::collections::{BTreeMap, BTreeSet};

impl NameRole {
    /// Qualified leaves obey the same grammar as unqualified names.
    pub(super) fn accepts(self, kind: CompletionKind) -> bool {
        match self {
            Self::Literal => matches!(
                kind,
                CompletionKind::Struct | CompletionKind::TypeAlias | CompletionKind::Variant
            ),
            Self::Bound => matches!(kind, CompletionKind::Trait | CompletionKind::Module),
            Self::Pattern => matches!(
                kind,
                CompletionKind::Module
                    | CompletionKind::Variant
                    | CompletionKind::Const
                    | CompletionKind::Struct
                    | CompletionKind::Enum
                    | CompletionKind::TypeAlias
            ),
            _ => true,
        }
    }
}

pub(super) fn in_scope(
    view: &ProjectView,
    module: ModuleView<'_>,
    role: NameRole,
    enclosing: &[NodeRef<'_>],
    locals: &BindingScope<'_>,
    cancel: &CancellationToken,
) -> Result<Vec<CompletionCandidate>, AnalysisError> {
    if let NameRole::Keywords(words) = role {
        return Ok(words.iter().copied().map(keyword).collect());
    }
    let mut result = Vec::new();
    let mut shadowed = BTreeSet::new();
    if matches!(role, NameRole::Type | NameRole::Literal) {
        generic_parameters(module, enclosing, &mut result, &mut shadowed, cancel)?;
    } else if role.is_value() {
        let hidden = hidden_types(
            module,
            locals.visible.iter().map(|binding| &binding.ty),
            cancel,
        )?;
        for binding in &locals.visible {
            cancel.check()?;
            let declaration = &binding.declaration;
            if role == NameRole::Interpolation && declaration.name == "self" {
                continue;
            }
            let kind = match &declaration.id {
                DeclarationId::Definition(id) if id.kind() == Some(DefinitionKind::Function) => {
                    CompletionKind::Function
                }
                _ => CompletionKind::Binding,
            };
            let mut item = candidate(declaration, kind);
            item.relevance = CompletionRelevance::Local;
            if semantic::has_shape(&binding.ty) {
                item.detail = Some(semantic::display_type(view, &binding.ty, &hidden));
            }
            // A partially known shape is useful for display, not for ranking or invocation.
            if !binding.ty.is_unresolved() {
                item.ty = Some(binding.ty.clone());
            }
            result.push(item);
        }
    }
    let namespace = match role {
        NameRole::Type | NameRole::Bound => Some(NameNamespace::Type),
        NameRole::Interpolation => Some(NameNamespace::Value),
        _ => None,
    };
    let names = module.names();
    for spelling in names.catalog.scope_spellings(&names.items) {
        cancel.check()?;
        for category in NameNamespace::ALL {
            if namespace.is_some_and(|required| category != required)
                || shadowed.contains(spelling)
                || (category == NameNamespace::Value && locals.occupied.contains(spelling))
                || (matches!(role, NameRole::Type)
                    && builtin_type(spelling).is_some_and(|ty| ty != BuiltinType::String))
            {
                continue;
            }
            let outcome = names
                .catalog
                .lookup_name(&names.items, spelling, category, cancel)?;
            // The Type lookup wins even when its result cannot be constructed.
            let type_claimed = role == NameRole::Literal
                && category == NameNamespace::Type
                && !matches!(outcome, LookupResult::Missing);
            if let Some(item) = outcome
                .hit()
                .and_then(|hit| target(view, module, spelling, hit))
                && role.accepts(item.kind)
            {
                result.push(item);
            }
            if type_claimed {
                break;
            }
        }
    }
    if matches!(role, NameRole::Type) {
        for builtin in builtin_types() {
            if !result.iter().any(|item| item.label == builtin.name) {
                result.push(CompletionCandidate::plain(
                    builtin.name,
                    CompletionKind::Primitive,
                ));
            }
        }
    }
    // Keep generic binders until auto-import checks have accounted for shadowing.
    if matches!(role, NameRole::Literal | NameRole::Interpolation) {
        return Ok(result);
    }
    if role == NameRole::Pattern {
        result.extend(["true", "false"].map(keyword));
    } else if role.is_value() {
        value_keywords(role, enclosing, &mut result);
    }
    for spelling in ["crate", "super", "self"] {
        if let Some(item) = names
            .catalog
            .lookup_name(&names.items, spelling, NameNamespace::Type, cancel)?
            .hit()
            .and_then(|hit| target(view, module, spelling, hit))
            && !result.iter().any(|candidate| candidate.label == spelling)
        {
            result.push(item);
        }
    }
    Ok(result)
}

/// A braced head selects a type before a same-named variant. Positional and
/// unit variants cannot consume the existing field list.
pub(super) fn literal_heads(
    module: ModuleView<'_>,
    site: &CompletionSite<'_>,
    items: &mut Vec<CompletionCandidate>,
    cancel: &CancellationToken,
) -> Result<(), AnalysisError> {
    let aggregates = module.aggregates(cancel)?;
    let catalog = aggregates.scope(cancel)?;

    items.retain(|item| match item.kind {
        CompletionKind::Struct => !item.unit_constructor,
        CompletionKind::TypeParameter => item.label == "Self",
        CompletionKind::Variant => {
            let Some(DeclarationId::Definition(id)) = &item.declaration else {
                return false;
            };
            catalog
                .variant(id)
                .is_some_and(|v| v.shape.labels().is_some())
        }
        _ => NameRole::Literal.accepts(item.kind),
    });
    // An identifier followed by a block can recover as a literal. Keep
    // keywords that can consume that block without adding another body.
    if matches!(site.kind, SiteKind::Names(_)) && site.following == Some(TokenKind::LBrace) {
        let mut keywords = Vec::new();
        value_keywords(NameRole::Expression, &site.enclosing, &mut keywords);
        items.extend(
            keywords.into_iter().filter(|item| {
                matches!(item.label.as_str(), "loop" | "return" | "async" | "break")
            }),
        );
    }
    cancel.check()?;
    Ok(())
}

fn keyword(word: &str) -> CompletionCandidate {
    CompletionCandidate::plain(word, CompletionKind::Keyword)
}

fn value_keywords(
    role: NameRole,
    enclosing: &[NodeRef<'_>],
    result: &mut Vec<CompletionCandidate>,
) {
    result.extend(["false", "true"].map(keyword));
    if in_constant(enclosing) {
        return;
    }
    result.extend(["async", "for", "if", "loop", "match", "while"].map(keyword));
    let statement = matches!(role, NameRole::Statement | NameRole::AfterIf);
    if statement {
        result.extend(["fn", "val", "var"].map(keyword));
    }
    if role == NameRole::AfterIf {
        result.push(keyword("else"));
    } else if role == NameRole::Condition {
        result.push(keyword("val"));
    }
    for node in enclosing.iter().rev() {
        match node {
            NodeRef::FnDef(_) | NodeRef::MethodDef(_) => {
                result.push(keyword("return"));
                if statement {
                    result.push(keyword("static"));
                }
                break;
            }
            NodeRef::ClosureExpr(_) | NodeRef::AsyncBlockExpr(_) => {
                result.push(keyword("return"));
                break;
            }
            NodeRef::StaticDef(_) | NodeRef::ModuleBody(_) => break,
            _ => {}
        }
    }
    if enclosing_loop(enclosing).is_some() {
        result.extend(["break", "continue"].map(keyword));
    }
}

fn generic_scope<'a, 's>(enclosing: &'s [NodeRef<'a>]) -> &'s [NodeRef<'a>] {
    let first = enclosing
        .iter()
        .rposition(|node| starts_generic_scope(*node))
        .unwrap_or(0);
    &enclosing[first..]
}

fn binder<'a>(
    module: ModuleView<'a>,
    span: Span,
    cancel: &CancellationToken,
) -> Result<Option<&'a Declaration>, Cancelled> {
    let lowered = &module.lowered().module;
    for id in lowered.headers.generic_parameter_ids() {
        cancel.check()?;
        if lowered.generic_parameter_site(id).name == Some(span) {
            return Ok(module.declarations().generic_parameter(id));
        }
    }
    Ok(None)
}

fn generic_parameters(
    module: ModuleView<'_>,
    enclosing: &[NodeRef<'_>],
    result: &mut Vec<CompletionCandidate>,
    shadowed: &mut BTreeSet<String>,
    cancel: &CancellationToken,
) -> Result<(), AnalysisError> {
    for &node in generic_scope(enclosing).iter().rev() {
        cancel.check()?;
        if matches!(node, NodeRef::TraitDef(_) | NodeRef::ImplBlock(_))
            && shadowed.insert("Self".into())
        {
            result.push(CompletionCandidate::plain(
                "Self",
                CompletionKind::TypeParameter,
            ));
        }
        for param in type_parameters(node)
            .into_iter()
            .flat_map(|list| list.params())
        {
            cancel.check()?;
            let Some(name) = param.name() else { continue };
            let span = name.body_span();
            let Some(declaration) = binder(module, span, cancel)? else {
                continue;
            };
            if shadowed.insert(declaration.name.clone()) {
                let mut item = candidate(declaration, CompletionKind::TypeParameter);
                item.relevance = CompletionRelevance::Local;
                result.push(item);
            }
        }
    }
    Ok(())
}

pub(super) fn in_path(
    view: &ProjectView,
    module: ModuleView<'_>,
    site: &CompletionSite<'_>,
    body: Option<&FileQueries<'_>>,
    proposal: Option<(&ImportSuggestion, &ImportMatcher<'_>)>,
    cancel: &CancellationToken,
) -> Result<Vec<CompletionCandidate>, AnalysisError> {
    let matcher = proposal.map(|(_, matcher)| matcher);
    let SiteKind::Path {
        segments,
        role,
        owner,
        ..
    } = &site.kind
    else {
        unreachable!("completion path selected by the cursor classifier");
    };
    let segments = segments.as_slice();
    if *role == NameRole::Import {
        return import_items(view, module, site, segments, cancel);
    }
    let namespace = match role {
        NameRole::Import => unreachable!("imports have their own absolute route"),
        NameRole::Type | NameRole::Bound => Some(NameNamespace::Type),
        _ => Some(NameNamespace::Value),
    };
    if let (Some(PathOwner::Qualified(qualified)), Some(namespace)) = (*owner, namespace) {
        return qualified_items(view, module, qualified, namespace, body, cancel);
    }

    let scope = generic_scope(&site.enclosing);
    // The separator stays in the path even when the proposed member starts
    // after trailing trivia outside the recovered declaration's range.
    let anchor = site
        .previous
        .map_or(site.replacement.start, |token| token.span().start);
    if namespace.is_some() && segments == ["Self"] {
        if owner.is_some()
            || !scope
                .iter()
                .any(|node| matches!(node, NodeRef::ImplBlock(_) | NodeRef::TraitDef(_)))
        {
            return Ok(Vec::new());
        }
        return self_items(view, module, namespace, anchor, cancel);
    }
    if let ([name], Some(namespace)) = (segments, namespace)
        && let Some(parameter) = scope
            .iter()
            .rev()
            .filter_map(|node| type_parameters(*node))
            .flat_map(|parameters| parameters.params())
            .filter_map(|parameter| parameter.name())
            .find(|token| token.source_text() == *name)
    {
        if owner.is_some() {
            return Ok(Vec::new());
        }
        let Some(DeclarationId::GenericParameter { owner, position }) =
            binder(module, parameter.body_span(), cancel)?.map(|declaration| &declaration.id)
        else {
            return Ok(Vec::new());
        };
        return generic_items(
            view,
            module,
            Ty::parameter(GenericParam {
                owner: owner.into(),
                position: *position,
            }),
            namespace,
            anchor,
            cancel,
        );
    }
    let names = module.names();
    let Some(unit) = names.items.source_unit() else {
        return Ok(Vec::new());
    };
    let context = LookupContext::new(unit);
    let written = segments.join("::");
    let outcome = names
        .catalog
        .lookup_name(&names.items, &written, NameNamespace::Type, cancel)?;
    let hit = match outcome {
        LookupResult::Found(hit) => hit,
        LookupResult::Missing
            if owner.is_none()
                && namespace == Some(NameNamespace::Value)
                && segments.len() == 1 =>
        {
            let Some(spec) = builtin_types().iter().find(|spec| spec.name == segments[0]) else {
                return Ok(Vec::new());
            };
            return associated_values(
                module,
                &module.aggregates(cancel)?,
                None,
                &Ty::builtin(spec.ty),
                Some(module.declarations()),
                matcher,
                cancel,
            );
        }
        _ => return Ok(Vec::new()),
    };
    let mut result = Vec::new();
    if let NamespaceResult::Found(owner) =
        names.catalog.namespace_of(&context, &hit.target, cancel)?
    {
        for spelling in names.catalog.member_spellings(&owner) {
            cancel.check()?;
            if matcher.is_some_and(|filter| filter.rank(spelling).is_none()) {
                continue;
            }
            for category in NameNamespace::ALL {
                if namespace == Some(NameNamespace::Type) && category != NameNamespace::Type {
                    continue;
                }
                let outcome = names
                    .catalog
                    .lookup_member(&context, &owner, spelling, category, cancel)?;
                let type_claimed = *role == NameRole::Literal
                    && category == NameNamespace::Type
                    && !matches!(outcome, LookupResult::Missing);
                if let Some(item) = outcome
                    .hit()
                    .and_then(|hit| target(view, module, spelling, hit))
                    && (namespace.is_none() || item.kind != CompletionKind::Method)
                    && (namespace != Some(NameNamespace::Value)
                        || category == NameNamespace::Value
                        || matches!(
                            item.kind,
                            CompletionKind::Module
                                | CompletionKind::Struct
                                | CompletionKind::Enum
                                | CompletionKind::Trait
                                | CompletionKind::TypeAlias
                        ))
                {
                    result.push(item);
                }
                if type_claimed {
                    break;
                }
            }
        }
    }
    let definition = match &hit.target {
        ResolvedTarget::Source(source) | ResolvedTarget::UnitConstructor(source) => {
            names.catalog.source_definition(source)
        }
        ResolvedTarget::Namespace(_) => None,
    };
    if let Some(PathOwner::Applied(span)) = owner {
        if namespace == Some(NameNamespace::Value)
            && let [Some(receiver)] = checked_types(module, [*span], body, cancel)?
        {
            if !receiver.ty.is_unresolved() {
                for item in &mut result {
                    cancel.check()?;
                    if variant_of(item, &receiver.ty) {
                        item.ty = Some(receiver.ty.clone());
                    }
                }
            }
            // `Type<T>::member(...)` selects an explicit enum constructor.
            // Constants still use the applied receiver; inherent calls put
            // their arguments after the member, as in `Type::make::<T>()`.
            result.extend(associated_values(
                module,
                &module.aggregates(cancel)?,
                definition,
                &receiver.ty,
                None,
                matcher,
                cancel,
            )?);
        }
    } else if namespace.is_some()
        && let Some(id) = definition
    {
        result.extend(associated_items(
            view, module, id, namespace, proposal, cancel,
        )?);
    }
    Ok(result)
}

fn import_items(
    view: &ProjectView,
    module: ModuleView<'_>,
    site: &CompletionSite<'_>,
    segments: &[&str],
    cancel: &CancellationToken,
) -> Result<Vec<CompletionCandidate>, AnalysisError> {
    let names = module.names();
    let Some(unit) = names.items.source_unit() else {
        return Ok(Vec::new());
    };
    let mut edit = ImportEdit::at(view, module, site.replacement, cancel)?;
    let editing = edit.directive.map(|d| d.id);
    let written;
    let suffix = if site.following == Some(TokenKind::ColonColon) {
        // A group prefix or glob changes a set of bindings, not one leaf.
        let Some(directive) = edit
            .directive
            .filter(|d| matches!(d.kind, ImportKind::Named { .. }))
        else {
            return Ok(Vec::new());
        };
        written = directive.path.segments();
        let Some((_, tail)) = written
            .strip_prefix(segments)
            .and_then(|parts| parts.split_first())
        else {
            return Ok(Vec::new());
        };
        if tail.is_empty() {
            return Ok(Vec::new());
        }
        tail
    } else {
        &[][..]
    };
    let alias = site.enclosing.iter().rev().find_map(|node| match node {
        NodeRef::UseTree(tree) => tree.alias().map(|name| name.source_text()),
        _ => None,
    });
    let mut context = LookupContext::new(unit);
    if let Some(id) = editing {
        context = context.excluding(id, NameNamespace::Type)
    }
    let mut spellings = BTreeSet::new();
    if segments.is_empty() {
        spellings.extend([
            "crate",
            "self",
            "super",
            module.identity().package().as_str(),
        ]);
        if let Some(scope) = view
            .physical_sources()
            .packages()
            .scope(module.identity().package())
        {
            spellings.extend(
                scope
                    .dependency_aliases
                    .iter()
                    .map(|(name, _)| name.as_str()),
            );
        }
    } else if let Some(hit) = names
        .catalog
        .absolute(&context, segments, NameNamespace::Type, cancel)?
        .hit()
        && let NamespaceResult::Found(owner) =
            names.catalog.namespace_of(&context, &hit.target, cancel)?
    {
        for name in names.catalog.member_spellings(&owner) {
            cancel.check()?;
            spellings.insert(name);
        }
    }
    let mut result = Vec::new();
    let mut path = segments.to_vec();
    let fixed_name = alias.or_else(|| suffix.last().copied());
    for spelling in spellings {
        cancel.check()?;
        path.truncate(segments.len());
        path.push(spelling);
        // Display the edited qualifier but validate the complete resulting leaf.
        let qualifier = if suffix.is_empty() {
            None
        } else {
            let Some(hit) = names
                .catalog
                .absolute(&context, &path, NameNamespace::Type, cancel)?
                .hit()
            else {
                continue;
            };
            path.extend_from_slice(suffix);
            Some(hit)
        };
        let Some(leaf) = Leaf::lookup(module, &path, editing, cancel)? else {
            break;
        };
        let Some(bindings) = edit.bindings(&leaf, fixed_name.unwrap_or(spelling), cancel)? else {
            continue;
        };
        // One menu edit imports both slots. Prefer Type for display even
        // when a different struct supplies the Value through a glob.
        let display = qualifier.or_else(|| {
            NameNamespace::ALL
                .into_iter()
                .find_map(|ns| leaf.hit(ns).cloned())
        });
        if let Some(hit) = display
            && let Some(mut item) = target(view, module, spelling, hit)
            && item.kind != CompletionKind::Method
        {
            item.unit_constructor = false;
            item.bindings = Some(bindings);
            result.push(item);
        }
    }
    Ok(result)
}

fn self_items(
    view: &ProjectView,
    module: ModuleView<'_>,
    namespace: Option<NameNamespace>,
    offset: usize,
    cancel: &CancellationToken,
) -> Result<Vec<CompletionCandidate>, AnalysisError> {
    let lowered = &module.lowered().module;
    let contains = |item| {
        let span = lowered.item_site(item).full;
        span.start <= offset && offset <= span.end
    };
    for item in &lowered.headers.traits {
        cancel.check()?;
        if contains(Item::Trait(item.id))
            && let Some(owner) = module
                .declarations()
                .definition(ResolvedName::Trait(item.id))
        {
            return associated_items(view, module, owner, namespace, None, cancel);
        }
    }
    for item in &lowered.headers.impls {
        cancel.check()?;
        if !contains(Item::Impl(item.id)) {
            continue;
        }
        let signatures = module.signatures(cancel)?.signature_facts();
        let Some(receiver) = item
            .for_type
            .and_then(|reference| signatures.type_ref(reference))
        else {
            return Ok(Vec::new());
        };
        let mut result = if namespace == Some(NameNamespace::Value) {
            associated_values(
                module,
                &module.aggregates(cancel)?,
                None,
                &receiver.ty,
                Some(module.declarations()),
                None,
                cancel,
            )?
        } else {
            Vec::new()
        };
        if let Some(reference) = &item.trait_ref
            && let Some(interface) = signatures.constraint(reference.ty).or_else(|| {
                let TyKind::Trait(interface) = signatures.type_ref(reference.ty)?.ty.kind() else {
                    return None;
                };
                Some(interface.clone())
            })
        {
            let aggregates = module.aggregates(cancel)?;
            let catalog = aggregates.scope(cancel)?;
            let available =
                tooling_members(catalog.trait_closure(&interface, &receiver.ty, cancel))?;
            result.extend(interface_items(
                view,
                module,
                &catalog,
                &receiver.ty,
                available,
                namespace,
                cancel,
            )?);
        }
        return Ok(result);
    }
    Ok(Vec::new())
}

fn generic_items(
    view: &ProjectView,
    module: ModuleView<'_>,
    receiver: Ty,
    namespace: NameNamespace,
    offset: usize,
    cancel: &CancellationToken,
) -> Result<Vec<CompletionCandidate>, AnalysisError> {
    let aggregates = module.aggregates(cancel)?;
    let catalog = aggregates.scope(cancel)?;
    let mut bounds = enclosing_bounds(module, &catalog, offset, cancel)?;
    // A blanket impl can supply a callable, not a projection source for T.
    let available = if namespace == NameNamespace::Type {
        bounds.remove(&receiver).unwrap_or_default()
    } else {
        tooling_members(members::interfaces(
            &catalog, &receiver, None, &bounds, None, cancel,
        ))?
    };
    interface_items(
        view,
        module,
        &catalog,
        &receiver,
        available,
        Some(namespace),
        cancel,
    )
}

fn enclosing_bounds(
    module: ModuleView<'_>,
    catalog: &CatalogView<'_>,
    offset: usize,
    cancel: &CancellationToken,
) -> Result<GenericBounds, AnalysisError> {
    let signatures = module.signatures(cancel)?;
    let lowered = &module.lowered().module;
    let mut enclosing = None;
    for function in signatures.functions() {
        cancel.check()?;
        let span = lowered.item_site(Item::Function(function.id)).full;
        if span.start <= offset && offset <= span.end {
            let width = span.end - span.start;
            if enclosing.is_none_or(|(best, _)| width < best) {
                enclosing = Some((width, function));
            }
        }
    }
    let header;
    let bounds = if let Some((_, function)) = enclosing {
        &function.bounds
    } else {
        header = signatures.declaration_bounds(
            module.lowered(),
            module.signature_declarations(cancel)?,
            Span::new(offset, offset),
        );
        &header
    };
    tooling_members(catalog.expanded_bounds(bounds, cancel))
}

fn qualified_items(
    view: &ProjectView,
    module: ModuleView<'_>,
    qualified: Ast<'_, QualifiedType>,
    namespace: NameNamespace,
    body: Option<&FileQueries<'_>>,
    cancel: &CancellationToken,
) -> Result<Vec<CompletionCandidate>, AnalysisError> {
    let Some(receiver) = qualified.receiver() else {
        return Ok(Vec::new());
    };
    let Some(reference) = qualified.trait_ref() else {
        return Ok(Vec::new());
    };
    let receiver = receiver.body_span();
    let types = [receiver, reference.body_span()];
    let [Some(receiver_type), Some(trait_type)] = checked_types(module, types, body, cancel)?
    else {
        return Ok(Vec::new());
    };
    let TyKind::Trait(interface) = trait_type.ty.kind() else {
        return Ok(Vec::new());
    };
    let aggregates = module.aggregates(cancel)?;
    let catalog = aggregates.scope(cancel)?;
    let mut bounds = enclosing_bounds(module, &catalog, receiver.start, cancel)?;
    let projection = namespace == NameNamespace::Type;
    let available = if projection && matches!(receiver_type.ty.kind(), TyKind::Parameter(_)) {
        bounds.remove(&receiver_type.ty).unwrap_or_default()
    } else {
        tooling_members(members::interfaces(
            &catalog,
            &receiver_type.ty,
            None,
            &bounds,
            None,
            cancel,
        ))?
    };
    if projection {
        return projection_items(view, &catalog, available, Some(interface), cancel);
    }
    let Some(selected) = available
        .into_iter()
        .find(|bound| bound.satisfies(interface))
    else {
        return Ok(Vec::new());
    };
    let inherited = tooling_members(catalog.trait_closure(&selected, &receiver_type.ty, cancel))?;
    interface_items(
        view,
        module,
        &catalog,
        &receiver_type.ty,
        inherited,
        Some(namespace),
        cancel,
    )
}

fn checked_types<const N: usize>(
    module: ModuleView<'_>,
    spans: [Span; N],
    body: Option<&FileQueries<'_>>,
    cancel: &CancellationToken,
) -> Result<[Option<ResolvedTypeRef>; N], AnalysisError> {
    let signatures = module.signatures(cancel)?.signature_facts();
    let mut ids = [None; N];
    for (id, range) in module.lowered().module.nodes.type_ref_sites() {
        cancel.check()?;
        if let Some(i) = spans.iter().position(|&span| span == range) {
            ids[i] = Some(id);
        }
    }
    let mut found = ids.map(|id| id.and_then(|id| signatures.type_ref(id).cloned()));
    if ids
        .iter()
        .zip(&found)
        .all(|(id, ty)| id.is_none() || ty.is_some())
    {
        return Ok(found);
    }
    let fallback = if body.is_none() {
        SelectedBody::at(module, spans[0].start, cancel)?
    } else {
        None
    };
    let query = fallback.as_ref().map(|selected| selected.queries(cancel));
    let table = body
        .map(|file| file.facts().typed.type_table())
        .or_else(|| query.as_ref().map(|file| file.facts().typed.type_table()));
    if let Some(table) = table {
        for (reference, id) in found.iter_mut().zip(ids) {
            if reference.is_none() {
                *reference = id.and_then(|id| table.type_ref(id).cloned());
            }
        }
    }
    Ok(found)
}

fn tooling_members<T: Default>(
    result: Result<T, ImplementationSearchError>,
) -> Result<T, AnalysisError> {
    match result {
        Ok(value) => Ok(value),
        Err(ImplementationSearchError::LimitExceeded) => Ok(T::default()),
        Err(ImplementationSearchError::Cancelled) => Err(Cancelled.into()),
    }
}

fn associated_items(
    view: &ProjectView,
    module: ModuleView<'_>,
    owner: &DefinitionId,
    namespace: Option<NameNamespace>,
    proposal: Option<(&ImportSuggestion, &ImportMatcher<'_>)>,
    cancel: &CancellationToken,
) -> Result<Vec<CompletionCandidate>, AnalysisError> {
    let matcher = proposal.map(|(_, matcher)| matcher);
    if owner.kind() == Some(DefinitionKind::Trait) {
        let aggregates = module.aggregates(cancel)?;
        let catalog = aggregates.scope(cancel)?;
        let Some(contract) = catalog.trait_(owner) else {
            return Ok(Vec::new());
        };
        let interface = NominalTy {
            declaration: owner.clone(),
            arguments: contract
                .generic_params
                .iter()
                .map(|parameter| parameter.as_type())
                .collect(),
            associated_types: Default::default(),
        };
        let receiver = Ty::self_type(owner.clone());
        let available = tooling_members(catalog.trait_closure(&interface, &receiver, cancel))?;
        if namespace == Some(NameNamespace::Type) {
            return projection_items(view, &catalog, available, None, cancel);
        }
        return interface_values(module, &catalog, &receiver, available, matcher, cancel);
    }
    if namespace == Some(NameNamespace::Type) {
        return Ok(Vec::new());
    }
    let signatures = module.signature_declarations(cancel)?;
    let types = signatures.imported_types();
    if let Some(alias) = types.alias(owner)
        && (!alias.parameters.is_empty() || alias.error.is_some())
    {
        return Ok(Vec::new());
    }
    let Some(receiver) = types.by_declaration(owner) else {
        return Ok(Vec::new());
    };
    // The open receiver carries the type declaration's binders, not the
    // importing module's or the impl's own generic parameter identities.
    let binders = view
        .module_by_identity(owner.module())
        .unwrap_or(module)
        .declarations();
    let aggregates = match proposal {
        Some((route, _)) if route.target == *owner => route.member_catalog(view, module, cancel)?,
        _ => module.aggregates(cancel)?,
    };
    associated_values(
        module,
        &aggregates,
        Some(owner),
        &receiver.ty,
        Some(binders),
        matcher,
        cancel,
    )
}

fn projection_items(
    view: &ProjectView,
    catalog: &CatalogView<'_>,
    available: Vec<NominalTy>,
    qualifier: Option<&NominalTy>,
    cancel: &CancellationToken,
) -> Result<Vec<CompletionCandidate>, AnalysisError> {
    // Select applications once per declaring trait. An explicit qualifier
    // cannot name a member inherited from a different declaration.
    let mut groups = BTreeMap::<_, Vec<_>>::new();
    if let Some(interface) = qualifier {
        groups.insert(interface.declaration.clone(), available);
    } else {
        for bound in available {
            cancel.check()?;
            groups
                .entry(bound.declaration.clone())
                .or_default()
                .push(bound);
        }
    }
    let mut by_name = BTreeMap::new();
    for (owner, bounds) in groups {
        cancel.check()?;
        let Some(contract) = catalog.trait_(&owner) else {
            continue;
        };
        let unique = members::projection_bound(bounds, qualifier, cancel).is_some();
        for id in contract.associated_types.keys() {
            cancel.check()?;
            if let Some(declaration) = view.declaration(&DeclarationId::Definition(id.clone())) {
                let kind = CompletionKind::TypeAlias;
                // Even an ambiguous application blocks another owner of the same name.
                by_name
                    .entry(declaration.name.as_str())
                    .and_modify(|prior| *prior = None)
                    .or_insert_with(|| unique.then(|| candidate(declaration, kind)));
            }
        }
    }
    Ok(by_name.into_values().flatten().collect())
}

fn interface_items(
    view: &ProjectView,
    module: ModuleView<'_>,
    catalog: &CatalogView<'_>,
    receiver: &Ty,
    available: Vec<NominalTy>,
    namespace: Option<NameNamespace>,
    cancel: &CancellationToken,
) -> Result<Vec<CompletionCandidate>, AnalysisError> {
    if namespace == Some(NameNamespace::Type) {
        return projection_items(view, catalog, available, None, cancel);
    }
    interface_values(module, catalog, receiver, available, None, cancel)
}

fn interface_values(
    module: ModuleView<'_>,
    catalog: &CatalogView<'_>,
    receiver: &Ty,
    available: Vec<NominalTy>,
    matcher: Option<&ImportMatcher<'_>>,
    cancel: &CancellationToken,
) -> Result<Vec<CompletionCandidate>, AnalysisError> {
    let mut by_name = BTreeMap::<_, Option<CompletionCandidate>>::new();
    let mut insert = |item: CompletionCandidate| {
        by_name
            .entry((item.label.clone(), item.kind))
            .and_modify(|prior| {
                if prior.as_ref() != Some(&item) {
                    *prior = None;
                }
            })
            .or_insert(Some(item));
    };
    for interface in available {
        cancel.check()?;
        let Some(contract) = catalog.trait_(&interface.declaration) else {
            continue;
        };
        let mut substitution: TypeSubstitution = contract
            .generic_params
            .iter()
            .cloned()
            .zip(interface.arguments.iter().cloned())
            .collect();
        substitution.insert_receiver(contract.id.clone(), receiver.clone());
        for member in &contract.methods {
            cancel.check()?;
            if matcher.is_some_and(|filter| filter.rank(&member.declaration.name).is_none()) {
                continue;
            }
            if member
                .params
                .first()
                .is_none_or(|parameter| parameter.name != "self")
            {
                let item = candidate(&member.declaration, CompletionKind::Method);
                let parameters = member
                    .params
                    .iter()
                    .map(|parameter| (parameter.name.as_str(), &parameter.ty));
                insert(method_detail(
                    item,
                    (parameters, &member.return_type),
                    (&member.generic_params, &member.bounds),
                    (module, module.declarations(), None),
                    &substitution,
                    Some((&interface, receiver)),
                    cancel,
                )?);
            }
        }
        for member in contract.associated_consts.values() {
            cancel.check()?;
            if matcher.is_none_or(|filter| filter.rank(&member.declaration.name).is_some()) {
                insert(candidate(&member.declaration, CompletionKind::Const));
            }
        }
    }
    Ok(by_name.into_values().flatten().collect())
}

fn associated_values(
    module: ModuleView<'_>,
    aggregates: &AggregateCatalog,
    path: Option<&DefinitionId>,
    receiver: &Ty,
    method_binders: Option<&Declarations>,
    matcher: Option<&ImportMatcher<'_>>,
    cancel: &CancellationToken,
) -> Result<Vec<CompletionCandidate>, AnalysisError> {
    if receiver.is_unresolved() {
        return Ok(Vec::new());
    }
    let catalog = aggregates.scope(cancel)?;
    let query = MemberQuery {
        aggregates: &catalog,
        receiver,
        assumptions: &GenericBounds::default(),
        cancel,
    };
    let mut result = Vec::new();
    // An alias has no import namespace. Its applied type selects variants in
    // expressions and patterns only. Ordinary enums already use lookup_member.
    if path.and_then(DefinitionId::kind) == Some(DefinitionKind::TypeAlias)
        && let TyKind::Enum(ty) = receiver.kind()
        && let Some(owner) = catalog.enumeration(&ty.declaration)
    {
        for variant in &owner.variants {
            cancel.check()?;
            if is_identifier(&variant.name)
                && matcher.is_none_or(|filter| filter.rank(&variant.name).is_some())
            {
                let mut item = candidate(&variant.declaration, CompletionKind::Variant);
                item.ty = Some(receiver.clone());
                result.push(item);
            }
        }
    }
    if let Some(binders) = method_binders {
        for method in catalog.inherent_methods_for(receiver, cancel) {
            let method = method?;
            if matcher.is_some_and(|filter| filter.rank(&method.function.name).is_none()) {
                continue;
            }
            let Some(substitution) =
                tooling_members(query.associated_candidate(method, module.identity()))?
            else {
                continue;
            };
            let function = &method.function;
            result.push(method_detail(
                candidate(&method.site, CompletionKind::Method),
                (function.parameters(), function.return_type()),
                (&function.generic_params, &function.bounds),
                (module, binders, None),
                &substitution,
                None,
                cancel,
            )?);
        }
    }
    match query.inherent_constant_sites(module.identity()) {
        Ok(constants) => result.extend(
            constants
                .into_iter()
                .filter(|site| matcher.is_none_or(|filter| filter.rank(&site.name).is_some()))
                .map(|site| candidate(site, CompletionKind::Const)),
        ),
        Err(ImplementationSearchError::LimitExceeded) => {}
        Err(ImplementationSearchError::Cancelled) => return Err(Cancelled.into()),
    }
    Ok(result)
}

fn target(
    view: &ProjectView,
    importer: ModuleView<'_>,
    spelling: &str,
    hit: LookupHit,
) -> Option<CompletionCandidate> {
    let catalog = &importer.names().catalog;
    let (id, kind) = match hit.target {
        ResolvedTarget::Source(source) | ResolvedTarget::UnitConstructor(source) => {
            let id = catalog.source_definition(&source)?;
            (Some(id), kind(id.kind()?)?)
        }
        ResolvedTarget::Namespace(NamespaceId::Module(unit)) => (
            Some(catalog.source_declarations(&unit)?.root()),
            CompletionKind::Module,
        ),
        ResolvedTarget::Namespace(namespace @ NamespaceId::InstalledPrefix(_)) => {
            let (owner, _) = catalog.namespace_scope(&namespace)?;
            let mut item = CompletionCandidate::plain(spelling, CompletionKind::Module);
            item.declaration = DefinitionId::root(owner.clone())
                .ok()
                .map(DeclarationId::Definition);
            return Some(item);
        }
        ResolvedTarget::Namespace(NamespaceId::Associated(source)) => {
            let id = catalog.source_definition(&source)?;
            (Some(id), kind(id.kind()?)?)
        }
    };
    let identity = id.map(|id| DeclarationId::Definition(id.clone()));
    let mut result =
        if let Some(declaration) = identity.as_ref().and_then(|id| view.declaration(id)) {
            candidate(declaration, kind)
        } else {
            let mut item = CompletionCandidate::plain(spelling, kind);
            item.declaration = identity;
            item
        };
    result.unit_constructor = matches!(hit.target, ResolvedTarget::UnitConstructor(_));
    if result.label != spelling {
        result.label = spelling.into();
    }
    if matches!(hit.via.first(), Some(BindingOrigin::Prelude(_))) {
        result.relevance = CompletionRelevance::Implicit;
    }
    Some(result)
}

pub(super) fn kind(kind: DefinitionKind) -> Option<CompletionKind> {
    Some(match kind {
        DefinitionKind::Function => CompletionKind::Function,
        DefinitionKind::Method => CompletionKind::Method,
        DefinitionKind::Field => CompletionKind::Field,
        DefinitionKind::Const => CompletionKind::Const,
        DefinitionKind::Static => CompletionKind::Static,
        DefinitionKind::Module => CompletionKind::Module,
        DefinitionKind::Struct | DefinitionKind::NativeType | DefinitionKind::HostType => {
            CompletionKind::Struct
        }
        DefinitionKind::Enum => CompletionKind::Enum,
        DefinitionKind::Variant => CompletionKind::Variant,
        DefinitionKind::Trait => CompletionKind::Trait,
        DefinitionKind::AssociatedType | DefinitionKind::TypeAlias => CompletionKind::TypeAlias,
        DefinitionKind::Impl => return None,
    })
}
