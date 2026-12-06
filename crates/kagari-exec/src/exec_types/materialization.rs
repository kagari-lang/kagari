//! Ordinary inherited method materialization from a canonical declaration and applied impl.

use crate::declarations::{NativeDeclaration, callable::CallableImplementation};
use crate::exec_types::identity::last_segment;
use crate::{
    exec_types::{ConcreteFunctionIdentity, InterfaceTable, named::FunctionOrigin},
    updates::SourceRecord,
};
use kagari_base::{cancellation::CancellationToken, identity::DefinitionKind};
use kagari_types::{
    declaration::Param,
    language::operation::NativeCallableRequirement,
    ty::{
        GenericBound, GenericParam, Ty, TyKind,
        matching::{ImplementationPattern, projection_output},
        substitution::{
            TypeSubstitution, TypeTransformError, normalize_projections, resolve_associated_outputs,
        },
    },
};
use std::collections::HashMap;

/// Apply the impl's trait, receiver and method binders to an ordinary Native declaration.
/// No Rust binding selection or executable body is invented by this transformation.
pub fn native(
    source: &NativeDeclaration,
    table: &InterfaceTable,
    origin: &FunctionOrigin,
    cancel: &CancellationToken,
) -> Result<NativeDeclaration, TypeTransformError> {
    let invalid = TypeTransformError::InvalidContract;
    let TyKind::Trait(interface) = table.trait_type.kind() else {
        return Err(invalid);
    };
    if source.path_operation.is_some()
        || source.declaration != origin.authored
        || (origin.authored).parent() != Some(&interface.declaration)
        || table
            .key
            .authored()
            .is_none_or(|id| origin.placement.parent() != Some(id))
        || !matches!(
            source.function.implementation,
            CallableImplementation::Native(_)
        )
    {
        return Err(invalid);
    }
    let name = last_segment(&origin.placement).ok_or(invalid)?;
    if name.kind != DefinitionKind::Method
        || name.name != source.function.signature.name
        || name.occurrence != 0
    {
        return Err(invalid);
    }
    let mut own = Vec::new();
    for parameter in &source.function.signature.generic_params {
        let owner = parameter.owner.authored().ok_or(invalid)?;
        if owner == &source.declaration {
            own.push(GenericParam {
                owner: (&origin.placement).into(),
                position: parameter.position,
            });
        }
    }
    let arguments = own.iter().map(GenericParam::as_type).collect::<Vec<_>>();
    let mut substitution =
        TypeSubstitution::for_owner(&interface.declaration, &interface.arguments);
    substitution.bind_receiver(&interface.declaration, &table.for_type);
    for (parameter, argument) in own.iter().zip(&arguments) {
        substitution.bind(&source.declaration, parameter.position, argument);
    }
    let apply = |ty: &Ty| {
        let applied = resolve_associated_outputs(
            &substitution.apply(ty, cancel)?,
            interface,
            &table.for_type,
            cancel,
        )?;
        normalize_projections(
            &applied,
            &|interface, receiver, member, arguments| {
                projection_output(
                    ImplementationPattern {
                        parameters: &table.generic_params,
                        receiver: &table.for_type,
                        interface: match table.trait_type.kind() {
                            TyKind::Trait(interface) => interface,
                            _ => unreachable!(),
                        },
                    },
                    &table.associated_type_families,
                    interface,
                    receiver,
                    member,
                    arguments,
                    cancel,
                )
            },
            cancel,
        )
    };
    let mut function = source.function.clone();
    function.signature.generic_params = table.generic_params.iter().cloned().chain(own).collect();
    function.signature.params = function
        .signature
        .params
        .iter()
        .map(|parameter| {
            Ok(Param {
                name: parameter.name.clone(),
                mutable: parameter.mutable,
                ty: apply(&parameter.ty)?,
            })
        })
        .collect::<Result<_, TypeTransformError>>()?;
    function.signature.return_type = apply(&function.signature.return_type)?;
    let bounds = source
        .function
        .signature
        .bounds
        .iter()
        .map(|bound| {
            Ok(GenericBound {
                ty: apply(&bound.ty)?,
                constraints: bound
                    .constraints
                    .iter()
                    .map(|constraint| {
                        let TyKind::Trait(value) =
                            apply(&Ty::interface(constraint.clone()))?.into_kind()
                        else {
                            return Err(invalid);
                        };
                        Ok(value)
                    })
                    .collect::<Result<_, _>>()?,
            })
        })
        .collect::<Result<Vec<_>, TypeTransformError>>()?;
    function.signature.bounds =
        GenericBound::normalize(table.bounds.iter().cloned().chain(bounds), cancel)?;
    let requirements = source
        .callable_requirements
        .iter()
        .map(|required| {
            let TyKind::Trait(interface) =
                apply(&Ty::interface(required.interface.clone()))?.into_kind()
            else {
                return Err(invalid);
            };
            Ok(NativeCallableRequirement {
                receiver: apply(&required.receiver)?,
                interface,
                member: required.member.clone(),
                arguments: required
                    .arguments
                    .iter()
                    .map(&apply)
                    .collect::<Result<_, _>>()?,
            })
        })
        .collect::<Result<_, TypeTransformError>>()?;
    Ok(NativeDeclaration {
        path_operation: None,
        declaration: origin.placement.clone(),
        function,
        concrete_result: source.concrete_result.as_ref().map(apply).transpose()?,
        callable_requirements: requirements,
    })
}

/// Check internal source/body association for ordinary placements. This is not an
/// independent semantic oracle: installed library bodies authenticate inherited Script
/// implementations at execution linking, outside the untrusted product.
pub fn script_bodies<'a>(
    tables: impl IntoIterator<Item = &'a InterfaceTable>,
    functions: impl IntoIterator<Item = &'a ConcreteFunctionIdentity>,
    sources: &[SourceRecord],
    cancel: &CancellationToken,
) -> Result<(), TypeTransformError> {
    let mut authored = HashMap::new();
    for source in sources {
        for body in &source.bodies {
            cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
            if authored
                .insert(body, source.declaration.clone())
                .is_some_and(|previous| previous != source.declaration)
            {
                return Err(TypeTransformError::InvalidContract);
            }
        }
    }
    let mut placed = HashMap::<_, Vec<_>>::new();
    for identity in functions {
        cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
        placed
            .entry(identity.declaration.clone())
            .or_default()
            .push(identity);
    }
    for table in tables {
        for origin in &table.method_origins {
            cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
            for identity in placed.get(&origin.placement).into_iter().flatten() {
                if authored.get(identity) != Some(&origin.authored) {
                    return Err(TypeTransformError::InvalidContract);
                }
            }
        }
    }
    Ok(())
}
