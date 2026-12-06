//! Match checked executable contracts to implementation metadata without entry authority.

use kagari_base::identity::{DefinitionKind, definition::DefinitionId};
use kagari_bytecode::module::BytecodeModule;
use kagari_exec::{
    declarations::{
        FnDecl, NativeDeclaration, TraitDef, callable::CallableImplementation, module::ImplDecl,
    },
    exec_types::{PublicItem, materialization},
};
use kagari_types::ty::{
    GenericBound, Ty, TyKind,
    substitution::{TypeTransformError, normalize_projections},
};

/// Drop only projection inputs already stated by the registered function's bounds.
/// This is structural contract normalization, not trait selection or inference.
fn signature(
    function: &FnDecl,
    assumptions: &[GenericBound],
) -> Result<FnDecl, TypeTransformError> {
    let cancel = Default::default();
    let normalize = |ty: &Ty| {
        normalize_projections(
            ty,
            &|interface, receiver, member, arguments| {
                let mut reduced = interface.clone();
                for bound in assumptions {
                    if &bound.ty != receiver {
                        continue;
                    }
                    for constraint in &bound.constraints {
                        if constraint.declaration == interface.declaration
                            && constraint.arguments == interface.arguments
                        {
                            reduced.associated_types.retain(|id, value| {
                                constraint.associated_types.get(id) != Some(value)
                            });
                        }
                    }
                }
                Ok((reduced != *interface).then(|| {
                    Ty::new(TyKind::Projection {
                        receiver: Box::new(receiver.clone()),
                        interface: Box::new(reduced),
                        member: member.clone(),
                        arguments: arguments.to_vec(),
                    })
                }))
            },
            &cancel,
        )
    };
    let mut result = function.clone();
    result.signature.bounds = GenericBound::normalize(
        function
            .signature
            .bounds
            .iter()
            .map(|bound| {
                Ok(GenericBound {
                    ty: normalize(&bound.ty)?,
                    constraints: bound
                        .constraints
                        .iter()
                        .map(|constraint| {
                            let TyKind::Trait(nominal) =
                                normalize(&Ty::interface(constraint.clone()))?.into_kind()
                            else {
                                return Err(TypeTransformError::InvalidContract);
                            };
                            Ok(nominal)
                        })
                        .collect::<Result<_, _>>()?,
                })
            })
            .collect::<Result<Vec<_>, TypeTransformError>>()?,
        &cancel,
    )?;
    for parameter in &mut result.signature.params {
        parameter.ty = normalize(&parameter.ty)?;
    }
    result.signature.return_type = normalize(&result.signature.return_type)?;
    Ok(result)
}

/// Only the implementation-side selector is replaced. Every static contract field
/// remains part of the comparison, including ordered operation requirements.
pub(super) fn declaration(expected: &NativeDeclaration, actual: &NativeDeclaration) -> bool {
    let mut expected = expected.clone();
    if matches!(
        expected.function.implementation,
        CallableImplementation::Native(_)
    ) {
        expected.function.implementation =
            CallableImplementation::Native(expected.declaration.clone());
    }
    same_declaration(&expected, actual)
}

fn same_declaration(expected: &NativeDeclaration, actual: &NativeDeclaration) -> bool {
    let mut expected = expected.clone();
    let (Ok(function), Ok(actual_function)) = (
        signature(&expected.function, &expected.function.signature.bounds),
        signature(&actual.function, &actual.function.signature.bounds),
    ) else {
        return false;
    };
    expected.function = function;
    let mut actual = actual.clone();
    actual.function = actual_function;
    expected == actual
}

fn method(owner: &DefinitionId, expected: &FnDecl, assumptions: &[GenericBound]) -> Option<FnDecl> {
    let mut expected = signature(expected, assumptions).ok()?;
    if matches!(expected.implementation, CallableImplementation::Native(_)) {
        let id = owner
            .child(DefinitionKind::Method, &expected.signature.name, 0)
            .ok()?;
        expected.implementation = CallableImplementation::Native(id);
    }
    Some(expected)
}

/// Compare structural methods only after the caller has matched the impl headers.
pub(super) fn implementation_methods(
    owner: &DefinitionId,
    expected: &ImplDecl,
    actual: &[FnDecl],
) -> bool {
    expected.methods.iter().all(|registered| {
        let mut local = registered.clone();
        local
            .signature
            .remove_enclosing_scope(&expected.generic_params, &expected.bounds);
        // Projection normalization still uses the original callable's assumptions.
        method(owner, &local, &registered.signature.bounds)
            .is_some_and(|expected| actual.contains(&expected))
    })
}

pub(super) fn trait_contract(owner: &DefinitionId, expected: &TraitDef, actual: &TraitDef) -> bool {
    let mut expected = expected.clone();
    let Some(methods) = expected
        .methods
        .iter()
        .map(|item| method(owner, item, &item.signature.bounds))
        .collect()
    else {
        return false;
    };
    expected.methods = methods;
    let mut actual = actual.clone();
    let Some(methods) = actual
        .methods
        .iter()
        .map(|item| signature(item, &item.signature.bounds).ok())
        .collect()
    else {
        return false;
    };
    actual.methods = methods;
    expected == actual
}

/// Validate an ordinary inherited Native materialization against the installed source entry.
pub(super) fn installed(
    expected: &NativeDeclaration,
    actual: &NativeDeclaration,
    provider: &BytecodeModule,
) -> bool {
    if actual.declaration.module() != &provider.identity {
        return false;
    }
    if declaration(expected, actual) {
        return true;
    }
    let mut source = expected.clone();
    source.function.implementation = CallableImplementation::Native(source.declaration.clone());
    provider.public_items.iter().any(|item| {
        let PublicItem::InterfaceTable(table) = item else {
            return false;
        };
        table.method_origins.iter().any(|origin| {
            origin.placement == actual.declaration
                && origin.authored == source.declaration
                && materialization::native(&source, table, origin, &Default::default())
                    .is_ok_and(|expected| same_declaration(&expected, actual))
        })
    })
}
