//! Infer open member predicates before exposing the catalog. Only prerequisites
//! on a path back into the same implementation component replace a written
//! member type. Ordinary search verifies the original obligations afterwards.

use super::visit_members;
#[cfg(test)]
use crate::tests::cancellation::{Checkpoint, checkpoint};
use crate::{
    DiagnosticBuffer,
    aggregates::{
        AggregateCatalog, CatalogView,
        implementations::{
            ImplementationSearchContext, ImplementationSearchError, ImplementationSearchLimits,
            ImplementationSignature, SearchBudget,
        },
    },
    components,
    declarations::Declarations,
    typeck::aliases::within_expansion_limit,
    types::{NominalTyExt, TyExt, TypeSubstitution},
};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::definition::DefinitionId,
    span::Span,
};
use kagari_hir::{
    collections::{HashMap, HashSet},
    hir::item::Module,
    imports::declared::DeriveRequest,
};
use kagari_source::diagnostic::{Diagnostic, DiagnosticKind};
use kagari_types::{
    language::Protocol,
    ty::{GenericParam, NominalTy, Ty, TyKind},
};
use std::{
    collections::{BTreeMap, VecDeque, btree_map::Entry},
    mem, slice,
    sync::Arc,
};

struct Header<'a> {
    id: &'a DefinitionId,
    request: &'a DeriveRequest,
    file: usize,
    members: Vec<Seed>,
    external: Option<Inferred>,
}

type Inferred = BTreeMap<(Ty, NominalTy), DefinitionId>;

struct Seed {
    ty: Ty,
    origin: DefinitionId,
    site: Span,
}

struct Member {
    origin: DefinitionId,
    site: Span,
    goals: Vec<Goal>,
}

struct Goal {
    ty: Ty,
    required: NominalTy,
    parents: Vec<usize>,
    // A closed recursive application needs no further binder translation.
    target: Option<(usize, Option<TypeSubstitution>)>,
}

struct Edge {
    origin: DefinitionId,
    caller: usize,
    substitution: TypeSubstitution,
    site: Span,
}

type File<'a> = (&'a Module, &'a Declarations, &'a mut DiagnosticBuffer);

fn invalid(header: &Header<'_>, files: &mut [File<'_>], site: Span, reason: &'static str) {
    files[header.file].2.push(
        Diagnostic::error(DiagnosticKind::InvalidDerive { reason })
            .with_span(site)
            .with_related(header.request.site),
    );
}

impl AggregateCatalog {
    pub(crate) fn seal_derived<'a>(
        &mut self,
        files: impl Iterator<Item = File<'a>>,
        cancel: &CancellationToken,
    ) -> Result<(), Cancelled> {
        let mut files: Vec<_> = files.collect();
        let mut headers = Vec::new();
        let mut ordinals = HashMap::default();
        let catalog = self.scope(cancel)?;
        for file in 0..files.len() {
            let declarations = files[file].1;
            for (id, request) in declarations.derived_impls() {
                cancel.check()?;
                let Some(implementation) = catalog.implementation_signature(id) else {
                    continue;
                };
                if implementation.generic_params.is_empty() {
                    continue;
                }
                let mut members = Vec::new();
                let mut seen = HashSet::default();
                visit_members(
                    &catalog,
                    files[file].0,
                    request,
                    implementation,
                    |ty, site, origin| {
                        cancel.check()?;
                        if ty.contains_parameter() && !ty.is_unresolved() && seen.insert(ty.clone())
                        {
                            members.push(Seed {
                                ty,
                                site,
                                origin: origin.clone(),
                            });
                        }
                        Ok(())
                    },
                )?;
                if !members.is_empty() {
                    ordinals.insert(id, headers.len());
                    let mut header = Header {
                        id,
                        request,
                        file,
                        members,
                        external: None,
                    };
                    if header.permutes(&implementation.for_type) {
                        let visible = self.for_module(id.module(), cancel)?;
                        header.external = header.external_requirements(
                            &visible.scope(cancel)?,
                            implementation,
                            &mut files,
                            cancel,
                        )?;
                    }
                    headers.push(header);
                }
            }
        }
        if headers.is_empty() {
            return Ok(());
        }
        drop(catalog);
        let mut graph = vec![Vec::new(); headers.len()];
        let mut members = Vec::with_capacity(headers.len());
        let mut start = 0;
        while start < headers.len() {
            let file = headers[start].file;
            let visible = self.for_module(headers[start].id.module(), cancel)?;
            let catalog = visible.scope(cancel)?;
            while start < headers.len() && headers[start].file == file {
                #[cfg(test)]
                checkpoint(Checkpoint::DerivePredicates);
                cancel.check()?;
                let row = &headers[start];
                let implementation = catalog
                    .implementation_signature(row.id)
                    .expect("checked header");
                let discovered = row.discover(
                    &catalog,
                    implementation,
                    &ordinals,
                    &headers,
                    &mut files,
                    cancel,
                )?;
                for member in &discovered {
                    cancel.check()?;
                    graph[start].extend(
                        member
                            .goals
                            .iter()
                            .filter_map(|goal| goal.target.as_ref().map(|(index, _)| *index)),
                    );
                }
                members.push(discovered);
                start += 1;
            }
        }
        drop(ordinals);
        let groups = partition(graph, cancel)?;
        let mut components = vec![Vec::new(); headers.len()];
        for (index, &group) in groups.iter().enumerate() {
            cancel.check()?;
            components[group].push(index);
        }
        let mut bounds = vec![Inferred::default(); headers.len()];
        let mut callers = (0..headers.len()).map(|_| Vec::new()).collect::<Vec<_>>();
        for component in components {
            cancel.check()?;
            for &index in &component {
                for member in mem::take(&mut members[index]) {
                    member.collect(
                        index,
                        &groups,
                        &mut callers,
                        &mut bounds[index],
                        headers[index].request.protocol,
                        cancel,
                    )?;
                }
            }
            if component.iter().any(|&i| !callers[i].is_empty()) {
                propagate(
                    &component,
                    &headers,
                    &mut callers,
                    &mut bounds,
                    &mut files,
                    cancel,
                )?;
                for index in component {
                    cancel.check()?;
                    callers[index] = Vec::new();
                }
            }
        }
        let indexes = Arc::get_mut(&mut self.indexes).expect("unpublished catalog");
        for (header, inferred) in headers.into_iter().zip(bounds) {
            cancel.check()?;
            if inferred.is_empty() {
                continue;
            }
            let declared = indexes.candidates.implementation_bounds_mut(header.id);
            for ((ty, required), origin) in inferred {
                cancel.check()?;
                let entries = declared.entry(ty.clone()).or_default();
                if !entries.contains(&required) {
                    Arc::make_mut(&mut indexes.member_witnesses)
                        .insert((header.id.clone(), ty, required.clone()), origin);
                    entries.push(required);
                }
            }
        }
        Ok(())
    }
}

impl Header<'_> {
    fn permutes(&self, receiver: &Ty) -> bool {
        let (TyKind::Struct(owner) | TyKind::ValueStruct(owner) | TyKind::Enum(owner)) =
            receiver.kind()
        else {
            unreachable!("derived receiver")
        };
        self.members.iter().any(|seed| {
            matches!(seed.ty.kind(), TyKind::Struct(n) | TyKind::ValueStruct(n) | TyKind::Enum(n)
                if n.declaration == owner.declaration && seed.ty != *receiver
                && n.arguments.iter().all(|arg| matches!(arg.kind(), TyKind::Parameter(_))))
        })
    }

    // A wrapper sees predicates of the generic declaration. Expanding its
    // raw recursive fields under a partial application can enumerate every
    // permutation of a receiver, even inside an otherwise closed tuple.
    // Reduce local recursion first. Keep the original edges for the full
    // graph, including the growth check across other declarations.
    fn external_requirements(
        &self,
        catalog: &CatalogView<'_>,
        implementation: &ImplementationSignature,
        files: &mut [File<'_>],
        cancel: &CancellationToken,
    ) -> Result<Option<Inferred>, Cancelled> {
        let mut ordinals = HashMap::default();
        ordinals.insert(self.id, 0);
        let headers = slice::from_ref(self);
        let members = self.discover(catalog, implementation, &ordinals, headers, files, cancel)?;
        let mut callers = [Vec::new()];
        let mut bounds = Inferred::default();
        for member in members {
            member.collect(
                0,
                &[0],
                &mut callers,
                &mut bounds,
                self.request.protocol,
                cancel,
            )?;
        }
        // Only parameter edges can permute the same set of arguments.
        // Leave constructors and their growth diagnostics to the full graph.
        if callers[0].iter().any(|edge| {
            edge.substitution
                .values()
                .any(|arg| !matches!(arg.kind(), TyKind::Parameter(_)))
        }) {
            return Ok(None);
        }
        propagate(
            &[0],
            headers,
            &mut callers,
            slice::from_mut(&mut bounds),
            files,
            cancel,
        )?;
        Ok(Some(bounds))
    }

    fn discover(
        &self,
        catalog: &CatalogView<'_>,
        implementation: &ImplementationSignature,
        ordinals: &HashMap<&DefinitionId, usize>,
        headers: &[Header<'_>],
        files: &mut [File<'_>],
        cancel: &CancellationToken,
    ) -> Result<Vec<Member>, Cancelled> {
        let mut members = Vec::new();
        let assumptions = match catalog.expanded_bounds(&implementation.bounds, cancel) {
            Ok(bounds) => bounds,
            Err(ImplementationSearchError::Cancelled) => return Err(Cancelled),
            Err(ImplementationSearchError::LimitExceeded) => return Ok(members),
        };
        let context = ImplementationSearchContext {
            assumptions: &assumptions,
            limits: ImplementationSearchLimits::PROOF,
            cancel,
        };
        for seed in &self.members {
            match seed.discover(catalog, implementation, context, ordinals, headers) {
                Ok(member) => members.push(member),
                Err(ImplementationSearchError::Cancelled) => return Err(Cancelled),
                Err(ImplementationSearchError::LimitExceeded) => invalid(
                    self,
                    files,
                    seed.site,
                    "member obligation exceeds trait search limits",
                ),
            }
        }
        Ok(members)
    }
}

fn open(ty: &Ty, required: &NominalTy) -> bool {
    ty.contains_parameter()
        || required
            .arguments
            .iter()
            .chain(required.associated_types.values())
            .any(Ty::contains_parameter)
}

impl Goal {
    fn new(ty: Ty, required: NominalTy) -> Self {
        Self {
            ty,
            required,
            parents: Vec::new(),
            target: None,
        }
    }
}

impl Seed {
    fn discover(
        &self,
        catalog: &CatalogView<'_>,
        implementation: &ImplementationSignature,
        context: ImplementationSearchContext<'_>,
        ordinals: &HashMap<&DefinitionId, usize>,
        headers: &[Header<'_>],
    ) -> Result<Member, ImplementationSearchError> {
        let mut budget = SearchBudget::new(context)?;
        let mut visiting = HashSet::default();
        let ty = catalog.normalize_for_search(&self.ty, &mut visiting, &mut budget)?;
        let mut seen = HashMap::default();
        let required = &implementation.trait_type;
        let mut goals = vec![Goal::new(ty, required.clone())];
        let mut next = 0;
        while next < goals.len() {
            let index = next;
            next += 1;
            let goal = &goals[index];
            if !open(&goal.ty, &goal.required) {
                continue;
            }
            let mut step = catalog.derive_dependencies(&goal.ty, &goal.required, &mut budget)?;
            if let Some((id, matched)) = step.implementation.take()
                && let Some(&target) = ordinals.get(&id)
            {
                let callee = &headers[target];
                // The nominal application already carries its declared constraints.
                // Only the missing, inferred member predicates can add new edges.
                step.requirements.clear();
                let same = id == implementation.id;
                // Only the same implementation on the same arguments is
                // an identity edge. A different protocol can require more.
                let identity = same && goal.ty == implementation.for_type;
                let projected = goal.ty.contains_projection();
                let fixed = same
                    && projected
                    && within_expansion_limit(&goal.ty, &matched, context.cancel)
                    && catalog.normalize_for_search(
                        &goal.ty.substitute(&matched),
                        &mut visiting,
                        &mut budget,
                    )? == goal.ty;
                // A closed argument can enable a more specific manual header.
                // A constructed argument can expose a back edge inside a wrapper.
                // Expand projections in the caller's scope, where their equalities
                // are known, before classifying constructor growth.
                let specialize = !same
                    && matched
                        .values()
                        .any(|arg| !matches!(arg.kind(), TyKind::Parameter(_)));
                if specialize || fixed {
                    let mut expand = |subject: &Ty, required: &NominalTy| {
                        if !within_expansion_limit(subject, &matched, context.cancel)
                            || !within_expansion_limit(
                                &Ty::interface(required.clone()),
                                &matched,
                                context.cancel,
                            )
                        {
                            context
                                .cancel
                                .check()
                                .map_err(|_| ImplementationSearchError::Cancelled)?;
                            return Err(ImplementationSearchError::LimitExceeded);
                        }
                        let ty = subject.substitute(&matched);
                        let ty = catalog.normalize_for_search(&ty, &mut visiting, &mut budget)?;
                        step.record(&ty, required.substitute(&matched), &mut budget)?;
                        Ok(())
                    };
                    if let Some(external) = &callee.external {
                        for (ty, required) in external.keys() {
                            expand(ty, required)?;
                        }
                    } else {
                        for seed in &callee.members {
                            expand(&seed.ty, &goal.required)?;
                        }
                    }
                }
                // For a projection with a proven fixed point, the specialized
                // members above already describe every subsequent application.
                let translate = !(identity || fixed || (specialize && projected));
                goals[index].target = Some((target, translate.then_some(matched)));
            }
            if step.requirements.is_empty() {
                continue;
            }
            let limit = |_| ImplementationSearchError::LimitExceeded;
            goals.try_reserve(step.requirements.len()).map_err(limit)?;
            seen.try_reserve(step.requirements.len()).map_err(limit)?;
            if seen.is_empty() {
                seen.insert((goals[0].ty.clone(), required.clone()), 0);
            }
            for (ty, required) in step.requirements {
                let child = *seen
                    .entry((ty.clone(), required.clone()))
                    .or_insert_with(|| {
                        let child = goals.len();
                        goals.push(Goal::new(ty, required));
                        child
                    });
                goals[child].parents.try_reserve(1).map_err(limit)?;
                goals[child].parents.push(index);
            }
        }
        Ok(Member {
            origin: self.origin.clone(),
            site: self.site,
            goals,
        })
    }
}

impl Member {
    fn collect(
        self,
        caller: usize,
        groups: &[usize],
        callers: &mut [Vec<Edge>],
        bounds: &mut Inferred,
        protocol: Protocol,
        cancel: &CancellationToken,
    ) -> Result<(), Cancelled> {
        let mut recursive = vec![false; self.goals.len()];
        let mut pending = Vec::new();
        for (index, goal) in self.goals.iter().enumerate() {
            if goal
                .target
                .as_ref()
                .is_some_and(|(target, _)| groups[caller] == groups[*target])
            {
                pending.push(index);
            }
        }
        // Walk reverse edges exactly once even for diamonds and manual cycles.
        while let Some(index) = pending.pop() {
            cancel.check()?;
            if !recursive[index] {
                recursive[index] = true;
                pending.extend(&self.goals[index].parents);
            }
        }
        for (index, goal) in self.goals.into_iter().enumerate() {
            cancel.check()?;
            if !recursive[index] {
                if (index == 0
                    || protocol != Protocol::Debug && goal.parents.iter().any(|&p| recursive[p]))
                    && open(&goal.ty, &goal.required)
                {
                    bounds
                        .entry((goal.ty, goal.required))
                        .or_insert_with(|| self.origin.clone());
                }
            } else if let Some((target, Some(substitution))) = goal.target
                && groups[caller] == groups[target]
            {
                callers[target].push(Edge {
                    origin: self.origin.clone(),
                    caller,
                    substitution,
                    site: self.site,
                });
            }
        }
        Ok(())
    }
}

fn partition(graph: Vec<Vec<usize>>, cancel: &CancellationToken) -> Result<Vec<usize>, Cancelled> {
    let mut reverse = vec![Vec::new(); graph.len()];
    for (i, edges) in graph.iter().enumerate() {
        for &target in edges {
            cancel.check()?;
            reverse[target].push(i);
        }
    }
    let mut groups = vec![0; graph.len()];
    components::partition(
        &reverse,
        |i| &graph[i],
        |i| i,
        |i, group| groups[i] = group,
        cancel,
    )?;
    Ok(groups)
}

// Parameter flow is finite for renamings and permutations. A constructor
// inside a parameter cycle would grow even on a type with no leaf fields.
fn reject_growth(
    component: &[usize],
    headers: &[Header<'_>],
    callers: &mut [Vec<Edge>],
    files: &mut [File<'_>],
    cancel: &CancellationToken,
) -> Result<(), Cancelled> {
    let mut constructed = false;
    'scan: for &callee in component {
        for edge in &callers[callee] {
            cancel.check()?;
            if edge
                .substitution
                .values()
                .any(|arg| arg.contains_parameter() && !matches!(arg.kind(), TyKind::Parameter(_)))
            {
                constructed = true;
                break 'scan;
            }
        }
    }
    if !constructed {
        return Ok(());
    }
    let mut slots = HashMap::default();
    let mut ordinal = |param: &GenericParam| {
        let index = slots.len();
        *slots.entry(param.clone()).or_insert(index)
    };
    let mut graph = Vec::new();
    let mut growing = Vec::new();
    for &callee in component {
        let edges = &callers[callee];
        for (index, edge) in edges.iter().enumerate() {
            cancel.check()?;
            for (formal, argument) in edge.substitution.iter() {
                let from = ordinal(formal);
                argument.any_component(|ty| {
                    if let TyKind::Parameter(param) = ty.kind() {
                        let to = ordinal(param);
                        if graph.len() <= from.max(to) {
                            graph.resize_with(from.max(to) + 1, Vec::new);
                        }
                        graph[from].push(to);
                        if !matches!(argument.kind(), TyKind::Parameter(_)) {
                            growing.push((callee, index, from, to));
                        }
                    }
                    false
                });
            }
        }
    }
    let groups = partition(graph, cancel)?;
    let mut last = None;
    for (callee, index, from, to) in growing.into_iter().rev() {
        cancel.check()?;
        if groups[from] == groups[to] && last != Some((callee, index)) {
            let edge = callers[callee].swap_remove(index);
            invalid(
                &headers[edge.caller],
                files,
                edge.site,
                "recursive member expands type arguments",
            );
            last = Some((callee, index));
        }
    }
    Ok(())
}

fn propagate(
    component: &[usize],
    headers: &[Header<'_>],
    callers: &mut [Vec<Edge>],
    bounds: &mut [Inferred],
    files: &mut [File<'_>],
    cancel: &CancellationToken,
) -> Result<(), Cancelled> {
    reject_growth(component, headers, callers, files, cancel)?;
    let mut pending = VecDeque::new();
    for &index in component {
        cancel.check()?;
        let inferred = &bounds[index];
        // A nominal Debug member always has its automatic fallback. Check
        // specialization growth above, but never require its explicit method.
        if !callers[index].is_empty()
            && headers[index].request.protocol != Protocol::Debug
            && inferred.len() <= ImplementationSearchLimits::PROOF.max_checks
        {
            if pending.try_reserve(inferred.len()).is_err() {
                invalid(
                    &headers[index],
                    files,
                    headers[index].request.site,
                    "cannot allocate recursive member obligations",
                );
                return Ok(());
            }
            for (ty, required) in inferred.keys() {
                cancel.check()?;
                pending.push_back((index, ty.clone(), required.clone()));
            }
        }
    }
    while let Some((target, ty, required)) = pending.pop_front() {
        for edge in &callers[target] {
            cancel.check()?;
            // A permutation can generate factorially many distinct predicates.
            // Once even the unexpanded set exceeds the scope budget, leave the
            // excess entry for BoundScope to diagnose and stop growing it.
            if bounds[edge.caller].len() > ImplementationSearchLimits::PROOF.max_checks {
                continue;
            }
            let rename = &edge.substitution;
            if !within_expansion_limit(&ty, rename, cancel)
                || !within_expansion_limit(&Ty::interface(required.clone()), rename, cancel)
            {
                cancel.check()?;
                invalid(
                    &headers[edge.caller],
                    files,
                    edge.site,
                    "recursive member exceeds type expansion limits",
                );
                continue;
            }
            let subject = ty.substitute(rename);
            let bound = required.substitute(rename);
            if open(&subject, &bound)
                && let Entry::Vacant(vacant) =
                    bounds[edge.caller].entry((subject.clone(), bound.clone()))
            {
                if pending.try_reserve(1).is_err() {
                    invalid(
                        &headers[edge.caller],
                        files,
                        edge.site,
                        "cannot allocate recursive member obligations",
                    );
                    return Ok(());
                }
                vacant.insert(edge.origin.clone());
                pending.push_back((edge.caller, subject, bound));
            }
        }
    }
    Ok(())
}
