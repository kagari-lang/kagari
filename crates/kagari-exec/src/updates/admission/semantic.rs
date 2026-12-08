//! Reuse the existing linked callable/witness validators; never infer source types.
use crate::{
    exec_types::{ConcreteFunctionIdentity, proofs::ProofCatalog},
    native_import::{NativeImport, foundation::FoundationNative},
    updates::{
        BodyRecord, CallRequirement, UpdateEvidence,
        limits::{Budget, UpdateError},
        wire::shape::LeafShape,
    },
};
use kagari_base::identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId};
use kagari_types::ty::{Ty, validation::types_in_scope};
use std::collections::{HashMap, HashSet};

pub(super) fn validate<'a>(
    evidence: &'a UpdateEvidence,
    direct_declarations: &HashSet<DefinitionId>,
    native_imports: impl IntoIterator<Item = (&'a ModuleIdentity, &'a NativeImport)>,
    catalog: &ProofCatalog<'_>,
    budget: &mut Budget<'_>,
) -> Result<(), UpdateError> {
    let mut bodies = HashMap::new();
    for body in &evidence.bodies {
        budget.visit()?;
        if bodies.insert(&body.requirement.origin, body).is_some() {
            return Err(UpdateError::InvalidEvidence);
        }
    }
    let mut natives = NativeInventory::new();
    for (importer, import) in native_imports {
        budget.visit()?;
        import.check_leaf(budget)?;
        let variants = natives.entry(&import.instance).or_default();
        if !variants.insert((importer, import)) {
            continue;
        }
        let declaration = catalog
            .native_declaration(import.instance.declaration.clone())
            .ok_or_else(|| UpdateError::MissingNative(import.instance.clone()))?;
        if !FoundationNative::import_allowed(import, importer)
            || !import.matches_declaration(declaration, catalog, budget.cancel)?
        {
            budget.check()?;
            return Err(UpdateError::InvalidEvidence);
        }
        budget.records(1)?;
    }
    let validator = Validator {
        bodies,
        direct_declarations,
        natives,
        catalog,
    };
    for body in &evidence.bodies {
        types(
            body.signature
                .params
                .iter()
                .chain([&body.signature.result])
                .chain(&body.captures),
            budget,
        )?;
        for call in &body.requirement.calls {
            if let CallRequirement::Native(witness) = call
                && &witness.importer != body.requirement.origin.module()
            {
                return Err(UpdateError::InvalidEvidence);
            }
            validator.call(call, budget)?;
        }
    }
    for call in &evidence.selections {
        validator.call(call, budget)?;
    }

    Ok(())
}

fn types<'a>(
    types: impl IntoIterator<Item = &'a Ty>,
    budget: &mut Budget<'_>,
) -> Result<(), UpdateError> {
    for ty in types {
        budget.visit()?;
        if !types_in_scope([ty], &[], budget.cancel) {
            return Err(UpdateError::InvalidEvidence);
        }
    }
    Ok(())
}

type NativeInventory<'a> =
    HashMap<&'a ConcreteFunctionIdentity, HashSet<(&'a ModuleIdentity, &'a NativeImport)>>;

struct Validator<'a, 'b> {
    bodies: HashMap<&'a ConcreteFunctionIdentity, &'a BodyRecord>,
    catalog: &'a ProofCatalog<'b>,
    direct_declarations: &'a HashSet<DefinitionId>,
    natives: NativeInventory<'a>,
}

impl Validator<'_, '_> {
    fn call(&self, call: &CallRequirement, budget: &mut Budget<'_>) -> Result<(), UpdateError> {
        budget.visit()?;
        let cancel = budget.cancel;
        let valid = match call {
            CallRequirement::Direct(instance) => {
                types(&instance.arguments, budget)?;
                // Optimization can erase the call and its target application.
                // The preserved edge must still name a checked callable declaration.
                instance.generated.is_none()
                    && matches!(
                        instance.declaration.kind(),
                        Some(DefinitionKind::Function | DefinitionKind::Method)
                    )
                    && self.direct_declarations.contains(&instance.declaration)
            }
            CallRequirement::RetainedBody(body) => {
                if !self.bodies.contains_key(body) {
                    return Err(UpdateError::MissingBody(body.clone()));
                }
                true
            }
            CallRequirement::Interface(call) => {
                let contract = self
                    .catalog
                    .trait_contract(&call.interface.declaration)
                    .ok_or(UpdateError::InvalidEvidence)?;
                if call.operations.is_empty() && call.constructions.is_empty() {
                    call.checked_dynamic_signature(contract, self.catalog, cancel)?
                        .is_some()
                } else {
                    call.check(contract, self.catalog, &[], &[], cancel)?
                }
            }
            CallRequirement::Native(witness) => {
                let import = &witness.import;
                let variants = self
                    .natives
                    .get(&import.instance)
                    .ok_or_else(|| UpdateError::MissingNative(import.instance.clone()))?;
                variants.contains(&(&witness.importer, import))
            }
            CallRequirement::Operation(operation) => operation.valid(self.catalog, cancel)?,
            CallRequirement::Construction(construction) => {
                construction.valid(self.catalog, &[], &[], cancel)?
            }
            CallRequirement::Layout(ty) => {
                types([ty], budget)?;
                true
            }
            CallRequirement::Unknown(_) => true,
        };
        if valid {
            Ok(())
        } else {
            Err(UpdateError::InvalidEvidence)
        }
    }
}
