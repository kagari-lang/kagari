//! Read-only type application and Native operation proofs in a checked source environment.

use crate::{
    CheckedAnalysis, DiagnosticBuffer,
    aggregates::{CatalogView, implementations::ImplementationSearchError},
    declarations::{DeclarationId, Declarations},
    semantic::signatures::TypedFunction,
    typeck::{
        GenericBounds,
        applications::{self, ApplicationContext},
        trait_solver::BoundScope,
    },
    types::{NominalTyExt, TyExt, TypeSubstitution},
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, definition::DefinitionId, references::DefinitionReferenceError},
    span::Span,
};
use kagari_hir::collections::HashSet;
use kagari_source::diagnostic::Diagnostic;
use kagari_types::{
    names::NameNamespace,
    ty::{
        GenericParam, NominalTy, Ty, TyKind,
        validation::{concrete_type_valid, type_valid},
    },
};

#[cfg(test)]
mod tests;

/// Check real type heads through namespace access, but associated-output keys
/// through their actual trait owner/member table. Binder owners are not type uses.
fn validate_type_access(
    ty: &Ty,
    declarations: &Declarations,
    catalog: &CatalogView<'_>,
    cancel: &CancellationToken,
) -> Result<(), DefinitionReferenceError> {
    let type_head = |id| {
        let resolved = declarations
            .resolve_definition(id, NameNamespace::Type, cancel)
            .map_err(|_| DefinitionReferenceError::Cancelled)?;
        let selected = resolved.and_then(|resolved| {
            declarations.definition(resolved.clone()).or_else(|| {
                let imported = declarations.imported_types().resolved(&resolved)?;
                match &imported.declaration.id {
                    DeclarationId::Definition(id) => Some(id),
                    _ => None,
                }
            })
        });
        if selected == Some(id) {
            Ok(())
        } else {
            Err(DefinitionReferenceError::InvalidContract)
        }
    };
    let member = |owner: &DefinitionId, id: &DefinitionId, arity: usize| {
        let valid = id.parent() == Some(owner)
            && id.kind() == Some(DefinitionKind::AssociatedType)
            && id.occurrence() == Some(0)
            && catalog.trait_(owner).is_some_and(|contract| {
                contract.associated_types.contains_key(id)
                    && contract
                        .associated_type_parameters
                        .get(id)
                        .map_or(0, |parameters| parameters.parameters.len())
                        == arity
            });
        if valid {
            Ok(())
        } else {
            Err(DefinitionReferenceError::InvalidContract)
        }
    };
    let mut pending = vec![ty];
    while let Some(ty) = pending.pop() {
        cancel
            .check()
            .map_err(|_| DefinitionReferenceError::Cancelled)?;
        match ty.kind() {
            TyKind::Infer(_) | TyKind::Unknown | TyKind::Error => {
                return Err(DefinitionReferenceError::InvalidContract);
            }
            TyKind::Projection {
                receiver,
                interface,
                member: id,
                arguments,
            } => {
                member(&interface.declaration, id, arguments.len())?;
                pending.push(receiver);
                pending.extend(arguments);
            }
            TyKind::Array(target) | TyKind::Range(target, _) => pending.push(target),
            TyKind::Tuple(items) => pending.extend(items),
            TyKind::Function { params, result } => {
                pending.extend(params);
                pending.push(result);
            }
            TyKind::Host(_)
            | TyKind::Struct(_)
            | TyKind::Enum(_)
            | TyKind::NativeObject(_)
            | TyKind::Trait(_)
            | TyKind::Parameter(_)
            | TyKind::SelfType(_)
            | TyKind::Builtin(_) => {}
        }
        let nominal = match ty.kind() {
            TyKind::Projection { interface, .. } => Some(interface.as_ref()),
            TyKind::Host(nominal)
            | TyKind::Struct(nominal)
            | TyKind::Enum(nominal)
            | TyKind::NativeObject(nominal)
            | TyKind::Trait(nominal) => Some(nominal),
            _ => None,
        };
        if let Some(nominal) = nominal {
            type_head(&nominal.declaration)?;
            pending.extend(&nominal.arguments);
            for (id, value) in &nominal.associated_types {
                member(&nominal.declaration, id, 0)?;
                pending.push(value);
            }
        }
    }
    Ok(())
}

impl CheckedAnalysis {
    /// Checks a provider-supplied portable type in this module's source environment.
    ///
    /// Requires a closed type with no callable binders or `Self`. Checks source
    /// visibility, nominal applications and their bounds, not any provider schema,
    /// storage layout, or path operation using the type.
    pub fn validate_provider_type(
        &self,
        ty: &Ty,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        self.provider_type_validator(cancel)?(ty)
    }

    /// Opens a single checked source scope for a batch of provider-supplied types.
    /// Each call has the same checks as [`Self::validate_provider_type`].
    ///
    /// # Errors
    ///
    /// Returns `Cancelled` if opening the scope is interrupted. The validator
    /// reports cancellation or an invalid type on each call.
    pub fn provider_type_validator<'a>(
        &'a self,
        cancel: &'a CancellationToken,
    ) -> Result<impl Fn(&Ty) -> Result<(), DefinitionReferenceError> + 'a, DefinitionReferenceError>
    {
        let catalog = self
            .aggregates
            .scope(cancel)
            .map_err(|_| DefinitionReferenceError::Cancelled)?;
        Ok(move |ty: &Ty| self.validate_provider_type_in(ty, &catalog, cancel))
    }

    fn validate_provider_type_in(
        &self,
        ty: &Ty,
        catalog: &CatalogView<'_>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        cancel
            .check()
            .map_err(|_| DefinitionReferenceError::Cancelled)?;
        let shape_valid = concrete_type_valid(ty, cancel);
        cancel
            .check()
            .map_err(|_| DefinitionReferenceError::Cancelled)?;
        if !shape_valid {
            return Err(DefinitionReferenceError::InvalidContract);
        }
        validate_type_access(ty, &self.declarations, catalog, cancel)?;
        let mut diagnostics = DiagnosticBuffer::default();
        applications::validate(
            ApplicationContext {
                declarations: Some(&self.declarations),
                catalog,
                receiver: None,
            },
            ty,
            &GenericBounds::default(),
            Span::default(),
            &mut diagnostics,
            cancel,
        );
        cancel
            .check()
            .map_err(|_| DefinitionReferenceError::Cancelled)?;
        if diagnostics.is_empty() {
            Ok(())
        } else {
            Err(DefinitionReferenceError::InvalidContract)
        }
    }
}

/// Failure to prove a semantic claim in an authored Native signature's scope.
#[derive(Debug)]
pub enum NativeProofError {
    /// The caller interrupted the proof.
    Cancelled,
    /// Trait implementation search or expansion exhausted its budget.
    LimitExceeded,
    /// A type or member falls outside the checked scope or is not a valid application.
    /// Shape and visibility failures may have no accompanying diagnostics.
    InvalidApplication(Vec<Diagnostic>),
    /// Well-formed inputs did not establish the required implementation or method bounds.
    Unsatisfied(Vec<Diagnostic>),
}

/// Proof scope for one exact authored Native declaration, borrowing its checked source facts.
///
/// Only written bounds are available for the enclosing trait's `Self`.
pub struct NativeProofs<'a> {
    module: &'a CheckedAnalysis,
    catalog: CatalogView<'a>,
    signature: &'a TypedFunction,
    self_owner: Option<&'a DefinitionId>,
    params: HashSet<(DefinitionId, usize)>,
    self_identity: TypeSubstitution,
    available: BoundScope,
    span: Span,
    cancel: &'a CancellationToken,
}

impl<'a> NativeProofs<'a> {
    pub(crate) fn new(
        module: &'a CheckedAnalysis,
        declaration: &DefinitionId,
        signature: &'a TypedFunction,
        span: Span,
        cancel: &'a CancellationToken,
    ) -> Result<Self, NativeProofError> {
        let catalog = module
            .aggregates
            .scope(cancel)
            .map_err(|_| NativeProofError::Cancelled)?;
        let self_owner = catalog
            .trait_method(declaration)
            .map(|method| &method.owner);
        let (self_identity, declared) = proof_scope(&catalog, signature, self_owner);
        let available =
            BoundScope::derive(&catalog, &declared, cancel).map_err(|error| match error {
                ImplementationSearchError::Cancelled => NativeProofError::Cancelled,
                ImplementationSearchError::LimitExceeded => NativeProofError::LimitExceeded,
            })?;
        let params = signature
            .generic_params
            .iter()
            .map(|param| Some((param.owner.authored()?.clone(), param.position)))
            .collect::<Option<_>>()
            .ok_or_else(|| NativeProofError::InvalidApplication(Vec::new()))?;
        cancel.check().map_err(|_| NativeProofError::Cancelled)?;
        Ok(Self {
            module,
            catalog,
            signature,
            self_owner,
            params,
            self_identity,
            available,
            span,
            cancel,
        })
    }

    /// Proves a receiver has the given trait capability and meets the selected method's bounds.
    ///
    /// `interface` must be a `TyKind::Trait` application and `member` must belong to it.
    /// Empty `arguments` defer only obligations mentioning method-owned binders;
    /// otherwise the method's application must be complete. Portable types are
    /// validated before raising them; the proof does not validate provider records.
    pub fn prove_operation(
        &self,
        receiver: &Ty,
        interface: &Ty,
        member: &DefinitionId,
        arguments: &[Ty],
    ) -> Result<(), NativeProofError> {
        self.cancel
            .check()
            .map_err(|_| NativeProofError::Cancelled)?;
        let invalid = || NativeProofError::InvalidApplication(Vec::new());
        let TyKind::Trait(interface_ty) = interface.kind() else {
            return Err(invalid());
        };
        let catalog = &self.catalog;
        let contract = catalog
            .trait_(&interface_ty.declaration)
            .ok_or_else(invalid)?;
        let method = catalog
            .trait_method(member)
            .filter(|method| method.owner == interface_ty.declaration)
            .ok_or_else(invalid)?;
        let binders = method
            .generic_params
            .iter()
            .filter(|param| param.owner.authored() == Some(&method.id));
        if contract.generic_params.len() != interface_ty.arguments.len()
            || arguments.len() > 4096
            || !arguments.is_empty() && binders.clone().count() != arguments.len()
        {
            return Err(invalid());
        }
        let receiver = self.application(receiver, None)?;
        let TyKind::Trait(interface) = self.application(interface, Some(&receiver))?.into_kind()
        else {
            unreachable!("checked trait application")
        };
        let defer_method_binders = arguments.is_empty();
        let arguments = arguments
            .iter()
            .map(|argument| self.application(argument, None))
            .collect::<Result<Vec<_>, _>>()?;
        let mut substitution: TypeSubstitution = contract
            .generic_params
            .iter()
            .cloned()
            .zip(interface.arguments.iter().cloned())
            .chain(binders.cloned().zip(arguments))
            .collect();
        substitution.insert_receiver(contract.id.clone(), receiver.clone());
        let bounds = method_bounds(
            &method.bounds,
            &method.id,
            &substitution,
            &interface,
            &receiver,
            defer_method_binders,
        );
        let mut diagnostics = DiagnosticBuffer::new();
        self.require(&bounds, Some(&receiver), &mut diagnostics)?;
        self.require(
            &[(receiver, vec![interface])].into_iter().collect(),
            None,
            &mut diagnostics,
        )?;
        proof_result(diagnostics)
    }

    /// Proves that a supplied result implements the authored signature's result trait.
    ///
    /// Returns `InvalidApplication` if the authored result is not a trait or the
    /// supplied portable type is not a valid application in this declaration's scope.
    pub fn prove_concrete_result(&self, result: &Ty) -> Result<(), NativeProofError> {
        self.cancel
            .check()
            .map_err(|_| NativeProofError::Cancelled)?;
        let TyKind::Trait(interface) = self.signature.return_type.kind() else {
            return Err(NativeProofError::InvalidApplication(Vec::new()));
        };
        let result = self.application(result, None)?;
        let mut diagnostics = DiagnosticBuffer::new();
        self.require(
            &[(result, vec![interface.clone()])].into_iter().collect(),
            None,
            &mut diagnostics,
        )?;
        proof_result(diagnostics)
    }

    fn application(&self, ty: &Ty, receiver: Option<&Ty>) -> Result<Ty, NativeProofError> {
        self.cancel
            .check()
            .map_err(|_| NativeProofError::Cancelled)?;
        let valid = type_valid(ty, &self.params, self.self_owner, self.cancel);
        self.cancel
            .check()
            .map_err(|_| NativeProofError::Cancelled)?;
        if !valid {
            return Err(NativeProofError::InvalidApplication(Vec::new()));
        }
        let catalog = &self.catalog;
        validate_type_access(ty, &self.module.declarations, catalog, self.cancel).map_err(
            |error| match error {
                DefinitionReferenceError::Cancelled => NativeProofError::Cancelled,
                DefinitionReferenceError::LimitExceeded => NativeProofError::LimitExceeded,
                DefinitionReferenceError::InvalidContract => {
                    NativeProofError::InvalidApplication(Vec::new())
                }
            },
        )?;
        let ty = (ty).clone();
        let receiver = receiver.map(|ty| ty.substitute(&self.self_identity));
        let mut diagnostics = DiagnosticBuffer::new();
        applications::validate_in_scope(
            ApplicationContext {
                declarations: Some(&self.module.declarations),
                catalog,
                receiver: receiver.as_ref(),
            },
            &ty.substitute(&self.self_identity),
            &self.available,
            self.span,
            &mut diagnostics,
            self.cancel,
        );
        self.cancel
            .check()
            .map_err(|_| NativeProofError::Cancelled)?;
        if diagnostics.is_empty() {
            Ok(ty)
        } else {
            Err(NativeProofError::InvalidApplication(diagnostics.into_vec()))
        }
    }

    fn require(
        &self,
        bounds: &GenericBounds,
        receiver: Option<&Ty>,
        diagnostics: &mut DiagnosticBuffer,
    ) -> Result<(), NativeProofError> {
        let result = applications::validate_requirements(
            ApplicationContext {
                declarations: Some(&self.module.declarations),
                catalog: &self.catalog,
                receiver,
            },
            bounds,
            &self.self_identity,
            &self.available,
            self.span,
            diagnostics,
            self.cancel,
        );
        self.cancel
            .check()
            .map_err(|_| NativeProofError::Cancelled)?;
        result.map_err(|error| match error {
            ImplementationSearchError::Cancelled => NativeProofError::Cancelled,
            ImplementationSearchError::LimitExceeded => NativeProofError::LimitExceeded,
        })
    }
}

fn proof_result(diagnostics: DiagnosticBuffer) -> Result<(), NativeProofError> {
    if diagnostics.is_empty() {
        Ok(())
    } else {
        Err(NativeProofError::Unsatisfied(diagnostics.into_vec()))
    }
}

fn proof_scope(
    catalog: &CatalogView<'_>,
    signature: &TypedFunction,
    self_owner: Option<&DefinitionId>,
) -> (TypeSubstitution, GenericBounds) {
    let mut substitution = TypeSubstitution::default();
    let Some(owner) = self_owner.and_then(|owner| catalog.trait_(owner)) else {
        return (substitution, signature.bounds.clone());
    };

    // HIR gives Self its enclosing trait automatically. The portable proof
    // sees only written bounds: use an opaque, proof-local binder so it cannot
    // gain that implicit implementation or defer the obligation as unbound Self.
    substitution.insert_receiver(
        owner.id.clone(),
        Ty::parameter(GenericParam {
            owner: (&owner.id).into(),
            position: owner.generic_params.len(),
        }),
    );
    let bounds = signature
        .bounds
        .iter()
        .map(|(ty, constraints)| {
            (
                ty.substitute(&substitution),
                constraints
                    .iter()
                    .map(|constraint| constraint.substitute(&substitution))
                    .collect(),
            )
        })
        .collect();
    (substitution, bounds)
}

fn method_bounds(
    bounds: &GenericBounds,
    owner: &DefinitionId,
    substitution: &TypeSubstitution,
    interface: &NominalTy,
    receiver: &Ty,
    defer_method_binders: bool,
) -> GenericBounds {
    let apply = |ty: &Ty| {
        ty.substitute(substitution)
            .with_associated_types(interface, receiver)
    };
    bounds
        .iter()
        .map(|(parameter, constraints)| {
            let parameter = apply(parameter);
            let constraints = constraints
                .iter()
                .map(|constraint| {
                    let TyKind::Trait(applied) =
                        apply(&Ty::interface(constraint.clone())).into_kind()
                    else {
                        unreachable!()
                    };
                    applied
                })
                .filter(|constraint| {
                    !defer_method_binders
                        || !mentions_binder(&parameter, owner)
                            && !mentions_binder(&Ty::interface(constraint.clone()), owner)
                })
                .collect();
            (parameter, constraints)
        })
        .collect()
}

fn mentions_binder(ty: &Ty, owner: &DefinitionId) -> bool {
    let mut pending = vec![ty];
    while let Some(ty) = pending.pop() {
        match ty.kind() {
            TyKind::Parameter(parameter) if parameter.owner.authored() == Some(owner) => {
                return true;
            }
            TyKind::NativeObject(instance)
            | TyKind::Struct(instance)
            | TyKind::Enum(instance)
            | TyKind::Trait(instance) => {
                pending.extend(&instance.arguments);
                pending.extend(instance.associated_types.values());
            }
            TyKind::Projection {
                receiver,
                interface,
                arguments,
                ..
            } => {
                pending.push(receiver);
                pending.extend(arguments);
                pending.extend(&interface.arguments);
                pending.extend(interface.associated_types.values());
            }
            TyKind::Array(target) | TyKind::Range(target, _) => pending.push(target),
            TyKind::Tuple(items) => pending.extend(items),
            TyKind::Function { params, result } => {
                pending.extend(params);
                pending.push(result);
            }
            _ => {}
        }
    }
    false
}
