//! Reuse the existing linked callable/witness validators; never infer source types.
use crate::declarations::callable::CallableImplementation;
use crate::{
    call_contracts::generic::GenericBody,
    exec_types::{ConcreteFunctionIdentity, proofs::ProofCatalog},
    native_import::NativeImport,
    updates::{
        BodyRecord, CallRequirement, UpdateEvidence,
        limits::{Budget, UpdateError},
    },
};
use kagari_base::identity::{DefinitionKind, definition::DefinitionId};
use kagari_types::ty::{GenericBound, GenericParam, Ty, validation::types_in_scope};
use std::collections::{HashMap, HashSet};

pub(super) fn validate<'a>(
    evidence: &'a UpdateEvidence,
    direct_declarations: &HashSet<DefinitionId>,
    native_imports: impl IntoIterator<Item = &'a NativeImport>,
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
    let mut natives: HashMap<_, Vec<_>> = HashMap::new();
    // A shared-only template need not appear as a direct native call edge. Its
    // authority comes from the backend's actual inventory, not certificate reachability.
    for import in native_imports {
        budget.visit()?;
        let declaration = catalog
            .native_declaration(import.instance.declaration.clone())
            .ok_or_else(|| UpdateError::MissingNative(import.instance.clone()))?;
        if !import.matches_declaration(declaration, catalog, budget.cancel)? {
            budget.check()?;
            return Err(UpdateError::InvalidEvidence);
        }
        budget.records(1)?;
        natives.entry(&import.instance).or_default().push(import);
    }
    let validator = Validator {
        bodies,
        direct_declarations,
        natives,
        catalog,
    };
    for body in &evidence.bodies {
        let scope = Scope::new(body.requirement.generic.as_ref());
        scope.types(
            body.signature
                .params
                .iter()
                .chain([&body.signature.result])
                .chain(&body.captures),
            budget,
        )?;
        for call in &body.requirement.calls {
            validator.call(call, &scope, budget)?;
        }
    }
    for call in &evidence.selections {
        validator.call(call, &Scope::new(None), budget)?;
    }

    Ok(())
}

struct Scope<'a> {
    parameters: &'a [GenericParam],
    assumptions: &'a [GenericBound],
}

impl<'a> Scope<'a> {
    fn new(body: Option<&'a GenericBody>) -> Self {
        Self {
            parameters: body.map_or(&[], |body| &body.parameters),
            assumptions: body.map_or(&[], |body| &body.bounds),
        }
    }

    fn types<'b>(
        &self,
        types: impl IntoIterator<Item = &'b Ty>,
        budget: &mut Budget<'_>,
    ) -> Result<(), UpdateError> {
        for ty in types {
            budget.visit()?;
            if !types_in_scope([ty], self.parameters, budget.cancel) {
                return Err(UpdateError::InvalidEvidence);
            }
        }
        Ok(())
    }
}

struct Validator<'a, 'b> {
    bodies: HashMap<&'a ConcreteFunctionIdentity, &'a BodyRecord>,
    catalog: &'a ProofCatalog<'b>,
    direct_declarations: &'a HashSet<DefinitionId>,
    natives: HashMap<&'a ConcreteFunctionIdentity, Vec<&'a NativeImport>>,
}

impl Validator<'_, '_> {
    fn call(
        &self,
        call: &CallRequirement,
        scope: &Scope<'_>,
        budget: &mut Budget<'_>,
    ) -> Result<(), UpdateError> {
        budget.visit()?;
        let cancel = budget.cancel;
        let valid = match call {
            CallRequirement::Direct(instance) => {
                scope.types(&instance.arguments, budget)?;
                // Optimization can erase the call and its target application.
                // The preserved edge must still name a checked callable declaration.
                instance.generated.is_none()
                    && matches!(
                        instance.declaration.kind(),
                        Some(DefinitionKind::Function | DefinitionKind::Method)
                    )
                    && self.direct_declarations.contains(&instance.declaration)
            }
            CallRequirement::RetainedBody(application) => {
                scope.types(&application.arguments, budget)?;
                let body = self
                    .bodies
                    .get(&application.body)
                    .ok_or_else(|| UpdateError::MissingBody(application.body.clone()))?;
                body.requirement
                    .generic
                    .as_ref()
                    .map_or(0, |generic| generic.parameters.len())
                    == application.arguments.len()
            }
            CallRequirement::Shared(call) => {
                let (generic, signature) = match call.implementation {
                    CallableImplementation::Script => {
                        let body = self
                            .bodies
                            .get(&call.instance)
                            .ok_or_else(|| UpdateError::MissingBody(call.instance.clone()))?;
                        (body.requirement.generic.as_ref(), &body.signature)
                    }
                    CallableImplementation::Native(ref binding) => {
                        let imports = self
                            .natives
                            .get(&call.instance)
                            .ok_or_else(|| UpdateError::MissingNative(call.instance.clone()))?;
                        // Placement-specific witness environments are not unique by
                        // native application. Check every route; never select one.
                        for import in imports {
                            budget.visit()?;
                            if &import.binding != binding
                                || !call.check(
                                    import
                                        .generic
                                        .as_ref()
                                        .ok_or(UpdateError::InvalidEvidence)?,
                                    &import.signature,
                                    self.catalog,
                                    scope.parameters,
                                    scope.assumptions,
                                    cancel,
                                )?
                            {
                                return Err(UpdateError::InvalidEvidence);
                            }
                        }
                        return Ok(());
                    }
                    _ => return Err(UpdateError::InvalidEvidence),
                };
                let generic = generic.ok_or(UpdateError::InvalidEvidence)?;
                call.check(
                    generic,
                    signature,
                    self.catalog,
                    scope.parameters,
                    scope.assumptions,
                    cancel,
                )?
            }
            CallRequirement::Interface(call) => {
                let contract = self
                    .catalog
                    .trait_contract(&call.interface.declaration)
                    .ok_or(UpdateError::InvalidEvidence)?;
                call.check(
                    contract,
                    self.catalog,
                    scope.parameters,
                    scope.assumptions,
                    cancel,
                )?
            }
            CallRequirement::Native(import) => {
                let variants = self
                    .natives
                    .get(&import.instance)
                    .ok_or_else(|| UpdateError::MissingNative(import.instance.clone()))?;
                let mut matched = false;
                for variant in variants {
                    budget.visit()?;
                    if *variant == import.as_ref() {
                        matched = true;
                        break;
                    }
                }
                matched
            }
            CallRequirement::Operation(operation) => {
                operation.valid(self.catalog, scope.parameters, scope.assumptions, cancel)?
            }
            CallRequirement::Construction(construction) => {
                construction.valid(self.catalog, scope.parameters, scope.assumptions, cancel)?
            }
            CallRequirement::Layout(ty) => {
                scope.types([ty], budget)?;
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
