//! Signature/body phase orchestration. Signature checking resolves declaration types
//! and constraints; body checking starts from those facts, evaluates constant
//! prerequisites, then checks or restores selected functions into a new type table.

use crate::semantic::selection::BodySelection;
#[cfg(test)]
use crate::tests::cancellation::body_compute_checkpoint;
use crate::{
    AnalysisResult,
    aggregates::{AggregateCatalog, traits::MethodSignature},
    declarations::Declarations,
    resolver::resolved::{ResolvedName, ResolvedNames},
    semantic::{
        body::ModuleFacts,
        signatures::{
            BodySignatures, FunctionImplementation, TypedFunction, TypedFunctionBuffer,
            TypedParameter, TypedParameterBuffer,
        },
    },
    typeck::{
        BodyInputs, BodyTypeEnv, GenericBounds, ModuleSignatures, TopLevelTypeIndex, TypeIndexes,
        aliases, applications, associated, associated_consts, asynchronous,
        body::BodyChecker,
        check::{
            body_memo::{BodyMemo, project_diagnostics},
            callable_contracts::CallableContracts,
            constants::{ConstValidationInputs, validate_const_initializers},
            initializer_diagnostics::record_initializer_diagnostics,
            trait_surface::validate_trait_surface,
        },
        completion,
        const_budget::ConstBudget,
        const_eval, constraints,
        diagnostics::anchor_items,
        state::TypeCheckState,
        table::TypeTable,
        ty::{TypeContext, display_type, resolve_type, resolve_type_in},
    },
    types::{NamedGenericParam, NominalTyExt, TyExt, TypeSubstitution},
};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::definition::DefinitionId,
    span::Span,
};
use kagari_hir::{
    collections::{HashMap, HashSet},
    hir::{
        ids::{BodyOwner, HirOwner},
        item::{
            Item, Module,
            function::{Function, FunctionImplementation as HirImplementation, FunctionKind},
            storage::ConstOwner,
        },
        writeability::Writeability,
    },
    lower::LoweredModule,
};
use kagari_source::diagnostic::{Diagnostic, DiagnosticKind, Severity, TypePosition};
use kagari_types::{
    scalar::BuiltinType,
    ty::{NominalTy, Ty, TyKind},
};
use smallvec::SmallVec;
use std::{ptr, sync::Arc};

mod body_memo;
pub(crate) mod callable_contracts;
mod constants;
mod initializer_diagnostics;
mod statics;
mod trait_surface;

/// Resolves declaration types, generic bounds and associated members into reusable signature facts.
///
/// Returns cancellation instead of exposing a partially filled signature table.
pub(crate) fn check_signatures(
    lowered: &LoweredModule,
    declarations: &Declarations,
    contracts: Option<&CallableContracts>,
    cancel: &CancellationToken,
) -> Result<AnalysisResult<ModuleSignatures>, Cancelled> {
    cancel.check()?;
    // Declaration collection already diagnosed an unrepresentable source owner.
    // Keep recovery facts empty instead of inventing IDs for its signatures.
    if !lowered.source.module_identity().within_path_limit() {
        cancel.check()?;
        return Ok(AnalysisResult {
            facts: ModuleSignatures {
                statics: Default::default(),
                type_bounds: Default::default(),
                functions: Default::default(),
                signature_facts: Default::default(),
                diagnostics: Default::default(),
            },
            diagnostics: Default::default(),
        });
    }
    let mut diagnostics = SmallVec::<[Diagnostic; 4]>::new();
    let mut functions: TypedFunctionBuffer = SmallVec::new();
    let mut type_table = TypeCheckState::default();
    aliases::check_definitions(
        lowered,
        declarations,
        &mut type_table,
        &mut diagnostics,
        cancel,
    );
    constraints::resolve_constraints(
        lowered,
        declarations,
        &mut type_table,
        &mut diagnostics,
        cancel,
    );
    associated::prepare(
        lowered,
        declarations,
        &mut type_table,
        &mut diagnostics,
        cancel,
    );
    associated_consts::prepare(
        lowered,
        declarations,
        &mut type_table,
        &mut diagnostics,
        cancel,
    );

    let mut type_bounds = HashMap::default();
    for (target, params, predicates) in lowered
        .module
        .headers
        .structs
        .iter()
        .map(|s| (ResolvedName::Struct(s.id), &s.generic_params, &s.bounds))
        .chain(
            lowered
                .module
                .headers
                .enums
                .iter()
                .map(|e| (ResolvedName::Enum(e.id), &e.generic_params, &e.bounds)),
        )
        .chain(lowered.module.headers.native_types.iter().map(|item| {
            (
                ResolvedName::NativeType(item.id),
                &item.generic_params,
                &item.bounds,
            )
        }))
        .chain(lowered.module.headers.traits.iter().map(|item| {
            (
                ResolvedName::Trait(item.id),
                &item.generic_params,
                &item.bounds,
            )
        }))
    {
        cancel.check()?;
        let id = declarations
            .definition(target)
            .expect("type declaration")
            .clone();
        type_bounds.insert(
            id,
            constraints::owner_bounds(
                &lowered.module,
                params,
                predicates,
                declarations,
                type_table.signature_facts(),
            ),
        );
    }

    for (name, generic_params, fields) in lowered
        .module
        .headers
        .structs
        .iter()
        .map(|item| (&item.name, &item.generic_params, &item.fields))
        .chain(
            lowered
                .module
                .headers
                .native_types
                .iter()
                .map(|item| (&item.name, &item.generic_params, &item.fields)),
        )
    {
        let mut field_names = HashSet::default();
        for field in fields {
            cancel.check()?;
            if !field_names.insert(&field.name) {
                diagnostics.push(
                    Diagnostic::error(DiagnosticKind::DuplicateField {
                        struct_name: name.clone(),
                        name: field.name.clone(),
                    })
                    .with_span(lowered.module.field_site(field.id).name_or_full()),
                );
            }
            let ty = resolve_type_in(
                &lowered.module,
                field.ty,
                TypeContext {
                    declarations,
                    generics: generic_params,
                    self_type: None,
                    implementation: None,
                },
                &mut type_table,
                cancel,
            );
            if ty.is_unresolved() {
                diagnostics.push(
                    Diagnostic::error(DiagnosticKind::UnknownTypeAnnotation {
                        type_name: display_type(&lowered.module, field.ty),
                    })
                    .with_span(lowered.module.type_ref_span(field.ty)),
                );
            }
            type_table.insert_field_type(field.id, ty);
        }
    }

    for enumeration in &lowered.module.headers.enums {
        for variant in &enumeration.variants {
            if let Some(labels) = variant.shape.labels() {
                let mut seen = HashSet::default();
                for label in labels {
                    if !seen.insert(label) {
                        diagnostics.push(
                            Diagnostic::error(DiagnosticKind::DuplicateField {
                                struct_name: format!("{}::{}", enumeration.name, variant.name),
                                name: label.clone(),
                            })
                            .with_span(lowered.module.variant_site(variant.id).full),
                        );
                    }
                }
            }
            for payload in &variant.payload {
                cancel.check()?;
                let ty = resolve_type_in(
                    &lowered.module,
                    *payload,
                    TypeContext {
                        declarations,
                        generics: &enumeration.generic_params,
                        self_type: None,
                        implementation: None,
                    },
                    &mut type_table,
                    cancel,
                );
                if ty.is_unresolved() {
                    diagnostics.push(
                        Diagnostic::error(DiagnosticKind::UnknownTypeAnnotation {
                            type_name: display_type(&lowered.module, *payload),
                        })
                        .with_span(lowered.module.type_ref_span(*payload)),
                    );
                }
            }
        }
    }

    for implementation in &lowered.module.headers.impls {
        if let Some(ty) = implementation.for_type {
            let resolved = resolve_type_in(
                &lowered.module,
                ty,
                TypeContext {
                    declarations,
                    generics: &implementation.generic_params,
                    self_type: None,
                    implementation: None,
                },
                &mut type_table,
                cancel,
            );
            if resolved.is_unresolved()
                && implementation.trait_ref.is_none()
                && cancel.check().is_ok()
            {
                diagnostics.push(
                    Diagnostic::error(DiagnosticKind::UnknownTypeAnnotation {
                        type_name: display_type(&lowered.module, ty),
                    })
                    .with_span(lowered.module.type_ref_span(ty)),
                );
            }
        }
    }

    for function in &lowered.module.headers.functions {
        cancel.check()?;
        let implementation = match function.implementation {
            HirImplementation::Native => FunctionImplementation::Native,
            HirImplementation::Script => FunctionImplementation::Script,
            HirImplementation::Required => FunctionImplementation::Required,
        };
        let mut params: TypedParameterBuffer = SmallVec::new();
        let context = function_type_context(&lowered.module, function, declarations);
        let bounds = constraints::function_bounds(
            &lowered.module,
            function,
            context,
            type_table.signature_facts(),
        );
        let function_name = if function.name.is_empty() {
            "<missing>".to_string()
        } else {
            function.name.clone()
        };

        let contract = contracts.and_then(|contracts| contracts.get(function, declarations));
        for (ordinal, param) in function.params.iter().enumerate() {
            let param_name = if param.name.is_empty() {
                "<missing>".to_string()
            } else {
                param.name.clone()
            };
            let param_ty_name = display_type(&lowered.module, param.ty);

            // An implicit impl receiver reuses the impl header's type reference.
            // Its generics belong to the impl, even if this method shadows a name.
            let param_type = if function.kind == FunctionKind::ImplMethod && param.name == "self" {
                type_table
                    .type_ref(param.ty)
                    .map(|resolved| resolved.ty.clone())
                    .unwrap_or(Ty::error())
            } else if let Some(fact) = callable_contracts::replay(
                &lowered.module,
                param.ty,
                contract.and_then(|contract| contract.parameter(ordinal)),
                &mut type_table,
            ) {
                fact.ty.clone()
            } else {
                resolve_type_in(&lowered.module, param.ty, context, &mut type_table, cancel)
            };
            if param_type.is_unresolved() {
                diagnostics.push(
                    Diagnostic::error(DiagnosticKind::UnknownType {
                        type_name: param_ty_name,
                        function_name: function_name.clone(),
                        position: TypePosition::Parameter,
                    })
                    .with_span(lowered.module.type_ref_span(param.ty)),
                );
            }

            params.push(TypedParameter {
                id: param.id,
                writeability: Writeability::Val,
                name: param_name,
                ty: param_type,
            });
        }

        let return_type = match &function.return_type {
            Some(ty_ref) => {
                let ty = if let Some(fact) = callable_contracts::replay(
                    &lowered.module,
                    *ty_ref,
                    contract.and_then(|contract| contract.result()),
                    &mut type_table,
                ) {
                    fact.ty.clone()
                } else {
                    resolve_type_in(&lowered.module, *ty_ref, context, &mut type_table, cancel)
                };
                if ty.is_unresolved() {
                    diagnostics.push(
                        Diagnostic::error(DiagnosticKind::UnknownType {
                            type_name: display_type(&lowered.module, *ty_ref),
                            function_name: function_name.clone(),
                            position: TypePosition::Return,
                        })
                        .with_span(lowered.module.type_ref_span(*ty_ref)),
                    );
                }
                ty
            }
            None => Ty::builtin(BuiltinType::Unit),
        };

        let return_type = if function.is_async {
            if function.kind == FunctionKind::TraitMethod {
                diagnostics.push(
                    Diagnostic::error(DiagnosticKind::UnsupportedSyntax {
                        feature: "async trait methods",
                    })
                    .with_span(lowered.module.item_site(Item::Function(function.id)).full),
                );
            }
            asynchronous::future_type(declarations, return_type, cancel).unwrap_or_else(|| {
                diagnostics.push(
                    Diagnostic::error(DiagnosticKind::UnsupportedSyntax {
                        feature: "async requires core::future::Future",
                    })
                    .with_span(lowered.module.item_site(Item::Function(function.id)).full),
                );
                Ty::error()
            })
        } else {
            return_type
        };
        let typed_function = TypedFunction {
            implementation,
            bounds,
            generic_params: function
                .generic_params
                .iter()
                .filter_map(|parameter| declarations.generic_type(*parameter))
                .collect(),
            id: function.id,
            name: function_name,
            params,
            return_type,
        };
        functions.push(typed_function);
    }

    let statics = statics::signatures(
        lowered,
        declarations,
        &mut type_table,
        &mut diagnostics,
        cancel,
    );
    validate_trait_surface(lowered, declarations, &mut type_table, &mut diagnostics);
    for item in &lowered.module.headers.consts {
        cancel.check()?;
        if item.owner.is_none()
            && let Some(reference) = item.ty
        {
            let ty = resolve_type(
                &lowered.module,
                reference,
                declarations,
                &mut type_table,
                cancel,
            );
            type_table
                .signature_mut()
                .insert_declared_const_type(item.id, ty);
        }
    }
    type_table.signature_mut().register_functions(
        lowered
            .module
            .headers
            .functions
            .iter()
            .map(|function| function.id),
        declarations,
        cancel,
    )?;
    let anchored = anchor_items(lowered, &mut diagnostics, cancel)?;
    cancel.check()?;
    Ok(AnalysisResult {
        facts: ModuleSignatures {
            type_bounds,
            statics,
            functions,
            signature_facts: type_table.into_facts().into_signature_facts(),
            diagnostics: anchored,
        },
        diagnostics,
    })
}

/// Normalizes declared callable/static types once for the fixed body environment.
/// Raw signature facts remain available for source queries and incremental rebasing.
pub(crate) fn prepare_body_signatures(
    signatures: &ModuleSignatures,
    _declarations: &Declarations,
    aggregates: &AggregateCatalog,
    cancel: &CancellationToken,
) -> Result<Arc<BodySignatures>, Cancelled> {
    cancel.check()?;
    let mut functions = signatures.functions.clone();
    for function in &mut functions {
        cancel.check()?;
        for param in &mut function.params {
            cancel.check()?;
            param.ty = aggregates.normalize_type(&param.ty);
        }
        function.return_type = aggregates.normalize_type(&function.return_type);
    }
    let statics = signatures
        .statics
        .iter()
        .map(|(id, ty)| {
            cancel.check()?;
            Ok((*id, aggregates.normalize_type(ty)))
        })
        .collect::<Result<_, Cancelled>>()?;
    cancel.check()?;
    Ok(Arc::new(BodySignatures::new(functions, statics)))
}

/// Checks constant prerequisites and selected function bodies using completed signature inputs.
///
/// Copies signature facts into the output table and records diagnostics and types
/// for the requested bodies. Caller-owned
/// cancellation and policy limits apply throughout; publication occurs above this layer.
/// Cancellation is an explicit error on every exit, including constant-only analysis;
/// temporary recovery placeholders in a stopped checker never become returned facts.
pub(crate) fn check_bodies_controlled(
    lowered: &LoweredModule,
    names: &ResolvedNames,
    declarations: &Declarations,
    inputs: BodyInputs<'_>,
    cancel: &CancellationToken,
) -> Result<AnalysisResult<ModuleFacts>, Cancelled> {
    cancel.check()?;
    if !lowered.source.module_identity().within_path_limit() {
        cancel.check()?;
        return Ok(AnalysisResult {
            facts: ModuleFacts {
                signatures: Arc::default(),
                consts: Default::default(),
                const_values: Default::default(),
                type_table: Default::default(),
            },
            diagnostics: Default::default(),
        });
    }
    let BodyInputs {
        const_limits,
        selection,
        signatures,
        body_signatures,
        imported_functions,
        imported_statics,
        imported_constants,
        constants,
        aggregates,
        body_reuse,
    } = inputs;
    let mut diagnostics = if matches!(selection, BodySelection::All) {
        signatures.diagnostics.clone()
    } else {
        Default::default()
    };
    let mut top_level_index = TopLevelTypeIndex {
        imported_statics: imported_statics.clone(),
        imported_constants: imported_constants.clone(),
        ..Default::default()
    };
    let mut type_table = TypeCheckState::from_facts(TypeTable::from_signatures(
        signatures.facts.signature_facts.clone(),
    ));
    {
        let mut const_diagnostics_start = diagnostics.len();
        let const_values = if let Some(constants) = constants {
            top_level_index.consts = constants.types.clone();
            type_table = TypeCheckState::from_facts(constants.table.clone());
            diagnostics.extend(constants.diagnostics.iter().cloned());
            const_diagnostics_start = diagnostics.len();
            constants.values.clone()
        } else {
            // Explicit constant declarations are visible throughout the module,
            // independently of initializer evaluation order.
            for const_item in &lowered.module.headers.consts {
                cancel.check()?;
                let Some(ty_ref) = const_item.ty else {
                    continue;
                };
                let ty = signatures
                    .facts()
                    .signature_facts()
                    .declared_const_type(const_item.id)
                    .expect("explicit constant annotation was checked in the signature stage")
                    .clone();
                if ty.is_unresolved() {
                    diagnostics.push(
                        Diagnostic::error(DiagnosticKind::UnknownConstType {
                            const_name: const_item.name.clone(),
                            type_name: display_type(&lowered.module, ty_ref),
                        })
                        .with_span(lowered.module.item_site(Item::Const(const_item.id)).full),
                    );
                }
                applications::validate(
                    applications::ApplicationContext {
                        declarations: Some(declarations),
                        catalog: aggregates,
                        receiver: None,
                    },
                    &ty,
                    &HashMap::default(),
                    lowered.module.type_ref_span(ty_ref),
                    &mut diagnostics,
                    cancel,
                );
                top_level_index.consts.insert(const_item.id, ty);
            }
            for const_item in &lowered.module.headers.consts {
                cancel.check()?;
                let initializer = lowered.module.const_initializer(const_item.id);
                let ty = if let Some(ty) = top_level_index.consts.get(&const_item.id) {
                    ty.clone()
                } else {
                    let mut env = BodyTypeEnv::default();
                    let mut checker = BodyChecker::new(
                        lowered,
                        names,
                        TypeIndexes {
                            aggregates,
                            imported_functions,
                            declarations,
                            cancel,
                            signatures: body_signatures,
                            top_level_index: &top_level_index,
                            const_values: None,
                        },
                        &mut diagnostics,
                        &mut type_table,
                        "<const>",
                        Ty::builtin(BuiltinType::Unit),
                    );
                    let ty = checker.infer_expr_type(initializer, &mut env);
                    checker.finish()?;
                    ty
                };
                if const_item.ty.is_some() {
                    let mut env = BodyTypeEnv::default();
                    if let Some(ConstOwner::Impl(id)) = const_item.owner {
                        let header = &lowered.module.headers.impls[id.index()];
                        if header.trait_ref.is_none() {
                            env.self_type = header
                                .for_type
                                .and_then(|ty| type_table.type_ref(ty))
                                .map(|ty| ty.ty.clone());
                            env.generics = header.generic_params.clone();
                            env.generic_bounds = constraints::implementation_bounds(
                                &lowered.module,
                                header,
                                declarations,
                                type_table.signature_facts(),
                            );
                        }
                    }
                    let mut checker = BodyChecker::new(
                        lowered,
                        names,
                        TypeIndexes {
                            aggregates,
                            imported_functions,
                            declarations,
                            cancel,
                            signatures: body_signatures,
                            top_level_index: &top_level_index,
                            const_values: None,
                        },
                        &mut diagnostics,
                        &mut type_table,
                        "<const>",
                        Ty::builtin(BuiltinType::Unit),
                    );
                    let _ = checker.infer_expr_type_expected(initializer, &mut env, Some(&ty));
                    checker.finish()?;
                }
                top_level_index.consts.insert(const_item.id, ty.clone());
            }

            let mut const_budget = ConstBudget::new(const_limits);
            validate_const_initializers(
                ConstValidationInputs {
                    declarations,
                    lowered,
                    names,
                    top_level_index: &top_level_index,
                    type_table: &type_table,
                    cancel,
                },
                &mut diagnostics,
                &mut const_budget,
            );

            const_eval::evaluate_constants(
                lowered,
                declarations,
                names,
                &type_table,
                cancel,
                &mut diagnostics,
                &mut const_budget,
            )
        };
        aliases::AliasValidation {
            lowered,
            declarations,
            table: &*type_table,
            catalog: aggregates,
            cancel,
        }
        .storage_uses(
            lowered
                .module
                .headers
                .consts
                .iter()
                .filter_map(|item| item.ty),
            |reference| matches!(reference.owner(), HirOwner::Body(BodyOwner::Const(_))),
            &mut diagnostics,
        );
        record_initializer_diagnostics(
            &lowered.module,
            &mut type_table,
            &mut diagnostics[const_diagnostics_start..],
            lowered
                .module
                .headers
                .consts
                .iter()
                .map(|item| BodyOwner::Const(item.id)),
            cancel,
        )?;
        if constants.is_none() {
            let valid = !diagnostics
                .iter()
                .any(|item| item.severity == Severity::Error);
            for item in &lowered.module.headers.consts {
                cancel.check()?;
                type_table.set_body_validity(
                    lowered.module.nodes.arena(),
                    BodyOwner::Const(item.id),
                    valid && const_values.contains_key(&item.id),
                );
            }
        }
        if matches!(selection, BodySelection::Constants) {
            cancel.check()?;
            return Ok(AnalysisResult {
                facts: ModuleFacts {
                    signatures: body_signatures.clone(),
                    consts: top_level_index.consts,

                    const_values,
                    type_table: type_table.into_facts(),
                },
                diagnostics,
            });
        }

        let mut valid_static_initializers = statics::initializers(
            lowered,
            names,
            TypeIndexes {
                aggregates,
                imported_functions,
                declarations,
                cancel,
                signatures: body_signatures,
                top_level_index: &top_level_index,
                const_values: Some(&const_values),
            },
            &mut type_table,
            &mut diagnostics,
        )?;

        let static_alias_diagnostics_start = diagnostics.len();
        aliases::AliasValidation {
            lowered,
            declarations,
            table: &*type_table,
            catalog: aggregates,
            cancel,
        }
        .storage_uses(
            lowered
                .module
                .headers
                .statics
                .iter()
                .filter_map(|item| item.ty),
            |reference| matches!(reference.owner(), HirOwner::Body(BodyOwner::Static(_))),
            &mut diagnostics,
        );
        record_initializer_diagnostics(
            &lowered.module,
            &mut type_table,
            &mut diagnostics[static_alias_diagnostics_start..],
            lowered
                .module
                .headers
                .statics
                .iter()
                .map(|item| BodyOwner::Static(item.id)),
            cancel,
        )?;
        let shared_valid = !diagnostics
            .iter()
            .any(|diagnostic| diagnostic.severity == Severity::Error);
        let mut memo = BodyMemo::new(body_reuse);
        let arena = lowered.module.nodes.arena();
        for function in &lowered.module.headers.functions {
            cancel.check()?;
            let Some(body) = lowered.module.function_body(function.id) else {
                continue;
            };
            if matches!(function.kind, FunctionKind::TraitMethod)
                && !lowered
                    .module
                    .headers
                    .traits
                    .iter()
                    .flat_map(|item| &item.methods)
                    .any(|method| method.function == function.id && method.has_default)
            {
                continue;
            }
            if !selection.includes(function.id)
                && lowered
                    .module
                    .static_initializer_for_function(function.id)
                    .is_none()
            {
                continue;
            }
            let owner = BodyOwner::Function(function.id);
            let key = memo.key(lowered, declarations, function.id, cancel)?;
            if let Some(cached) = key.and_then(|key| memo.get(key, lowered, owner))
                && type_table.bind_body(arena, owner, &cached.facts, cancel)?
            {
                project_diagnostics(&cached, lowered, owner, &mut diagnostics, cancel)?;
                if !shared_valid && cached.facts.is_valid() {
                    type_table.set_body_validity(arena, owner, false);
                }
                cancel.check()?;
                #[cfg(test)]
                memo.count_hit();
                continue;
            }
            #[cfg(test)]
            body_compute_checkpoint();
            cancel.check()?;
            let diagnostic_start = diagnostics.len();
            let mut env = BodyTypeEnv::default();
            if let Some(typed_function) = body_signatures.function(function.id) {
                let before = key.map(|_| type_table.shared_signatures());
                env.generics = function.generic_params.clone();
                let context = function_type_context(&lowered.module, function, declarations);
                env.self_type = if let Some(owner) = context.self_type {
                    declarations
                        .definition(ResolvedName::Trait(owner))
                        .cloned()
                        .map(Ty::self_type)
                } else {
                    context
                        .implementation
                        .and_then(|owner| {
                            lowered
                                .module
                                .headers
                                .impls
                                .iter()
                                .find(|item| item.id == owner)
                        })
                        .and_then(|item| item.for_type)
                        .and_then(|ty| type_table.type_ref(ty))
                        .map(|ty| ty.ty.clone())
                };
                env.generic_bounds = aggregates
                    .expanded_bounds(&typed_function.bounds, cancel)
                    .unwrap_or_else(|_| typed_function.bounds.clone());
                if let Some(contract) = lowered
                    .module
                    .headers
                    .traits
                    .iter()
                    .find(|item| {
                        item.methods
                            .iter()
                            .any(|method| method.function == function.id)
                    })
                    .and_then(|item| declarations.definition(ResolvedName::Trait(item.id)))
                    .and_then(|id| aggregates.trait_(id))
                {
                    let receiver = Ty::self_type(contract.id.clone());
                    let applied = NominalTy {
                        declaration: contract.id.clone(),
                        arguments: contract
                            .generic_params
                            .iter()
                            .map(|param| param.as_type())
                            .collect(),
                        associated_types: Default::default(),
                    };
                    if let Ok(parents) = aggregates.trait_closure(&applied, &receiver, cancel) {
                        env.generic_bounds
                            .entry(receiver)
                            .or_default()
                            .extend(parents);
                    }
                }
                for param in &typed_function.params {
                    env.params.insert(param.id, param.ty.clone());
                }
                let body_output = if function.is_async {
                    asynchronous::future_output(declarations, &typed_function.return_type)
                        .cloned()
                        .unwrap_or(Ty::error())
                } else {
                    typed_function.return_type.clone()
                };
                let mut checker = BodyChecker::new(
                    lowered,
                    names,
                    TypeIndexes {
                        aggregates,
                        imported_functions,
                        declarations,
                        cancel,
                        signatures: body_signatures,
                        top_level_index: &top_level_index,
                        const_values: Some(&const_values),
                    },
                    &mut diagnostics,
                    &mut type_table,
                    &typed_function.name,
                    body_output.clone(),
                );
                checker.set_async(function.is_async);
                let body_ty = checker.solve_body(body, &mut env, Some(&body_output));
                checker.finish()?;
                let body_span = lowered.module.block_span(body);
                aliases::AliasValidation {
                    lowered,
                    declarations,
                    table: &*type_table,
                    catalog: aggregates,
                    cancel,
                }
                .uses(
                    |reference| {
                        let span = lowered.module.type_ref_span(reference);
                        body_span.start <= span.start
                            && span.end <= body_span.end
                            && reference.owner() == body.owner()
                    },
                    &env.generic_bounds,
                    &mut diagnostics,
                );
                let Ok(completes) = completion::block_can_complete(
                    &lowered.module,
                    names,
                    &type_table,
                    body,
                    cancel,
                ) else {
                    break;
                };
                if completes && body_ty.conflicts_with(&body_output) {
                    diagnostics.push(
                        Diagnostic::error(DiagnosticKind::ReturnTypeMismatch {
                            function_name: typed_function.name.clone(),
                            expected: declarations.display_type(&body_output),
                            found: declarations.display_type(&body_ty),
                        })
                        .with_span(lowered.module.item_site(Item::Function(function.id)).full),
                    );
                }
                if let Some(owner) = lowered.module.static_initializer_for_function(function.id)
                    && diagnostics[diagnostic_start..]
                        .iter()
                        .any(|diagnostic| diagnostic.severity == Severity::Error)
                {
                    valid_static_initializers.remove(&owner);
                }
                type_table.record_body_diagnostics(
                    &lowered.module,
                    owner,
                    &mut diagnostics[diagnostic_start..],
                    cancel,
                )?;
                let body_diagnostics = &diagnostics[diagnostic_start..];
                let local_valid = !body_diagnostics
                    .iter()
                    .any(|diagnostic| diagnostic.severity == Severity::Error);
                type_table.set_body_validity(arena, owner, local_valid);
                if let Some((key, before)) = key.zip(before)
                    && ptr::eq(before.as_ref(), type_table.signature_facts())
                {
                    memo.record(key, lowered, owner, &type_table, body_diagnostics);
                }
                if !shared_valid && local_valid {
                    type_table.set_body_validity(arena, owner, false);
                }
            }
        }

        for id in valid_static_initializers {
            cancel.check()?;
            type_table.set_body_validity(lowered.module.nodes.arena(), BodyOwner::Static(id), true);
        }
        memo.publish(cancel)?;
        cancel.check()?;
        Ok(AnalysisResult {
            facts: ModuleFacts {
                signatures: body_signatures.clone(),
                consts: top_level_index.consts,

                const_values,
                type_table: type_table.into_facts(),
            },
            diagnostics,
        })
    }
}

pub(super) fn function_type_context<'a>(
    module: &'a Module,
    function: &'a Function,
    declarations: &'a Declarations,
) -> TypeContext<'a> {
    TypeContext {
        declarations,
        generics: &function.generic_params,
        implementation: module
            .headers
            .impls
            .iter()
            .find(|item| {
                item.methods
                    .iter()
                    .any(|method| method.function == function.id)
            })
            .map(|item| item.id),
        self_type: module
            .headers
            .traits
            .iter()
            .find(|item| {
                item.methods
                    .iter()
                    .any(|method| method.function == function.id)
            })
            .map(|item| item.id),
    }
}

pub(crate) fn possibly_overlapping_impls(left: &Ty, right: &Ty) -> bool {
    if left == right {
        return true;
    }
    if left.is_concrete() && right.is_concrete() {
        return false;
    }
    match (left.kind(), right.kind()) {
        (TyKind::Struct(left), TyKind::Struct(right))
        | (TyKind::Enum(left), TyKind::Enum(right)) => left.declaration == right.declaration,

        (TyKind::Tuple(left), TyKind::Tuple(right)) => left.len() == right.len(),
        (TyKind::Function { params: left, .. }, TyKind::Function { params: right, .. }) => {
            left.len() == right.len()
        }
        (TyKind::Range(_, left), TyKind::Range(_, right)) => left == right,

        (TyKind::Array(_), TyKind::Array(_)) => true,
        _ => false,
    }
}

/// Shared read-only signature contract for comparing source and catalog methods.
pub(super) trait MethodSignatureView {
    fn generic_params(&self) -> &[NamedGenericParam];

    fn bounds(&self) -> &super::GenericBounds;

    fn params_len(&self) -> usize;

    fn param(&self, index: usize) -> (&str, Writeability, &Ty);

    fn return_type(&self) -> &Ty;
}

impl MethodSignatureView for TypedFunction {
    fn generic_params(&self) -> &[NamedGenericParam] {
        &self.generic_params
    }

    fn bounds(&self) -> &super::GenericBounds {
        &self.bounds
    }

    fn params_len(&self) -> usize {
        self.params.len()
    }

    fn param(&self, index: usize) -> (&str, Writeability, &Ty) {
        let param = &self.params[index];
        (&param.name, param.writeability, &param.ty)
    }

    fn return_type(&self) -> &Ty {
        &self.return_type
    }
}

impl MethodSignatureView for MethodSignature {
    fn generic_params(&self) -> &[NamedGenericParam] {
        &self.generic_params
    }

    fn bounds(&self) -> &super::GenericBounds {
        &self.bounds
    }

    fn params_len(&self) -> usize {
        self.params.len()
    }

    fn param(&self, index: usize) -> (&str, Writeability, &Ty) {
        let param = &self.params[index];
        (&param.name, param.writeability, &param.ty)
    }

    fn return_type(&self) -> &Ty {
        &self.return_type
    }
}

/// Receiver, owner substitution and diagnostic site used to compare one implementation method.
pub(super) struct MethodComparison<'a> {
    pub trait_name: &'a str,
    pub method_name: &'a str,
    pub trait_bounds: &'a GenericBounds,
    pub impl_bounds: &'a GenericBounds,
    pub trait_generic_count: usize,
    pub impl_generic_count: usize,
    pub receiver: &'a Ty,
    pub trait_owner: &'a DefinitionId,
    pub trait_arguments: &'a [Ty],
    pub catalog: &'a AggregateCatalog,
    pub span: Span,
}

pub(super) fn compare_method_contract(
    expected: &impl MethodSignatureView,
    actual: &TypedFunction,
    comparison: &MethodComparison<'_>,
    diagnostics: &mut SmallVec<[Diagnostic; 4]>,
) {
    let mismatch = |reason: String| {
        Diagnostic::error(DiagnosticKind::TraitMethodMismatch {
            trait_name: comparison.trait_name.to_string(),
            method_name: comparison.method_name.to_string(),
            reason,
        })
        .with_span(comparison.span)
    };
    if expected.params_len() != actual.params.len() {
        diagnostics.push(mismatch("parameter count differs".into()));
        return;
    }
    let expected_method_params = expected
        .generic_params()
        .iter()
        .skip(comparison.trait_generic_count)
        .collect::<Vec<_>>();
    let actual_method_params = actual
        .generic_params
        .iter()
        .skip(comparison.impl_generic_count)
        .collect::<Vec<_>>();
    if expected_method_params.len() != actual_method_params.len() {
        diagnostics.push(mismatch("generic parameter count differs".into()));
        return;
    }
    let mut substitution: TypeSubstitution = expected
        .generic_params()
        .iter()
        .take(comparison.trait_generic_count)
        .cloned()
        .zip(comparison.trait_arguments.iter().cloned())
        .chain(
            expected_method_params
                .into_iter()
                .zip(actual_method_params)
                .map(|(expected, actual)| (expected.clone(), actual.as_type())),
        )
        .collect();
    substitution.insert_receiver(comparison.trait_owner.clone(), comparison.receiver.clone());
    let normalize = |ty: Ty| comparison.catalog.normalize_type(&ty);
    let display = |ty: &Ty| {
        ty.display_with(&|binder| {
            actual
                .generic_params
                .iter()
                .chain(expected.generic_params())
                .find_map(|param| (&param.identity == binder).then_some(param.name.as_str()))
        })
    };
    // Method contracts exclude the enclosing trait/impl's applicability bounds.
    // Substitute both halves of each remaining predicate, including constraints
    // on Self or on an applied type rather than just method-owned binders.
    let method_bounds =
        |bounds: &GenericBounds, inherited: &GenericBounds, subst: &TypeSubstitution| {
            let mut predicates = HashSet::default();
            for (subject, constraints) in bounds {
                for constraint in constraints {
                    if !inherited
                        .get(subject)
                        .is_some_and(|outer| outer.contains(constraint))
                    {
                        predicates.insert((
                            normalize(subject.substitute(subst)),
                            normalize(Ty::interface(constraint.substitute(subst))),
                        ));
                    }
                }
            }
            predicates
        };
    if method_bounds(expected.bounds(), comparison.trait_bounds, &substitution)
        != method_bounds(
            &actual.bounds,
            comparison.impl_bounds,
            &TypeSubstitution::default(),
        )
    {
        diagnostics.push(mismatch("generic bound differs".into()));
        return;
    }
    for (index, actual_param) in actual.params.iter().enumerate() {
        let (name, writeability, ty) = expected.param(index);
        if index == 0 && (name == "self") != (actual_param.name == "self") {
            diagnostics.push(mismatch("receiver parameter differs".into()));
        }
        if writeability != actual_param.writeability {
            diagnostics.push(mismatch(format!("parameter `{name}` mutability differs")));
        }
        let expected_ty = normalize(
            ty.with_self(comparison.trait_owner, comparison.receiver)
                .substitute(&substitution),
        );
        if expected_ty != normalize(actual_param.ty.clone()) {
            diagnostics.push(mismatch(format!(
                "parameter `{name}` expected `{}`, found `{}`",
                display(&expected_ty),
                display(&actual_param.ty)
            )));
        }
    }

    let expected_return = normalize(
        expected
            .return_type()
            .with_self(comparison.trait_owner, comparison.receiver)
            .substitute(&substitution),
    );
    if expected_return != normalize(actual.return_type.clone()) {
        diagnostics.push(mismatch(format!(
            "return type expected `{}`, found `{}`",
            display(&expected_return),
            display(&actual.return_type)
        )));
    }
}
