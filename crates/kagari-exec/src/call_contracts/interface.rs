//! Applied interface method signatures retain separate receiver and method binders.
use crate::abi::representation::ValueType;
use crate::{
    abi::representation::semantic_representation,
    call_contracts::{
        construction::{evidence::ConstructionWitness, requirements::constructions_valid},
        witness::operations_valid,
    },
    declarations::TraitDef,
    exec_types::{
        PublicItem, TraitContract, identity::last_segment, proofs::ProofCatalog, trait_contract,
    },
    native_import::callables::NativeCallableApplication,
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_types::ty::{
    GenericBound, GenericParam, NominalTy, Ty, TyKind,
    inheritance::trait_closure,
    substitution::{TypeSubstitution, TypeTransformError, resolve_associated_outputs},
    validation::types_in_scope,
};
use std::slice;

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct InterfaceCallContract {
    /// Construction capabilities supplied independently of member operations.
    pub constructions: Vec<ConstructionWitness>,
    /// Associated projections resolved by the compiler for this application.
    /// Linked verification checks every fact against the supplying declarations.
    pub normalizations: Vec<TypeNormalization>,
    /// Executable calls dispatch a boxed interface and require `None`. A raw
    /// receiver is used only when deriving a concrete member application signature.
    pub receiver: Option<Ty>,
    pub operations: Vec<NativeCallableApplication>,
    pub interface: NominalTy,
    pub method_slot: u32,
    /// Method-only arguments for member signature derivation. Executable dynamic
    /// calls have none; the interface still owns its trait arguments.
    pub arguments: Vec<Ty>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct TypeNormalization {
    pub source: Ty,
    pub result: Ty,
}

pub struct InterfaceMethodSignature {
    /// Whether the declaration's first parameter is `self`, not merely `Self`-typed.
    pub has_receiver: bool,
    pub params: Vec<Ty>,
    pub result: Ty,
    pub bounds: Vec<GenericBound>,
}

impl InterfaceMethodSignature {
    /// Validate executable input/output slots. Applied bounds can still contain
    /// concrete projections and are normalized and proven by `InterfaceCallContract::check`.
    pub fn value_types_valid(
        &self,
        parameters: &[GenericParam],
        cancel: &CancellationToken,
    ) -> bool {
        types_in_scope(self.params.iter().chain([&self.result]), parameters, cancel)
    }

    pub fn physical_types(
        &self,
        parameters: &[GenericParam],
        cancel: &CancellationToken,
    ) -> Option<(Vec<ValueType>, ValueType)> {
        self.value_types_valid(parameters, cancel).then(|| {
            (
                self.params.iter().map(semantic_representation).collect(),
                semantic_representation(&self.result),
            )
        })
    }
}

impl InterfaceCallContract {
    pub fn signature_in(
        &self,
        owner: &ModuleIdentity,
        items: &[PublicItem],
        contracts: &[TraitContract],
        cancel: &CancellationToken,
    ) -> Result<InterfaceMethodSignature, TypeTransformError> {
        if (self.interface.declaration).module() != owner {
            return Err(TypeTransformError::InvalidContract);
        }
        let contract = trait_contract(owner, items, contracts, &self.interface.declaration)
            .ok_or(TypeTransformError::InvalidContract)?;
        self.signature(contract, cancel)
    }

    /// Apply a validated declaration without resolving any implementation.
    /// This also derives explicit member signatures for Native dependencies;
    /// `check` independently admits only closed dynamic calls.
    pub fn signature(
        &self,
        contract: &TraitDef,
        cancel: &CancellationToken,
    ) -> Result<InterfaceMethodSignature, TypeTransformError> {
        let mut signature = self.declared_signature(contract, cancel)?;
        if self.normalizations.len() > 4096 {
            return Err(TypeTransformError::LimitExceeded);
        }
        for (index, fact) in self.normalizations.iter().enumerate() {
            cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
            if !fact.source.within_wire_limits()
                || !fact.result.within_wire_limits()
                || fact.source == fact.result
                || self.normalizations[..index]
                    .iter()
                    .any(|previous| previous.source == fact.source)
                || !signature
                    .params
                    .iter()
                    .chain([&signature.result])
                    .any(|ty| ty == &fact.source)
            {
                return Err(TypeTransformError::InvalidContract);
            }
        }
        for ty in signature.params.iter_mut().chain([&mut signature.result]) {
            if let Some(fact) = self.normalizations.iter().find(|fact| &fact.source == ty) {
                *ty = fact.result.clone();
            }
        }
        Ok(signature)
    }

    fn declared_signature(
        &self,
        contract: &TraitDef,
        cancel: &CancellationToken,
    ) -> Result<InterfaceMethodSignature, TypeTransformError> {
        cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
        let invalid = TypeTransformError::InvalidContract;
        let interface = &self.interface;
        let view = &interface.declaration;
        if view.depth() != 1
            || !last_segment(view).is_some_and(|part| {
                part.kind == DefinitionKind::Trait
                    && part.occurrence == 0
                    && part.name == contract.name
            })
            || interface.arguments.len() != contract.generic_params.len()
            || (self.receiver.is_none()
                && (!contract.associated_consts.is_empty()
                    || contract
                        .associated_types
                        .iter()
                        .any(|member| !member.generic_params.is_empty())))
            || interface.associated_types.keys().any(|id| {
                !contract
                    .associated_types
                    .iter()
                    .any(|member| member.declaration == *id)
            })
            || (self.receiver.is_none()
                && contract
                    .associated_types
                    .iter()
                    .any(|member| !interface.associated_types.contains_key(&member.declaration)))
        {
            return Err(invalid);
        }
        let method = contract
            .methods
            .get(self.method_slot as usize)
            .ok_or(invalid)?;
        let has_receiver = method.signature.params.first().is_some_and(|parameter| {
            parameter.name == "self" && parameter.ty == Ty::self_type(interface.declaration.clone())
        });
        if method.signature.generic_params.len() != self.arguments.len()
            || (self.receiver.is_none()
                && (!has_receiver || !method.signature.generic_params.is_empty()))
        {
            return Err(invalid);
        }
        let mut substitution = TypeSubstitution::default();
        for (parameter, argument) in contract
            .generic_params
            .iter()
            .zip(&interface.arguments)
            .chain(method.signature.generic_params.iter().zip(&self.arguments))
        {
            substitution.bind(&parameter.owner, parameter.position, argument);
        }
        if let Some(receiver) = &self.receiver {
            substitution.bind_receiver(&interface.declaration, receiver);
        }
        let projection_receiver = self
            .receiver
            .clone()
            .unwrap_or(Ty::self_type(interface.declaration.clone()));
        let apply = |ty: &Ty| {
            resolve_associated_outputs(
                &substitution.apply(ty, cancel)?,
                interface,
                &projection_receiver,
                cancel,
            )
        };
        let mut params = if has_receiver {
            vec![
                self.receiver
                    .clone()
                    .unwrap_or_else(|| Ty::interface(interface.clone())),
            ]
        } else {
            vec![]
        };
        for parameter in method
            .signature
            .params
            .iter()
            .skip(usize::from(has_receiver))
        {
            params.push(apply(&parameter.ty)?);
        }
        let mut bounds = substitution.apply_bounds(&contract.bounds, cancel)?;
        bounds.extend(substitution.apply_bounds(&method.signature.bounds, cancel)?);
        let bounds = resolve_interface_bounds(
            bounds,
            interface,
            &projection_receiver,
            self.receiver.is_none(),
            cancel,
        )?;
        Ok(InterfaceMethodSignature {
            has_receiver,
            params,
            result: apply(&method.signature.return_type)?,
            bounds,
        })
    }

    /// Verify a fixed dynamic call's value types and applied bounds against the
    /// caller's linked declaration scope. Only concrete vtable bodies execute.
    pub fn checked_dynamic_signature(
        &self,
        contract: &TraitDef,
        catalog: &ProofCatalog<'_>,
        cancel: &CancellationToken,
    ) -> Result<Option<InterfaceMethodSignature>, TypeTransformError> {
        let parameters = &[];
        let assumptions = &[];
        cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
        if self.receiver.is_some()
            || !self.arguments.is_empty()
            || !dynamic_interface_valid(
                parameters,
                &self.interface,
                &|id| {
                    if *id == self.interface.declaration {
                        Some(contract)
                    } else {
                        catalog.trait_contract(id)
                    }
                },
                Some(catalog),
                cancel,
            )?
        {
            return Ok(None);
        }
        let mut signature = self.signature(contract, cancel)?;
        for fact in &self.normalizations {
            if catalog.normalize(&fact.source, cancel)? != fact.result {
                return Ok(None);
            }
        }
        if !types_in_scope(
            signature.params.iter().chain([&signature.result]),
            parameters,
            cancel,
        ) {
            return Ok(None);
        }
        normalize_bounds(&mut signature.bounds, &|ty| catalog.normalize(ty, cancel))?;
        for bound in &signature.bounds {
            if !bounds_in_scope(slice::from_ref(bound), parameters, cancel)
                || !catalog.constraints_hold(&bound.ty, &bound.constraints, assumptions, cancel)?
            {
                return Ok(None);
            }
        }
        Ok(Some(signature))
    }

    /// Verify the explicit operation and construction evidence carried by a
    /// legacy dynamic call. The evidence cannot supply new declaration authority.
    pub fn check(
        &self,
        contract: &TraitDef,
        catalog: &ProofCatalog<'_>,
        parameters: &[GenericParam],
        assumptions: &[GenericBound],
        cancel: &CancellationToken,
    ) -> Result<bool, TypeTransformError> {
        if !parameters.is_empty() || !assumptions.is_empty() {
            return Ok(false);
        }
        let Some(signature) = self.checked_dynamic_signature(contract, catalog, cancel)? else {
            return Ok(false);
        };
        if !constructions_valid(
            &self.constructions,
            &signature.bounds,
            catalog,
            parameters,
            assumptions,
            cancel,
        )? {
            return Ok(false);
        }
        operations_valid(
            &self.operations,
            &self.constructions,
            &signature.bounds,
            catalog,
            cancel,
        )
    }
}

#[cfg(test)]
mod tests;

mod references;

/// Admit an interface using only the declarations visible to the linked proof scope.
pub(crate) fn linked_dynamic_interface_valid(
    parameters: &[GenericParam],
    interface: &NominalTy,
    catalog: &ProofCatalog<'_>,
    cancel: &CancellationToken,
) -> Result<bool, TypeTransformError> {
    dynamic_interface_valid(
        parameters,
        interface,
        &|id| catalog.trait_contract(id),
        Some(catalog),
        cancel,
    )
}

fn normalize_closed_surface(
    ty: &Ty,
    catalog: &ProofCatalog<'_>,
    cancel: &CancellationToken,
) -> Result<Ty, TypeTransformError> {
    if ty.contains_projection() && !ty.contains_self_type() && !ty.contains_parameter() {
        catalog.normalize(ty, cancel)
    } else {
        Ok(ty.clone())
    }
}

/// Validate every applied member and parent before admitting a dynamic value or call.
/// Trait arguments and caller parameters remain valid; dynamic methods cannot
/// introduce their own parameters or use an erased receiver outside its slot.
/// Static constraint dispatch does not use this admission check. `lookup` supplies
/// the complete declaration closure. The caller supplies its binder scope.
/// Linked callers prove closed bounds in their scoped catalog. Unlinked
/// declarations can only check the structural surface.
///
/// Returns false for incompatible surfaces. Malformed declarations, cancellation
/// and bounded traversal exhaustion return a type transformation error.
pub(crate) fn dynamic_interface_valid<'a>(
    parameters: &[GenericParam],
    interface: &NominalTy,
    lookup: &impl Fn(&DefinitionId) -> Option<&'a TraitDef>,
    catalog: Option<&ProofCatalog<'_>>,
    cancel: &CancellationToken,
) -> Result<bool, TypeTransformError> {
    visit_dynamic_interface(parameters, interface, lookup, catalog, cancel, |_, _, _| {
        Ok(())
    })
}

/// Visit the resolved obligations of each view before proving them. Type
/// exports charge their graph-wide admission budget on this same walk.
pub(crate) fn visit_dynamic_interface<'a>(
    parameters: &[GenericParam],
    interface: &NominalTy,
    lookup: &impl Fn(&DefinitionId) -> Option<&'a TraitDef>,
    catalog: Option<&ProofCatalog<'_>>,
    cancel: &CancellationToken,
    mut visit: impl FnMut(&NominalTy, &TraitDef, &[GenericBound]) -> Result<(), TypeTransformError>,
) -> Result<bool, TypeTransformError> {
    let normalize = &|ty: &Ty| match catalog {
        Some(catalog) => normalize_closed_surface(ty, catalog, cancel),
        None => Ok(ty.clone()),
    };
    cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
    if !types_in_scope([&Ty::interface(interface.clone())], parameters, cancel) {
        return Ok(false);
    }
    let ancestry = |id: &DefinitionId| lookup(id).map(TraitDef::ancestry);
    let erased_receiver = Ty::interface(interface.clone());
    let preserved = trait_closure(
        interface,
        &Ty::self_type(interface.declaration.clone()),
        cancel,
        &ancestry,
    )?;
    let erased = trait_closure(interface, &erased_receiver, cancel, &ancestry)?;
    if preserved != erased {
        return Ok(false);
    }
    for view in erased {
        let view = normalize_nominal(&view, normalize)?;
        let applied = Ty::interface(view.clone());
        if !types_in_scope([&applied], parameters, cancel) {
            return Ok(false);
        }
        let Some(contract) = lookup(&view.declaration) else {
            return Ok(false);
        };
        if !contract.associated_consts.is_empty()
            || contract
                .associated_types
                .iter()
                .any(|member| !member.generic_params.is_empty())
            || view.associated_types.len() != contract.associated_types.len()
            || contract
                .associated_types
                .iter()
                .any(|member| !view.associated_types.contains_key(&member.declaration))
        {
            return Ok(false);
        }
        let substitution = TypeSubstitution::for_owner(&view.declaration, &view.arguments);
        let mut declared_bounds = contract.bounds.clone();
        declared_bounds.extend(contract.associated_types.iter().map(|member| GenericBound {
            ty: view.associated_types[&member.declaration].clone(),
            constraints: member.bounds.clone(),
        }));
        let mut bounds = resolve_interface_bounds(
            substitution.apply_bounds(&declared_bounds, cancel)?,
            &view,
            &Ty::self_type(view.declaration.clone()),
            true,
            cancel,
        )?;
        normalize_bounds(&mut bounds, normalize)?;
        if !bounds_in_scope(&bounds, parameters, cancel) {
            return Ok(false);
        }
        visit(&view, contract, &bounds)?;
        // A closed view fixes every output, including siblings used in a
        // bound. Prove them even if this call never mentions the output.
        // Open templates carry assumptions until concrete application.
        if let Some(catalog) = catalog
            && applied.is_concrete()
        {
            for bound in &bounds {
                if !catalog.constraints_hold(&bound.ty, &bound.constraints, &[], cancel)? {
                    return Ok(false);
                }
            }
        }
        for (slot, method) in contract.methods.iter().enumerate() {
            if !method.signature.generic_params.is_empty()
                || !method.signature.params.first().is_some_and(|parameter| {
                    parameter.name == "self"
                        && parameter.ty == Ty::self_type(view.declaration.clone())
                })
            {
                return Ok(false);
            }
            let call = InterfaceCallContract {
                constructions: vec![],
                normalizations: vec![],
                receiver: None,
                operations: vec![],
                interface: view.clone(),
                method_slot: slot as u32,
                arguments: vec![],
            };
            let mut signature = call.declared_signature(contract, cancel)?;
            for ty in signature.params.iter_mut().chain([&mut signature.result]) {
                *ty = normalize(ty)?;
            }
            normalize_bounds(&mut signature.bounds, normalize)?;
            if !signature.value_types_valid(parameters, cancel)
                || !bounds_in_scope(&signature.bounds, parameters, cancel)
            {
                return Ok(false);
            }
        }
    }
    Ok(true)
}

fn normalize_nominal(
    view: &NominalTy,
    normalize: &impl Fn(&Ty) -> Result<Ty, TypeTransformError>,
) -> Result<NominalTy, TypeTransformError> {
    match normalize(&Ty::interface(view.clone()))?.into_kind() {
        TyKind::Trait(view) => Ok(view),
        _ => Err(TypeTransformError::InvalidContract),
    }
}

fn normalize_bounds(
    bounds: &mut [GenericBound],
    normalize: &impl Fn(&Ty) -> Result<Ty, TypeTransformError>,
) -> Result<(), TypeTransformError> {
    for bound in bounds {
        bound.ty = normalize(&bound.ty)?;
        for required in &mut bound.constraints {
            *required = normalize_nominal(required, normalize)?;
        }
    }
    Ok(())
}

fn resolve_interface_bounds(
    mut bounds: Vec<GenericBound>,
    interface: &NominalTy,
    receiver: &Ty,
    dynamic: bool,
    cancel: &CancellationToken,
) -> Result<Vec<GenericBound>, TypeTransformError> {
    for bound in &mut bounds {
        bound.ty = resolve_associated_outputs(&bound.ty, interface, receiver, cancel)?;
        for required in &mut bound.constraints {
            let TyKind::Trait(resolved) = resolve_associated_outputs(
                &Ty::interface(required.clone()),
                interface,
                receiver,
                cancel,
            )?
            .into_kind() else {
                return Err(TypeTransformError::InvalidContract);
            };
            *required = resolved;
        }
    }
    if dynamic {
        // A boxed receiver already proves membership in its own interface.
        for bound in &mut bounds {
            if &bound.ty == receiver {
                bound
                    .constraints
                    .retain(|required| !interface.satisfies(required));
            }
        }
        bounds.retain(|bound| !bound.constraints.is_empty());
    }
    Ok(bounds)
}

fn bounds_in_scope(
    bounds: &[GenericBound],
    parameters: &[GenericParam],
    cancel: &CancellationToken,
) -> bool {
    bounds.iter().all(|bound| {
        types_in_scope([&bound.ty], parameters, cancel)
            && bound.constraints.iter().all(|required| {
                types_in_scope([&Ty::interface(required.clone())], parameters, cancel)
            })
    })
}
