//! Complete semantic collection before native preparation. Existing semantic
//! validators remain authoritative; no temporary bindings stand in for bodies.
use crate::native::{
    assembly::{
        DeclarationSnapshot, conflict,
        draft::{DraftState, defaults::lower_defaults, traits::lower_overrides},
    },
    binding::NativeResult,
    catalog::DeclarationCatalog,
};
use kagari_common::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, references::DefinitionReferences},
};
use kagari_contract::declarations::{
    TypeDefKind, callable::CallableImplementation, module::ModuleDecl,
};
use std::{
    collections::{BTreeMap, BTreeSet},
    mem,
};

#[cfg(test)]
mod owner_tests;

#[cfg(test)]
mod documentation_tests;

#[cfg(test)]
mod validation_tests;

pub(super) fn seal(
    providers: &DeclarationCatalog,
    drafts: &mut [DraftState],
) -> NativeResult<DeclarationSnapshot> {
    // Collect every trait before lowering defaults. This is not a public provider
    // snapshot: defaults and implementations may still be unexpanded intents.
    let mut contracts =
        DeclarationCatalog::declared(drafts.iter().map(|draft| &draft.declaration))?;
    contracts.merge(providers)?;
    for draft in drafts.iter() {
        for reference in &draft.references {
            reference.validate(&contracts)?;
        }
        for member in &draft.members {
            member.validate(&contracts)?;
        }
    }
    for draft in drafts.iter_mut() {
        lower_defaults(draft)?;
    }
    // Implementation expansion must see the lowered default applications, not the
    // required-method placeholders used during authoring.
    let mut contracts =
        DeclarationCatalog::declared(drafts.iter().map(|draft| &draft.declaration))?;
    contracts.merge(providers)?;
    for draft in drafts.iter_mut() {
        let implementations = mem::take(&mut draft.declaration.implementations);
        for (index, implementation) in implementations.into_iter().enumerate() {
            if let Some(intents) = draft.trait_intents.remove(&index) {
                let interface = implementation.trait_type.as_ref().expect("trait intent");
                let contract = contracts
                    .traits
                    .get(&interface.declaration)
                    .ok_or_else(|| conflict("unresolved implementation trait"))?;
                let bindings = intents
                    .iter()
                    .map(|intent| (intent.name.as_str(), intent.id.clone()))
                    .collect::<Vec<_>>();
                draft
                    .declaration
                    .implement_trait(contract, implementation, &bindings)
                    .map_err(conflict)?;
                lower_overrides(&contracts, &mut draft.declaration, contract, index, intents)?;
            } else {
                draft.declaration.implementations.push(implementation);
            }
        }
    }
    let mut catalog = DeclarationCatalog::declared(drafts.iter().map(|draft| &draft.declaration))?;
    catalog.merge(providers)?;
    // Provider constructor ownership must also be consistent for an empty batch.
    catalog.receiver_owners(None)?;

    let cancel = CancellationToken::default();
    for draft in drafts.iter_mut() {
        let module = &mut draft.declaration;
        let declarations = catalog.validate_module_declarations(module)?;
        let mut targets = BTreeSet::new();
        for declaration in &declarations {
            let CallableImplementation::Native(target) = &declaration.function.implementation
            else {
                return Err(conflict("native declaration has no direct binding target"));
            };
            targets.insert(target.clone());
        }
        if targets != draft.bindings.keys().cloned().collect() {
            return Err(conflict(
                "missing, duplicate or foreign pending native binding",
            ));
        }
        let storage = module
            .types
            .iter()
            .filter_map(|ty| {
                if let TypeDefKind::NativeStorage(layout) = ty.kind {
                    Some((ty, layout))
                } else {
                    None
                }
            })
            .collect::<Vec<_>>();
        if storage.len() != draft.storage.len()
            || storage.iter().any(|(ty, layout)| {
                module
                    .definition(ty.kind.definition_kind(), &ty.name)
                    .ok()
                    .and_then(|id| draft.storage.get(&id))
                    .is_none_or(|storage| storage.layout() != *layout)
            })
        {
            return Err(conflict(
                "native storage entries differ from their declared types",
            ));
        }
        // Reuse the same proof/dependency traversal used by NativeModule. Export
        // and explicit-reference owners also matter when no callable uses them.
        let trait_ids = module
            .traits
            .iter()
            .map(|contract| module.definition(DefinitionKind::Trait, &contract.name))
            .collect::<Result<Vec<_>, _>>()
            .map_err(conflict)?;
        let closure = catalog.dependency_closure(trait_ids, &declarations, [&*module])?;
        let dependencies = &closure.catalog;
        // A Script callee or explicit type argument can be the only use of an
        // external declaration; native signature/proof closure won't see it.
        let mut script_references = BTreeSet::new();
        for body in module.script_bodies.values() {
            body.visit_definition_ids(
                &mut |id| {
                    script_references.insert(id.clone());
                    Ok(())
                },
                &cancel,
            )
            .map_err(conflict)?;
        }
        let ids = dependencies
            .types
            .keys()
            .cloned()
            .chain(dependencies.traits.keys().cloned())
            .chain(dependencies.declarations.keys().cloned())
            .chain(dependencies.implementations.keys().cloned())
            .chain(dependencies.source_impls.keys().cloned())
            .chain(module.exports.values().cloned())
            .chain(
                draft
                    .references
                    .iter()
                    .map(|reference| reference.id.clone()),
            )
            .chain(draft.members.iter().map(|member| member.id.clone()))
            .chain(script_references);
        let mut edges = BTreeSet::new();
        for id in ids {
            let owner = id.module().clone();
            if owner != module.identity {
                edges.insert(owner);
            }
        }
        module.dependencies.extend(edges);
        for dependency in &module.dependencies {
            if !catalog.contains_module(dependency) {
                return Err(conflict(format!("missing module dependency {dependency}")));
            }
        }
        catalog.validate_module_shape(module)?;
    }
    catalog.check_implementations(drafts.iter().map(|draft| &draft.declaration))?;
    catalog.validate_callable_contracts()?;
    catalog.validate_paths()?;
    inherit_documentation(drafts)?;
    let modules = drafts
        .iter()
        .map(|draft| draft.declaration.clone())
        .collect::<Vec<_>>();
    Ok(DeclarationSnapshot {
        modules: modules.into(),
        catalog,
    })
}

/// Inherit authored documentation from traits in this batch after implementation
/// expansion. External catalogs do not retain prose. Explicit implementation docs
/// take precedence, and forward references do not impose recipe ordering.
fn inherit_documentation(drafts: &mut [DraftState]) -> NativeResult<()> {
    let documents = drafts
        .iter()
        .flat_map(|draft| &draft.declaration.documentation)
        .map(|(id, text)| (id.clone(), text.clone()))
        .collect::<BTreeMap<_, _>>();
    for draft in drafts {
        let module = &mut draft.declaration;
        for (index, implementation) in module.implementations.iter().enumerate() {
            let Some(interface) = &implementation.trait_type else {
                continue;
            };
            let owner = module.implementation_id(index).map_err(conflict)?;
            for method in &implementation.methods {
                let source = ModuleDecl::method_id(&interface.declaration, &method.signature.name)
                    .map_err(conflict)?;
                if let Some(text) = documents.get(&source) {
                    let target =
                        ModuleDecl::method_id(&owner, &method.signature.name).map_err(conflict)?;
                    module
                        .documentation
                        .entry(target)
                        .or_insert_with(|| text.clone());
                }
            }
        }
    }
    Ok(())
}
