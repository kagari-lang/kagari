//! One checked call edge relation for cursor selection and both hierarchy directions.

use super::{CallDirection, CallRelation, Hierarchy, HierarchyItem, HierarchyKind, ItemKey, item};
use crate::sites::SourceSites;
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, definition::DefinitionId},
};
use kagari_hir::hir::{
    expr::ExprKind,
    ids::{BodyOwner, ExprId, FunctionId, HirOwner},
};
use kagari_sema::{
    analysis::error::AnalysisError,
    db::{ModuleView, ProjectView},
    declarations::Declarations,
    resolver::resolved::ResolvedName,
    typeck::table::{CallTarget, TypeTable},
};
use kagari_source::identity::FileSpan;
use std::collections::BTreeMap;

pub(super) fn callee_at(
    module: ModuleView<'_>,
    offset: usize,
    cancel: &CancellationToken,
) -> Result<Option<DefinitionId>, AnalysisError> {
    let facts = module.analyze(cancel)?.facts();
    let lowered = &facts.lowered;
    let syntax = module.syntax();
    let sites = SourceSites::build(lowered, &syntax, cancel)?;
    let mut nearest = None;
    for (id, expr) in lowered.module.nodes.expressions() {
        cancel.check()?;
        let ExprKind::Call { callee, .. } = expr.kind else {
            continue;
        };
        let span = sites
            .expr_reference_span(callee)
            .unwrap_or_else(|| lowered.module.expr_span(callee));
        let width = span.end - span.start;
        if span.start <= offset
            && offset < span.end
            && nearest.as_ref().is_none_or(|(current, _)| width < *current)
            && let Some(target) = checked_target(facts.typed.type_table(), &facts.declarations, id)
        {
            nearest = Some((width, target));
        }
    }
    Ok(nearest.map(|(_, definition)| definition))
}

/// The caller supplies a syntactic call expression ID. Sema also stores detached
/// specializations for values, so a table entry alone is insufficient.
fn checked_target(
    types: &TypeTable,
    declarations: &Declarations,
    expr: ExprId,
) -> Option<DefinitionId> {
    let call = types.call_resolution(expr)?;
    let _ = call.signature?;
    match call.target {
        CallTarget::Function(function) => declarations
            .definition(ResolvedName::Function(function))
            .cloned(),
        CallTarget::SourceFunction(function)
        | CallTarget::TraitMethod {
            method: function, ..
        } => Some(function),
        CallTarget::Value | CallTarget::TerminatingCallee => None,
    }
}

struct CallSite {
    caller: DefinitionId,
    callee: DefinitionId,
    span: FileSpan,
}

struct BodyCalls<'a> {
    types: &'a TypeTable,
    declarations: &'a Declarations,
}

impl BodyCalls<'_> {
    fn visit(
        &self,
        module: ModuleView<'_>,
        only: Option<FunctionId>,
        cancel: &CancellationToken,
        mut visit: impl FnMut(CallSite) -> Result<(), AnalysisError>,
    ) -> Result<(), AnalysisError> {
        let lowered = &module.lowered().module;
        for (id, expr) in lowered.nodes.expressions() {
            cancel.check()?;
            if !matches!(expr.kind, ExprKind::Call { .. }) {
                continue;
            }
            let HirOwner::Body(BodyOwner::Function(owner)) = id.owner() else {
                continue;
            };
            if only.is_some_and(|function| owner != function) {
                continue;
            }
            let Some(caller) = self.declarations.definition(ResolvedName::Function(owner)) else {
                continue;
            };
            let Some(callee) = checked_target(self.types, self.declarations, id) else {
                continue;
            };
            let Some(span) = module.source().span(lowered.expr_span(id)) else {
                continue;
            };
            visit(CallSite {
                caller: caller.clone(),
                callee,
                span,
            })?;
        }
        Ok(())
    }
}

type CallRanges = BTreeMap<(usize, usize), FileSpan>;

#[derive(Default)]
struct Groups(BTreeMap<ItemKey, (HierarchyItem, CallRanges)>);

impl Groups {
    fn collect(&mut self, peer: HierarchyItem, caller: FileSpan, span: FileSpan) {
        // LSP fromRanges are relative to the caller, including copied-source cases.
        if caller.file == span.file && caller.revision == span.revision {
            self.0
                .entry(peer.key())
                .or_insert_with(|| (peer, BTreeMap::new()))
                .1
                .insert((span.range.start, span.range.end), span);
        }
    }

    fn finish(self) -> Vec<CallRelation> {
        self.0
            .into_values()
            .map(|(item, ranges)| CallRelation {
                item,
                ranges: ranges.into_values().collect(),
            })
            .collect()
    }
}

pub(super) fn relations(
    hierarchy: &Hierarchy<'_>,
    root: &HierarchyItem,
    direction: CallDirection,
    cancel: &CancellationToken,
) -> Result<Vec<CallRelation>, AnalysisError> {
    let mut result = Groups::default();
    // Method dispatch can be spelled by a callable expression with no method
    // identifier. For ordinary function calls the name and alias index is sound.
    let candidates = match (direction, root.definition.kind(), hierarchy.lexical) {
        (CallDirection::Incoming, Some(DefinitionKind::Function), Some(index)) => {
            index.candidates(&root.name, hierarchy.physical, cancel)?
        }
        _ => None,
    };
    for view in hierarchy.views {
        cancel.check()?;
        if item(view, &root.definition, HierarchyKind::Call, cancel)?.as_ref() != Some(root) {
            continue;
        }
        match direction {
            CallDirection::Incoming => {
                for module in view.modules() {
                    cancel.check()?;
                    let origin = module.source().origin_id();
                    if candidates.as_ref().is_some_and(|ids| {
                        !ids.contains(&origin) && hierarchy.physical.file(origin).is_some()
                    }) {
                        continue;
                    }
                    incoming(view, module, root, &mut result, cancel)?;
                }
            }
            CallDirection::Outgoing => outgoing(view, root, &mut result, cancel)?,
        }
    }
    Ok(result.finish())
}

fn incoming(
    view: &ProjectView,
    module: ModuleView<'_>,
    root: &HierarchyItem,
    result: &mut Groups,
    cancel: &CancellationToken,
) -> Result<(), AnalysisError> {
    let mut has_calls = false;
    for (_, expression) in module.lowered().module.nodes.expressions() {
        cancel.check()?;
        if matches!(expression.kind, ExprKind::Call { .. }) {
            has_calls = true;
            break;
        }
    }
    if !has_calls {
        return Ok(());
    }
    let facts = module.analyze(cancel)?.facts();
    let calls = BodyCalls {
        types: facts.typed.type_table(),
        declarations: &facts.declarations,
    };
    calls.visit(module, None, cancel, |site| {
        if site.callee == root.definition
            && let Some(caller) = item(view, &site.caller, HierarchyKind::Call, cancel)?
        {
            result.collect(caller.clone(), caller.selection, site.span);
        }
        Ok(())
    })
}

fn outgoing(
    view: &ProjectView,
    root: &HierarchyItem,
    result: &mut Groups,
    cancel: &CancellationToken,
) -> Result<(), AnalysisError> {
    let Some(module) = view.module_by_identity(root.definition.module()) else {
        return Ok(());
    };
    let Some(body) = module.body(&root.definition, cancel)? else {
        return Ok(());
    };
    let BodyOwner::Function(function) = body.body_owner() else {
        return Ok(());
    };
    let calls = BodyCalls {
        types: body.type_table(),
        declarations: body.declarations(),
    };
    calls.visit(module, Some(function), cancel, |site| {
        if let Some(callee) = item(view, &site.callee, HierarchyKind::Call, cancel)? {
            result.collect(callee, root.selection, site.span);
        }
        Ok(())
    })
}
