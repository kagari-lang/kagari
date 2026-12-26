//! Validate applied aggregate contracts from the shared checked catalog.

use crate::{
    DiagnosticBuffer,
    aggregates::{
        CatalogView,
        implementations::{
            ImplementationSearchContext, ImplementationSearchError, ImplementationSearchLimits,
            search::{ProofOutcome, RootSearch},
        },
    },
    declarations::Declarations,
    language::native,
    semantic::signatures::FunctionImplementation,
    typeck::{
        GenericBounds, ModuleSignatures,
        aliases::{self, AliasValidation},
        applications::methods::MethodComparison,
        constraints, families, interfaces,
        trait_solver::BoundScope,
    },
    types::{NamedGenericParam, NominalTyExt, TyExt, TypeSubstitution},
};
use kagari_hir::{hir::item::Item, lower::LoweredModule};
use kagari_types::{
    language::Protocol,
    range::RangeKind,
    ty::{NominalTy, Ty, TyKind},
};

use kagari_base::{cancellation::CancellationToken, span::Span};
use kagari_source::diagnostic::{Diagnostic, DiagnosticKind};

mod dependencies;
mod methods;
mod predicates;

const REQUIREMENT_LIMITS: ImplementationSearchLimits = ImplementationSearchLimits {
    max_checks: 4096,
    max_depth: 64,
};

/// Checked declaration sources and their retained identity scope for application validation.
pub(super) struct ApplicationContext<'a> {
    pub catalog: &'a CatalogView<'a>,
    pub declarations: Option<&'a Declarations>,
    /// Concrete receiver of the root impl application; nested trait values keep their own Self.
    pub receiver: Option<&'a Ty>,
}

fn display_type(declarations: Option<&Declarations>, ty: &Ty) -> String {
    ty.display_with(&|parameter| {
        declarations.and_then(|declarations| declarations.binder_name(parameter))
    })
}

pub(super) fn validate(
    context: ApplicationContext<'_>,
    ty: &Ty,
    bounds: &GenericBounds,
    span: Span,
    diagnostics: &mut DiagnosticBuffer,
    cancel: &CancellationToken,
) {
    if let Ok(Some(scope)) = BoundScope::prepare(context.catalog, bounds, cancel, span, diagnostics)
    {
        validate_in_scope(context, ty, &scope, span, diagnostics, cancel);
    }
}

pub(super) fn validate_in_scope(
    context: ApplicationContext<'_>,
    ty: &Ty,
    scope: &BoundScope,
    span: Span,
    diagnostics: &mut DiagnosticBuffer,
    cancel: &CancellationToken,
) {
    validate_reporting(
        context,
        ty,
        scope,
        span,
        diagnostics,
        cancel,
        &mut |_, _, _| true,
    );
}

/// On failure, pass the applied nominal type and its declaration's original
/// subject and predicate. Substitution can make distinct obligations identical.
/// Reporting never supplies evidence for the solver.
pub(super) fn validate_reporting(
    context: ApplicationContext<'_>,
    ty: &Ty,
    scope: &BoundScope,
    span: Span,
    diagnostics: &mut DiagnosticBuffer,
    cancel: &CancellationToken,
    report: &mut dyn FnMut(&Ty, &Ty, &NominalTy) -> bool,
) {
    if let Err(reason) = validate_shape(context.catalog, ty, cancel) {
        if cancel.check().is_ok() {
            diagnostics.push(
                Diagnostic::error(DiagnosticKind::StandardConstraintNotSatisfied {
                    type_name: display_type(context.declarations, ty),
                    constraint: "well-formed type application".into(),
                    reason: reason.into(),
                })
                .with_span(span),
            );
        }
        return;
    }
    // Signature completion and body-query publication recheck this same token;
    // cancellation is returned there, not converted into a semantic diagnostic here.
    if let Err(ImplementationSearchError::LimitExceeded) =
        validate_inner(context, ty, scope, span, diagnostics, cancel, report)
    {
        diagnostics.push(
            Diagnostic::error(DiagnosticKind::CompileLimitExceeded {
                resource: "trait implementation search",
                limit: 4096,
            })
            .with_span(span),
        );
    }
}

/// Check the complete application tree before any zip, substitution or trait search.
/// Associated-output keys are members of their declaring trait, not type applications.
fn validate_shape(
    catalog: &CatalogView<'_>,
    ty: &Ty,
    cancel: &CancellationToken,
) -> Result<(), &'static str> {
    let trait_shape = |instance: &NominalTy| {
        let contract = catalog
            .trait_(&instance.declaration)
            .ok_or("trait declaration is missing or has another semantic category")?;
        if contract.generic_params.len() != instance.arguments.len() {
            return Err("trait type argument count differs from its declaration");
        }
        if instance.associated_types.keys().any(|member| {
            !contract.associated_types.contains_key(member)
                || contract
                    .associated_type_parameters
                    .get(member)
                    .is_some_and(|inputs| !inputs.parameters.is_empty())
        }) {
            return Err("associated output is not a non-generic member of this trait");
        }
        Ok(())
    };
    let mut pending = vec![ty];
    while let Some(ty) = pending.pop() {
        cancel
            .check()
            .map_err(|_| "type application validation cancelled")?;
        let nominal = match ty.kind() {
            TyKind::Trait(instance) => {
                trait_shape(instance)?;
                Some(instance)
            }
            TyKind::NativeObject(instance)
            | TyKind::Struct(instance)
            | TyKind::ValueStruct(instance)
            | TyKind::Enum(instance) => {
                let arity = match ty.kind() {
                    TyKind::Struct(_) | TyKind::ValueStruct(_) => catalog
                        .structure(&instance.declaration)
                        .filter(|contract| {
                            contract.is_value == matches!(ty.kind(), TyKind::ValueStruct(_))
                        })
                        .map(|contract| contract.generic_params.len()),
                    TyKind::Enum(_) => catalog
                        .enumeration(&instance.declaration)
                        .map(|contract| contract.generic_params.len()),
                    TyKind::NativeObject(_) => catalog
                        .native_type(&instance.declaration)
                        .filter(|contract| !contract.is_host)
                        .map(|contract| contract.generic_params.len()),
                    _ => unreachable!(),
                }
                .ok_or("nominal declaration is missing or has another semantic category")?;
                if arity != instance.arguments.len() {
                    return Err("nominal type argument count differs from its declaration");
                }
                if !instance.associated_types.is_empty() {
                    return Err("only trait applications can bind associated outputs");
                }
                Some(instance)
            }
            TyKind::Projection {
                receiver,
                interface,
                member,
                arguments,
            } => {
                trait_shape(interface)?;
                let contract = catalog
                    .trait_(&interface.declaration)
                    .expect("validated trait");
                if !contract.associated_types.contains_key(member)
                    || contract
                        .associated_type_parameters
                        .get(member)
                        .map_or(0, |inputs| inputs.parameters.len())
                        != arguments.len()
                {
                    return Err(
                        "projection member or type argument count differs from its declaration",
                    );
                }
                pending.push(receiver);
                pending.extend(arguments);
                Some(interface.as_ref())
            }
            TyKind::Host(host) => {
                if !host.arguments.is_empty()
                    || !host.associated_types.is_empty()
                    || !catalog
                        .native_type(&host.declaration)
                        .is_some_and(|contract| {
                            contract.generic_params.is_empty() && contract.is_host
                        })
                {
                    return Err("host type is missing its declared Host representation");
                }
                None
            }
            TyKind::Tuple(items) => {
                pending.extend(items);
                None
            }
            TyKind::Function { params, result } => {
                pending.extend(params);
                pending.push(result);
                None
            }
            TyKind::Array(item) | TyKind::Range(item, _) => {
                pending.push(item);
                None
            }
            _ => None,
        };
        if let Some(instance) = nominal {
            pending.extend(&instance.arguments);
            pending.extend(instance.associated_types.values());
        }
    }
    Ok(())
}

/// Proves declared generic requirements after a simultaneous substitution.
/// Shared by nominal applications and transparent aliases, including erased inputs.
pub(super) fn validate_requirements(
    context: ApplicationContext<'_>,
    required: &GenericBounds,
    substitution: &TypeSubstitution,
    scope: &BoundScope,
    span: Span,
    diagnostics: &mut DiagnosticBuffer,
    cancel: &CancellationToken,
) -> Result<(), ImplementationSearchError> {
    let search = ImplementationSearchContext {
        assumptions: scope.assumptions(),
        limits: REQUIREMENT_LIMITS,
        cancel,
    };
    check_requirements(
        &context,
        required,
        substitution,
        search,
        span,
        diagnostics,
        &mut |_, _| true,
    )
}

fn check_requirements(
    context: &ApplicationContext<'_>,
    required: &GenericBounds,
    substitution: &TypeSubstitution,
    search: ImplementationSearchContext<'_>,
    span: Span,
    diagnostics: &mut DiagnosticBuffer,
    report: &mut dyn FnMut(&Ty, &NominalTy) -> bool,
) -> Result<(), ImplementationSearchError> {
    let cancel = search.cancel;
    for (parameter, constraints) in required {
        // Unbound Self predicates belong to implementation validation, not to
        // constructing an interface value. Projection/input predicates remain
        // obligations even when an alias erases all of its input parameters.
        if matches!((parameter).kind(), TyKind::SelfType(owner) if substitution.receiver(owner).is_none())
        {
            continue;
        }
        if !aliases::within_expansion_limit(parameter, substitution, cancel) {
            cancel
                .check()
                .map_err(|_| ImplementationSearchError::Cancelled)?;
            return Err(ImplementationSearchError::LimitExceeded);
        }
        let actual = parameter.substitute(substitution);
        for constraint in constraints {
            cancel
                .check()
                .map_err(|_| ImplementationSearchError::Cancelled)?;
            // Recovery holes cannot authorize an implementation, but should not
            // duplicate the unresolved-type diagnostic from their owning position.
            if matches!(
                actual.kind(),
                TyKind::Infer(_) | TyKind::Unknown | TyKind::Error
            ) || actual.is_unresolved()
                && Protocol::from_definition(&constraint.declaration).is_none()
            {
                continue;
            }
            if !aliases::within_expansion_limit(
                &Ty::interface(constraint.clone()),
                substitution,
                cancel,
            ) {
                cancel
                    .check()
                    .map_err(|_| ImplementationSearchError::Cancelled)?;
                return Err(ImplementationSearchError::LimitExceeded);
            }
            let applied = constraint.substitute(substitution);
            check_requirement(
                context,
                &actual,
                &applied,
                search,
                span,
                diagnostics,
                &mut || report(parameter, constraint),
            )?;
        }
    }
    Ok(())
}

fn check_requirement(
    context: &ApplicationContext<'_>,
    actual: &Ty,
    required: &NominalTy,
    search: ImplementationSearchContext<'_>,
    span: Span,
    diagnostics: &mut DiagnosticBuffer,
    report: &mut dyn FnMut() -> bool,
) -> Result<(), ImplementationSearchError> {
    // For a partially known annotation only diagnose an impossible outer
    // shape. A possible match cannot prove a bound or admit code generation.
    let outcome = if actual.is_unresolved() {
        if context
            .catalog
            .implementation_count_bounded(required, actual, search)?
            != 0
        {
            return Ok(());
        }
        ProofOutcome::Unsatisfied
    } else {
        RootSearch::new(context.catalog, search)?.proof(required, actual)?
    };
    if outcome != ProofOutcome::Proven && report() {
        let mut diagnostic = Diagnostic::error(DiagnosticKind::GenericBoundNotSatisfied {
            type_name: display_type(context.declarations, actual),
            trait_name: context
                .catalog
                .trait_(&required.declaration)
                .expect("checked trait contract")
                .declaration
                .name
                .clone(),
        })
        .with_span(span);
        if let ProofOutcome::MissingMember(member) = outcome {
            diagnostic = diagnostic.with_member(member);
        }
        diagnostics.push(diagnostic);
    }
    Ok(())
}

fn validate_outputs(
    context: ApplicationContext<'_>,
    instance: &NominalTy,
    bounds: &GenericBounds,
    span: Span,
    diagnostics: &mut DiagnosticBuffer,
    cancel: &CancellationToken,
) -> Result<(), ImplementationSearchError> {
    let ApplicationContext {
        catalog,
        receiver,
        declarations: _,
    } = context;
    let contract = catalog
        .trait_(&instance.declaration)
        .expect("validated trait");
    let mut substitution: TypeSubstitution = contract
        .generic_params
        .iter()
        .cloned()
        .zip(instance.arguments.iter().cloned())
        .collect();
    if let Some(receiver) = receiver {
        substitution.insert_receiver(instance.declaration.clone(), receiver.clone());
    }
    let self_type = Ty::self_type(instance.declaration.clone());
    let search = ImplementationSearchContext {
        assumptions: bounds,
        limits: ImplementationSearchLimits {
            max_checks: 4096,
            max_depth: 64,
        },
        cancel,
    };
    let owner = receiver.unwrap_or(&self_type);
    let refined = catalog.refine_siblings(instance, owner, search)?;
    for (member, actual) in &instance.associated_types {
        for constraint in contract.associated_types.get(member).into_iter().flatten() {
            cancel
                .check()
                .map_err(|_| ImplementationSearchError::Cancelled)?;
            let TyKind::Trait(required) = Ty::interface(constraint.substitute(&substitution))
                .with_associated_types(refined.as_ref().unwrap_or(instance), owner)
                .into_kind()
            else {
                unreachable!()
            };
            let satisfied = catalog.proves_requirement(&required, actual, search)?;
            if !satisfied && !actual.is_unresolved() {
                diagnostics.push(
                    Diagnostic::error(DiagnosticKind::InvalidAssociatedType {
                        name: member.name().expect("named declaration").to_owned(),
                        reason: format!(
                            "type `{}` does not satisfy its declared bound",
                            display_type(context.declarations, actual)
                        ),
                    })
                    .with_span(span),
                );
            }
        }
    }
    Ok(())
}

pub(super) fn application_contract<'a>(
    catalog: &CatalogView<'a>,
    ty: &Ty,
    instance: &NominalTy,
) -> Option<(&'a [NamedGenericParam], &'a GenericBounds)> {
    let id = &instance.declaration;
    match ty.kind() {
        TyKind::NativeObject(_) => catalog
            .native_type(id)
            .map(|s| (s.generic_params.as_slice(), &s.bounds)),
        TyKind::Struct(_) | TyKind::ValueStruct(_) => catalog
            .structure(id)
            .map(|s| (s.generic_params.as_slice(), &s.bounds)),
        TyKind::Enum(_) => catalog
            .enumeration(id)
            .map(|s| (s.generic_params.as_slice(), &s.bounds)),
        TyKind::Trait(_) => catalog
            .trait_(id)
            .map(|s| (s.generic_params.as_slice(), &s.bounds)),
        _ => None,
    }
}

fn validate_inner(
    context: ApplicationContext<'_>,
    ty: &Ty,
    scope: &BoundScope,
    span: Span,
    diagnostics: &mut DiagnosticBuffer,
    cancel: &CancellationToken,
    report: &mut dyn FnMut(&Ty, &Ty, &NominalTy) -> bool,
) -> Result<(), ImplementationSearchError> {
    let ApplicationContext {
        catalog,
        receiver,
        declarations,
    } = context;
    let bounds = scope.assumptions();
    let search = ImplementationSearchContext {
        assumptions: bounds,
        limits: REQUIREMENT_LIMITS,
        cancel,
    };

    let mut pending = vec![(ty, receiver)];
    while let Some((ty, receiver)) = pending.pop() {
        cancel
            .check()
            .map_err(|_| ImplementationSearchError::Cancelled)?;
        if let TyKind::Range(element, kind) = ty.kind()
            && *kind != RangeKind::Full
            && element.is_concrete()
            && !element.is_integer()
        {
            diagnostics.push(
                Diagnostic::error(DiagnosticKind::StandardConstraintNotSatisfied {
                    type_name: display_type(declarations, element),
                    constraint: "integer range endpoint".into(),
                    reason: "range endpoints must have a builtin integer type".into(),
                })
                .with_span(span),
            );
        }
        match ty.kind() {
            TyKind::Projection {
                receiver,
                interface,
                member,
                arguments,
            } => {
                let contract = catalog
                    .trait_(&interface.declaration)
                    .expect("validated projection trait");
                let mut substitution: TypeSubstitution = contract
                    .generic_params
                    .iter()
                    .cloned()
                    .zip(interface.arguments.iter().cloned())
                    .collect();
                substitution.insert_receiver(contract.id.clone(), receiver.as_ref().clone());
                validate_requirements(
                    ApplicationContext {
                        declarations,
                        catalog,
                        receiver: Some(receiver),
                    },
                    &contract.bounds,
                    &substitution,
                    scope,
                    span,
                    diagnostics,
                    cancel,
                )?;
                validate_outputs(
                    ApplicationContext {
                        declarations,
                        catalog,
                        receiver: Some(receiver),
                    },
                    interface,
                    bounds,
                    span,
                    diagnostics,
                    cancel,
                )?;
                if let Some(inputs) = contract.associated_type_parameters.get(member) {
                    substitution.extend(
                        inputs
                            .parameters
                            .iter()
                            .cloned()
                            .zip(arguments.iter().cloned()),
                    );

                    for (parameter, constraints) in &inputs.bounds {
                        let actual = parameter.substitute(&substitution);
                        for constraint in constraints {
                            let required = constraint.substitute(&substitution);
                            let satisfied =
                                catalog.proves_requirement(&required, &actual, search)?;
                            if !satisfied && !actual.is_unresolved() {
                                diagnostics.push(Diagnostic::error(DiagnosticKind::InvalidAssociatedType { name: member.name().expect("named declaration").to_owned(), reason: "generic associated type input does not satisfy its bound".into() }).with_span(span));
                            }
                        }
                    }
                }
                // Compatible paths are already combined in expanded_bounds.
                // An unresolved header projection must not select the first
                // of two different outputs, even in an unused signature.
                let conflicting = bounds.get(receiver.as_ref()).is_some_and(|available| {
                    available
                        .iter()
                        .filter(|candidate| {
                            candidate.declaration == interface.declaration
                                && candidate.arguments == interface.arguments
                        })
                        .nth(1)
                        .is_some()
                });
                if !receiver.is_unresolved()
                    && (conflicting || !catalog.proves_requirement(interface, receiver, search)?)
                {
                    diagnostics.push(
                        Diagnostic::error(DiagnosticKind::InvalidAssociatedType {
                            name: member.name().expect("named declaration").to_owned(),
                            reason: if conflicting {
                                "conflicting associated outputs for the same trait application"
                            } else {
                                "projection receiver must satisfy its declaring trait and bounds"
                            }
                            .into(),
                        })
                        .with_span(span),
                    );
                }
                pending.push((receiver, None));
                pending.extend(arguments.iter().map(|ty| (ty, None)));
                pending.extend(interface.arguments.iter().map(|ty| (ty, None)));
                pending.extend(interface.associated_types.values().map(|ty| (ty, None)));
            }
            TyKind::NativeObject(instance)
            | TyKind::Struct(instance)
            | TyKind::ValueStruct(instance)
            | TyKind::Enum(instance)
            | TyKind::Trait(instance) => {
                let contract = application_contract(catalog, ty, instance);
                if let Some((parameters, required)) = contract {
                    let mut substitution: TypeSubstitution = parameters
                        .iter()
                        .cloned()
                        .zip(instance.arguments.iter().cloned())
                        .collect();
                    if let Some(receiver) = receiver {
                        substitution
                            .insert_receiver(instance.declaration.clone(), receiver.clone());
                    }
                    check_requirements(
                        &context,
                        required,
                        &substitution,
                        search,
                        span,
                        diagnostics,
                        &mut |parameter, constraint| report(ty, parameter, constraint),
                    )?;
                }
                if let TyKind::Trait(_) = ty.kind() {
                    validate_outputs(
                        ApplicationContext {
                            declarations,
                            catalog,
                            receiver,
                        },
                        instance,
                        bounds,
                        span,
                        diagnostics,
                        cancel,
                    )?;
                }
                pending.extend(instance.arguments.iter().map(|ty| (ty, None)));
                pending.extend(instance.associated_types.values().map(|ty| (ty, None)));
            }
            TyKind::Tuple(types) => pending.extend(types.iter().map(|ty| (ty, None))),
            TyKind::Function { params, result } => {
                pending.extend(params.iter().map(|ty| (ty, None)));
                pending.push((result, None));
            }
            TyKind::Array(ty) | TyKind::Range(ty, _) => pending.push((ty, None)),

            _ => {}
        }
    }
    Ok(())
}

pub(crate) fn validate_signatures(
    lowered: &LoweredModule,
    declarations: &Declarations,
    signatures: &ModuleSignatures,
    catalog: &CatalogView<'_>,
    diagnostics: &mut DiagnosticBuffer,
    cancel: &CancellationToken,
) {
    predicates::check(
        &lowered.module,
        declarations,
        signatures,
        catalog,
        diagnostics,
        cancel,
    );
    families::validate(lowered, declarations, catalog, diagnostics, cancel);

    AliasValidation {
        lowered,
        declarations,
        table: signatures.signature_facts(),
        catalog,
        cancel,
    }
    .signatures(signatures, diagnostics);
    for item in &lowered.module.headers.statics {
        if cancel.check().is_err() {
            return;
        }
        let Some(ty) = signatures.statics.get(&item.id) else {
            continue;
        };
        let span = item.ty.map_or_else(
            || lowered.module.item_site(Item::Static(item.id)).full,
            |ty| lowered.module.type_ref_span(ty),
        );
        let normalized = catalog.normalize_type(ty);
        if !ty.is_unresolved() && !normalized.is_concrete() {
            diagnostics.push(
                Diagnostic::error(DiagnosticKind::UnknownTypeAnnotation {
                    type_name: declarations.display_type(&normalized),
                })
                .with_span(span),
            );
        }
        interfaces::validate_type(
            &normalized,
            declarations,
            catalog,
            span,
            diagnostics,
            cancel,
        );
        validate(
            ApplicationContext {
                declarations: Some(declarations),
                catalog,
                receiver: None,
            },
            ty,
            &Default::default(),
            span,
            diagnostics,
            cancel,
        );
    }
    for function in signatures.functions() {
        if cancel.check().is_err() {
            return;
        }
        if matches!(function.implementation, FunctionImplementation::Native)
            && let Some(error) = native::check(&lowered.module, declarations, catalog, function)
        {
            diagnostics.push(error);
        }
        let span = lowered.module.item_site(Item::Function(function.id)).full;
        let Ok(Some(scope)) =
            BoundScope::prepare(catalog, &function.bounds, cancel, span, diagnostics)
        else {
            continue;
        };
        for parameter in &function.params {
            interfaces::validate_type(
                &parameter.ty,
                declarations,
                catalog,
                lowered.module.parameter_site(parameter.id).name_or_full(),
                diagnostics,
                cancel,
            );
            validate_in_scope(
                ApplicationContext {
                    declarations: Some(declarations),
                    catalog,
                    receiver: None,
                },
                &parameter.ty,
                &scope,
                lowered.module.parameter_site(parameter.id).name_or_full(),
                diagnostics,
                cancel,
            );
        }
        interfaces::validate_type(
            &function.return_type,
            declarations,
            catalog,
            lowered.module.item_site(Item::Function(function.id)).full,
            diagnostics,
            cancel,
        );
        validate_in_scope(
            ApplicationContext {
                declarations: Some(declarations),
                catalog,
                receiver: None,
            },
            &function.return_type,
            &scope,
            lowered.module.item_site(Item::Function(function.id)).full,
            diagnostics,
            cancel,
        );
    }
    for impl_block in &lowered.module.headers.impls {
        if cancel.check().is_err() {
            return;
        }
        let Some(trait_ref) = &impl_block.trait_ref else {
            continue;
        };
        let Some(instance) = signatures.signature_facts().constraint(trait_ref.ty) else {
            continue;
        };
        let Some(contract) = catalog.trait_(&instance.declaration) else {
            continue;
        };
        let Some(receiver) = impl_block
            .for_type
            .and_then(|ty| signatures.signature_facts().type_ref(ty))
            .map(|resolved| &resolved.ty)
        else {
            continue;
        };
        let available = constraints::implementation_bounds(
            &lowered.module,
            impl_block,
            declarations,
            signatures.signature_facts(),
        );
        validate(
            ApplicationContext {
                declarations: Some(declarations),
                catalog,
                receiver: Some(receiver),
            },
            &Ty::interface(instance.clone()),
            &available,
            lowered.module.type_ref_span(trait_ref.ty),
            diagnostics,
            cancel,
        );
        let span = lowered.module.item_site(Item::Impl(impl_block.id)).full;
        for method in &contract.methods {
            let Some(implementation) = impl_block
                .methods
                .iter()
                .find(|candidate| candidate.name == method.name)
            else {
                if method.default.is_some() {
                    continue;
                }
                diagnostics.push(
                    Diagnostic::error(DiagnosticKind::TraitMethodMismatch {
                        trait_name: contract.declaration.name.clone(),
                        method_name: method.name.clone(),
                        reason: "missing impl method".into(),
                    })
                    .with_span(span),
                );
                continue;
            };
            let Some(actual) = signatures
                .functions()
                .iter()
                .find(|function| function.id == implementation.function)
            else {
                continue;
            };
            methods::compare(
                method,
                actual,
                &MethodComparison {
                    trait_name: &contract.declaration.name,
                    method_name: &method.name,
                    trait_bounds: &contract.bounds,
                    impl_bounds: &available,
                    trait_generic_count: contract.generic_params.len(),
                    impl_generic_count: impl_block.generic_params.len(),
                    receiver,
                    trait_owner: &contract.id,
                    trait_arguments: &instance.arguments,
                    cancel,
                    catalog,
                    span,
                },
                diagnostics,
            );
        }
        for method in &impl_block.methods {
            if !contract
                .methods
                .iter()
                .any(|declared| declared.name == method.name)
            {
                diagnostics.push(
                    Diagnostic::error(DiagnosticKind::TraitMethodMismatch {
                        trait_name: contract.declaration.name.clone(),
                        method_name: method.name.clone(),
                        reason: "method is not declared by trait".into(),
                    })
                    .with_span(span),
                );
            }
        }
    }
    let identity = lowered.source.module_identity();
    for (id, bounds, fields, native_storage) in catalog
        .structures_in(identity)
        .map(|s| (&s.id, &s.bounds, &s.fields, false))
        .chain(catalog.native_types_in(identity).map(|s| {
            (
                &s.id,
                &s.bounds,
                &s.fields,
                !s.is_host && s.generic_params.is_empty(),
            )
        }))
    {
        for field in fields {
            if native_storage && !catalog.normalize_type(&field.ty).is_concrete() {
                diagnostics.push(
                    native::invalid(id.name().expect("native type"))
                        .with_span(field.declaration.diagnostic_span()),
                );
            }
            interfaces::validate_type(
                &field.ty,
                declarations,
                catalog,
                field.declaration.diagnostic_span(),
                diagnostics,
                cancel,
            );
            validate(
                ApplicationContext {
                    declarations: Some(declarations),
                    catalog,
                    receiver: None,
                },
                &field.ty,
                bounds,
                field.declaration.diagnostic_span(),
                diagnostics,
                cancel,
            );
        }
    }
    for enumeration in catalog.enumerations_in(identity) {
        for variant in &enumeration.variants {
            for payload in &variant.payload {
                interfaces::validate_type(
                    payload,
                    declarations,
                    catalog,
                    variant.declaration.diagnostic_span(),
                    diagnostics,
                    cancel,
                );
                validate(
                    ApplicationContext {
                        declarations: Some(declarations),
                        catalog,
                        receiver: None,
                    },
                    payload,
                    &enumeration.bounds,
                    variant.declaration.diagnostic_span(),
                    diagnostics,
                    cancel,
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::aggregates::AggregateCatalog;
    use kagari_base::cancellation::CancellationToken;
    use kagari_types::scalar::BuiltinType;

    #[test]
    fn deep_container_validation_uses_explicit_stack_and_honors_cancellation() {
        let mut ty = Ty::range(
            Box::new(Ty::builtin(BuiltinType::F32)),
            kagari_types::range::RangeKind::Exclusive,
        );
        for _ in 0..10_000 {
            ty = Ty::array(Box::new(ty));
        }
        let mut diagnostics = DiagnosticBuffer::new();
        let aggregates = AggregateCatalog::default();
        let cancel = CancellationToken::default();
        let catalog = aggregates.scope(&cancel).unwrap();
        let cancelled = CancellationToken::default();
        cancelled.cancel();
        validate(
            ApplicationContext {
                declarations: None,
                catalog: &catalog,
                receiver: None,
            },
            &ty,
            &GenericBounds::default(),
            Default::default(),
            &mut diagnostics,
            &cancelled,
        );
        let cancelled_count = diagnostics.len();
        validate(
            ApplicationContext {
                declarations: None,
                catalog: &catalog,
                receiver: None,
            },
            &ty,
            &GenericBounds::default(),
            Default::default(),
            &mut diagnostics,
            &cancel,
        );
        // Drop the synthetic deep input iteratively as well: this test exercises
        // validation, not the recursive representation's destructor.
        while let TyKind::Array(inner) = ty.into_kind() {
            ty = *inner;
        }
        assert_eq!(cancelled_count, 0);
        assert_eq!(diagnostics.len(), 1);
        assert!(matches!(&diagnostics[0].kind,
            DiagnosticKind::StandardConstraintNotSatisfied { type_name, .. } if type_name == "f32"
        ));
    }
}
