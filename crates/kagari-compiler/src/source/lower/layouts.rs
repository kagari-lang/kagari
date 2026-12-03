//! Reachable concrete layouts and declaration-scoped aggregate templates share the function instantiation budget.
use crate::source::lower::{MirLoweringError, instances::InstancePlanner};
use kagari_contract::{
    callable::witness::OperationWitness,
    layout::{EnumLayout, EnumVariantLayout, StructFieldLayout, StructLayout},
};
use kagari_hir::{
    compile_input::program::CheckedModule,
    types::{NominalType, TypeId, TypeSubstitution, semantic::raise_type},
};
use kagari_mir::function::MirFunction;
use kagari_source::diagnostic::{Diagnostic, DiagnosticKind};
use kagari_types::{declaration::verify::types_in_scope, ty::GenericParam};
use std::{
    collections::{HashSet, VecDeque},
    mem, slice,
};

#[derive(Default)]
pub(super) struct Layouts {
    pub structures: Vec<StructLayout>,
    pub enumerations: Vec<EnumLayout>,
    seen: HashSet<TypeId>,
    scope: Vec<GenericParam>,
    seeded: bool,
    functions: usize,
    bridges: usize,
    native_targets: usize,
    interface_instances: usize,
}

impl Layouts {
    pub fn collect(
        &mut self,
        module: &CheckedModule<'_>,
        planner: &mut InstancePlanner<'_>,
        functions: &[MirFunction],
        bridges: &[MirFunction],
    ) -> Result<(), MirLoweringError> {
        let mut pending = VecDeque::new();
        let definitions = planner.definitions();
        if !self.seeded {
            // Catalog keys are context-local IDs. Seed the layout queue in exact
            // definition order so snapshot history cannot change executable slots.
            let mut structures: Vec<_> = module
                .environment()
                .aggregates()
                .structures()
                .filter(|s| s.generic_params.is_empty())
                .collect();
            structures.sort_by(|left, right| {
                definitions
                    .compare(left.id, right.id)
                    .expect("checked structure identities")
            });
            for structure in structures {
                pending.push_back((
                    TypeId::Struct(NominalType {
                        associated_types: Default::default(),
                        declaration: structure.id,
                        arguments: Vec::new(),
                    }),
                    structure
                        .declaration
                        .source_location()
                        .map(|location| location.range)
                        .unwrap_or_default(),
                ));
            }
            let mut enumerations: Vec<_> = module
                .environment()
                .aggregates()
                .enumerations()
                .filter(|item| {
                    item.generic_params.is_empty()
                        || definitions
                            .resolve(item.id)
                            .is_ok_and(|view| view.module() == module.source().module_identity())
                })
                .collect();
            enumerations.sort_by(|left, right| {
                definitions
                    .compare(left.id, right.id)
                    .expect("checked enum identities")
            });
            for enumeration in enumerations {
                pending.push_back((
                    TypeId::Enum(NominalType {
                        associated_types: Default::default(),
                        declaration: enumeration.id,
                        arguments: enumeration
                            .generic_params
                            .iter()
                            .cloned()
                            .map(TypeId::Generic)
                            .collect(),
                    }),
                    enumeration
                        .declaration
                        .source_location()
                        .map(|location| location.range)
                        .unwrap_or_default(),
                ));
            }
            {
                self.scope.extend(
                    module
                        .environment()
                        .aggregates()
                        .enumerations()
                        .filter(|item| {
                            definitions.resolve(item.id).is_ok_and(|view| {
                                view.module() == module.source().module_identity()
                            })
                        })
                        .flat_map(|enumeration| {
                            enumeration
                                .generic_params
                                .iter()
                                .map(|parameter| GenericParam {
                                    owner: parameter.owner,
                                    position: parameter.position,
                                })
                        }),
                );
            }
            self.seeded = true;
        }
        let new_functions = || {
            functions[self.functions..]
                .iter()
                .chain(&bridges[self.bridges..])
        };
        self.scope.extend(
            new_functions()
                .filter_map(|function| function.semantic.generic.as_ref())
                .chain(
                    planner.native_targets[self.native_targets..]
                        .iter()
                        .filter_map(|import| import.generic.as_ref()),
                )
                .flat_map(|body| body.parameters.iter().cloned()),
        );
        // Synthesized adapters and closure bodies have their own closed signature.
        // Their source-context function is not their executable type contract.
        for function in new_functions() {
            planner.check()?;
            for ty in function
                .semantic
                .params
                .values()
                .chain(function.semantic.result.iter())
            {
                pending.push_back((raise_type(ty), function.debug.source_span));
            }
        }
        // A shared native adapter can mention the caller's private nominal types
        // only in its checked import signature or selected callable contracts.
        // Carry their layouts here instead of requiring a reverse module dependency.
        for import in &planner.native_targets[self.native_targets..] {
            pending.extend(
                import
                    .instance
                    .arguments
                    .iter()
                    .chain(&import.signature.params)
                    .chain(slice::from_ref(&import.signature.result))
                    .map(|ty| (raise_type(ty), Default::default())),
            );
            for operation in import.callables.iter().flat_map(OperationWitness::walk) {
                let required = operation.requirement();
                pending.push_back((raise_type(&required.receiver), Default::default()));
                pending.extend(
                    required
                        .arguments
                        .iter()
                        .map(|ty| (raise_type(ty), Default::default())),
                );
                if let OperationWitness::Selected(call) = operation {
                    pending.extend(
                        call.signature
                            .params
                            .iter()
                            .chain(slice::from_ref(&call.signature.result))
                            .map(|ty| (raise_type(ty), Default::default())),
                    );
                }
            }
        }
        for (index, instance) in planner
            .interface_instances
            .iter()
            .enumerate()
            .skip(self.interface_instances)
        {
            // Program closure used to append these records after module lowering.
            // Their concrete arguments are not layout obligations in this module.
            if planner.closed_bridge_instances.contains(&index) {
                continue;
            }
            pending.extend(
                instance
                    .arguments
                    .iter()
                    .filter(|ty| ty.is_concrete())
                    .map(|ty| (raise_type(ty), Default::default())),
            );
        }
        // Expression roots are recorded only when lowering visits reachable code.
        // Preserve visit order so layout slots and artifact bytes are stable.
        pending.extend(mem::take(&mut planner.layout_roots));
        self.functions = functions.len();
        self.bridges = bridges.len();
        self.native_targets = planner.native_targets.len();
        self.interface_instances = planner.interface_instances.len();
        while let Some((mut ty, span)) = pending.pop_front() {
            planner.check()?;
            if !ty.is_concrete()
                && !types_in_scope(
                    [&planner.encode_type(&ty)],
                    &self.scope,
                    &planner.options.cancel,
                    &planner.definitions(),
                )
            {
                return Err(MirLoweringError::diagnostic(
                    Diagnostic::error(DiagnosticKind::UnresolvedConcreteType {
                        type_name: ty.display_name(&planner.definitions()),
                    })
                    .with_span(span),
                ));
            }
            let parameters = match &ty {
                TypeId::Struct(nominal) if !ty.is_concrete() => planner
                    .aggregate_catalog(&nominal.declaration)
                    .structure(&nominal.declaration)
                    .map(|template| template.generic_params.clone()),
                TypeId::Enum(nominal) if !ty.is_concrete() => planner
                    .aggregate_catalog(&nominal.declaration)
                    .enumeration(&nominal.declaration)
                    .map(|template| template.generic_params.clone()),
                _ => None,
            };
            if let Some(parameters) = parameters {
                let (TypeId::Struct(nominal) | TypeId::Enum(nominal)) = &mut ty else {
                    unreachable!()
                };
                if parameters.len() != nominal.arguments.len() {
                    return Err(MirLoweringError::MissingBinding(
                        "aggregate layout type arguments",
                    ));
                }
                pending.extend(
                    mem::take(&mut nominal.arguments)
                        .into_iter()
                        .map(|ty| (ty, span)),
                );
                for parameter in parameters {
                    self.scope.push(GenericParam {
                        owner: parameter.owner,
                        position: parameter.position,
                    });
                    nominal.arguments.push(TypeId::Generic(parameter));
                }
            }
            if !self.seen.insert(ty.clone()) {
                continue;
            }
            match ty {
                TypeId::Host(id) => {
                    planner.host_types.insert(id);
                }
                TypeId::Struct(nominal) => {
                    let template = planner
                        .aggregate_catalog(&nominal.declaration)
                        .structure(&nominal.declaration)
                        .ok_or(MirLoweringError::MissingBinding("struct layout template"))?;
                    if template.generic_params.len() != nominal.arguments.len() {
                        return Err(MirLoweringError::MissingBinding(
                            "struct layout type arguments",
                        ));
                    }
                    if !nominal.arguments.is_empty() {
                        planner.charge_layout_instance(span)?;
                    }
                    let substitution: TypeSubstitution = template
                        .generic_params
                        .iter()
                        .cloned()
                        .zip(nominal.arguments.iter().cloned())
                        .collect();
                    let mut fields = Vec::new();
                    for field in &template.fields {
                        let ty = planner
                            .arguments(slice::from_ref(&field.ty), &substitution, span)?
                            .remove(0);
                        planner.value_type(&ty, &substitution, span)?;
                        fields.push(StructFieldLayout {
                            visibility: field.visibility,
                            declaration: field.id,
                            name: field.name.clone(),
                            ty: planner.encode_type(&ty),
                            mutable: field.writeability.is_var(),
                        });
                        pending.push_back((ty, span));
                    }
                    let identity = planner.encode_nominal(&nominal);
                    self.structures.push(StructLayout {
                        declaration: identity.declaration,
                        arguments: identity.arguments,
                        fields,
                    });
                    pending.extend(nominal.arguments.into_iter().map(|ty| (ty, span)));
                }
                TypeId::Enum(nominal) => {
                    let template = planner
                        .aggregate_catalog(&nominal.declaration)
                        .enumeration(&nominal.declaration)
                        .ok_or(MirLoweringError::MissingBinding("enum layout template"))?;
                    if template.generic_params.len() != nominal.arguments.len() {
                        return Err(MirLoweringError::MissingBinding(
                            "enum layout type arguments",
                        ));
                    }
                    if !nominal.arguments.is_empty() {
                        planner.charge_layout_instance(span)?;
                    }
                    let substitution: TypeSubstitution = template
                        .generic_params
                        .iter()
                        .cloned()
                        .zip(nominal.arguments.iter().cloned())
                        .collect();
                    let mut variants = Vec::new();
                    for variant in &template.variants {
                        let types = planner.arguments(&variant.payload, &substitution, span)?;
                        for ty in &types {
                            planner.value_type(ty, &substitution, span)?;
                        }
                        let payload = types.iter().map(|ty| planner.encode_type(ty)).collect();
                        variants.push(EnumVariantLayout {
                            reports_failure: variant.reports_failure,
                            shape: variant.shape.clone(),
                            declaration: variant.id,
                            payload,
                        });
                        pending.extend(types.into_iter().map(|ty| (ty, span)));
                    }
                    let identity = planner.encode_nominal(&nominal);
                    self.enumerations.push(EnumLayout {
                        declaration: identity.declaration,
                        arguments: identity.arguments,
                        variants,
                    });
                    pending.extend(nominal.arguments.into_iter().map(|ty| (ty, span)));
                }
                TypeId::Tuple(types) => pending.extend(types.into_iter().map(|ty| (ty, span))),
                TypeId::Function { params, result } => {
                    pending.extend(params.into_iter().map(|ty| (ty, span)));
                    pending.push_back((*result, span));
                }
                TypeId::Array(ty) | TypeId::Range(ty, _) => pending.push_back((*ty, span)),

                TypeId::NativeObject(nominal) | TypeId::Trait(nominal) => {
                    pending.extend(nominal.arguments.into_iter().map(|ty| (ty, span)));
                    let mut associated: Vec<_> = nominal.associated_types.into_iter().collect();
                    associated.sort_by(|(left, _), (right, _)| {
                        definitions
                            .compare(*left, *right)
                            .expect("checked associated identities")
                    });
                    pending.extend(associated.into_iter().map(|(_, ty)| (ty, span)));
                }
                _ => {}
            }
        }
        Ok(())
    }
}
