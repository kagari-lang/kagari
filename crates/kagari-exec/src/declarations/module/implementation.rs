//! Native implementation construction and checking share the method projection.
use crate::declarations::{
    FnDecl, TraitDef,
    callable::CallableImplementation,
    conversion::forwarding_expression,
    module::{ImplDecl, ModuleDecl},
    verify::trait_valid,
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_types::{
    declaration::DeclarationError,
    language::conversion::{is_library_forwarding_trait, library_forwarding_header_valid},
    ownership::trait_impl_orphan_error,
    ty::{
        GenericBound, GenericParam, Ty, TyKind,
        substitution::{TypeSubstitution, resolve_associated_outputs},
    },
};
use std::collections::{BTreeMap, HashSet};

impl ImplDecl {
    fn check_orphan(&self, module: &ModuleIdentity) -> Result<(), DeclarationError> {
        if let Some(interface) = &self.trait_type
            && let Some(reason) = trait_impl_orphan_error(
                module,
                &interface.declaration,
                &self.for_type,
                &interface.arguments,
            )
        {
            return Err(DeclarationError(reason.into()));
        }
        Ok(())
    }
}

impl ModuleDecl {
    /// Register a trait implementation, checking its supplied methods against the
    /// applied contract. `bindings` selects the native entries. When a method is
    /// supplied in `implementation.methods`, its authored signature is retained;
    /// name-only bindings are shorthand for methods of a known native trait.
    /// Omitted defaults stay with their defining trait.
    pub fn implement_trait(
        &mut self,
        contract: &TraitDef,
        mut implementation: ImplDecl,
        bindings: &[(&str, DefinitionId)],
    ) -> Result<(), DeclarationError> {
        if !self.declaration_count_valid() {
            return Err(DeclarationError("too many native declarations".into()));
        }
        implementation.check_orphan(&self.identity)?;
        let owner = self.implementation_id(self.implementations.len())?;
        let mut projected = implementation_methods(contract, &implementation, &owner, bindings)?;
        let mut authored_methods = BTreeMap::new();
        for method in implementation.methods.drain(..) {
            if authored_methods
                .insert(method.signature.name.clone(), method)
                .is_some()
            {
                return Err(DeclarationError("duplicate implementation method".into()));
            }
        }
        for expected in &mut projected {
            let Some(authored) = authored_methods.remove(&expected.signature.name) else {
                continue;
            };
            if !matches!(authored.implementation, CallableImplementation::Native(_))
                || !method_matches(expected, &authored)
            {
                return Err(DeclarationError(
                    "trait implementation differs from its registered contract".into(),
                ));
            }
            *expected = authored;
        }
        if !authored_methods.is_empty() {
            return Err(DeclarationError("unbound implementation method".into()));
        }
        implementation.methods = projected;
        let trait_type = implementation
            .trait_type
            .as_ref()
            .expect("checked trait implementation");
        for method in &implementation.methods {
            let source = Self::method_id(&trait_type.declaration, &method.signature.name)?;
            let target = Self::method_id(&owner, &method.signature.name)?;
            if let Some(doc) = self.documentation.get(&source).cloned() {
                self.documentation.entry(target).or_insert(doc);
            }
        }
        self.implementations.push(implementation);
        Ok(())
    }

    pub(super) fn validate_implementations(&self) -> Result<(), DeclarationError> {
        let contracts = self
            .traits
            .iter()
            .map(|contract| {
                Ok((
                    self.definition(DefinitionKind::Trait, &contract.name)?,
                    contract,
                ))
            })
            .collect::<Result<_, DeclarationError>>()?;
        self.check_implementations(&contracts, false)
    }

    /// Validate method contracts against a complete installed native catalog.
    /// Generic applicability and parent witnesses retain their ordinary checked
    /// HIR/portable proofs; this check does not infer an implementation body.
    pub fn validate_trait_implementations(
        &self,
        contracts: &BTreeMap<DefinitionId, &TraitDef>,
    ) -> Result<(), DeclarationError> {
        self.check_implementations(contracts, true)
    }

    fn check_implementations(
        &self,
        contracts: &BTreeMap<DefinitionId, &TraitDef>,
        require_external: bool,
    ) -> Result<(), DeclarationError> {
        let invalid =
            || DeclarationError("trait implementation differs from its registered contract".into());
        for (index, implementation) in self.implementations.iter().enumerate() {
            let Some(trait_type) = &implementation.trait_type else {
                continue;
            };
            implementation.check_orphan(&self.identity)?;
            let owner = self.implementation_id(index)?;
            if is_library_forwarding_trait(&trait_type.declaration)
                && !(library_forwarding_header_valid(
                    &owner,
                    &implementation.generic_params,
                    &implementation.for_type,
                    trait_type,
                    &implementation.bounds,
                ) && self.forwarding_body_valid(implementation, &owner))
            {
                return Err(DeclarationError(
                    "invalid library conversion forwarding implementation".into(),
                ));
            }
            let Some(contract) = contracts.get(&trait_type.declaration) else {
                if !require_external && trait_type.declaration.module() != &self.identity {
                    continue;
                }
                return Err(invalid());
            };
            let bindings = implementation
                .methods
                .iter()
                .map(|method| {
                    let binding = match &method.implementation {
                        CallableImplementation::Native(binding) => binding.clone(),
                        // Reuse signature projection without inventing a native
                        // entry for the source body. Restore Script before comparison.
                        CallableImplementation::Script => {
                            Self::method_id(&owner, &method.signature.name)?
                        }
                        _ => return Err(invalid()),
                    };
                    Ok((method.signature.name.as_str(), binding))
                })
                .collect::<Result<Vec<_>, DeclarationError>>()?;
            let mut expected = implementation_methods(contract, implementation, &owner, &bindings)?;
            if expected.len() != implementation.methods.len()
                || !expected
                    .iter_mut()
                    .zip(&implementation.methods)
                    .all(|(expected, actual)| method_matches(expected, actual))
            {
                return Err(invalid());
            }
            let mut substitution =
                TypeSubstitution::for_owner(&trait_type.declaration, &trait_type.arguments);
            substitution.bind_receiver(&trait_type.declaration, &implementation.for_type);
            for parent in &contract.supertraits {
                if parent.declaration.module() != &self.identity {
                    continue;
                }
                let cancel = CancellationToken::default();
                let parent = resolve_associated_outputs(
                    &Ty::interface(parent.clone()),
                    trait_type,
                    &Ty::self_type(trait_type.declaration.clone()),
                    &cancel,
                )
                .map_err(|_| invalid())?;
                let parent = substitution
                    .apply(&parent, &cancel)
                    .map_err(|_| invalid())?;
                let required = self.normalized(&parent, &implementation.generic_params)?;
                let target =
                    self.normalized(&implementation.for_type, &implementation.generic_params)?;
                let mut found = false;
                for candidate in &self.implementations {
                    let Some(candidate_trait) = &candidate.trait_type else {
                        continue;
                    };
                    let available = self.normalized(
                        &Ty::interface(candidate_trait.clone()),
                        &candidate.generic_params,
                    )?;
                    let parent_matches = matches!(((available).kind(), (required).kind()),
                        (TyKind::Trait(available), TyKind::Trait(required))
                        if available.declaration == required.declaration
                            && available.arguments == required.arguments
                            && required.associated_types.iter().all(|(member, output)|
                                available.associated_types.get(member) == Some(output)));
                    if parent_matches
                        && self.normalized(&candidate.for_type, &candidate.generic_params)?
                            == target
                    {
                        found = true;
                        break;
                    }
                }
                if !found {
                    return Err(DeclarationError(
                        "missing native supertrait implementation".into(),
                    ));
                }
            }
        }
        Ok(())
    }

    // The header check has established a single destination bound and exact output.
    fn forwarding_body_valid(&self, implementation: &ImplDecl, owner: &DefinitionId) -> bool {
        let fallible = implementation
            .trait_type
            .as_ref()
            .is_some_and(|ty| !ty.associated_types.is_empty());
        let name = if fallible { "try_into" } else { "into" };
        let [method] = implementation.methods.as_slice() else {
            return false;
        };
        method.signature.name == name
            && method.implementation == CallableImplementation::Script
            && Self::method_id(owner, name)
                .ok()
                .and_then(|id| self.script_bodies.get(&id))
                .is_some_and(|body| {
                    forwarding_expression(&implementation.bounds[0], fallible).as_ref()
                        == Some(body)
                })
    }

    fn normalized(&self, ty: &Ty, parameters: &[GenericParam]) -> Result<Ty, DeclarationError> {
        let owner = self.implementation_id(0)?;
        let arguments = parameters
            .iter()
            .enumerate()
            .map(|(position, _)| {
                Ty::parameter(GenericParam {
                    owner: (&owner).into(),
                    position,
                })
            })
            .collect::<Vec<_>>();
        let mut substitution = TypeSubstitution::default();
        for (parameter, argument) in parameters.iter().zip(&arguments) {
            substitution.bind(&parameter.owner, parameter.position, argument);
        }
        substitution
            .apply(ty, &CancellationToken::default())
            .map_err(|error| DeclarationError(format!("invalid generic template: {error:?}")))
    }
}

/// A trait need not impose a receiver loan or external-ID passing policy. The
/// actual declaration and installed adapter must still agree on that authority.
fn method_matches(expected: &mut FnDecl, actual: &FnDecl) -> bool {
    if actual.implementation == CallableImplementation::Script {
        expected.implementation = CallableImplementation::Script;
    }
    if expected.method_policy.receiver_access.is_none() {
        expected.method_policy.receiver_access = actual.method_policy.receiver_access;
    }
    if expected.host_policy.is_none() {
        expected.host_policy.clone_from(&actual.host_policy);
    }
    expected == actual
}

fn implementation_methods(
    contract: &TraitDef,
    implementation: &ImplDecl,
    owner: &DefinitionId,
    bindings: &[(&str, DefinitionId)],
) -> Result<Vec<FnDecl>, DeclarationError> {
    let trait_type = implementation
        .trait_type
        .as_ref()
        .ok_or_else(|| DeclarationError("missing trait implementation target".into()))?;
    if !trait_valid(
        contract,
        &trait_type.declaration,
        &CancellationToken::default(),
    ) {
        return Err(DeclarationError("invalid native trait contract".into()));
    }
    if trait_type.arguments.len() != contract.generic_params.len()
        || trait_type.associated_types.len() != contract.associated_types.len()
        || contract.associated_types.iter().any(|member| {
            !trait_type
                .associated_types
                .contains_key(&member.declaration)
        })
    {
        return Err(DeclarationError(
            "trait arguments or required methods differ".into(),
        ));
    }
    let mut names = HashSet::new();
    if bindings.iter().any(|(name, _)| !names.insert(*name)) {
        return Err(DeclarationError("duplicate method binding".into()));
    }
    if bindings.iter().any(|(name, _)| {
        !contract
            .methods
            .iter()
            .any(|method| method.signature.name == *name)
    }) {
        return Err(DeclarationError("unknown trait method binding".into()));
    }
    let cancel = CancellationToken::default();
    let mut methods = vec![];
    for method in &contract.methods {
        let binding = bindings
            .iter()
            .find(|(name, _)| *name == method.signature.name);
        let Some(binding) = binding else {
            if matches!(
                method.implementation,
                CallableImplementation::Native(_) | CallableImplementation::Script
            ) {
                continue;
            }
            return Err(DeclarationError(format!(
                "missing method {}",
                method.signature.name
            )));
        };
        let method_owner = ModuleDecl::method_id(owner, &method.signature.name)?;
        let own_parameters = method
            .signature
            .generic_params
            .iter()
            .enumerate()
            .map(|(position, _)| GenericParam {
                owner: (&method_owner).into(),
                position,
            })
            .collect::<Vec<_>>();
        let mut substitution =
            TypeSubstitution::for_owner(&trait_type.declaration, &trait_type.arguments);
        substitution.bind_receiver(&trait_type.declaration, &implementation.for_type);
        let own_types = own_parameters
            .iter()
            .map(GenericParam::as_type)
            .collect::<Vec<_>>();
        for (declared, implemented) in method.signature.generic_params.iter().zip(&own_types) {
            substitution.bind(&declared.owner, declared.position, implemented);
        }
        let resolve = |ty: &Ty| {
            let ty = substitution
                .apply(ty, &cancel)
                .map_err(|error| DeclarationError(format!("invalid substitution: {error:?}")))?;
            resolve_associated_outputs(&ty, trait_type, &implementation.for_type, &cancel)
                .map_err(|error| DeclarationError(format!("invalid associated output: {error:?}")))
        };
        let mut method = method.clone();
        method.implementation = CallableImplementation::Native(binding.1.clone());
        method.signature.generic_params = implementation.generic_params.clone();
        method.signature.generic_params.extend(own_parameters);
        method.signature.bounds = method
            .signature
            .bounds
            .iter()
            .map(|bound| {
                Ok(GenericBound {
                    ty: resolve(&bound.ty)?,
                    constraints: bound
                        .constraints
                        .iter()
                        .map(|constraint| {
                            let TyKind::Trait(interface) =
                                resolve(&Ty::interface(constraint.clone()))?.into_kind()
                            else {
                                unreachable!("trait substitution");
                            };
                            Ok(interface)
                        })
                        .collect::<Result<_, DeclarationError>>()?,
                })
            })
            .collect::<Result<_, DeclarationError>>()?;
        method.signature.params = method
            .signature
            .params
            .into_iter()
            .map(|mut param| {
                param.ty = resolve(&param.ty)?;
                Ok(param)
            })
            .collect::<Result<_, DeclarationError>>()?;
        method.signature.return_type = resolve(&method.signature.return_type)?;
        methods.push(method);
    }
    Ok(methods)
}
