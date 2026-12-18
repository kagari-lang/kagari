//! Trait method/associated-item contracts and bounded applied supertrait expansion.

use crate::{
    aggregates::{
        CatalogView, ModuleIndexes,
        implementations::{
            ImplementationSearchContext, ImplementationSearchError, ImplementationSearchLimits,
        },
        indexed_items,
    },
    declarations::{Declaration, DeclarationId, Declarations},
    language::items::conversion,
    resolver::resolved::ResolvedName,
    semantic::signatures::FunctionImplementation,
    typeck::{GenericBounds, ModuleSignatures},
    types::{AssociatedTypeParameters, NamedGenericParam, TyExt},
};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::definition::DefinitionId,
};
use kagari_hir::{
    collections::{HashMap, HashSet},
    hir::writeability::Writeability,
    lower::LoweredModule,
};
use kagari_types::{
    language::conversion::ConversionAdapter,
    ty::{
        GenericParam, NominalTy, Ty, TyKind,
        substitution::{TypeSubstitution, TypeTransformError},
    },
};
use std::{collections::BTreeMap, sync::Arc};

/// A named semantic method parameter without a source-local parameter ID.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MethodParameter {
    /// Member/type spelling for lookup and diagnostics; identity is stored separately.
    pub name: String,
    /// Declared binding/field mutation policy.
    pub writeability: Writeability,
    /// Checked or recovered semantic value type.
    pub ty: Ty,
}

/// A canonical trait method contract with its optional default.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MethodSignature {
    /// Script/native default implementation, or absent for a required method.
    pub default: Option<MethodDefault>,
    /// Canonical semantic definition identity used as the catalog key.
    pub id: DefinitionId,
    /// Canonical definition identity of the enclosing declaration.
    pub owner: DefinitionId,
    /// Zero-based member position within the enclosing declaration, not a byte offset.
    pub slot: usize,
    /// Member/type spelling for lookup and diagnostics; identity is stored separately.
    pub name: String,
    /// Generic binders in declaration order, identified by owner and position.
    pub generic_params: Vec<NamedGenericParam>,
    /// Checked generic constraints used during application/implementation selection.
    pub bounds: GenericBounds,
    /// Receiver and explicit parameter contracts in call order.
    pub params: Vec<MethodParameter>,
    /// Semantic result type before call-site substitution.
    pub return_type: Ty,
    /// Semantic identity and authoritative source navigation site.
    pub declaration: Declaration,
}

/// Default implementation kind for a checked trait method declaration.
/// Native evidence is admitted separately from this source classification.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum MethodDefault {
    /// Default body belongs to the method's source function.
    Script,
    /// The method declares a native default instead of a script body.
    Native,
}

/// An applied-trait declaration surface, including parents and associated members.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TraitSignature {
    /// Scoped forward method, error member and result constructor, if applicable.
    pub conversion_adapter: Option<ConversionAdapter>,
    /// Associated family identity to its own binders and constraints.
    pub associated_type_parameters: BTreeMap<DefinitionId, AssociatedTypeParameters>,
    /// Canonical associated constant identities to their contracts.
    pub associated_consts: BTreeMap<DefinitionId, AssociatedConstSignature>,
    /// Canonical semantic definition identity used as the catalog key.
    pub id: DefinitionId,
    /// Generic binders in declaration order, identified by owner and position.
    pub generic_params: Vec<NamedGenericParam>,
    /// Checked generic constraints used during application/implementation selection.
    pub bounds: GenericBounds,
    /// Declared parent applications before receiver/binder substitution.
    pub supertraits: Vec<NominalTy>,
    /// Trait method contracts in logical slot order.
    pub methods: Vec<MethodSignature>,
    /// Semantic identity and authoritative source navigation site.
    pub declaration: Declaration,
    /// Associated output identities to their required constraints.
    pub associated_types: BTreeMap<DefinitionId, Vec<NominalTy>>,
}

/// An associated constant contract and optional canonical default initializer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AssociatedConstSignature {
    /// Semantic identity and authoritative source navigation site.
    pub declaration: Declaration,
    /// Checked or recovered semantic value type.
    pub ty: Ty,
    /// Canonical constant initializer definition, absent for a required value.
    pub initializer: Option<DefinitionId>,
}

/// Static lookup identifies a parent by declaration and inputs. Compatible
/// paths refine one candidate. Keep incompatible outputs as distinct
/// candidates so no traversal order can authorize an ambiguous operation.
/// Dynamic admission still checks every written parent independently.
pub(crate) fn merge_refinements(
    applications: Vec<NominalTy>,
    cancel: &CancellationToken,
) -> Result<Vec<NominalTy>, ImplementationSearchError> {
    if applications.len() < 2 {
        return Ok(applications);
    }
    let mut positions = HashMap::default();
    let mut merged: Vec<NominalTy> = Vec::new();
    for application in applications {
        cancel
            .check()
            .map_err(|_| ImplementationSearchError::Cancelled)?;
        let key = (
            application.declaration.clone(),
            application.arguments.clone(),
        );
        let index = *positions.entry(key).or_insert(merged.len());
        let Some(selected) = merged.get_mut(index) else {
            merged.push(application);
            continue;
        };
        if application.associated_types.iter().any(|(member, value)| {
            selected
                .associated_types
                .get(member)
                .is_some_and(|old| old != value)
        }) {
            merged.push(application);
        } else {
            let prior = selected.associated_types.len();
            selected
                .associated_types
                .extend(application.associated_types);
            if selected.associated_types.len() > prior
                && !selected.is_unresolved()
                && !selected.within_wire_limits(cancel)
            {
                cancel
                    .check()
                    .map_err(|_| ImplementationSearchError::Cancelled)?;
                return Err(ImplementationSearchError::LimitExceeded);
            }
        }
    }
    Ok(merged)
}

impl CatalogView<'_> {
    /// Applied inheritance closure, preserving declaration identities and substitutions.
    /// Repeated paths to the same applied trait are deduplicated; declaration
    /// cycles and expanding paths fail before reaching a body or backend.
    pub fn trait_closure(
        &self,
        interface: &NominalTy,
        receiver: &Ty,
        cancel: &CancellationToken,
    ) -> Result<Vec<NominalTy>, ImplementationSearchError> {
        trait_inheritance_closure(interface, receiver, cancel, &|id| {
            self.trait_(id).map(|contract| {
                (
                    contract
                        .generic_params
                        .iter()
                        .map(NamedGenericParam::identity)
                        .collect(),
                    contract.supertraits.clone(),
                )
            })
        })
    }

    /// Exposes applied parents and direct sibling equalities in a static proof scope.
    ///
    /// # Errors
    ///
    /// Returns cancellation or bounded/cyclic inheritance expansion failure.
    pub fn expanded_bounds(
        &self,
        bounds: &GenericBounds,
        cancel: &CancellationToken,
    ) -> Result<GenericBounds, ImplementationSearchError> {
        let mut result = bounds.clone();
        for (receiver, constraints) in bounds {
            for interface in constraints {
                for bound in self.trait_closure(interface, receiver, cancel)? {
                    let available = result.entry(receiver.clone()).or_default();
                    if !available.contains(&bound) {
                        available.push(bound);
                    }
                }
            }
        }
        // Resolve every consequence under the same assumptions. Neither
        // declaration order nor map iteration can supply another premise.
        let search = ImplementationSearchContext {
            assumptions: &result,
            limits: ImplementationSearchLimits {
                max_checks: 4096,
                max_depth: 64,
            },
            cancel,
        };
        let mut refinements = Vec::new();
        for (receiver, constraints) in &result {
            for (index, bound) in constraints.iter().enumerate() {
                if let Some(refined) = self.refine_siblings(bound, receiver, search)? {
                    refinements.push((receiver.clone(), index, refined));
                }
            }
        }
        for (receiver, index, refined) in refinements {
            result.get_mut(&receiver).expect("existing bound")[index] = refined;
        }
        Ok(result)
    }

    // For `type Reader: Read<Value = Self::Element>` and `Reader = R`,
    // the missing Element is exactly <R as Read>::Value. Proving the
    // resulting Read constraint on R is still mandatory. Keep the declared
    // application unchanged for dynamic completeness and exported contracts.
    pub(crate) fn refine_siblings(
        &self,
        bound: &NominalTy,
        receiver: &Ty,
        search: ImplementationSearchContext<'_>,
    ) -> Result<Option<NominalTy>, ImplementationSearchError> {
        if bound.associated_types.is_empty() || bound.is_unresolved() {
            return Ok(None);
        }
        let Some(contract) = self.trait_(&bound.declaration) else {
            return Ok(None);
        };
        if bound.associated_types.len() >= contract.associated_types.len() {
            return Ok(None);
        }
        let mut refined = None;
        for (member, actual) in &bound.associated_types {
            for constraint in contract.associated_types.get(member).into_iter().flatten() {
                search
                    .cancel
                    .check()
                    .map_err(|_| ImplementationSearchError::Cancelled)?;
                for (output, value) in &constraint.associated_types {
                    let Some(sibling) = direct_sibling(contract, value) else {
                        continue;
                    };
                    if bound.associated_types.contains_key(sibling) || constraint.is_unresolved() {
                        continue;
                    }
                    // Only the inputs identify the projected application.
                    // Including the equality itself would prove it circularly.
                    let mut substitution =
                        TypeSubstitution::for_owner(&bound.declaration, &bound.arguments);
                    substitution.bind_receiver(&bound.declaration, receiver);
                    let inputs = NominalTy {
                        declaration: constraint.declaration.clone(),
                        arguments: constraint.arguments.clone(),
                        associated_types: Default::default(),
                    };
                    let inputs = substitution.apply_nominal(&inputs, search.cancel).map_err(
                        |e| match e {
                            TypeTransformError::Cancelled => ImplementationSearchError::Cancelled,
                            _ => ImplementationSearchError::LimitExceeded,
                        },
                    )?;
                    let projection = Ty::new(TyKind::Projection {
                        receiver: Box::new(actual.clone()),
                        interface: Box::new(inputs),
                        member: output.clone(),
                        arguments: vec![],
                    });
                    let ty = self.normalize_application(&projection, search)?;
                    let target = refined.get_or_insert_with(|| bound.clone());
                    // Every written constraint is checked against this same
                    // witness, including a second equation for this sibling.
                    target.associated_types.entry(sibling.clone()).or_insert(ty);
                    if !target.within_wire_limits(search.cancel) {
                        search
                            .cancel
                            .check()
                            .map_err(|_| ImplementationSearchError::Cancelled)?;
                        return Err(ImplementationSearchError::LimitExceeded);
                    }
                }
            }
        }
        Ok(refined)
    }
}

// Inspect the declaration before substitution. A parameter or another
// receiver that happens to become Self cannot establish this equation.
fn direct_sibling<'a>(contract: &TraitSignature, value: &'a Ty) -> Option<&'a DefinitionId> {
    let TyKind::Projection {
        receiver,
        interface,
        member,
        arguments,
    } = value.kind()
    else {
        return None;
    };
    (matches!(receiver.kind(), TyKind::SelfType(id) if id == &contract.id)
        && interface.declaration == contract.id
        && interface.associated_types.is_empty()
        && interface.arguments.iter().cloned().eq(contract
            .generic_params
            .iter()
            .map(NamedGenericParam::as_type))
        && arguments.is_empty())
    .then_some(member)
}

impl ModuleIndexes {
    pub(super) fn add_traits(
        &mut self,
        lowered: &LoweredModule,
        declarations: &Declarations,
        signatures: &ModuleSignatures,
        cancel: &CancellationToken,
    ) -> Result<(), Cancelled> {
        let mut functions = HashMap::default();
        for function in signatures.functions() {
            cancel.check()?;
            functions.insert(function.id, function);
        }
        for item in &lowered.module.headers.traits {
            cancel.check()?;
            let declaration = declarations
                .target(ResolvedName::Trait(item.id))
                .expect("trait declaration");
            let DeclarationId::Definition(id) = &declaration.id else {
                unreachable!("nominal trait");
            };
            let generic_params = declarations.parameters_of(id);
            let bounds = signatures
                .type_bounds(id)
                .expect("checked trait constraints")
                .clone();
            let mut methods = Vec::new();
            for (slot, method) in item.methods.iter().enumerate() {
                cancel.check()?;
                let declaration = declarations
                    .target(ResolvedName::Function(method.function))
                    .expect("method declaration");
                let DeclarationId::Definition(method_id) = &declaration.id else {
                    unreachable!("nominal method");
                };
                let function = functions
                    .get(&method.function)
                    .expect("checked method signature");
                let mut params = Vec::new();
                for param in &function.params {
                    cancel.check()?;
                    params.push(MethodParameter {
                        name: param.name.clone(),
                        writeability: param.writeability,
                        ty: param.ty.clone(),
                    });
                }
                self.methods
                    .insert(method_id.clone(), (id.clone(), methods.len()));
                methods.push(MethodSignature {
                    default: match function.implementation {
                        FunctionImplementation::Native => Some(MethodDefault::Native),
                        FunctionImplementation::Script => Some(MethodDefault::Script),
                        FunctionImplementation::Required => None,
                    },
                    id: method_id.clone(),
                    owner: id.clone(),
                    slot,
                    name: method.name.clone(),
                    bounds: function.bounds.clone(),
                    generic_params: function.generic_params.clone(),
                    params,
                    return_type: function.return_type.clone(),
                    declaration: declaration.clone(),
                });
            }
            self.traits.insert(
                id.clone(),
                Arc::new(TraitSignature {
                    conversion_adapter: conversion::is_try_from(id)
                        .then(|| conversion::relationship(id, &methods))
                        .flatten(),
                    associated_type_parameters: item
                        .associated_types
                        .iter()
                        .filter(|member| !member.generic_params.is_empty())
                        .filter_map(|member| {
                            let DeclarationId::Definition(ref id) =
                                declarations.associated_type(member.name_ref)?.id
                            else {
                                return None;
                            };
                            Some((
                                id.clone(),
                                signatures
                                    .signature_facts()
                                    .associated_type_parameters(id)?
                                    .clone(),
                            ))
                        })
                        .collect(),
                    associated_consts: item
                        .associated_consts
                        .iter()
                        .map(|member| {
                            let declaration = declarations
                                .associated_const(member.name_ref)
                                .expect("collected associated constant");
                            let DeclarationId::Definition(ref identity) = declaration.id else {
                                unreachable!("associated constant definition");
                            };
                            (
                                identity.clone(),
                                AssociatedConstSignature {
                                    declaration: declaration.clone(),
                                    ty: signatures
                                        .signature_facts()
                                        .type_ref(member.ty)
                                        .map_or(Ty::error(), |ty| ty.ty.clone()),
                                    initializer: member.initializer.map(|_| identity.clone()),
                                },
                            )
                        })
                        .collect(),
                    supertraits: item
                        .supertraits
                        .iter()
                        .filter_map(|reference| {
                            signatures.signature_facts().constraint(reference.ty)
                        })
                        .collect(),
                    associated_types: item
                        .associated_types
                        .iter()
                        .map(|member| {
                            let DeclarationId::Definition(ref member) = declarations
                                .associated_type(member.name_ref)
                                .expect("collected associated type")
                                .id
                            else {
                                unreachable!("associated type definition");
                            };
                            let bounds = signatures
                                .signature_facts()
                                .associated_bounds
                                .get(member)
                                .cloned()
                                .unwrap_or_default();
                            (member.clone(), bounds)
                        })
                        .collect(),
                    id: id.clone(),
                    generic_params,
                    bounds,
                    methods,
                    declaration: declaration.clone(),
                }),
            );
        }
        Ok(())
    }
}

/// Collects applied trait parents using caller-supplied declaration lookup and receiver substitution.
///
/// # Errors
///
/// Returns cancellation or `LimitExceeded` for cyclic/expanding inheritance that
/// cannot be admitted within the traversal bounds.
pub fn trait_inheritance_closure(
    interface: &NominalTy,
    receiver: &Ty,
    cancel: &CancellationToken,
    lookup: &impl Fn(&DefinitionId) -> Option<(Vec<GenericParam>, Vec<NominalTy>)>,
) -> Result<Vec<NominalTy>, ImplementationSearchError> {
    let mut result = Vec::new();
    let mut seen = HashSet::default();
    let mut pending = vec![(interface.clone(), Vec::<DefinitionId>::new())];
    while let Some((applied, mut path)) = pending.pop() {
        cancel
            .check()
            .map_err(|_| ImplementationSearchError::Cancelled)?;
        if path.contains(&applied.declaration) || path.len() >= 64 || result.len() >= 4096 {
            return Err(ImplementationSearchError::LimitExceeded);
        }
        if !seen.insert(applied.clone()) {
            continue;
        }
        let (parameters, supertraits) =
            lookup(&applied.declaration).ok_or(ImplementationSearchError::LimitExceeded)?;
        if parameters.len() != applied.arguments.len() {
            return Err(ImplementationSearchError::LimitExceeded);
        }
        let substitution = parameters
            .into_iter()
            .zip(applied.arguments.iter().cloned())
            .collect();
        path.push(applied.declaration.clone());
        for parent in supertraits.iter().rev() {
            let TyKind::Trait(parent) = Ty::interface(parent.clone())
                .with_associated_types(
                    &applied.clone(),
                    &Ty::self_type(applied.declaration.clone()),
                )
                .with_self(&applied.declaration, receiver)
                .substitute(&substitution)
                .into_kind()
            else {
                unreachable!("trait parent")
            };
            pending.push((parent, path.clone()));
        }
        result.push(applied);
    }
    Ok(result)
}

impl<'a> CatalogView<'a> {
    /// Visits trait contracts in definition-key order.
    pub fn traits(&self) -> impl Iterator<Item = &'a TraitSignature> {
        indexed_items(self.visible_modules(), |module| &module.traits)
    }

    /// Borrows a trait contract by canonical identity, or `None` if absent.
    pub fn trait_(&self, id: &DefinitionId) -> Option<&'a TraitSignature> {
        self.module_indexes(id.module())?
            .traits
            .get(id)
            .map(Arc::as_ref)
    }

    /// Finds a method through the trait-owner/slot reverse index.
    pub fn trait_method(&self, id: &DefinitionId) -> Option<&'a MethodSignature> {
        let (owner, slot) = self.module_indexes(id.module())?.methods.get(id)?;
        self.trait_(owner)?
            .methods
            .get(*slot)
            .filter(|method| &method.id == id)
    }
}
