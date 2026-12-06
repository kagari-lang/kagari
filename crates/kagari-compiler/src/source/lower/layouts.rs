//! Reachable concrete layouts and declaration-scoped aggregate templates share the function instantiation budget.
use crate::source::{
    admission::CheckedModule,
    lower::{MirLoweringError, instances::InstancePlanner},
};
use kagari_exec::{
    call_contracts::witness::OperationWitness,
    layout::{EnumLayout, EnumVariantLayout, StructFieldLayout, StructLayout},
};
use kagari_mir::function::MirFunction;
use kagari_sema::types::TypeSubstitution;
use kagari_source::diagnostic::{Diagnostic, DiagnosticKind};
use kagari_types::ty::{GenericParam, NominalTy, Ty, TyKind, validation::types_in_scope};
use std::{
    collections::{HashSet, VecDeque},
    mem, slice,
};

#[derive(Default)]
pub(super) struct Layouts {
    pub structures: Vec<StructLayout>,
    pub enumerations: Vec<EnumLayout>,
    seen: HashSet<Ty>,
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
        if !self.seeded {
            // Seed in exact definition order so hash iteration cannot change
            // executable layout slots.
            let catalog = planner.module_catalog;
            let mut structures: Vec<_> = catalog
                .structures()
                .filter(|s| s.generic_params.is_empty())
                .collect();
            structures.sort_by(|left, right| left.id.cmp(&right.id));
            for structure in structures {
                pending.push_back((
                    Ty::structure(NominalTy {
                        associated_types: Default::default(),
                        declaration: structure.id.clone(),
                        arguments: Vec::new(),
                    }),
                    structure
                        .declaration
                        .source_location()
                        .map(|location| location.range)
                        .unwrap_or_default(),
                ));
            }
            let mut enumerations: Vec<_> = catalog
                .enumerations()
                .filter(|item| {
                    item.generic_params.is_empty()
                        || item.id.module() == module.source().module_identity()
                })
                .collect();
            enumerations.sort_by(|left, right| left.id.cmp(&right.id));
            for enumeration in enumerations {
                pending.push_back((
                    Ty::enumeration(NominalTy {
                        associated_types: Default::default(),
                        declaration: enumeration.id.clone(),
                        arguments: enumeration
                            .generic_params
                            .iter()
                            .map(|param| param.as_type())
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
                    catalog
                        .enumerations()
                        .filter(|item| item.id.module() == module.source().module_identity())
                        .flat_map(|enumeration| {
                            enumeration
                                .generic_params
                                .iter()
                                .map(|parameter| GenericParam {
                                    owner: parameter.owner.clone(),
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
                pending.push_back(((ty).clone(), function.debug.source_span));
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
                    .map(|ty| ((ty).clone(), Default::default())),
            );
            for operation in import.callables.iter().flat_map(OperationWitness::walk) {
                let required = operation.requirement();
                pending.push_back((required.receiver.clone(), Default::default()));
                pending.extend(
                    required
                        .arguments
                        .iter()
                        .map(|ty| ((ty).clone(), Default::default())),
                );
                if let OperationWitness::Selected(call) = operation {
                    pending.extend(
                        call.signature
                            .params
                            .iter()
                            .chain(slice::from_ref(&call.signature.result))
                            .map(|ty| ((ty).clone(), Default::default())),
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
                    .map(|ty| ((ty).clone(), Default::default())),
            );
        }
        // Expression roots are recorded only when lowering visits reachable code.
        // Preserve visit order so layout slots and artifact bytes are stable.
        pending.extend(mem::take(&mut planner.layout_roots));
        self.functions = functions.len();
        self.bridges = bridges.len();
        self.native_targets = planner.native_targets.len();
        self.interface_instances = planner.interface_instances.len();
        // Reuse a defining scope across adjacent layouts without pinning a row
        // for every module visited by the worklist.
        let mut defining_scope = None;
        while let Some((mut ty, span)) = pending.pop_front() {
            planner.check()?;
            if !ty.is_concrete()
                && !types_in_scope(
                    [&planner.encode_type(&ty)],
                    &self.scope,
                    &planner.options.cancel,
                )
            {
                return Err(MirLoweringError::diagnostic(
                    Diagnostic::error(DiagnosticKind::UnresolvedConcreteType {
                        type_name: ty.display_name(),
                    })
                    .with_span(span),
                ));
            }
            let catalog = match ty.kind() {
                TyKind::Struct(nominal) | TyKind::Enum(nominal) => {
                    let owner = nominal.declaration.module();
                    if defining_scope
                        .as_ref()
                        .is_none_or(|(module, _)| module != owner)
                    {
                        drop(defining_scope.take());
                        defining_scope = Some((
                            owner.clone(),
                            planner.definition_catalog(&nominal.declaration)?,
                        ));
                    }
                    defining_scope.as_ref().map(|(_, scoped)| scoped.view())
                }
                _ => None,
            };
            let parameters = if ty.is_concrete() {
                None
            } else {
                match ty.kind() {
                    TyKind::Struct(nominal) => catalog
                        .and_then(|view| view.structure(&nominal.declaration))
                        .map(|template| template.generic_params.clone()),
                    TyKind::Enum(nominal) => catalog
                        .and_then(|view| view.enumeration(&nominal.declaration))
                        .map(|template| template.generic_params.clone()),
                    _ => None,
                }
            };
            if let Some(parameters) = parameters {
                let (mut nominal, complete) = match ty.into_kind() {
                    TyKind::Struct(nominal) => (nominal, Ty::structure as fn(NominalTy) -> Ty),
                    TyKind::Enum(nominal) => (nominal, Ty::enumeration as fn(NominalTy) -> Ty),
                    _ => unreachable!("aggregate parameters"),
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
                        owner: parameter.owner.clone(),
                        position: parameter.position,
                    });
                    nominal.arguments.push(parameter.as_type());
                }
                ty = complete(nominal);
            }
            if !self.seen.insert(ty.clone()) {
                continue;
            }
            match ty.into_kind() {
                TyKind::Host(id) => {
                    planner.host_types.insert(id);
                }
                TyKind::Struct(nominal) => {
                    let template = catalog
                        .and_then(|view| view.structure(&nominal.declaration))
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
                            declaration: field.id.clone(),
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
                TyKind::Enum(nominal) => {
                    let template = catalog
                        .and_then(|view| view.enumeration(&nominal.declaration))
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
                            declaration: variant.id.clone(),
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
                TyKind::Tuple(types) => pending.extend(types.into_iter().map(|ty| (ty, span))),
                TyKind::Function { params, result } => {
                    pending.extend(params.into_iter().map(|ty| (ty, span)));
                    pending.push_back((*result, span));
                }
                TyKind::Array(ty) | TyKind::Range(ty, _) => pending.push_back((*ty, span)),

                TyKind::NativeObject(nominal) | TyKind::Trait(nominal) => {
                    pending.extend(nominal.arguments.into_iter().map(|ty| (ty, span)));
                    let mut associated: Vec<_> = nominal.associated_types.into_iter().collect();
                    associated.sort_by(|(left, _), (right, _)| left.cmp(right));
                    pending.extend(associated.into_iter().map(|(_, ty)| (ty, span)));
                }
                _ => {}
            }
        }
        Ok(())
    }
}
