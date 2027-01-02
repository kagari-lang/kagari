//! Automatic edits may change implicit lookup without introducing a spelling.

use crate::file::{FileQueries, SelectedBody};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::{ModuleIdentity, PackageId, definition::DefinitionId},
    span::Span,
};
use kagari_hir::{
    hir::{
        expr::{ExprKind, ExprPath},
        ids::{BodyOwner, ExprId, HirOwner, LocalId},
        pattern::PatternKind,
        stmt::StmtKind,
        writeability::Writeability,
    },
    imports::catalog::LookupResult,
};
use kagari_sema::{
    aggregates::{
        CatalogView,
        implementations::{ImplementationSearchError, ImplementationSignature},
    },
    analysis::error::AnalysisError,
    db::{ModuleView, ProjectView},
    resolver::resolved::ResolvedName,
    typeck::{
        GenericBounds,
        members::{self, MemberQuery},
        table::CallTarget,
    },
};
use kagari_types::{
    names::NameNamespace,
    ty::{Ty, TyKind, matching::impl_headers_overlap},
};
use std::{
    cell::OnceCell,
    collections::{HashMap, HashSet, hash_map::Entry},
};

/// Collect potential implicit lookups once per affected module. Only a matching
/// selector needs receiver facts. Explicit `<T as Trait>` is not implicit.
#[derive(Default)]
struct Uses<'a> {
    calls: HashMap<&'a str, Vec<(ExprId, ExprId)>>,
    associated: HashSet<&'a str>,
    repaired_path: Option<ExprId>,
    repaired_local: Option<LocalId>,
}

impl<'a> Uses<'a> {
    fn collect(
        module: ModuleView<'a>,
        editing: Option<Span>,
        cancel: &CancellationToken,
    ) -> Result<Self, Cancelled> {
        let nodes = &module.lowered().module.nodes;
        let mut uses = Self::default();
        for (id, expr) in nodes.expressions() {
            cancel.check()?;
            match expr.kind {
                ExprKind::Call { callee, .. } => {
                    if let ExprKind::Field { receiver, name } = nodes.expr(callee).kind {
                        let span = nodes.expr_span(callee);
                        if !editing
                            .is_some_and(|edit| span.start <= edit.start && edit.end == span.end)
                        {
                            uses.calls.entry(name).or_default().push((id, receiver));
                        }
                    }
                }
                ExprKind::Name { path } if !matches!(path, ExprPath::Qualified { .. }) => {
                    if let Some((owner, name)) = path.names(nodes).owner_and_member() {
                        if let ExprPath::Plain(path) = path
                            && module
                                .names()
                                .catalog
                                .lookup_path(
                                    &module.names().items,
                                    path,
                                    NameNamespace::Value,
                                    cancel,
                                )?
                                .hit()
                                .is_some()
                        {
                            continue;
                        }
                        // The unresolved path being repaired is not an old lookup.
                        // Match one exact segment, even with trivia around `::`.
                        if matches!(path, ExprPath::Plain(_))
                            && let Some(head) = owner.single_name()
                            && let Some(edit) = editing
                            && edits_segment(nodes.expr_span(id), edit, head, name)
                            && matches!(
                                module.names().catalog.lookup_name(
                                    &module.names().items,
                                    head,
                                    NameNamespace::Type,
                                    cancel,
                                )?,
                                LookupResult::Missing
                            )
                        {
                            uses.repaired_path = Some(id);
                            continue;
                        }
                        uses.associated.insert(name);
                    }
                }
                _ => {}
            }
        }
        // A missing constructor can leave its own result without a receiver
        // type. Only follow a direct, immutable, unannotated binding by identity.
        if let Some(path) = uses.repaired_path
            && let HirOwner::Body(owner) = path.owner()
            && !uses.calls.is_empty()
        {
            for (_, stmt) in nodes.body_statements(owner) {
                cancel.check()?;
                if let StmtKind::Binding {
                    pattern,
                    initializer,
                    ty: None,
                    writeability: Writeability::Val,
                    ..
                } = stmt.kind
                    && (initializer == path
                        || matches!(nodes.expr(initializer).kind,
                        ExprKind::Call { callee, .. } if callee == path))
                    && let PatternKind::Name { local } = nodes.pattern(pattern).kind
                {
                    uses.repaired_local = Some(local);
                    break;
                }
            }
        }
        Ok(uses)
    }
}

fn edits_segment(path: Span, edit: Span, head: &str, member: &str) -> bool {
    let width = edit.end.checked_sub(edit.start);
    (edit.start == path.start && width == Some(head.len()))
        || (edit.end == path.end && width == Some(member.len()))
}

// BodyOwner is local to the module whose uses we collected. Only body-wide
// facts are shared: the selection offset is never used for cursor queries.
#[derive(Default)]
struct Bodies<'a>(HashMap<BodyOwner, Option<ReceiverBody<'a>>>);

struct ReceiverBody<'a> {
    selected: SelectedBody<'a>,
    bounds: OnceCell<Option<GenericBounds>>,
}

impl<'a> Bodies<'a> {
    fn for_receiver(
        &mut self,
        module: ModuleView<'a>,
        receiver: ExprId,
        cancel: &CancellationToken,
    ) -> Result<Option<&ReceiverBody<'a>>, AnalysisError> {
        let HirOwner::Body(owner) = receiver.owner() else {
            return Ok(None);
        };
        let body = match self.0.entry(owner) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => {
                let offset = module.lowered().module.expr_span(receiver).start;
                let selected = SelectedBody::for_owner(module, owner, offset, cancel)?;
                entry.insert(selected.map(|selected| ReceiverBody {
                    selected,
                    bounds: OnceCell::new(),
                }))
            }
        };
        Ok(body.as_ref())
    }
}

impl ReceiverBody<'_> {
    fn assumptions(
        &self,
        file: &FileQueries<'_>,
        catalog: &CatalogView<'_>,
        cancel: &CancellationToken,
    ) -> Result<Option<&GenericBounds>, Cancelled> {
        if let Some(bounds) = self.bounds.get() {
            return Ok(bounds.as_ref());
        }
        let Some(owner) = file.body_owner() else {
            return Ok(None);
        };
        let bounds = file.body_assumptions(owner, catalog, cancel)?;
        Ok(self.bounds.get_or_init(|| bounds).as_ref())
    }
}

struct Selector<'a> {
    owner: &'a Ty,
    interface: Option<&'a DefinitionId>,
}

fn preserves_receiver<'a>(
    module: ModuleView<'a>,
    uses: &Uses<'_>,
    bodies: &mut Bodies<'a>,
    call: ExprId,
    receiver: ExprId,
    headers: &[Selector<'_>],
    cancel: &CancellationToken,
) -> Result<bool, AnalysisError> {
    let Some(body) = bodies.for_receiver(module, receiver, cancel)? else {
        return Ok(false);
    };
    let file = body.selected.queries(cancel);
    let facts = file.facts();
    let table = facts.typed.type_table();
    let Some(ty) = table.expr_type(receiver) else {
        return Ok(false);
    };
    if ty.is_unresolved() {
        let nodes = &module.lowered().module.nodes;
        let ExprKind::Call { callee, .. } = nodes.expr(call).kind else {
            return Ok(false);
        };
        if !matches!(ty.kind(), TyKind::Error | TyKind::Unknown)
            || table.call_resolution(call).is_some()
            || table.expr_field(callee).is_some()
        {
            return Ok(false);
        }
        return Ok(match nodes.expr(receiver).kind {
            ExprKind::Call { callee, .. } => uses.repaired_path == Some(callee),
            ExprKind::Name { .. } => matches!(facts.names.expr_resolution(receiver),
                Some(ResolvedName::Local(local)) if uses.repaired_local == Some(local)),
            _ => false,
        });
    }
    let mut scope = None;
    for header in headers {
        cancel.check()?;
        if !impl_headers_overlap(&ty, &[], header.owner, &[]) {
            continue;
        }
        let Some(interface) = header.interface else {
            return Ok(false);
        };
        if scope.is_none() {
            let catalog = facts.aggregates.scope(cancel)?;
            let Some(bounds) = body.assumptions(&file, &catalog, cancel)? else {
                return Ok(false);
            };
            let lookup = MemberQuery {
                aggregates: &catalog,
                receiver: &ty,
                assumptions: bounds,
                cancel,
            }
            .method_trait_scope(&module.names().imports);
            scope = match lookup {
                Ok(scope) => Some(scope),
                Err(ImplementationSearchError::LimitExceeded) => return Ok(false),
                Err(ImplementationSearchError::Cancelled) => return Err(Cancelled.into()),
            };
        }
        if scope.as_ref().is_some_and(|scope| scope.allows(interface)) {
            return Ok(false);
        }
    }
    Ok(true)
}

pub(super) struct Effects<'a> {
    view: &'a ProjectView,
    importer: ModuleView<'a>,
    editing: Span,
    uses: HashMap<&'a ModuleIdentity, (Uses<'a>, Bodies<'a>)>,
    traits: HashMap<DefinitionId, bool>,
    packages: HashMap<PackageId, bool>,
    consumers: Option<Vec<ModuleView<'a>>>,
    conditional: Option<HashMap<&'a DefinitionId, Vec<&'a ImplementationSignature>>>,
}

impl<'a> Effects<'a> {
    pub(super) fn new(view: &'a ProjectView, importer: ModuleView<'a>, editing: Span) -> Self {
        Self {
            view,
            importer,
            editing,
            uses: HashMap::new(),
            traits: HashMap::new(),
            packages: HashMap::new(),
            consumers: None,
            conditional: None,
        }
    }

    fn uses(
        &mut self,
        module: ModuleView<'a>,
        cancel: &CancellationToken,
    ) -> Result<&mut (Uses<'a>, Bodies<'a>), Cancelled> {
        Ok(match self.uses.entry(module.identity()) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => {
                let edit = (module.identity() == self.importer.identity()).then_some(self.editing);
                entry.insert((Uses::collect(module, edit, cancel)?, Bodies::default()))
            }
        })
    }

    /// A qualification also admits the facade package, not just the final
    /// declaration's package. Its transitive implementation set is the delta.
    pub(super) fn package_safe(
        &mut self,
        path: &str,
        owner: &ModuleIdentity,
        cancel: &CancellationToken,
    ) -> Result<bool, AnalysisError> {
        let Some((root, _)) = path.split_once("::") else {
            return Ok(false);
        };
        let route = if root == "crate" {
            self.importer.identity()
        } else if let Some(package) = self
            .view
            .physical_sources()
            .packages()
            .scope(self.importer.identity().package())
            .and_then(|scope| scope.dependency_aliases.get(root))
        {
            if package == owner.package() {
                owner
            } else {
                let Some(facade) = self.view.package_modules(package).next() else {
                    return Ok(false);
                };
                facade.identity()
            }
        } else {
            return Ok(false);
        };
        if route.package() == self.importer.identity().package() {
            return Ok(true);
        }
        if let Some(safe) = self.packages.get(route.package()) {
            return Ok(*safe);
        }
        let active = self.importer.aggregates(cancel)?;
        let active = active.scope(cancel)?;
        let safe = active.includes_module(route) || self.delta_safe(route, &active, cancel)?;
        self.packages.insert(route.package().clone(), safe);
        Ok(safe)
    }

    fn delta_safe(
        &mut self,
        route: &ModuleIdentity,
        active: &CatalogView<'_>,
        cancel: &CancellationToken,
    ) -> Result<bool, AnalysisError> {
        let Some(provider) = self.view.module_by_identity(route) else {
            return Ok(false);
        };
        let added = provider.aggregates(cancel)?;
        let added = added.scope(cancel)?;
        let mut selectors: HashMap<&str, Vec<Selector<'_>>> = HashMap::new();
        let mut pending = Vec::new();
        for implementation in added.implementations() {
            cancel.check()?;
            if !active.includes_module(implementation.id.module()) {
                pending.push(implementation);
            }
        }
        // Even a marker without methods may satisfy a bound on an already
        // participating impl. Follow dependencies once per trait, not per use.
        let all = self.view.aggregates(cancel)?.scope(cancel)?;
        if !pending.is_empty() && self.conditional.is_none() {
            let mut dependents = HashMap::<_, Vec<_>>::new();
            for implementation in all.implementations() {
                cancel.check()?;
                for bound in implementation.bounds.values().flatten() {
                    cancel.check()?;
                    dependents
                        .entry(&bound.declaration)
                        .or_default()
                        .push(implementation);
                }
            }
            self.conditional = Some(dependents);
        }
        let mut expanded = HashSet::new();
        while let Some(implementation) = pending.pop() {
            cancel.check()?;
            let interface = &implementation.trait_type.declaration;
            if expanded.insert(interface)
                && let Some(dependents) = self
                    .conditional
                    .as_ref()
                    .and_then(|index| index.get(interface))
            {
                pending.extend(dependents.iter().copied());
            }
            let Some(contract) = all.trait_(interface) else {
                return Ok(false);
            };
            for name in contract.methods.iter().map(|m| m.name.as_str()).chain(
                contract
                    .associated_consts
                    .keys()
                    .filter_map(DefinitionId::name),
            ) {
                cancel.check()?;
                selectors.entry(name).or_default().push(Selector {
                    owner: &implementation.for_type,
                    interface: Some(interface),
                });
            }
        }
        for method in added.inherent_methods() {
            cancel.check()?;
            if !active.includes_module(method.declaration.module()) {
                selectors
                    .entry(&method.function.name)
                    .or_default()
                    .push(Selector {
                        owner: &method.owner,
                        interface: None,
                    });
            }
        }
        if selectors.is_empty() {
            return Ok(true);
        }
        self.preserves_consumers(route, &selectors, cancel)
    }

    fn preserves_consumers(
        &mut self,
        route: &ModuleIdentity,
        selectors: &HashMap<&str, Vec<Selector<'_>>>,
        cancel: &CancellationToken,
    ) -> Result<bool, AnalysisError> {
        // Package hubs also propagate the new dependencies to reverse consumers.
        if self.consumers.is_none() {
            let mut consumers = Vec::new();
            for module in self.view.modules() {
                cancel.check()?;
                let scope = module.aggregates(cancel)?;
                if scope
                    .scope(cancel)?
                    .includes_module(self.importer.identity())
                {
                    consumers.push(module)
                }
            }
            self.consumers = Some(consumers);
        }
        for index in 0..self.consumers.as_ref().expect("collected consumers").len() {
            let module = self.consumers.as_ref().expect("collected consumers")[index];
            cancel.check()?;
            if module
                .aggregates(cancel)?
                .scope(cancel)?
                .includes_module(route)
            {
                continue;
            }
            let (uses, bodies) = self.uses(module, cancel)?;
            if uses
                .associated
                .iter()
                .any(|name| selectors.contains_key(name))
            {
                return Ok(false);
            }
            for (name, sites) in &uses.calls {
                let Some(headers) = selectors.get(name) else {
                    continue;
                };
                for &(call, receiver) in sites {
                    cancel.check()?;
                    if !preserves_receiver(module, uses, bodies, call, receiver, headers, cancel)? {
                        return Ok(false);
                    }
                }
            }
        }
        Ok(true)
    }

    pub(super) fn trait_safe(
        &mut self,
        target: &DefinitionId,
        catalog: &CatalogView<'_>,
        scopes: &[ModuleView<'a>],
        cancel: &CancellationToken,
    ) -> Result<bool, AnalysisError> {
        if scopes.is_empty() {
            return Ok(false);
        }
        if let Some(safe) = self.traits.get(target) {
            return Ok(*safe);
        }
        let mut safe = true;
        for &module in scopes {
            cancel.check()?;
            if module.names().imports.includes_method_trait(target) {
                continue;
            }
            if !self.preserves_uses(module, target, catalog, cancel)? {
                safe = false;
                break;
            }
        }
        self.traits.insert(target.clone(), safe);
        Ok(safe)
    }

    fn preserves_uses(
        &mut self,
        module: ModuleView<'a>,
        target: &DefinitionId,
        catalog: &CatalogView<'_>,
        cancel: &CancellationToken,
    ) -> Result<bool, AnalysisError> {
        let Some(contract) = catalog.trait_(target) else {
            return Ok(false);
        };
        let (uses, bodies) = self.uses(module, cancel)?;
        for id in contract.associated_consts.keys() {
            cancel.check()?;
            if id.name().is_some_and(|name| uses.associated.contains(name)) {
                return Ok(false);
            }
        }
        for method in &contract.methods {
            cancel.check()?;
            let name = method.name.as_str();
            if uses.associated.contains(name) {
                return Ok(false);
            }
            if !method.params.first().is_some_and(|p| p.name == "self") {
                continue;
            }
            for &(call, receiver) in uses.calls.get(name).into_iter().flatten() {
                cancel.check()?;
                let Some(body) = bodies.for_receiver(module, receiver, cancel)? else {
                    return Ok(false);
                };
                let query = body.selected.queries(cancel);
                let table = query.facts().typed.type_table();
                if table.call_resolution(call).is_some_and(|call| {
                    matches!(
                        call.target,
                        CallTarget::Function(_) | CallTarget::SourceFunction(_)
                    )
                }) {
                    continue;
                }
                let Some(ty) = table.expr_type(receiver) else {
                    return Ok(false);
                };
                if ty.is_unresolved() {
                    return Ok(false);
                }
                // The candidate catalog can span the project; caller assumptions cannot.
                let scope = query.facts().aggregates.scope(cancel)?;
                let Some(bounds) = body.assumptions(&query, &scope, cancel)? else {
                    return Ok(false);
                };
                let mut pending = Vec::new();
                match members::interfaces(
                    catalog,
                    &ty,
                    Some(target),
                    bounds,
                    Some(&mut pending),
                    cancel,
                ) {
                    Ok(hits) if hits.is_empty() && pending.is_empty() => {}
                    Err(ImplementationSearchError::Cancelled) => return Err(Cancelled.into()),
                    Ok(_) | Err(ImplementationSearchError::LimitExceeded) => return Ok(false),
                }
            }
        }
        Ok(true)
    }
}
