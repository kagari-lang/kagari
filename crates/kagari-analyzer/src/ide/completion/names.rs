//! Completion spellings selected by the same scopes and namespaces used by HIR.

use super::{
    CompletionCandidate, CompletionKind, CompletionRelevance, candidate,
    context::{CompletionSite, NameRole, PathOwner, SiteKind, enclosing_loop, in_constant},
    variant_of,
};
use crate::{
    file::{BindingScope, FileQueries, SelectedBody},
    methods::method_detail,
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
        BindingOrigin, NamespaceId, ResolvedTarget,
        catalog::{LookupContext, LookupHit, LookupResult, NamespaceResult},
    },
};
use kagari_sema::{
    aggregates::{CatalogView, implementations::ImplementationSearchError},
    analysis::error::AnalysisError,
    callable::CallableSignature,
    db::{ModuleView, ProjectView},
    declarations::DeclarationId,
    resolver::resolved::ResolvedName,
    semantic::signatures::TypedFunction,
    typeck::{
        GenericBounds,
        members::{self, MemberQuery},
        table::ResolvedTypeRef,
    },
    types::TypeSubstitution,
};
use kagari_syntax::ast::{borrow::Ast, misc::GenericParamList, ty::QualifiedType, visit::NodeRef};
use kagari_types::{
    names::NameNamespace,
    scalar::BuiltinType,
    surface::{builtin_type, builtin_types},
    ty::{NominalTy, Ty, TyKind},
};
use std::collections::{BTreeMap, BTreeSet};

impl NameRole {
    /// Qualified leaves obey the same grammar as unqualified names.
    pub(super) fn accepts(self, kind: CompletionKind) -> bool {
        match self {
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
    if role == NameRole::Type {
        generic_parameters(module, enclosing, &mut result, &mut shadowed, cancel)?;
    } else if role.is_value() {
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
            if !binding.ty.is_unresolved() {
                item.detail = Some(module.declarations().display_type(&binding.ty));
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
            if let Some(item) = outcome
                .hit()
                .and_then(|hit| target(view, module, spelling, hit))
                && role.accepts(item.kind)
            {
                result.push(item);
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
    if role == NameRole::Interpolation {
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

/// A named local function owns its own generic environment. A method,
/// unlike a local function, also sees its trait or impl parameters.
fn generic_scope<'a, 's>(enclosing: &'s [NodeRef<'a>]) -> &'s [NodeRef<'a>] {
    let first = enclosing
        .iter()
        .rposition(|node| {
            matches!(
                node,
                NodeRef::ModuleBody(_) | NodeRef::FnDef(_) | NodeRef::StaticDef(_)
            )
        })
        .unwrap_or(0);
    &enclosing[first..]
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
            let Some(declaration) = module.declarations().iter().find(|declaration| {
                matches!(declaration.id, DeclarationId::GenericParameter { .. })
                    && declaration.origin.range == span
            }) else {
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

fn type_parameters(node: NodeRef<'_>) -> Option<Ast<'_, GenericParamList>> {
    match node {
        NodeRef::FnDef(node) => node.generic_params(),
        NodeRef::MethodDef(node) => node.generic_params(),
        NodeRef::StructDef(node) => node.generic_params(),
        NodeRef::EnumDef(node) => node.generic_params(),
        NodeRef::TraitDef(node) => node.generic_params(),
        NodeRef::ImplBlock(node) => node.generic_params(),
        NodeRef::TypeAlias(node) => node.generic_params(),
        NodeRef::NativeTypeDef(node) => node.generic_params(),
        NodeRef::AssociatedType(node) => node.generic_params(),
        _ => None,
    }
}

pub(super) fn in_path(
    view: &ProjectView,
    module: ModuleView<'_>,
    site: &CompletionSite<'_>,
    body: Option<&FileQueries<'_>>,
    cancel: &CancellationToken,
) -> Result<Vec<CompletionCandidate>, AnalysisError> {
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
    let namespace = match role {
        NameRole::Import => None,
        NameRole::Type | NameRole::Bound => Some(NameNamespace::Type),
        _ => Some(NameNamespace::Value),
    };
    if let (Some(PathOwner::Qualified(qualified)), Some(namespace)) = (*owner, namespace) {
        return qualified_items(view, module, qualified, namespace, body, cancel);
    }
    if segments.is_empty() {
        return in_scope(
            view,
            module,
            NameRole::Import,
            &[],
            &BindingScope::default(),
            cancel,
        );
    }
    let scope = generic_scope(&site.enclosing);
    if namespace.is_some() && segments == ["Self"] {
        if !scope
            .iter()
            .any(|node| matches!(node, NodeRef::ImplBlock(_) | NodeRef::TraitDef(_)))
        {
            return Ok(Vec::new());
        }
        return self_items(view, module, namespace, site.replacement.start, cancel);
    }
    if let ([name], Some(namespace)) = (segments, namespace)
        && scope
            .iter()
            .rev()
            .filter_map(|node| type_parameters(*node))
            .flat_map(|parameters| parameters.params())
            .any(|parameter| {
                parameter
                    .name()
                    .is_some_and(|token| token.source_text() == *name)
            })
    {
        return generic_items(
            view,
            module,
            name,
            namespace,
            site.replacement.start,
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
        LookupResult::Missing if namespace == Some(NameNamespace::Value) && segments.len() == 1 => {
            let Some(spec) = builtin_types().iter().find(|spec| spec.name == segments[0]) else {
                return Ok(Vec::new());
            };
            return associated_values(module, None, &Ty::builtin(spec.ty), cancel);
        }
        _ => return Ok(Vec::new()),
    };
    let mut result = Vec::new();
    if let NamespaceResult::Found(owner) =
        names.catalog.namespace_of(&context, &hit.target, cancel)?
    {
        for spelling in names.catalog.member_spellings(&owner) {
            cancel.check()?;
            for category in NameNamespace::ALL {
                if namespace == Some(NameNamespace::Type) && category != NameNamespace::Type {
                    continue;
                }
                let outcome = names
                    .catalog
                    .lookup_member(&context, &owner, spelling, category, cancel)?;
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
            }
        }
    }
    let definition = match &hit.target {
        ResolvedTarget::Source(source) => names.catalog.source_definition(source),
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
            result.extend(associated_values(module, definition, &receiver.ty, cancel)?);
        }
    } else if namespace.is_some()
        && let Some(id) = definition
    {
        result.extend(associated_items(view, module, id, namespace, cancel)?);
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
            return associated_items(view, module, owner, namespace, cancel);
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
            associated_values(module, None, &receiver.ty, cancel)?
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
    name: &str,
    namespace: NameNamespace,
    offset: usize,
    cancel: &CancellationToken,
) -> Result<Vec<CompletionCandidate>, AnalysisError> {
    let Some(function) = function_at(module, offset, cancel)? else {
        return Ok(Vec::new());
    };
    let Some(parameter) = function
        .generic_params
        .iter()
        .rev()
        .find(|parameter| parameter.name == name)
    else {
        return Ok(Vec::new());
    };
    let receiver = parameter.as_type();
    let aggregates = module.aggregates(cancel)?;
    let catalog = aggregates.scope(cancel)?;
    let bounds = tooling_members(catalog.expanded_bounds(&function.bounds, cancel))?;
    let available = tooling_members(members::interfaces(
        &catalog, &receiver, None, &bounds, None, cancel,
    ))?;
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

fn function_at<'a>(
    module: ModuleView<'a>,
    offset: usize,
    cancel: &CancellationToken,
) -> Result<Option<&'a TypedFunction>, AnalysisError> {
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
    Ok(enclosing.map(|(_, function)| function))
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
    let function = function_at(module, receiver.start, cancel)?;
    let bounds = match function {
        Some(function) => tooling_members(catalog.expanded_bounds(&function.bounds, cancel))?,
        None => GenericBounds::default(),
    };
    let available = tooling_members(members::interfaces(
        &catalog,
        &receiver_type.ty,
        None,
        &bounds,
        None,
        cancel,
    ))?;
    let Some(selected) = available
        .into_iter()
        .find(|available| available.satisfies(interface))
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
    cancel: &CancellationToken,
) -> Result<Vec<CompletionCandidate>, AnalysisError> {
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
        return interface_items(
            view, module, &catalog, &receiver, available, namespace, cancel,
        );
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
    associated_values(module, Some(owner), &receiver.ty, cancel)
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
        if namespace != Some(NameNamespace::Value) {
            for id in contract.associated_types.keys() {
                cancel.check()?;
                if let Some(declaration) = view.declaration(&DeclarationId::Definition(id.clone()))
                {
                    insert(candidate(declaration, CompletionKind::TypeAlias));
                }
            }
        }
        if namespace != Some(NameNamespace::Type) {
            let mut substitution: TypeSubstitution = contract
                .generic_params
                .iter()
                .cloned()
                .zip(interface.arguments.iter().cloned())
                .collect();
            substitution.insert_receiver(contract.id.clone(), receiver.clone());
            for member in &contract.methods {
                cancel.check()?;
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
                        &member.generic_params,
                        module.declarations(),
                        &substitution,
                        Some((&interface, receiver)),
                        cancel,
                    )?);
                }
            }
            for member in contract.associated_consts.values() {
                cancel.check()?;
                insert(candidate(&member.declaration, CompletionKind::Const));
            }
        }
    }
    Ok(by_name.into_values().flatten().collect())
}

fn associated_values(
    module: ModuleView<'_>,
    path: Option<&DefinitionId>,
    receiver: &Ty,
    cancel: &CancellationToken,
) -> Result<Vec<CompletionCandidate>, AnalysisError> {
    if receiver.is_unresolved() {
        return Ok(Vec::new());
    }
    let catalog = module.aggregates(cancel)?;
    let catalog = catalog.scope(cancel)?;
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
            if is_identifier(&variant.name) {
                let mut item = candidate(&variant.declaration, CompletionKind::Variant);
                item.ty = Some(receiver.clone());
                result.push(item);
            }
        }
    }
    for method in catalog.inherent_methods_for(receiver, cancel) {
        let method = method?;
        let Some(substitution) =
            tooling_members(query.inherent_associated_substitution(method, module.identity()))?
        else {
            continue;
        };
        let function = &method.function;
        result.push(method_detail(
            candidate(&method.site, CompletionKind::Method),
            (function.parameters(), function.return_type()),
            &function.generic_params,
            module.declarations(),
            &substitution,
            None,
            cancel,
        )?);
    }
    match query.inherent_constant_sites(module.identity()) {
        Ok(constants) => result.extend(
            constants
                .into_iter()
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
        ResolvedTarget::Source(source) => {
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
