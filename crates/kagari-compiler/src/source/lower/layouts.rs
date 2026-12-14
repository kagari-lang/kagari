//! Collect closed executable layouts and declaration-owned enum schemas.
use crate::source::{
    admission::CheckedModule,
    lower::{MirLoweringError, instances::InstancePlanner},
};
use kagari_base::span::Span;
use kagari_exec::layout::{EnumLayout, EnumVariantLayout, StructFieldLayout, StructLayout};
use kagari_mir::function::MirFunction;
use kagari_sema::{aggregates::EnumSignature, types::TypeSubstitution};
use kagari_source::diagnostic::{Diagnostic, DiagnosticKind};
use kagari_types::ty::{NominalTy, Ty, TyKind};
use std::{
    collections::{HashSet, VecDeque},
    mem, slice,
};

#[derive(Default)]
pub(super) struct Layouts {
    pub structures: Vec<StructLayout>,
    pub enumerations: Vec<EnumLayout>,
    seen: HashSet<Ty>,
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
            // Seed declaration-owned layouts in stable order. A foreign type
            // visible during resolution needs storage only when a closed use
            // below (including a field or a selected adapter) demands it.
            let owner = module.source().module_identity();
            let catalog = planner.module_catalog;
            let mut structures: Vec<_> = catalog
                .structures()
                .filter(|s| s.id.module() == owner && s.generic_params.is_empty())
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
                .filter(|item| item.id.module() == owner)
                .collect();
            enumerations.sort_by(|left, right| left.id.cmp(&right.id));
            for enumeration in enumerations {
                let nominal = NominalTy {
                    associated_types: Default::default(),
                    declaration: enumeration.id.clone(),
                    arguments: enumeration
                        .generic_params
                        .iter()
                        .map(|param| param.as_type())
                        .collect(),
                };
                let span = enumeration
                    .declaration
                    .source_location()
                    .map(|location| location.range)
                    .unwrap_or_default();
                if nominal.arguments.is_empty() {
                    pending.push_back((Ty::enumeration(nominal), span));
                } else {
                    self.enumerations.push(enum_layout(
                        planner,
                        enumeration,
                        &nominal,
                        span,
                        &mut pending,
                    )?);
                }
            }
            self.seeded = true;
        }
        let new_functions = || {
            functions[self.functions..]
                .iter()
                .chain(&bridges[self.bridges..])
        };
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
        // A concrete native adapter can mention the caller's private nominal types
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
            for call in &import.callables {
                planner.check()?;
                pending.extend(
                    [&call.requirement.receiver]
                        .into_iter()
                        .chain(&call.requirement.arguments)
                        .chain(&call.signature.params)
                        .chain([&call.signature.result])
                        .map(|ty| (ty.clone(), Default::default())),
                );
            }
        }
        for instance in &planner.interface_instances[self.interface_instances..] {
            pending.extend(
                instance
                    .arguments
                    .iter()
                    .map(|ty| (ty.clone(), Default::default())),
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
        while let Some((ty, span)) = pending.pop_front() {
            planner.check()?;
            if !ty.is_concrete() {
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
                    self.enumerations.push(enum_layout(
                        planner,
                        template,
                        &nominal,
                        span,
                        &mut pending,
                    )?);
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

fn enum_layout(
    planner: &mut InstancePlanner<'_>,
    template: &EnumSignature,
    nominal: &NominalTy,
    span: Span,
    pending: &mut VecDeque<(Ty, Span)>,
) -> Result<EnumLayout, MirLoweringError> {
    if template.generic_params.len() != nominal.arguments.len() {
        return Err(MirLoweringError::MissingBinding(
            "enum layout type arguments",
        ));
    }
    if !nominal.arguments.is_empty() {
        planner.charge_layout_instance(span)?;
    }
    let substitution = template
        .generic_params
        .iter()
        .cloned()
        .zip(nominal.arguments.iter().cloned())
        .collect();
    let schema = !nominal.arguments.iter().all(Ty::is_concrete);
    let mut variants = Vec::new();
    for variant in &template.variants {
        planner.check()?;
        let payload = planner.arguments(&variant.payload, &substitution, span)?;
        variants.push(EnumVariantLayout {
            shape: variant.shape.clone(),
            declaration: variant.id.clone(),
            payload: payload.iter().map(|ty| planner.encode_type(ty)).collect(),
        });
        for ty in payload {
            if schema {
                // Only closed dependencies of Native/Host schemas are executable roots.
                closed_dependencies(planner, &ty, span, pending)?;
            } else {
                planner.value_type(&ty, &substitution, span)?;
                pending.push_back((ty, span));
            }
        }
    }
    let identity = planner.encode_nominal(nominal);
    Ok(EnumLayout {
        declaration: identity.declaration,
        arguments: identity.arguments,
        variants,
    })
}

fn closed_dependencies(
    planner: &InstancePlanner<'_>,
    ty: &Ty,
    span: Span,
    pending: &mut VecDeque<(Ty, Span)>,
) -> Result<(), MirLoweringError> {
    let mut children = VecDeque::from([ty]);
    while let Some(ty) = children.pop_front() {
        planner.check()?;
        if ty.is_concrete() {
            pending.push_back((ty.clone(), span));
        } else {
            ty.for_each_child(|child| children.push_back(child));
        }
    }
    Ok(())
}
