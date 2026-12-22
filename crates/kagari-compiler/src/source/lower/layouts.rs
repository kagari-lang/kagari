//! Collect closed executable layouts and declaration-owned enum schemas.
use crate::source::{
    admission::CheckedModule,
    lower::{MirLoweringError, instances::InstancePlanner, interface_bridges::InterfaceBridges},
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{ModuleIdentity, definition::DefinitionId},
    span::Span,
};
use kagari_exec::{
    layout::{EnumLayout, EnumVariantLayout, StructFieldLayout, StructLayout},
    slots::FunctionTypeFacts,
};
use kagari_mir::function::MirFunction;
use kagari_sema::{
    aggregates::{CatalogView, EnumSignature, implementations::ImplementationSearchLimits},
    types::TypeSubstitution,
};
use kagari_source::diagnostic::{Diagnostic, DiagnosticKind};
use kagari_types::ty::{NominalTy, Ty, TyKind};
use std::{
    collections::{BTreeSet, HashMap, HashSet, VecDeque},
    mem, slice,
};

/// Nested field types inherit the use site that requested the concrete layout.
type Site = Option<(ModuleIdentity, Span)>;
pub(super) type LayoutRoot = (Ty, Site);

#[derive(Default)]
pub(super) struct Layouts {
    pub proof_owners: BTreeSet<ModuleIdentity>,
    pub structures: Vec<StructLayout>,
    pub enumerations: Vec<EnumLayout>,
    seen: HashSet<Ty>,
    seeded: bool,
    pub pending_enums: Vec<DefinitionId>,
    functions: usize,
    bridges: usize,
    native_targets: usize,
    interface_instances: usize,
}

impl Layouts {
    // A nested view in a cold declaration or a local slot may require a
    // projection proof even when no layout, box or call is demanded. Share
    // repeated occurrences within this signature/slot batch and scope only.
    fn collect_view_owners<'a>(
        &mut self,
        roots: impl Iterator<Item = &'a Ty>,
        catalog: &CatalogView<'_>,
        limits: ImplementationSearchLimits,
        cancel: &CancellationToken,
    ) -> Result<(), MirLoweringError> {
        let mut seen = HashSet::new();
        let mut pending = Vec::new();
        for root in roots {
            cancel.check()?;
            if !root.contains_interface() {
                continue;
            }
            pending.push(root);
            while let Some(ty) = pending.pop() {
                cancel.check()?;
                if !seen.insert(ty) {
                    continue;
                }
                if matches!(ty.kind(), TyKind::Trait(_)) && ty.is_concrete() {
                    catalog.application_proof_owners(ty, &mut self.proof_owners, limits, cancel)?;
                }
                ty.for_each_child(|child| {
                    if child.contains_interface() {
                        pending.push(child);
                    }
                });
            }
        }
        Ok(())
    }

    pub fn collect(
        &mut self,
        module: &CheckedModule<'_>,
        planner: &mut InstancePlanner<'_>,
        functions: &[MirFunction],
        bridges: &InterfaceBridges,
    ) -> Result<(), MirLoweringError> {
        let mut pending = VecDeque::new();
        let limits = ImplementationSearchLimits {
            max_checks: planner.options.max_type_nodes,
            max_depth: planner.options.max_type_depth,
        };
        if !self.seeded || !self.pending_enums.is_empty() {
            // Seed declaration-owned layouts in stable order. A foreign type
            // visible during resolution needs storage only when a closed use
            // below (including a field or a selected adapter) demands it.
            let owner = module.source().module_identity();
            let catalog = planner.module_catalog;
            if planner.changes.is_none() {
                self.collect_view_owners(
                    module.environment().declaration_types(),
                    catalog,
                    limits,
                    &planner.options.cancel,
                )?;
            }
            // Only new structs and concrete uses require storage. Each
            // projected enum also owns its schema, including open templates
            // reached from a signature in a later discovery round.
            let roots = planner.changes.map(|changes| {
                if self.seeded {
                    &[][..]
                } else {
                    changes.roots(owner)
                }
            });
            let full = roots.is_none().then_some(catalog);
            let changed = roots.into_iter().flatten();
            for structure in full
                .into_iter()
                .flat_map(|catalog| catalog.structures_in(owner))
                .chain(changed.filter_map(|id| catalog.structure(id)))
                .filter(|item| item.generic_params.is_empty())
            {
                planner.check()?;
                pending.push_back((
                    Ty::script_struct(
                        NominalTy {
                            associated_types: Default::default(),
                            declaration: structure.id.clone(),
                            arguments: Vec::new(),
                        },
                        structure.is_value,
                    ),
                    structure
                        .declaration
                        .source_location()
                        .and_then(|location| module.source().local_range(location))
                        .map(|span| (owner.clone(), span)),
                ));
            }
            for enumeration in full
                .into_iter()
                .flat_map(|catalog| catalog.enumerations_in(owner))
                .chain(
                    mem::take(&mut self.pending_enums)
                        .iter()
                        .filter_map(|id| catalog.enumeration(id)),
                )
            {
                planner.check()?;
                let nominal = NominalTy {
                    associated_types: Default::default(),
                    declaration: enumeration.id.clone(),
                    arguments: enumeration
                        .generic_params
                        .iter()
                        .map(|param| param.as_type())
                        .collect(),
                };
                let site = enumeration
                    .declaration
                    .source_location()
                    .and_then(|location| module.source().local_range(location))
                    .map(|span| (owner.clone(), span));
                if nominal.arguments.is_empty() {
                    pending.push_back((Ty::enumeration(nominal), site));
                } else {
                    planner.span_origin = site.as_ref().map(|(origin, _)| origin.clone());
                    self.enumerations.push(enum_layout(
                        planner,
                        enumeration,
                        &nominal,
                        &site,
                        &mut pending,
                    )?);
                }
            }
            self.seeded = true;
        }
        debug_assert_eq!(functions.len(), planner.instances.len());
        debug_assert_eq!(bridges.functions.len(), bridges.authored.len());
        let new_functions = functions[self.functions..]
            .iter()
            .zip(&planner.instances[self.functions..])
            .map(|(function, instance)| (function, instance.origin.as_ref()));
        let new_bridges = bridges.functions[self.bridges..]
            .iter()
            .zip(&bridges.authored[self.bridges..])
            .map(|(function, authored)| {
                (
                    function,
                    function.debug.source_module.as_ref().filter(|_| *authored),
                )
            });
        // Synthesized adapters and closure bodies have their own closed signature.
        // Their source-context function is not their executable type contract.
        for (function, source) in new_functions.chain(new_bridges) {
            planner.check()?;
            self.collect_view_owners(
                function.semantic.value_types(),
                planner.catalog,
                limits,
                &planner.options.cancel,
            )?;
            for ty in function
                .semantic
                .params
                .values()
                .chain(function.semantic.result.iter())
            {
                pending.push_back((
                    ty.clone(),
                    source.map(|origin| (origin.clone(), function.debug.source_span)),
                ));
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
                    .map(|ty| (ty.clone(), None)),
            );
            for call in &import.callables {
                planner.check()?;
                pending.extend(
                    [&call.requirement.receiver]
                        .into_iter()
                        .chain(&call.requirement.arguments)
                        .chain(&call.signature.params)
                        .chain([&call.signature.result])
                        .map(|ty| (ty.clone(), None)),
                );
            }
        }
        for instance in &planner.interface_instances[self.interface_instances..] {
            pending.extend(instance.arguments.iter().map(|ty| (ty.clone(), None)));
        }
        // Expression roots are recorded only when lowering visits reachable code.
        // Preserve visit order so layout slots and artifact bytes are stable.
        pending.extend(mem::take(&mut planner.layout_roots));
        self.functions = functions.len();
        self.bridges = bridges.functions.len();
        self.native_targets = planner.native_targets.len();
        self.interface_instances = planner.interface_instances.len();
        let first = self.structures.len();
        let mut projected = Vec::new();
        // Reuse a defining scope across adjacent layouts without pinning a row
        // for every module visited by the worklist.
        let mut defining_scope = None;
        while let Some((ty, site)) = pending.pop_front() {
            planner.span_origin = site.as_ref().map(|(origin, _)| origin.clone());
            let span = site.as_ref().map(|(_, span)| *span).unwrap_or_default();
            planner.check()?;
            if !ty.is_concrete() {
                return Err(MirLoweringError::diagnostic(
                    Diagnostic::error(DiagnosticKind::UnresolvedConcreteType {
                        type_name: ty.display_name(),
                    })
                    .with_span(span),
                ));
            }
            if !self.seen.insert(ty.clone()) {
                continue;
            }
            let catalog = match ty.kind() {
                TyKind::Struct(nominal) | TyKind::ValueStruct(nominal) | TyKind::Enum(nominal) => {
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
            planner.catalog.application_proof_owners(
                &ty,
                &mut self.proof_owners,
                limits,
                &planner.options.cancel,
            )?;
            match ty.into_kind() {
                TyKind::Host(id) => {
                    planner.host_types.insert(id.declaration);
                }
                TyKind::Struct(nominal) | TyKind::ValueStruct(nominal) => {
                    let template = catalog
                        .and_then(|view| view.structure(&nominal.declaration))
                        .ok_or(MirLoweringError::MissingBinding("struct layout template"))?;
                    if template.generic_params.len() != nominal.arguments.len() {
                        return Err(MirLoweringError::MissingBinding(
                            "struct layout type arguments",
                        ));
                    }
                    let substitution: TypeSubstitution = template
                        .generic_params
                        .iter()
                        .cloned()
                        .zip(nominal.arguments.iter().cloned())
                        .collect();
                    let mut deferred = false;
                    let mut fields = Vec::new();
                    for field in &template.fields {
                        let ty = planner.argument(&field.ty, &substitution, span)?;
                        if field.ty.contains_projection() {
                            // A normalized output can expand beyond the substituted input.
                            planner.value_type(&ty, &substitution, span)?;
                            deferred |= template.is_value;
                        }
                        fields.push(StructFieldLayout {
                            visibility: field.visibility,
                            declaration: field.id.clone(),
                            name: field.name.clone(),
                            ty: planner.encode_type(&ty),
                            mutable: field.writeability.is_var(),
                        });
                        pending.push_back((ty, site.clone()));
                    }
                    if deferred {
                        projected.push((self.structures.len() - first, site.clone()));
                    }
                    let identity = planner.encode_nominal(&nominal);
                    self.structures.push(StructLayout {
                        is_value: template.is_value,
                        declaration: identity.declaration,
                        arguments: identity.arguments,
                        fields,
                    });
                    pending.extend(nominal.arguments.into_iter().map(|ty| (ty, site.clone())));
                }
                TyKind::Enum(nominal) => {
                    let template = catalog
                        .and_then(|view| view.enumeration(&nominal.declaration))
                        .ok_or(MirLoweringError::MissingBinding("enum layout template"))?;
                    self.enumerations.push(enum_layout(
                        planner,
                        template,
                        &nominal,
                        &site,
                        &mut pending,
                    )?);
                    pending.extend(nominal.arguments.into_iter().map(|ty| (ty, site.clone())));
                }
                TyKind::Tuple(types) => {
                    pending.extend(types.into_iter().map(|ty| (ty, site.clone())))
                }
                TyKind::Function { params, result } => {
                    pending.extend(params.into_iter().map(|ty| (ty, site.clone())));
                    pending.push_back((*result, site));
                }
                TyKind::Array(ty) | TyKind::Range(ty, _) => pending.push_back((*ty, site)),

                TyKind::NativeObject(nominal) | TyKind::Trait(nominal) => {
                    pending.extend(nominal.arguments.into_iter().map(|ty| (ty, site.clone())));
                    let mut associated: Vec<_> = nominal.associated_types.into_iter().collect();
                    associated.sort_by(|(left, _), (right, _)| left.cmp(right));
                    pending.extend(associated.into_iter().map(|(_, ty)| (ty, site.clone())));
                }
                _ => {}
            }
        }
        if !projected.is_empty() {
            check_projected_fields(&self.structures[first..], projected, planner)?;
        }
        planner.span_origin = None;
        Ok(())
    }
}

// Sema already checked declaration edges. Only a normalized projection can
// introduce a new cycle, and earlier batches are closed over all their edges.
// Traverse just the required fields reachable from the affected applications.
fn check_projected_fields(
    rows: &[StructLayout],
    roots: Vec<(usize, Site)>,
    planner: &mut InstancePlanner<'_>,
) -> Result<(), MirLoweringError> {
    #[derive(Clone, Copy)]
    enum State {
        Unseen,
        Visiting,
        Done,
    }

    enum Step<'a> {
        Enter(usize),
        Field(&'a Ty),
        Leave(usize),
    }

    let mut index = HashMap::new();
    for (i, row) in rows.iter().enumerate() {
        planner.check()?;
        if row.is_value {
            index.insert((&row.declaration, row.arguments.as_slice()), i);
        }
    }
    let mut state = vec![State::Unseen; rows.len()];
    let mut stack = Vec::new();
    for (root, site) in roots {
        stack.push(Step::Enter(root));
        while let Some(step) = stack.pop() {
            planner.check()?;
            match step {
                Step::Enter(i) => match state[i] {
                    State::Done => continue,
                    State::Visiting => {
                        planner.span_origin = site.as_ref().map(|(origin, _)| origin.clone());
                        let span = site.map(|(_, span)| span).unwrap_or_default();
                        return Err(MirLoweringError::diagnostic(
                            Diagnostic::error(DiagnosticKind::InvalidValueStruct {
                                name: rows[i].name().unwrap_or_default().to_owned(),
                                reason: "required fields form a value containment cycle",
                            })
                            .with_span(span),
                        ));
                    }
                    State::Unseen => {
                        state[i] = State::Visiting;
                        stack.push(Step::Leave(i));
                        stack.extend(
                            rows[i]
                                .fields
                                .iter()
                                .rev()
                                .map(|field| Step::Field(&field.ty)),
                        );
                    }
                },
                Step::Field(ty) => match ty.kind() {
                    TyKind::Tuple(items) => stack.extend(items.iter().rev().map(Step::Field)),
                    TyKind::ValueStruct(owner) => {
                        if let Some(&i) =
                            index.get(&(&owner.declaration, owner.arguments.as_slice()))
                        {
                            stack.push(Step::Enter(i));
                        }
                    }
                    _ => {}
                },
                Step::Leave(i) => state[i] = State::Done,
            }
        }
    }
    Ok(())
}

fn enum_layout(
    planner: &mut InstancePlanner<'_>,
    template: &EnumSignature,
    nominal: &NominalTy,
    site: &Site,
    pending: &mut VecDeque<LayoutRoot>,
) -> Result<EnumLayout, MirLoweringError> {
    let span = site.as_ref().map(|(_, span)| *span).unwrap_or_default();
    if template.generic_params.len() != nominal.arguments.len() {
        return Err(MirLoweringError::MissingBinding(
            "enum layout type arguments",
        ));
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
                closed_dependencies(planner, &ty, site, pending)?;
            } else {
                planner.value_type(&ty, &substitution, span)?;
                pending.push_back((ty, site.clone()));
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
    site: &Site,
    pending: &mut VecDeque<LayoutRoot>,
) -> Result<(), MirLoweringError> {
    let mut children = VecDeque::from([ty]);
    while let Some(ty) = children.pop_front() {
        planner.check()?;
        if ty.is_concrete() {
            pending.push_back((ty.clone(), site.clone()));
        } else {
            ty.for_each_child(|child| children.push_back(child));
        }
    }
    Ok(())
}
