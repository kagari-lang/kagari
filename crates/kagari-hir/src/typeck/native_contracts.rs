//! Validate Native contracts in the checked declaration environment.

use crate::{
    DiagnosticBuffer,
    aggregates::{AggregateCatalog, implementations::ImplementationSearchError},
    collections::HashSet,
    declarations::{DeclarationId, Declarations},
    hir::{ids::FunctionId, item::function::FunctionImplementation},
    lower::LoweredModule,
    resolver::resolved::ResolvedName,
    semantic::signatures::TypedFunction,
    typeck::{
        GenericBounds, ModuleSignatures,
        applications::{self, ApplicationContext},
    },
    types::{
        GenericParameterType, NominalType, TypeId, TypeSubstitution,
        semantic::{raise_nominal_type, raise_type},
    },
};
use kagari_common::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, mapping::DefinitionMappingError, table::DefinitionId},
    span::Span,
};
use kagari_source::diagnostic::{Diagnostic, DiagnosticKind};
use kagari_types::{
    declaration::{
        names::NameNamespace, requirement::NativeCallableRequirement, verify::type_valid,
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
) -> Result<(), DefinitionMappingError> {
    let definitions = declarations.definitions();
    let type_head = |id| {
        let resolved = declarations
            .resolve_definition(id, NameNamespace::Type, cancel)
            .map_err(|_| DefinitionMappingError::Cancelled)?;
        let selected = resolved.and_then(|resolved| {
            declarations.definition(resolved).copied().or_else(|| {
                let imported = declarations.imported_types().resolved(resolved)?;
                match imported.declaration.id {
                    DeclarationId::Definition(id) => Some(id),
                    _ => None,
                }
            })
        });
        if selected == Some(id) {
            Ok(())
        } else {
            Err(DefinitionMappingError::InvalidContract)
        }
    };
    let member = |owner: DefinitionId, id: DefinitionId, arity: usize| {
        let valid = definitions.parent(id) == Ok(Some(owner))
            && definitions
                .resolve(id)
                .ok()
                .and_then(|view| view.last())
                .is_some_and(|part| {
                    part.kind == DefinitionKind::AssociatedType && part.occurrence == 0
                })
            && catalog.trait_(&owner).is_some_and(|contract| {
                contract.associated_types.contains_key(&id)
                    && contract
                        .associated_type_parameters
                        .get(&id)
                        .map_or(0, |parameters| parameters.parameters.len())
                        == arity
            });
        if valid {
            Ok(())
        } else {
            Err(DefinitionMappingError::InvalidContract)
        }
    };
    let mut pending = vec![ty];
    while let Some(ty) = pending.pop() {
        cancel
            .check()
            .map_err(|_| DefinitionMappingError::Cancelled)?;
        match ty {
            Ty::Projection {
                receiver,
                interface,
                member: id,
                arguments,
            } => {
                member(interface.declaration, *id, arguments.len())?;
                pending.push(receiver);
                pending.extend(arguments);
            }
            Ty::Host(id) => type_head(*id)?,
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
            type_head(nominal.declaration)?;
            pending.extend(&nominal.arguments);
            for (id, value) in &nominal.associated_types {
                member(nominal.declaration, *id, 0)?;
                pending.push(value);
            }
        }
    }
    Ok(())
}

/// Prove the operation's receiver capability and every fully supplied method bound.
/// Empty method arguments intentionally defer method-owned binders, not known obligations.
fn validate_operation(
    context: ApplicationContext<'_>,
    required: &NativeCallableRequirement,
    available: &GenericBounds,
    self_identity: &TypeSubstitution,
    span: Span,
    diagnostics: &mut DiagnosticBuffer,
    cancel: &CancellationToken,
) -> Result<(), ImplementationSearchError> {
    let catalog = context.catalog;
    let interface = raise_nominal_type(&required.interface);
    let receiver = raise_type(&required.receiver);
    let contract = catalog
        .trait_(&interface.declaration)
        .expect("validated operation trait");
    let method = catalog
        .trait_method(&required.member)
        .expect("validated operation member");
    let mut substitution: TypeSubstitution = contract
        .generic_params
        .iter()
        .cloned()
        .zip(interface.arguments.iter().cloned())
        .chain(
            method
                .generic_params
                .iter()
                .filter(|parameter| parameter.owner == method.id)
                .cloned()
                .zip(required.arguments.iter().map(raise_type)),
        )
        .collect();
    substitution.insert_receiver(contract.id, receiver.clone());
    let apply = |ty: &TypeId| {
        ty.instantiate(&substitution)
            .with_associated_types(&interface, &receiver)
    };
    let mut method_bounds = GenericBounds::default();
    for (parameter, constraints) in &method.bounds {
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
                !required.arguments.is_empty()
                    || !mentions_binder(&parameter, method.id)
                        && !mentions_binder(&TypeId::Trait(constraint.clone()), method.id)
            })
            .collect();
        method_bounds.insert(parameter, constraints);
    }
    applications::validate_requirements(
        ApplicationContext {
            definitions: context.definitions,
            catalog,
            receiver: Some(&receiver),
        },
        &method_bounds,
        self_identity,
        available,
        span,
        diagnostics,
        cancel,
    )?;
    applications::validate_requirements(
        context,
        &[(receiver, vec![interface])].into_iter().collect(),
        self_identity,
        available,
        span,
        diagnostics,
        cancel,
    )
}

fn mentions_binder(ty: &TypeId, owner: DefinitionId) -> bool {
    let mut pending = vec![ty];
    while let Some(ty) = pending.pop() {
        match ty {
            TypeId::Generic(parameter) if parameter.owner == owner => return true,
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

pub(super) fn validate(
    lowered: &LoweredModule,
    declarations: &Declarations,
    signatures: &ModuleSignatures,
    catalog: &AggregateCatalog,
    diagnostics: &mut DiagnosticBuffer,
    cancel: &CancellationToken,
) {
    let check = NativeContractCheck {
        declarations,
        catalog,
        cancel,
        legacy_implicit_self: true,
    };
    for function in &lowered.module.functions {
        if cancel.check().is_err() {
            return;
        }
        let Some(signature) = signatures
            .functions()
            .iter()
            .find(|signature| signature.id == function.id)
        else {
            continue;
        };
        let FunctionImplementation::Native(contract) = &function.implementation else {
            continue;
        };
        if signature.return_type.is_unresolved()
            || signature
                .params
                .iter()
                .any(|param| param.ty.is_unresolved())
        {
            continue;
        }

        check.validate(
            signature,
            trait_self_owner(declarations, function.id, catalog),
            &contract.callable_requirements,
            contract.concrete_result.as_ref(),
            function.origin.diagnostic_span(),
            diagnostics,
        );
    }
}

pub(crate) fn trait_self_owner(
    declarations: &Declarations,
    function: FunctionId,
    catalog: &AggregateCatalog,
) -> Option<DefinitionId> {
    let id = declarations.definition(ResolvedName::Function(function))?;
    Some(catalog.trait_method(id)?.owner)
}

pub(crate) struct NativeContractCheck<'a> {
    pub declarations: &'a Declarations,
    pub catalog: &'a AggregateCatalog,
    pub cancel: &'a CancellationToken,
    // Portable Native templates prove contracts from explicit signature bounds.
    // Legacy source analysis also models the trait body's implicit Self assumption.
    pub legacy_implicit_self: bool,
}

impl NativeContractCheck<'_> {
    /// Check a type supplied by an executable contract, not by source syntax.
    pub(crate) fn validate_concrete_type(&self, ty: &Ty) -> Result<(), DefinitionMappingError> {
        validate_type_access(ty, self.declarations, self.catalog, self.cancel)?;
        let mut diagnostics = DiagnosticBuffer::default();
        applications::validate(
            ApplicationContext {
                definitions: self.declarations.definitions(),
                catalog: self.catalog,
                receiver: None,
            },
            &raise_type(ty),
            &GenericBounds::default(),
            Span::default(),
            &mut diagnostics,
            self.cancel,
        );
        self.cancel
            .check()
            .map_err(|_| DefinitionMappingError::Cancelled)?;
        if diagnostics.is_empty() {
            Ok(())
        } else {
            Err(DefinitionMappingError::InvalidContract)
        }
    }

    fn proof_scope(
        &self,
        signature: &TypedFunction,
        self_owner: Option<DefinitionId>,
    ) -> (TypeSubstitution, GenericBounds) {
        let mut substitution = TypeSubstitution::default();
        let Some(owner) = self_owner.and_then(|owner| self.catalog.trait_(&owner)) else {
            return (substitution, signature.bounds.clone());
        };
        if self.legacy_implicit_self {
            let receiver = TypeId::SelfType(owner.id);
            substitution.insert_receiver(owner.id, receiver.clone());
            let mut bounds = signature.bounds.clone();
            bounds.entry(receiver).or_default().push(NominalType {
                declaration: owner.id,
                arguments: owner
                    .generic_params
                    .iter()
                    .cloned()
                    .map(TypeId::Generic)
                    .collect(),
                associated_types: Default::default(),
            });
            return (substitution, bounds);
        }
        // HIR gives Self its enclosing trait automatically. The portable proof
        // sees only written bounds: use an opaque, proof-local binder so it cannot
        // gain that implicit implementation or defer the obligation as unbound Self.
        substitution.insert_receiver(
            owner.id,
            TypeId::Generic(GenericParameterType {
                owner: owner.id,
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

    pub(crate) fn validate(
        &self,
        signature: &TypedFunction,
        self_owner: Option<DefinitionId>,
        requirements: &[NativeCallableRequirement],
        concrete_result: Option<&Ty>,
        span: Span,
        diagnostics: &mut DiagnosticBuffer,
    ) {
        if requirements.is_empty() && concrete_result.is_none() {
            return;
        }
        let Self {
            declarations,
            catalog,
            cancel,
            ..
        } = *self;
        let definitions = declarations.definitions();
        let params = signature
            .generic_params
            .iter()
            .map(|param| (param.owner, param.position))
            .collect::<HashSet<_>>();
        let (self_identity, available) = self.proof_scope(signature, self_owner);
        let valid = |ty: &Ty| {
            if !ty.within_wire_limits()
                || !type_valid(ty, &params, self_owner.as_ref(), cancel, definitions)
            {
                return Err("invalid type scope or shape");
            }
            validate_type_access(ty, declarations, catalog, cancel)
                .map_err(|_| "type dependency, visibility or associated member is not admitted")
        };
        let mut malformed = requirements.len() > 4096;
        let mut invalid_types = Vec::new();
        let mut check_application = |ty: &Ty, receiver: Option<&TypeId>| {
            if let Err(reason) = valid(ty) {
                invalid_types.push(format!(
                    "{}: {reason}",
                    raise_type(ty).display_name(definitions)
                ));
                return false;
            }
            let diagnostic_start = diagnostics.len();
            let receiver = receiver.map(|ty| ty.instantiate(&self_identity));
            applications::validate(
                ApplicationContext {
                    definitions,
                    catalog,
                    receiver: receiver.as_ref(),
                },
                &raise_type(ty).instantiate(&self_identity),
                &available,
                span,
                diagnostics,
                cancel,
            );
            diagnostics.len() == diagnostic_start
        };
        for required in requirements {
            if cancel.check().is_err() {
                return;
            }
            let method = catalog.trait_method(&required.member);
            let interface = catalog.trait_(&required.interface.declaration);
            malformed |= !method.is_some_and(|method| {
                method.owner == required.interface.declaration
                    // Empty arguments retain the existing deferred generic-method
                    // selection contract; explicit applications must be complete.
                    && (required.arguments.is_empty() || method
                        .generic_params
                        .iter()
                        .filter(|parameter| parameter.owner == method.id)
                        .count()
                        == required.arguments.len())
            }) || !interface.is_some_and(|interface| {
                interface.generic_params.len() == required.interface.arguments.len()
            });
            let receiver_valid = check_application(&required.receiver, None);
            malformed |= !receiver_valid;
            let receiver = raise_type(&required.receiver);
            malformed |= !check_application(
                &Ty::Trait(required.interface.clone()),
                receiver_valid.then_some(&receiver),
            );
            for argument in &required.arguments {
                malformed |= !check_application(argument, None);
            }
        }
        if let Some(result) = concrete_result {
            malformed |= !matches!(signature.return_type, TypeId::Trait(_))
                || !check_application(result, None);
        }
        if !malformed {
            for required in requirements {
                if let Err(ImplementationSearchError::LimitExceeded) = validate_operation(
                    ApplicationContext {
                        definitions,
                        catalog,
                        receiver: None,
                    },
                    required,
                    &available,
                    &self_identity,
                    span,
                    diagnostics,
                    cancel,
                ) {
                    diagnostics.push(
                        Diagnostic::error(DiagnosticKind::CompileLimitExceeded {
                            resource: "Native operation proof",
                            limit: 4096,
                        })
                        .with_span(span),
                    );
                }
            }
        }
        if !malformed
            && let (Some(result), TypeId::Trait(interface)) =
                (concrete_result, &signature.return_type)
        {
            let required = [(raise_type(result), vec![interface.clone()])]
                .into_iter()
                .collect();
            if let Err(ImplementationSearchError::LimitExceeded) =
                applications::validate_requirements(
                    ApplicationContext {
                        definitions,
                        catalog,
                        receiver: None,
                    },
                    &required,
                    &self_identity,
                    &available,
                    span,
                    diagnostics,
                    cancel,
                )
            {
                diagnostics.push(
                    Diagnostic::error(DiagnosticKind::CompileLimitExceeded {
                        resource: "Native concrete-result proof",
                        limit: 4096,
                    })
                    .with_span(span),
                );
            }
        }
        if malformed {
            diagnostics.push(
                Diagnostic::error(DiagnosticKind::InvalidNativeSignature {
                    function: signature.name.clone(),
                    binding: format!(
                        "invalid static Native operation or concrete-result contract: {}",
                        if invalid_types.is_empty() {
                            "trait/member identity or generic arity".into()
                        } else {
                            invalid_types.join("; ")
                        }
                    ),
                })
                .with_span(span),
            );
        }
    }
}
