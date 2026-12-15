//! Collect checked unit facts without changing the reload comparison roots.

use super::{SourceBodyKind, SourceBudget, SourceEvidence, builder, facts};
use kagari_base::identity::references::DefinitionReferenceError;
use kagari_hir::{
    collections::HashMap,
    hir::{
        ids::{BodyOwner, FunctionId, HirOwner},
        item::{Item, function::FunctionKind},
    },
};
use kagari_sema::{
    CheckedAnalysis, resolver::resolved::ResolvedName, semantic::signatures::FunctionImplementation,
};

// Named locals belong to the implementation of their lexical owner. A local
// generic inside an ordinary helper is specialized only when linking that helper.
fn template(
    module: &CheckedAnalysis,
    mut id: FunctionId,
    budget: &mut SourceBudget<'_>,
) -> Result<bool, DefinitionReferenceError> {
    let headers = &module.lowered.module.headers;
    loop {
        budget.charge(1, 0)?;
        match headers.functions[id.index()].kind {
            FunctionKind::Local { block } => {
                let HirOwner::Body(BodyOwner::Function(parent)) = block.owner() else {
                    return Ok(false);
                };
                id = parent;
            }
            FunctionKind::TraitMethod => return Ok(true),
            FunctionKind::User | FunctionKind::ImplMethod => {
                let signature = module
                    .typed
                    .signatures()
                    .function(id)
                    .ok_or(DefinitionReferenceError::InvalidContract)?;
                return Ok(!signature.generic_params.is_empty());
            }
        }
    }
}

/// Collect template bodies and ordinary implementation references separately.
/// Both use non-trivia token coordinates. Only the templates keep spelling
/// here, as ordinary bodies are supplied by the paired implementation records.
pub(in crate::source) fn collect(
    module: &CheckedAnalysis,
    budget: &mut SourceBudget<'_>,
) -> Result<(SourceEvidence, SourceEvidence), DefinitionReferenceError> {
    let hir = &module.lowered.module;
    let mut builders = Vec::new();
    for signature in module.typed.signatures().functions() {
        budget.charge(1, 0)?;
        if signature.implementation != FunctionImplementation::Script {
            continue;
        }
        let id = signature.id;
        let owner = BodyOwner::Function(id);
        let name = ResolvedName::Function(id);
        let span = hir
            .get_item_site(Item::Function(id))
            .ok_or(DefinitionReferenceError::InvalidContract)?
            .full;
        let kind = if hir.headers.functions[id.index()].is_async {
            SourceBodyKind::AsyncFunction
        } else {
            SourceBodyKind::Function
        };
        let retain_tokens = template(module, id, budget)?;
        builders.push(builder(
            module,
            owner,
            name,
            kind,
            span,
            retain_tokens,
            budget,
        )?);
    }
    let owners: HashMap<_, _> = builders
        .iter()
        .enumerate()
        .map(|(i, builder)| (builder.owner, i))
        .collect();
    facts::collect(module, &owners, &mut builders, budget)?;
    let mut templates = SourceEvidence::default();
    let mut ordinary = SourceEvidence::default();
    for builder in builders {
        if builder.body.tokens.is_empty() {
            ordinary.bodies.push(builder.body);
        } else {
            templates.bodies.push(builder.body);
        }
    }
    templates.canonical_order(budget.cancel)?;
    ordinary.canonical_order(budget.cancel)?;
    Ok((templates, ordinary))
}
