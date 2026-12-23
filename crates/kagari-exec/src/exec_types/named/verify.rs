//! Bounded source-independent validation of authored declaration contracts.

use crate::{
    declarations::{
        FnDecl, callable::CallableImplementation, native::method_context_valid,
        verify::function_valid,
    },
    decode_limits::MAX_NESTED_RECORDS,
    exec_types::{
        ConcreteFunctionIdentity, PublicItem,
        identity::last_segment,
        named::{NamedContract, NamedDeclaration},
    },
    layout::LayoutValidationError,
    slots::FunctionTypeFacts,
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_types::{
    language::conversion::{is_library_forwarding_trait, library_forwarding_header_valid},
    ty::{
        GenericParam, Ty, TyKind,
        matching::matches_except_projections,
        substitution::TypeSubstitution,
        validation::{Parameters, bounds_valid, parameters, type_valid},
    },
    visibility::Visibility,
};
use std::collections::{BTreeMap, HashMap};

/// Named contracts checked together against one module's ABI.
pub type NamedDeclarationIndex<'a> = HashMap<&'a DefinitionId, &'a NamedDeclaration>;

/// Return the first oversized vector in an authored signature. Source lowering
/// has its declaration span here. Independently supplied records need the same
/// check before constructing binder tables or cloning the signature.
pub fn signature_limit(function: &FnDecl) -> Option<(&'static str, usize)> {
    let signature = &function.signature;
    [
        ("function parameters", signature.params.len()),
        (
            "function generic parameters",
            signature.generic_params.len(),
        ),
        ("function bounds", signature.bounds.len()),
    ]
    .into_iter()
    .find_map(|(resource, count)| {
        (count > MAX_NESTED_RECORDS).then_some((resource, MAX_NESTED_RECORDS))
    })
}

/// Check ownership, uniqueness, binder scopes, types and public declaration agreement.
/// Source-template completeness is a compiler obligation; supplied declarations do
/// not authenticate unavailable source. Public records cannot omit their inventory.
/// Cancellation and malformed/oversized records fail before publication.
pub fn validate<'a>(
    records: &'a [NamedDeclaration],
    public: &[PublicItem],
    module: &ModuleIdentity,
    cancel: &CancellationToken,
) -> Result<NamedDeclarationIndex<'a>, LayoutValidationError> {
    let invalid = LayoutValidationError::Invalid;
    let mut declarations = HashMap::new();
    for record in records {
        cancel
            .check()
            .map_err(|_| LayoutValidationError::Cancelled)?;
        let view = &record.declaration;
        let part = last_segment(view).ok_or_else(|| invalid.clone())?;
        if view.module() != module || declarations.insert(&record.declaration, record).is_some() {
            return Err(invalid);
        }
        let valid = match &record.contract {
            NamedContract::Function(function) => {
                if let Some((resource, limit)) = signature_limit(function) {
                    return Err(LayoutValidationError::Limit { resource, limit });
                }
                let mut owners = BTreeMap::<_, Vec<_>>::new();
                for parameter in &function.signature.generic_params {
                    let Some(owner) = parameter.owner.authored() else {
                        return Err(invalid);
                    };
                    owners.entry(owner).or_default().push(parameter.position);
                }
                let mut outer = Parameters::new();
                let mut valid = true;
                for (owner, positions) in owners {
                    valid &= positions.iter().copied().eq(0..positions.len())
                        && owner.contains(&record.declaration);
                    if owner != &record.declaration {
                        outer.extend(
                            positions
                                .into_iter()
                                .map(|position| (owner.clone(), position)),
                        );
                    }
                }
                let mut signature = function.clone();
                signature
                    .signature
                    .generic_params
                    .retain(|param| param.owner.authored() == Some(&record.declaration));
                let mut parent = (record.declaration).parent();
                let mut self_owner = None;
                while let Some(id) = parent {
                    if last_segment(id).is_some_and(|part| part.kind == DefinitionKind::Trait) {
                        self_owner = Some(id);
                        break;
                    }
                    parent = (id).parent();
                }
                valid && function_valid(&signature, &record.declaration, &outer, self_owner, cancel)
            }
            NamedContract::Constant(value) => {
                part.kind == DefinitionKind::Const
                    && part.name == value.name
                    && value.value.len() <= 64 * 1024 * 1024
                    && type_valid(&value.ty, &Parameters::new(), None, cancel)
            }
            NamedContract::Alias(value) => {
                part.kind == DefinitionKind::TypeAlias
                    && part.name == value.name
                    && part.occurrence == 0
                    && value.generic_params.len() <= MAX_NESTED_RECORDS
                    && value.bounds.len() <= MAX_NESTED_RECORDS
                    && parameters(
                        &value.generic_params,
                        &record.declaration,
                        &Parameters::new(),
                    )
                    .is_some_and(|params| {
                        bounds_valid(&value.bounds, &params, cancel)
                            && value.target.within_wire_limits()
                            && type_valid(&value.target, &params, None, cancel)
                    })
            }
            NamedContract::Implementation(value) => {
                part.kind == DefinitionKind::Impl
                    && view.depth() == 1
                    && value.generic_params.len() <= MAX_NESTED_RECORDS
                    && value.bounds.len() <= MAX_NESTED_RECORDS
                    && parameters(
                        &value.generic_params,
                        &record.declaration,
                        &Parameters::new(),
                    )
                    .is_some_and(|params| {
                        bounds_valid(&value.bounds, &params, cancel)
                            && type_valid(&value.receiver, &params, None, cancel)
                            && value.trait_type.as_ref().is_none_or(|ty| {
                                let TyKind::Trait(interface) = ty.kind() else {
                                    return false;
                                };
                                type_valid(ty, &params, None, cancel)
                                    && (!is_library_forwarding_trait(&interface.declaration)
                                        || library_forwarding_header_valid(
                                            &record.declaration,
                                            &value.generic_params,
                                            &value.receiver,
                                            interface,
                                            &value.bounds,
                                        ))
                            })
                    })
            }
        };
        cancel
            .check()
            .map_err(|_| LayoutValidationError::Cancelled)?;
        if !valid {
            return Err(invalid);
        }
    }
    for record in records {
        let parent = (record.declaration).parent();
        if let NamedContract::Function(method) = &record.contract
            && matches!(method.implementation, CallableImplementation::Native(_))
            && let Some(owner) = parent.filter(|id| id.kind() == Some(DefinitionKind::Impl))
        {
            let Some(NamedContract::Implementation(header)) =
                declarations.get(owner).map(|r| &r.contract)
            else {
                return Err(invalid);
            };
            if !method_context_valid(
                method,
                &header.receiver,
                header.trait_type.as_ref(),
                &header.generic_params,
                !header.bounds.is_empty(),
            ) {
                return Err(invalid);
            }
        }
    }
    let root = DefinitionId::root((module).clone()).ok();
    for item in public {
        let (kind, expected) = match item {
            PublicItem::Function(value) => (
                DefinitionKind::Function,
                NamedContract::Function(value.clone()),
            ),
            PublicItem::Const(value) => (
                DefinitionKind::Const,
                NamedContract::Constant(value.clone()),
            ),
            PublicItem::InterfaceTable(table) if table.key.is_bridge() => continue,
            PublicItem::InterfaceTable(table) => {
                let record = declarations
                    .get(table.key.authored().ok_or_else(|| invalid.clone())?)
                    .ok_or_else(|| invalid.clone())?;
                let NamedContract::Implementation(header) = &record.contract else {
                    return Err(invalid);
                };
                if header.generic_params != table.generic_params
                    || header.bounds != table.bounds
                    || header.receiver != table.for_type
                    || header.trait_type.as_ref() != Some(&table.trait_type)
                {
                    return Err(invalid);
                }
                continue;
            }
            PublicItem::InherentTable(table) => {
                let record = declarations
                    .get(&table.declaration)
                    .ok_or_else(|| invalid.clone())?;
                let NamedContract::Implementation(header) = &record.contract else {
                    return Err(invalid);
                };
                if header.generic_params != table.generic_params
                    || header.bounds != table.bounds
                    || header.receiver != table.for_type
                    || header.trait_type.is_some()
                {
                    return Err(invalid);
                }
                continue;
            }
            _ => continue,
        };
        let record = root
            .clone()
            .and_then(|root| (root).child(kind, item.name(), 0).ok())
            .and_then(|id| declarations.get(&id))
            .ok_or_else(|| invalid.clone())?;
        if record.visibility != Visibility::Public || record.contract != expected {
            return Err(invalid);
        }
    }
    Ok(declarations)
}

/// Check the applied declaration against the types of a MIR body.
/// Sema selects associated outputs. A projection can account for its own
/// subtree only. The enclosing type and other operands must still match.
/// Generated bodies without a named declaration are checked by their owner.
pub fn signature_matches(
    record: Option<&NamedDeclaration>,
    identity: &ConcreteFunctionIdentity,
    semantic: &impl FunctionTypeFacts,
    cancel: &CancellationToken,
) -> bool {
    let Some(record) = record else {
        return true;
    };
    let NamedContract::Function(function) = &record.contract else {
        return false;
    };
    applied_signature_matches(function, &[], identity, semantic, cancel)
}

/// Methods bind their enclosing impl parameters before their own. Apply the
/// same projection and concrete slot rules to both kinds of Script body.
pub(in crate::exec_types) fn applied_signature_matches(
    function: &FnDecl,
    owner: &[GenericParam],
    identity: &ConcreteFunctionIdentity,
    semantic: &impl FunctionTypeFacts,
    cancel: &CancellationToken,
) -> bool {
    let arguments = &identity.arguments;
    if arguments.len() != owner.len() + function.signature.generic_params.len()
        || function.signature.params.len() != semantic.params().len()
    {
        return false;
    }
    let mut substitution = TypeSubstitution::default();
    for (parameter, argument) in owner
        .iter()
        .chain(&function.signature.generic_params)
        .zip(arguments)
    {
        substitution.bind(&parameter.owner, parameter.position, argument);
    }
    let apply = |ty| substitution.apply(ty, cancel).ok();
    let matches = |(expected, actual): (Ty, &Ty)| {
        &expected == actual
            || matches_except_projections(&expected, actual, cancel).unwrap_or(false)
    };
    function
        .signature
        .params
        .iter()
        .enumerate()
        .all(|(index, parameter)| {
            apply(&parameter.ty)
                .zip(semantic.params().get(&index))
                .is_some_and(matches)
        })
        && apply(&function.signature.return_type)
            .zip(semantic.result())
            .is_some_and(matches)
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod projection_tests;
