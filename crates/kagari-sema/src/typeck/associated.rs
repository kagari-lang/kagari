//! Associated types are declaration-owned projections, never diagnostic names.

use crate::{
    aggregates::traits::{merge_refinements, trait_inheritance_closure},
    declarations::{DeclarationId, Declarations},
    resolver::resolved::ResolvedName,
    typeck::{
        constraints,
        state::TypeCheckState,
        table::{ResolvedTypeRef, ResolvedTypeTarget, SignatureFacts, match_implementation},
        ty::{self, TypeContext, resolve_path_reference, resolve_type_in},
    },
    types::{AssociatedTypeFamily, AssociatedTypeParameters, TyExt},
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, definition::DefinitionId},
};
use kagari_hir::{
    collections::HashSet,
    hir::{
        ids::GenericParamId,
        item::{
            Item, Module,
            behavior::{AssociatedType, TraitRef},
        },
        path::PathNames,
    },
    lower::LoweredModule,
};
use kagari_source::diagnostic::{Diagnostic, DiagnosticKind};
use kagari_types::ty::{NominalTy, Ty, TyKind};
use smallvec::SmallVec;
use std::cell::RefCell;

pub(super) fn prepare(
    lowered: &LoweredModule,
    declarations: &Declarations,
    table: &mut TypeCheckState,
    diagnostics: &mut SmallVec<[Diagnostic; 4]>,
    cancel: &CancellationToken,
) {
    let error = |item: &AssociatedType, reason: &str| {
        Diagnostic::error(DiagnosticKind::InvalidAssociatedType {
            name: item.name.clone(),
            reason: reason.into(),
        })
        .with_span(lowered.module.type_ref_span(item.name_ref))
    };
    for item in &lowered.module.headers.traits {
        let mut names = HashSet::default();
        for member in &item.associated_types {
            let DeclarationId::Definition(member_id) = &declarations
                .associated_type(member.name_ref)
                .expect("collected associated type")
                .id
            else {
                unreachable!("associated type is a named definition");
            };
            if !names.insert(&member.name) {
                diagnostics.push(error(member, "duplicate declaration"));
            }
            if member.ty.is_some() {
                diagnostics.push(error(member, "associated type defaults are not supported"));
            }
            let mut parameter_names = HashSet::default();
            for parameter in &member.generic_params {
                if !parameter_names
                    .insert(&lowered.module.headers.generic_parameter(*parameter).name)
                {
                    diagnostics.push(error(member, "duplicate generic parameter"));
                }
            }
            let generics = item
                .generic_params
                .iter()
                .chain(&member.generic_params)
                .cloned()
                .collect::<Vec<_>>();
            constraints::resolve_owner_in(
                lowered,
                &member.parameter_bounds,
                TypeContext {
                    declarations,
                    generics: &generics,
                    self_type: Some(item.id),
                    implementation: None,
                },
                table,
                diagnostics,
                cancel,
            );
            if !member.generic_params.is_empty() {
                let inputs = family_inputs(
                    &lowered.module,
                    member,
                    declarations,
                    table.signature_facts(),
                );
                table
                    .signature_mut()
                    .associated_type_parameters
                    .insert(member_id.clone(), inputs);
            } else if !member.parameter_bounds.is_empty() {
                diagnostics.push(error(
                    member,
                    "associated type predicates require type parameters",
                ));
            }
            let context = TypeContext {
                declarations,
                generics: &generics,
                self_type: Some(item.id),
                implementation: None,
            };
            for bound in &member.bounds {
                constraints::resolve_constraint(
                    lowered,
                    bound,
                    context,
                    table,
                    diagnostics,
                    cancel,
                );
            }
            let bounds = member
                .bounds
                .iter()
                .filter_map(|bound| table.constraint(bound.ty))
                .collect();
            table
                .signature_mut()
                .associated_bounds
                .insert(member_id.clone(), bounds);
        }
    }
    for item in &lowered.module.headers.impls {
        if cancel.check().is_err() {
            break;
        }
        let Some(reference) = &item.trait_ref else {
            for member in &item.associated_types {
                diagnostics.push(error(
                    member,
                    "associated types require a trait implementation",
                ));
            }
            continue;
        };
        let Some(mut interface) = table.constraint(reference.ty) else {
            continue;
        };
        let declared = members(&lowered.module, declarations, &interface.declaration);
        if !interface.associated_types.is_empty() {
            diagnostics.push(
                Diagnostic::error(DiagnosticKind::InvalidAssociatedType {
                    name: ty::display_type(&lowered.module, reference.ty),
                    reason: "define associated types in the impl body, not the impl header".into(),
                })
                .with_span(lowered.module.type_ref_span(reference.ty)),
            );
        }
        let mut names = HashSet::default();
        for member in &item.associated_types {
            let is_declared = declared.contains(&member.name);
            let DeclarationId::Definition(member_id) = &declarations
                .associated_type(member.name_ref)
                .expect("collected associated type")
                .id
            else {
                unreachable!("associated type is a named definition");
            };
            if !names.insert(&member.name) {
                diagnostics.push(
                    Diagnostic::error(DiagnosticKind::InvalidAssociatedType {
                        name: member.name.clone(),
                        reason: "duplicate definition".into(),
                    })
                    .with_span(lowered.module.type_ref_span(member.name_ref)),
                );
            }
            if !is_declared || !member.bounds.is_empty() || member.ty.is_none() {
                diagnostics.push(
                    Diagnostic::error(DiagnosticKind::InvalidAssociatedType {
                        name: member.name.clone(),
                        reason: "expected a definition of a type declared by this trait".into(),
                    })
                    .with_span(lowered.module.type_ref_span(member.name_ref)),
                );
            }
            if member_arity(
                &lowered.module,
                declarations,
                &interface.declaration,
                &member.name,
            ) != Some(member.generic_params.len())
            {
                diagnostics.push(error(
                    member,
                    "generic parameter count differs from the trait declaration",
                ));
            }
            let mut parameter_names = HashSet::default();
            for parameter in &member.generic_params {
                if !parameter_names
                    .insert(&lowered.module.headers.generic_parameter(*parameter).name)
                {
                    diagnostics.push(error(member, "duplicate generic parameter"));
                }
            }
            if let Some(ty) = member.ty {
                let generics = item
                    .generic_params
                    .iter()
                    .chain(&member.generic_params)
                    .cloned()
                    .collect::<Vec<_>>();
                constraints::resolve_owner_in(
                    lowered,
                    &member.parameter_bounds,
                    TypeContext {
                        declarations,
                        generics: &generics,
                        self_type: None,
                        implementation: Some(item.id),
                    },
                    table,
                    diagnostics,
                    cancel,
                );
                let context = TypeContext {
                    declarations,
                    generics: &generics,
                    self_type: None,
                    implementation: Some(item.id),
                };
                let value = resolve_type_in(&lowered.module, ty, context, table, cancel);
                if value.is_unresolved() {
                    diagnostics.push(
                        Diagnostic::error(DiagnosticKind::InvalidAssociatedType {
                            name: member.name.clone(),
                            reason: "definition is unknown or recursively depends on itself".into(),
                        })
                        .with_span(lowered.module.type_ref_span(ty)),
                    );
                }
                if member.generic_params.is_empty() {
                    if let Some(target) = declarations.member(
                        &interface.declaration,
                        DefinitionKind::AssociatedType,
                        &member.name,
                        0,
                    ) {
                        interface.associated_types.insert(target.clone(), value);
                    }
                } else {
                    let inputs = family_inputs(
                        &lowered.module,
                        member,
                        declarations,
                        table.signature_facts(),
                    );
                    table
                        .signature_mut()
                        .associated_type_families
                        .insert(member_id.clone(), AssociatedTypeFamily { inputs, value });
                }
            }
        }
        for name in declared {
            if !names.contains(&name) {
                diagnostics.push(
                    Diagnostic::error(DiagnosticKind::InvalidAssociatedType {
                        name,
                        reason: "missing definition in trait implementation".into(),
                    })
                    .with_span(lowered.module.item_site(Item::Impl(item.id)).full),
                );
            }
        }
        table.insert_constraint(reference.ty, Some(interface));
    }
}

pub(super) fn family_inputs(
    module: &Module,
    member: &AssociatedType,
    declarations: &Declarations,
    table: &SignatureFacts,
) -> AssociatedTypeParameters {
    let mut bounds =
        constraints::parameter_bounds(module, &member.generic_params, declarations, table);
    for bound in &member.parameter_bounds {
        if let Some(target) = table.type_ref(bound.target_ref) {
            bounds.entry(target.ty.clone()).or_default().extend(
                bound
                    .traits
                    .iter()
                    .filter_map(|bound| table.constraint(bound.ty)),
            );
        }
    }
    AssociatedTypeParameters {
        parameters: member
            .generic_params
            .iter()
            .filter_map(|param| declarations.generic_type(*param))
            .collect(),
        bounds,
    }
}

pub(super) fn member_arity(
    module: &Module,
    declarations: &Declarations,
    owner: &DefinitionId,
    name: &str,
) -> Option<usize> {
    if let Some(item) = module
        .headers
        .traits
        .iter()
        .find(|item| declarations.definition(ResolvedName::Trait(item.id)) == Some(owner))
    {
        return item
            .associated_types
            .iter()
            .find(|member| member.name == name)
            .map(|member| member.generic_params.len());
    }
    declarations
        .imported_types()
        .by_declaration(owner)?
        .associated_arities
        .get(name)
        .copied()
}

pub(super) fn members(
    module: &Module,
    declarations: &Declarations,
    owner: &DefinitionId,
) -> Vec<String> {
    if let Some(item) = module
        .headers
        .traits
        .iter()
        .find(|item| declarations.definition(ResolvedName::Trait(item.id)) == Some(owner))
    {
        return item
            .associated_types
            .iter()
            .map(|item| item.name.clone())
            .collect();
    }
    declarations
        .imported_types()
        .by_declaration(owner)
        .map(|item| item.associated_types.clone())
        .unwrap_or_default()
}

pub(super) fn resolve_projection_path(
    module: &Module,
    path: PathNames<'_>,
    arguments: Vec<Ty>,
    context: TypeContext<'_>,
    table: &mut TypeCheckState,
    cancel: &CancellationToken,
) -> ResolvedTypeRef {
    let Some((base, member)) = path.owner_and_member() else {
        return ResolvedTypeRef {
            ty: Ty::error(),
            target: None,
        };
    };
    if base.single_name() == Some("Self")
        && let Some(id) = context.implementation
    {
        let item = module
            .headers
            .impls
            .iter()
            .find(|item| item.id == id)
            .expect("impl context");
        let Some(reference) = &item.trait_ref else {
            return ResolvedTypeRef {
                ty: Ty::error(),
                target: None,
            };
        };
        let interface = resolve_type_in(module, reference.ty, context, table, cancel);
        let Some(receiver) = item.for_type else {
            return ResolvedTypeRef {
                ty: Ty::error(),
                target: None,
            };
        };
        let receiver = resolve_type_in(module, receiver, context, table, cancel);
        let TyKind::Trait(interface) = interface.kind() else {
            return ResolvedTypeRef {
                ty: Ty::error(),
                target: None,
            };
        };
        let owners = inherited_traits(
            module,
            context.declarations,
            interface,
            &receiver,
            table,
            cancel,
        );
        let Some(owner) = projection_owner(module, context.declarations, owners, member, cancel)
        else {
            return ResolvedTypeRef {
                ty: Ty::error(),
                target: None,
            };
        };
        let Some(id) = context.declarations.member(
            &owner.declaration,
            DefinitionKind::AssociatedType,
            member,
            0,
        ) else {
            return ResolvedTypeRef {
                ty: Ty::error(),
                target: None,
            };
        };
        let ty = qualified_projection(
            module,
            receiver,
            Ty::interface(owner),
            (member, arguments),
            context,
            table,
            cancel,
        );
        return projection_reference(ty, id.clone());
    }
    let receiver = resolve_path_reference(module, base, context, true).ty;
    let candidates = projection_sources(module, &receiver, context, table, cancel);
    let Some(owner) = projection_owner(module, context.declarations, candidates, member, cancel)
    else {
        return ResolvedTypeRef {
            ty: Ty::error(),
            target: None,
        };
    };
    let Some(id) = context.declarations.member(
        &owner.declaration,
        DefinitionKind::AssociatedType,
        member,
        0,
    ) else {
        return ResolvedTypeRef {
            ty: Ty::error(),
            target: None,
        };
    };
    // Shorthand already selected its declaring bound above, including for
    // Self in a default body. Only an explicit qualifier needs a second
    // proof of the equalities that the user supplied.
    let ty = if member_arity(module, context.declarations, &owner.declaration, member)
        != Some(arguments.len())
    {
        Ty::error()
    } else if arguments.is_empty()
        && !owner.is_unresolved()
        && let Some(value) = owner.associated_types.get(id)
    {
        value.clone()
    } else {
        Ty::new(TyKind::Projection {
            arguments,
            receiver: Box::new(receiver),
            interface: Box::new(owner),
            member: id.clone(),
        })
    };
    projection_reference(ty, id.clone())
}

fn projection_sources(
    module: &Module,
    receiver: &Ty,
    context: TypeContext<'_>,
    table: &mut TypeCheckState,
    cancel: &CancellationToken,
) -> Vec<NominalTy> {
    let mut candidates = Vec::new();
    if let TyKind::SelfType(owner) = receiver.kind() {
        candidates.push(NominalTy {
            declaration: owner.clone(),
            arguments: context
                .declarations
                .parameters_of(owner)
                .into_iter()
                .map(|param| param.as_type())
                .collect(),
            associated_types: Default::default(),
        });
    }
    if let TyKind::Parameter(parameter) = receiver.kind() {
        let Some(param) = context.generics.iter().rev().copied().find(|param| {
            context
                .declarations
                .generic_type(*param)
                .is_some_and(|p| &p.identity == parameter)
        }) else {
            return Vec::new();
        };
        let references = module
            .headers
            .generic_parameter(param)
            .bounds
            .iter()
            .chain(owner_predicates(module, context, param));
        for reference in references {
            let resolved = table.constraint(reference.ty).or_else(|| {
                match resolve_type_in(module, reference.ty, context, table, cancel).into_kind() {
                    TyKind::Trait(ty) => Some(ty),
                    _ => None,
                }
            });
            if let Some(interface) = resolved
                && !candidates.contains(&interface)
            {
                candidates.push(interface);
            }
        }
    }
    candidates
        .into_iter()
        .flat_map(|interface| {
            inherited_traits(
                module,
                context.declarations,
                &interface,
                receiver,
                table,
                cancel,
            )
        })
        .collect()
}

fn projection_owner(
    module: &Module,
    declarations: &Declarations,
    mut candidates: Vec<NominalTy>,
    member: &str,
    cancel: &CancellationToken,
) -> Option<NominalTy> {
    candidates.retain(|candidate| {
        members(module, declarations, &candidate.declaration)
            .iter()
            .any(|name| name == member)
    });
    projection_bound(candidates, cancel)
}

// Header resolution precedes the implementation catalog. A projected
// equality cannot contradict a written concrete one until its own receiver
// is checked. Use only directly established refinements in that case and
// leave the projection for the checked search.
fn projection_bound(candidates: Vec<NominalTy>, cancel: &CancellationToken) -> Option<NominalTy> {
    let mut merged = merge_refinements(candidates, cancel).ok()?;
    if merged.len() > 1 {
        let concrete: HashSet<_> = merged
            .iter()
            .flat_map(|bound| &bound.associated_types)
            .filter(|(_, ty)| !ty.contains_projection())
            .map(|(name, _)| name.clone())
            .collect();
        for bound in &mut merged {
            bound
                .associated_types
                .retain(|member, ty| !ty.contains_projection() || !concrete.contains(member));
        }
        merged = merge_refinements(merged, cancel).ok()?;
    }
    let [owner] = merged.try_into().ok()?;
    Some(owner)
}

// Generic IDs in the parameter vectors identify the declaration owner; names
// alone would incorrectly import predicates from unrelated same-spelled binders.
fn owner_predicates<'a>(
    module: &'a Module,
    context: TypeContext<'_>,
    parameter: GenericParamId,
) -> Vec<&'a TraitRef> {
    let target = &module.headers.generic_parameter(parameter).name;
    // Impl predicates are inherited by both associated definitions and methods,
    // but a method binder shadowing the impl parameter does not inherit its bounds.
    let inherited = module
        .headers
        .impls
        .iter()
        .map(|item| (&item.generic_params, &item.bounds))
        .chain(
            module
                .headers
                .traits
                .iter()
                .map(|item| (&item.generic_params, &item.bounds)),
        )
        .filter(|(params, _)| params.contains(&parameter))
        .flat_map(|(_, bounds)| bounds);
    module
        .headers
        .functions
        .iter()
        .map(|item| (&item.generic_params, &item.bounds))
        .chain(
            module
                .headers
                .type_aliases
                .iter()
                .map(|item| (&item.generic_params, &item.bounds)),
        )
        .chain(
            module
                .headers
                .structs
                .iter()
                .map(|item| (&item.generic_params, &item.bounds)),
        )
        .chain(
            module
                .headers
                .enums
                .iter()
                .map(|item| (&item.generic_params, &item.bounds)),
        )
        .filter(|(parameters, _)| parameters.as_slice() == context.generics)
        .flat_map(|(_, bounds)| bounds)
        .chain(inherited)
        .filter(|bound| &bound.target == target)
        .flat_map(|bound| &bound.traits)
        .collect()
}

fn projection_reference(ty: Ty, member: DefinitionId) -> ResolvedTypeRef {
    let target = (ty != Ty::error()).then_some(ResolvedTypeTarget::AssociatedType(member));
    ResolvedTypeRef { ty, target }
}

pub(super) fn qualified_projection(
    module: &Module,
    receiver: Ty,
    interface: Ty,
    member: (&str, Vec<Ty>),
    context: TypeContext<'_>,
    table: &mut TypeCheckState,
    cancel: &CancellationToken,
) -> Ty {
    let (member, arguments) = member;
    let unresolved_inputs = receiver.is_unresolved()
        || interface.is_unresolved()
        || arguments.iter().any(Ty::is_unresolved);
    let TyKind::Trait(mut interface) = interface.into_kind() else {
        return Ty::error();
    };
    if member_arity(module, context.declarations, &interface.declaration, member)
        != Some(arguments.len())
    {
        return Ty::error();
    }
    let Some(id) = context.declarations.member(
        &interface.declaration,
        DefinitionKind::AssociatedType,
        member,
        0,
    ) else {
        return Ty::error();
    };
    // Keep unresolved inputs visible to the caller. An implementation whose
    // output ignores one of them must not make this projection look valid.
    if unresolved_inputs {
        return Ty::new(TyKind::Projection {
            receiver: Box::new(receiver),
            interface: Box::new(interface),
            member: id.clone(),
            arguments,
        });
    }
    if matches!(receiver.kind(), TyKind::Parameter(_)) {
        // A qualifier can only refer to equalities already supplied by
        // this receiver's bounds. Distinct input arguments never combine.
        let mut available = projection_sources(module, &receiver, context, table, cancel);
        available.retain(|bound| {
            bound.declaration == interface.declaration
                && bound.arguments == interface.arguments
                && !bound.is_unresolved()
        });
        if !interface.associated_types.iter().all(|(member, value)| {
            available
                .iter()
                .any(|bound| bound.associated_types.get(member) == Some(value))
        }) {
            return Ty::error();
        }
        let Some(bound) = projection_bound(available, cancel) else {
            return Ty::error();
        };
        interface = bound;
        if let Some(ty) = interface.associated_types.get(id) {
            return ty.clone();
        }
    }
    if !arguments.is_empty() {
        return Ty::new(TyKind::Projection {
            receiver: Box::new(receiver),
            interface: Box::new(interface),
            member: id.clone(),
            arguments,
        });
    }
    // Preserve explicit concrete projections until the shared catalog can prove
    // the selected implementation's bounds across the dependency closure.
    if context.implementation.is_none()
        && !matches!(
            (receiver).kind(),
            TyKind::SelfType(_) | TyKind::Parameter(_)
        )
    {
        return Ty::new(TyKind::Projection {
            arguments,
            receiver: Box::new(receiver),
            interface: Box::new(interface),
            member: id.clone(),
        });
    }
    let mut values = Vec::new();
    if !matches!(
        (receiver).kind(),
        TyKind::SelfType(_) | TyKind::Parameter(_)
    ) {
        for item in &module.headers.impls {
            let Some(reference) = &item.trait_ref else {
                continue;
            };
            let Some(target) = item.for_type else {
                continue;
            };
            let impl_context = TypeContext {
                generics: &item.generic_params,
                implementation: Some(item.id),
                self_type: None,
                ..context
            };
            let implemented = resolve_type_in(module, reference.ty, impl_context, table, cancel);
            let pattern = resolve_type_in(module, target, impl_context, table, cancel);
            if implemented.is_unresolved() || pattern.is_unresolved() {
                continue;
            }
            let TyKind::Trait(implemented) = implemented.kind() else {
                continue;
            };
            let parameters = item
                .generic_params
                .iter()
                .filter_map(|param| context.declarations.generic_type(*param))
                .collect::<Vec<_>>();
            // Associated bindings are outputs. Select by receiver and trait inputs,
            // then check the requested output rather than selecting another impl.
            let mut requested = interface.clone();
            requested.associated_types.clear();
            let Some(substitution) =
                match_implementation(implemented, &requested, &pattern, &receiver, &parameters)
            else {
                continue;
            };
            // This path can read outputs before `prepare` has checked the impl.
            let Some(member_definition) = item
                .associated_types
                .iter()
                .find(|value| value.name == member)
            else {
                continue;
            };
            let Some(value) = member_definition.ty else {
                continue;
            };
            let generics = item
                .generic_params
                .iter()
                .chain(&member_definition.generic_params)
                .cloned()
                .collect::<Vec<_>>();
            let mut substitution = substitution;
            substitution.extend(
                member_definition
                    .generic_params
                    .iter()
                    .filter_map(|param| context.declarations.generic_type(*param))
                    .zip(arguments.iter().cloned()),
            );
            let value = resolve_type_in(
                module,
                value,
                TypeContext {
                    generics: &generics,
                    ..impl_context
                },
                table,
                cancel,
            )
            .substitute(&substitution);
            if interface
                .associated_types
                .get(id)
                .is_some_and(|required| required != &value)
            {
                return Ty::error();
            }
            values.push(value);
        }
    }
    if values.len() == 1 {
        return values.remove(0);
    }
    Ty::new(TyKind::Projection {
        arguments,
        receiver: Box::new(receiver),
        interface: Box::new(interface),
        member: id.clone(),
    })
}

/// Declaration surfaces are sufficient to resolve projections before function
/// signatures and the complete implementation catalog have been assembled.
fn inherited_traits(
    module: &Module,
    declarations: &Declarations,
    interface: &NominalTy,
    receiver: &Ty,
    table: &mut TypeCheckState,
    cancel: &CancellationToken,
) -> Vec<NominalTy> {
    let table = RefCell::new(table);
    trait_inheritance_closure(interface, receiver, cancel, &|owner| {
        if let Some(surface) = declarations.imported_types().by_declaration(owner)
            && let TyKind::Trait(ty) = surface.ty.kind()
        {
            return Some((
                ty.arguments
                    .iter()
                    .filter_map(|ty| match ty.kind() {
                        TyKind::Parameter(param) => Some(param.clone()),
                        _ => None,
                    })
                    .collect(),
                surface.supertraits.clone(),
            ));
        }
        if let Some(item) = module
            .headers
            .traits
            .iter()
            .find(|item| declarations.definition(ResolvedName::Trait(item.id)) == Some(owner))
        {
            let params = item
                .generic_params
                .iter()
                .filter_map(|param| declarations.generic_type(*param).map(|p| p.identity))
                .collect();
            let parents = item
                .supertraits
                .iter()
                .filter_map(|reference| {
                    let mut table = table.borrow_mut();
                    match table.constraint(reference.ty) {
                        Some(parent) => Some(parent),
                        _ => match resolve_type_in(
                            module,
                            reference.ty,
                            TypeContext {
                                declarations,
                                generics: &item.generic_params,
                                self_type: Some(item.id),
                                implementation: None,
                            },
                            &mut table,
                            cancel,
                        )
                        .into_kind()
                        {
                            TyKind::Trait(parent) => Some(parent),
                            _ => None,
                        },
                    }
                })
                .collect();
            Some((params, parents))
        } else {
            None
        }
    })
    .unwrap_or_default()
}

/// The normalized type and any recovery performed by the traversal.
pub(crate) struct Normalization {
    pub(crate) ty: Ty,
    /// Recovery can be hidden by a subsequent rewrite of an enclosing projection.
    pub(crate) recovered: bool,
}

/// Normalize projections using already checked associated bindings. Recursive
/// projections stop at an explicit budget rather than recursing indefinitely.
pub(crate) fn normalize(
    ty: &Ty,
    lookup: &impl Fn(&NominalTy, &Ty, &DefinitionId, &[Ty]) -> Option<Ty>,
) -> Normalization {
    if !ty.contains_projection() {
        return Normalization {
            ty: ty.clone(),
            recovered: false,
        };
    }

    struct Traversal {
        remaining: usize,
        recovered: bool,
    }

    fn walk(
        ty: &Ty,
        lookup: &impl Fn(&NominalTy, &Ty, &DefinitionId, &[Ty]) -> Option<Ty>,
        depth: usize,
        traversal: &mut Traversal,
    ) -> Ty {
        if depth > 64 || traversal.remaining == 0 {
            traversal.recovered = true;
            return Ty::error();
        }
        traversal.remaining -= 1;
        let ty = ty.map_children(|child| walk(child, lookup, depth + 1, traversal));
        if let TyKind::Projection {
            receiver,
            interface,
            member,
            arguments,
        } = ty.kind()
        {
            let replacement = arguments
                .is_empty()
                .then(|| interface.associated_types.get(member).cloned())
                .flatten()
                .or_else(|| {
                    if let TyKind::Trait(actual) = receiver.as_ref().kind() {
                        arguments
                            .is_empty()
                            .then(|| actual.associated_types.get(member).cloned())
                            .flatten()
                            .or_else(|| lookup(interface, receiver, member, arguments))
                    } else {
                        lookup(interface, receiver, member, arguments)
                    }
                });
            if let Some(value) = replacement {
                if value == ty {
                    traversal.recovered = true;
                    return Ty::error();
                }
                return walk(&value, lookup, depth + 1, traversal);
            }
        }
        ty
    }

    let mut traversal = Traversal {
        remaining: 8192,
        recovered: false,
    };
    let ty = walk(ty, lookup, 0, &mut traversal);
    Normalization {
        ty,
        recovered: traversal.recovered,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::db::declarations::declare_analysis;
    use kagari_hir::lower::lower_module;
    use kagari_source::source_database::{SourceDatabase, SourceLayer};
    use kagari_types::language::Protocol;
    use std::sync::Arc;

    #[test]
    fn trait_identity_alone_does_not_replace_source_parameter_or_member_declarations() {
        let identity = Protocol::Add.definition();
        let mut sources = SourceDatabase::default();
        let file = sources
            .bind_module("untrusted.kgr", identity.module().clone())
            .unwrap();
        sources
            .set(
                "untrusted.kgr",
                "pub trait Add<Rhs, Extra> { type Output<T>; type Local; }".into(),
                SourceLayer::Base,
            )
            .unwrap();
        let source = sources.snapshot().file(file).unwrap().clone();
        let lowered = Arc::new(lower_module(&source));
        let declared = declare_analysis(
            lowered,
            Default::default(),
            Default::default(),
            &Default::default(),
        )
        .unwrap();
        let declaration = declared
            .declarations
            .definition(ResolvedName::Trait(
                declared.lowered.module.headers.traits[0].id,
            ))
            .unwrap();
        assert_eq!(
            declared
                .declarations
                .canonical_source_name(&identity)
                .cloned(),
            Some(declaration.clone())
        );
        assert_eq!(
            declared
                .declarations
                .parameters_of(declaration)
                .iter()
                .map(|parameter| parameter.name.as_str())
                .collect::<Vec<_>>(),
            ["Rhs", "Extra"]
        );
        assert_eq!(
            members(
                &declared.lowered.module,
                &declared.declarations,
                declaration
            ),
            ["Output", "Local"]
        );
        assert_eq!(
            member_arity(
                &declared.lowered.module,
                &declared.declarations,
                declaration,
                "Output"
            ),
            Some(1)
        );
        assert_eq!(
            member_arity(
                &declared.lowered.module,
                &declared.declarations,
                declaration,
                "Local"
            ),
            Some(0)
        );
        assert_eq!(
            member_arity(
                &declared.lowered.module,
                &declared.declarations,
                declaration,
                "Unknown"
            ),
            None
        );
    }
}
