//! Read-only type application and Native operation proofs in a checked source environment.

use crate::{
    CheckedAnalysis, DiagnosticBuffer,
    aggregates::{AggregateCatalog, implementations::ImplementationSearchError},
    collections::HashSet,
    declarations::{DeclarationId, Declarations},
    semantic::signatures::TypedFunction,
    typeck::{
        GenericBounds,
        applications::{self, ApplicationContext},
    },
    types::{GenericParameterType, NominalType, TypeId, TypeSubstitution, semantic::raise_type},
};
use kagari_common::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, definition::DefinitionId, references::DefinitionReferenceError},
    span::Span,
};
use kagari_source::diagnostic::Diagnostic;
use kagari_types::{
    declaration::{
        names::NameNamespace,
        verify::{concrete_type_valid, type_valid},
    },
    ty::Ty,
};

#[cfg(test)]
mod tests;

/// Check real type heads through namespace access, but associated-output keys
/// through their actual trait owner/member table. Binder owners are not type uses.
fn validate_type_access(
    ty: &Ty,
    declarations: &Declarations,
    catalog: &AggregateCatalog,
    cancel: &CancellationToken,
) -> Result<(), DefinitionReferenceError> {
    let type_head = |id| {
        let resolved = declarations
            .resolve_definition(id, NameNamespace::Type, cancel)
            .map_err(|_| DefinitionReferenceError::Cancelled)?;
        let selected = resolved.and_then(|resolved| {
            declarations.definition(resolved).or_else(|| {
                let imported = declarations.imported_types().resolved(resolved)?;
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
        match ty {
            Ty::Projection {
                receiver,
                interface,
                member: id,
                arguments,
            } => {
                member(&interface.declaration, id, arguments.len())?;
                pending.push(receiver);
                pending.extend(arguments);
            }
            Ty::Host(id) => type_head(id)?,
            Ty::Array(target) | Ty::Range(target, _) => pending.push(target),
            Ty::Tuple(items) => pending.extend(items),
            Ty::Function { params, result } => {
                pending.extend(params);
                pending.push(result);
            }
            Ty::Struct(_)
            | Ty::Enum(_)
            | Ty::NativeObject(_)
            | Ty::Trait(_)
            | Ty::Parameter { .. }
            | Ty::SelfType(_)
            | Ty::Builtin(_) => {}
        }
        let nominal = match ty {
            Ty::Projection { interface, .. } => Some(interface.as_ref()),
            Ty::Struct(nominal)
            | Ty::Enum(nominal)
            | Ty::NativeObject(nominal)
            | Ty::Trait(nominal) => Some(nominal),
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
        cancel
            .check()
            .map_err(|_| DefinitionReferenceError::Cancelled)?;
        let shape_valid = ty.within_wire_limits() && concrete_type_valid(ty, cancel);
        cancel
            .check()
            .map_err(|_| DefinitionReferenceError::Cancelled)?;
        if !shape_valid {
            return Err(DefinitionReferenceError::InvalidContract);
        }
        validate_type_access(ty, &self.declarations, &self.aggregates, cancel)?;
        let mut diagnostics = DiagnosticBuffer::default();
        applications::validate(
            ApplicationContext {
                catalog: &self.aggregates,
                receiver: None,
            },
            &raise_type(ty),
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
    signature: &'a TypedFunction,
    self_owner: Option<&'a DefinitionId>,
    params: HashSet<(DefinitionId, usize)>,
    self_identity: TypeSubstitution,
    available: GenericBounds,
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
        cancel.check().map_err(|_| NativeProofError::Cancelled)?;
        let catalog = &module.aggregates;
        let self_owner = catalog
            .trait_method(declaration)
            .map(|method| &method.owner);
        let (self_identity, available) = proof_scope(catalog, signature, self_owner);
        let params = signature
            .generic_params
            .iter()
            .map(|param| Some((param.owner.authored()?.clone(), param.position)))
            .collect::<Option<_>>()
            .ok_or_else(|| NativeProofError::InvalidApplication(Vec::new()))?;
        cancel.check().map_err(|_| NativeProofError::Cancelled)?;
        Ok(Self {
            module,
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
    /// `interface` must be a `Ty::Trait` application and `member` must belong to it.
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
        let Ty::Trait(interface_ty) = interface else {
            return Err(invalid());
        };
        let catalog = &self.module.aggregates;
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
        let TypeId::Trait(interface) = self.application(interface, Some(&receiver))? else {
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
        let TypeId::Trait(interface) = &self.signature.return_type else {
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

    fn application(&self, ty: &Ty, receiver: Option<&TypeId>) -> Result<TypeId, NativeProofError> {
        self.cancel
            .check()
            .map_err(|_| NativeProofError::Cancelled)?;
        let valid =
            ty.within_wire_limits() && type_valid(ty, &self.params, self.self_owner, self.cancel);
        self.cancel
            .check()
            .map_err(|_| NativeProofError::Cancelled)?;
        if !valid {
            return Err(NativeProofError::InvalidApplication(Vec::new()));
        }
        let catalog = &self.module.aggregates;
        validate_type_access(ty, &self.module.declarations, catalog, self.cancel).map_err(
            |error| match error {
                DefinitionReferenceError::Cancelled => NativeProofError::Cancelled,
                DefinitionReferenceError::LimitExceeded => NativeProofError::LimitExceeded,
                DefinitionReferenceError::InvalidContract => {
                    NativeProofError::InvalidApplication(Vec::new())
                }
            },
        )?;
        let ty = raise_type(ty);
        let receiver = receiver.map(|ty| ty.instantiate(&self.self_identity));
        let mut diagnostics = DiagnosticBuffer::new();
        applications::validate(
            ApplicationContext {
                catalog,
                receiver: receiver.as_ref(),
            },
            &ty.instantiate(&self.self_identity),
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
        receiver: Option<&TypeId>,
        diagnostics: &mut DiagnosticBuffer,
    ) -> Result<(), NativeProofError> {
        let result = applications::validate_requirements(
            ApplicationContext {
                catalog: &self.module.aggregates,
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
    catalog: &AggregateCatalog,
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
        TypeId::Generic(GenericParameterType {
            owner: (&owner.id).into(),
            position: owner.generic_params.len(),
            name: "Self".into(),
        }),
    );
    let bounds = signature
        .bounds
        .iter()
        .map(|(ty, constraints)| {
            (
                ty.instantiate(&substitution),
                constraints
                    .iter()
                    .map(|constraint| constraint.instantiate(&substitution))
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
    interface: &NominalType,
    receiver: &TypeId,
    defer_method_binders: bool,
) -> GenericBounds {
    let apply = |ty: &TypeId| {
        ty.instantiate(substitution)
            .with_associated_types(interface, receiver)
    };
    bounds
        .iter()
        .map(|(parameter, constraints)| {
            let parameter = apply(parameter);
            let constraints = constraints
                .iter()
                .map(|constraint| {
                    let TypeId::Trait(applied) = apply(&TypeId::Trait(constraint.clone())) else {
                        unreachable!()
                    };
                    applied
                })
                .filter(|constraint| {
                    !defer_method_binders
                        || !mentions_binder(&parameter, owner)
                            && !mentions_binder(&TypeId::Trait(constraint.clone()), owner)
                })
                .collect();
            (parameter, constraints)
        })
        .collect()
}

fn mentions_binder(ty: &TypeId, owner: &DefinitionId) -> bool {
    let mut pending = vec![ty];
    while let Some(ty) = pending.pop() {
        match ty {
            TypeId::Generic(parameter) if parameter.owner.authored() == Some(owner) => {
                return true;
            }
            TypeId::NativeObject(instance)
            | TypeId::Struct(instance)
            | TypeId::Enum(instance)
            | TypeId::Trait(instance) => {
                pending.extend(&instance.arguments);
                pending.extend(instance.associated_types.values());
            }
            TypeId::Projection {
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
            TypeId::Array(target) | TypeId::Range(target, _) => pending.push(target),
            TypeId::Tuple(items) => pending.extend(items),
            TypeId::Function { params, result } => {
                pending.extend(params);
                pending.push(result);
            }
            _ => {}
        }
    }
    false
}
