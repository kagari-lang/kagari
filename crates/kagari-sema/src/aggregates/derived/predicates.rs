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
            ImplementationSearchContext, ImplementationSearchError, ImplementationSignature,
        },
    },
    components,
    declarations::Declarations,
    typeck::{aliases::within_expansion_limit, trait_solver::BODY_SEARCH_LIMITS},
    types::{NominalTyExt, TyExt, TypeSubstitution},
};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::definition::DefinitionId,
    span::Span,
};
use kagari_hir::{collections::HashMap, hir::item::Module, imports::declared::DeriveRequest};
use kagari_source::diagnostic::{Diagnostic, DiagnosticKind};
use kagari_types::{
    language::Protocol,
    ty::{GenericParam, NominalTy, Ty, TyKind},
};
use std::{
    collections::{BTreeMap, VecDeque, btree_map::Entry},
    ops::Range,
    sync::Arc,
};

struct Header<'a> {
    id: &'a DefinitionId,
    request: &'a DeriveRequest,
    file: usize,
    members: Vec<Member>,
}

type Inferred = BTreeMap<(Ty, NominalTy), DefinitionId>;

struct Member {
    origin: DefinitionId,
    site: Span,
    goals: Vec<Goal>,
}

struct Goal {
    ty: Ty,
    required: NominalTy,
    children: Range<usize>,
    target: Option<(usize, DefinitionId)>,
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
        for (file, (_, declarations, _)) in files.iter().enumerate() {
            for (id, request) in declarations.derived_impls() {
                cancel.check()?;
                ordinals.insert(id, headers.len());
                headers.push(Header {
                    id,
                    request,
                    file,
                    members: Vec::new(),
                });
            }
        }
        let mut graph = vec![Vec::new(); headers.len()];
        let mut start = 0;
        while start < headers.len() {
            let file = headers[start].file;
            let visible = self.for_module(headers[start].id.module(), cancel)?;
            let catalog = visible.scope(cancel)?;
            while start < headers.len() && headers[start].file == file {
                #[cfg(test)]
                checkpoint(Checkpoint::DerivePredicates);
                cancel.check()?;
                let row = &mut headers[start];
                if let Some(implementation) = catalog.implementation_signature(row.id)
                    && !implementation.generic_params.is_empty()
                {
                    row.discover(
                        &catalog,
                        implementation,
                        &ordinals,
                        &mut graph[start],
                        &mut files,
                        cancel,
                    )?;
                }
                start += 1;
            }
        }
        drop(ordinals);
        let groups = partition(graph, cancel)?;
        let mut bounds = Vec::with_capacity(headers.len());
        let mut callers: Vec<Vec<Edge>> = (0..headers.len()).map(|_| Vec::new()).collect();
        let catalog = self.scope(cancel)?;
        for (index, row) in headers.iter_mut().enumerate() {
            cancel.check()?;
            let mut inferred = Inferred::default();
            for member in row.members.drain(..) {
                member.collect(
                    &catalog,
                    index,
                    &groups,
                    &mut callers,
                    &mut inferred,
                    cancel,
                )?;
            }
            bounds.push(inferred);
        }
        drop(catalog);
        propagate(&headers, &mut callers, &mut bounds, &mut files, cancel)?;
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
                    indexes
                        .member_witnesses
                        .insert((header.id.clone(), ty, required.clone()), origin);
                    entries.push(required);
                }
            }
        }
        Ok(())
    }
}

impl Header<'_> {
    fn discover(
        &mut self,
        catalog: &CatalogView<'_>,
        implementation: &ImplementationSignature,
        ordinals: &HashMap<&DefinitionId, usize>,
        outgoing: &mut Vec<usize>,
        files: &mut [File<'_>],
        cancel: &CancellationToken,
    ) -> Result<(), Cancelled> {
        let assumptions = match catalog.expanded_bounds(&implementation.bounds, cancel) {
            Ok(bounds) => bounds,
            Err(ImplementationSearchError::Cancelled) => return Err(Cancelled),
            // The normal parent check reports invalid declared assumptions.
            Err(ImplementationSearchError::LimitExceeded) => return Ok(()),
        };
        let context = ImplementationSearchContext {
            assumptions: &assumptions,
            limits: BODY_SEARCH_LIMITS,
            cancel,
        };
        visit_members(
            catalog,
            files[self.file].0,
            self.request,
            implementation,
            |ty, site, origin| {
                cancel.check()?;
                if !ty.contains_parameter() || ty.is_unresolved() {
                    return Ok(());
                }
                match Member::discover(
                    catalog,
                    ty,
                    &implementation.trait_type,
                    context,
                    ordinals,
                    site,
                    origin,
                ) {
                    Ok(member) => {
                        outgoing.extend(
                            member
                                .goals
                                .iter()
                                .filter_map(|goal| goal.target.as_ref().map(|(index, _)| *index)),
                        );
                        self.members.push(member);
                    }
                    Err(ImplementationSearchError::Cancelled) => return Err(Cancelled),
                    Err(ImplementationSearchError::LimitExceeded) => {
                        invalid(
                            self,
                            files,
                            site,
                            "member obligation exceeds trait search limits",
                        );
                    }
                }
                Ok(())
            },
        )
    }
}

impl Goal {
    fn new(ty: Ty, required: NominalTy) -> Self {
        Self {
            ty,
            required,
            children: 0..0,
            target: None,
        }
    }
}

impl Member {
    fn discover(
        catalog: &CatalogView<'_>,
        ty: Ty,
        required: &NominalTy,
        context: ImplementationSearchContext<'_>,
        ordinals: &HashMap<&DefinitionId, usize>,
        site: Span,
        origin: &DefinitionId,
    ) -> Result<Self, ImplementationSearchError> {
        let ty = if ty.contains_projection() {
            catalog.normalize_application(&ty, context)?
        } else {
            ty
        };
        let mut goals = vec![Goal::new(ty, required.clone())];
        let mut next = 0;
        while next < goals.len() {
            let index = next;
            next += 1;
            let goal = &goals[index];
            if !goal.ty.contains_parameter() || matches!(goal.ty.kind(), TyKind::Parameter(_)) {
                continue;
            }
            let step = catalog.derive_dependencies(&goal.ty, &goal.required, context)?;
            if let Some(id) = step.implementation
                && let Some(&target) = ordinals.get(&id)
            {
                goals[index].target = Some((target, id));
                continue;
            }
            if step.requirements.len() > context.limits.max_checks.saturating_sub(goals.len()) {
                return Err(ImplementationSearchError::LimitExceeded);
            }
            goals
                .try_reserve(step.requirements.len())
                .map_err(|_| ImplementationSearchError::LimitExceeded)?;
            let first = goals.len();
            goals.extend(
                step.requirements
                    .into_iter()
                    .map(|(ty, required)| Goal::new(ty, required)),
            );
            goals[index].children = first..goals.len();
        }
        Ok(Self {
            origin: origin.clone(),
            site,
            goals,
        })
    }

    fn collect(
        self,
        catalog: &CatalogView<'_>,
        caller: usize,
        groups: &[usize],
        callers: &mut [Vec<Edge>],
        bounds: &mut Inferred,
        cancel: &CancellationToken,
    ) -> Result<(), Cancelled> {
        let mut recursive = vec![false; self.goals.len()];
        for (index, goal) in self.goals.iter().enumerate().rev() {
            recursive[index] = goal
                .target
                .as_ref()
                .is_some_and(|(target, _)| groups[caller] == groups[*target])
                || recursive[goal.children.clone()].iter().any(|&v| v);
        }
        let mut pending = vec![0];
        while let Some(index) = pending.pop() {
            cancel.check()?;
            let goal = &self.goals[index];
            if !recursive[index] {
                if goal.ty.contains_parameter()
                    || Ty::interface(goal.required.clone()).contains_parameter()
                {
                    bounds
                        .entry((goal.ty.clone(), goal.required.clone()))
                        .or_insert_with(|| self.origin.clone());
                }
            } else if let Some((target, id)) = &goal.target {
                let (TyKind::Struct(ty) | TyKind::Enum(ty)) = goal.ty.kind() else {
                    unreachable!("derived receiver")
                };
                let signature = catalog.implementation_signature(id).expect("member target");
                let substitution = signature
                    .generic_params
                    .iter()
                    .map(|param| param.identity())
                    .zip(ty.arguments.iter().cloned())
                    .collect();
                callers[*target].push(Edge {
                    origin: self.origin.clone(),
                    caller,
                    substitution,
                    site: self.site,
                });
            } else {
                pending.extend(goal.children.clone());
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
    headers: &[Header<'_>],
    callers: &mut [Vec<Edge>],
    files: &mut [File<'_>],
    cancel: &CancellationToken,
) -> Result<(), Cancelled> {
    if !callers.iter().flatten().any(|edge| {
        edge.substitution
            .values()
            .any(|arg| arg.contains_parameter() && !matches!(arg.kind(), TyKind::Parameter(_)))
    }) {
        return Ok(());
    }
    let mut slots = HashMap::default();
    let mut ordinal = |param: &GenericParam| {
        let index = slots.len();
        *slots.entry(param.clone()).or_insert(index)
    };
    let mut graph = Vec::new();
    let mut growing = Vec::new();
    for (callee, edges) in callers.iter().enumerate() {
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
    headers: &[Header<'_>],
    callers: &mut [Vec<Edge>],
    bounds: &mut [Inferred],
    files: &mut [File<'_>],
    cancel: &CancellationToken,
) -> Result<(), Cancelled> {
    reject_growth(headers, callers, files, cancel)?;
    let mut pending = VecDeque::new();
    for (index, inferred) in bounds.iter().enumerate() {
        // A nominal Debug member always has its automatic fallback. Check
        // specialization growth above, but never require its explicit method.
        if !callers[index].is_empty() && headers[index].request.protocol != Protocol::Debug {
            for (ty, required) in inferred.keys() {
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
            if bounds[edge.caller].len() > BODY_SEARCH_LIMITS.max_checks {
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
            if (subject.contains_parameter() || Ty::interface(bound.clone()).contains_parameter())
                && let Entry::Vacant(vacant) =
                    bounds[edge.caller].entry((subject.clone(), bound.clone()))
            {
                vacant.insert(edge.origin.clone());
                pending.push_back((edge.caller, subject, bound));
            }
        }
    }
    Ok(())
}
