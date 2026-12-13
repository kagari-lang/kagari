//! Bounded source-independent validation of authored declaration contracts.

use crate::declarations::{
    callable::CallableImplementation, native::method_context_valid, verify::function_valid,
};
use crate::exec_types::identity::last_segment;
use crate::{
    decode_limits::{MAX_NESTED_RECORDS, MAX_TABLE_RECORDS},
    exec_types::{
        ConcreteFunctionIdentity, PublicItem,
        named::{NamedContract, NamedDeclaration},
        proofs::ProofCatalog,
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
    ownership::trait_impl_orphan_error,
    ty::{
        Ty, TyKind,
        matching::impl_headers_overlap,
        substitution::TypeSubstitution,
        validation::{Parameters, bounds_valid, parameters, type_valid},
    },
    visibility::Visibility,
};
use std::collections::{BTreeMap, HashMap};

/// Declaration signature checking before and after dependency proof admission.
#[derive(Clone, Copy)]
pub enum SignatureScope<'a, 'catalog> {
    /// Check local shape and bindings; applied projections require linked proofs.
    Local,
    /// Normalize projections through the caller's admitted dependency closure.
    Linked(&'a ProofCatalog<'catalog>),
}

impl SignatureScope<'_, '_> {
    fn matches(self, expected: &Ty, actual: &Ty, cancel: &CancellationToken) -> bool {
        if expected == actual {
            return true;
        }
        match self {
            Self::Local => expected.contains_projection(),
            Self::Linked(catalog) => {
                catalog
                    .normalize(expected, cancel)
                    .ok()
                    .is_some_and(|expected| {
                        catalog.normalize(actual, cancel).ok().as_ref() == Some(&expected)
                    })
            }
        }
    }
}

/// Check ownership, uniqueness, binder scopes, types and public declaration agreement.
/// Source-template completeness is a compiler obligation; supplied declarations do
/// not authenticate unavailable source. Public records cannot omit their inventory.
/// Cancellation and malformed/oversized records fail before publication.
pub fn validate(
    records: &[NamedDeclaration],
    public: &[PublicItem],
    module: &ModuleIdentity,
    cancel: &CancellationToken,
) -> Result<(), LayoutValidationError> {
    let invalid = LayoutValidationError::Invalid;
    if records.len() > MAX_TABLE_RECORDS {
        return Err(LayoutValidationError::Limit {
            resource: "named declarations",
            limit: MAX_TABLE_RECORDS,
        });
    }
    let mut declarations = HashMap::new();
    for record in records {
        cancel
            .check()
            .map_err(|_| LayoutValidationError::Cancelled)?;
        let view = &record.declaration;
        let part = last_segment(view).ok_or_else(|| invalid.clone())?;
        if view.module() != module
            || declarations
                .insert(record.declaration.clone(), record)
                .is_some()
        {
            return Err(invalid);
        }
        let valid = match &record.contract {
            NamedContract::Function(function) => {
                let mut owners = BTreeMap::<_, Vec<_>>::new();
                for parameter in &function.signature.generic_params {
                    let Some(owner) = parameter.owner.authored() else {
                        return Err(invalid);
                    };
                    owners.entry(owner).or_default().push(parameter.position);
                }
                let mut outer = Parameters::new();
                let mut valid = function.signature.params.len() <= MAX_NESTED_RECORDS
                    && function.signature.generic_params.len() <= MAX_NESTED_RECORDS
                    && function.signature.bounds.len() <= MAX_NESTED_RECORDS;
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
                                    && trait_impl_orphan_error(
                                        module,
                                        &interface.declaration,
                                        &value.receiver,
                                        &interface.arguments,
                                    )
                                    .is_none()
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
    let mut locals = HashMap::new();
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
        let local = matches!(&record.contract, NamedContract::Function(_))
            && parent.is_some_and(|id| {
                last_segment(id).is_some_and(|part| {
                    matches!(
                        part.kind,
                        DefinitionKind::Function
                            | DefinitionKind::Method
                            | DefinitionKind::Static
                            | DefinitionKind::Const
                    )
                })
            });
        if local {
            let NamedContract::Function(function) = &record.contract else {
                unreachable!()
            };
            locals
                .entry((parent.unwrap(), function.signature.name.as_str()))
                .or_insert_with(Vec::new)
                .push(record);
        } else if record.ambiguous_local_body.is_some() {
            return Err(invalid);
        }
    }
    for group in locals.values() {
        let body = &group[0].ambiguous_local_body;
        if (group.len() > 1) != body.is_some()
            || body
                .as_ref()
                .is_some_and(|body| body.is_empty() || body.len() > 64 * 1024 * 1024)
            || group
                .iter()
                .any(|record| &record.ambiguous_local_body != body)
        {
            return Err(invalid);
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
    validate_impl_coherence(records, cancel)
}

/// Compare authored headers in one admitted identity space, not dispatch instances,
/// inherited views or intrinsic bridges. Bounds and associated outputs cannot make
/// overlapping impl inputs disjoint. Call after validating individual records.
pub(super) fn validate_impl_coherence(
    records: &[NamedDeclaration],
    cancel: &CancellationToken,
) -> Result<(), LayoutValidationError> {
    let mut by_trait = HashMap::<_, Vec<(&Ty, &[Ty])>>::new();
    let mut comparisons = MAX_TABLE_RECORDS;
    for record in records {
        cancel
            .check()
            .map_err(|_| LayoutValidationError::Cancelled)?;
        let NamedContract::Implementation(header) = &record.contract else {
            continue;
        };
        let Some(TyKind::Trait(interface)) = (header.trait_type).as_ref().map(Ty::kind) else {
            continue;
        };
        let prior = by_trait.entry(interface.declaration.clone()).or_default();
        for &(receiver, arguments) in prior.iter() {
            cancel
                .check()
                .map_err(|_| LayoutValidationError::Cancelled)?;
            comparisons = comparisons
                .checked_sub(1)
                .ok_or(LayoutValidationError::Limit {
                    resource: "impl header comparisons",
                    limit: MAX_TABLE_RECORDS,
                })?;
            if impl_headers_overlap(receiver, arguments, &header.receiver, &interface.arguments) {
                return Err(LayoutValidationError::Invalid);
            }
        }
        prior.push((&header.receiver, &interface.arguments));
    }
    Ok(())
}

/// Check a claimed named implementation against its checked applied signature.
/// Generated bodies absent from this inventory retain their existing verifier;
/// absence does not confer named/current-callable authority. Specialized receiver
/// arguments precede shared entry symbols, whose body-owned positions are retained
/// rather than shifted by the specialized prefix. Executable witness requirements
/// must be a weakening of instantiated authored function and exact ancestor
/// function/impl bounds; an unrelated implementation never adds authority.
/// Bound records/constraints may be reordered or deduplicated and unused requirements
/// omitted. Generic binder order stays exact. Scope and forwarded-operation validity
/// remain with the body verifier.
pub fn signature_matches(
    scope: SignatureScope<'_, '_>,
    records: &[NamedDeclaration],
    identity: &ConcreteFunctionIdentity,
    semantic: &impl FunctionTypeFacts,
    cancel: &CancellationToken,
) -> bool {
    signature_matches_with_lookup(scope, identity, semantic, cancel, &|id| {
        records.iter().find(|record| record.declaration == id)
    })
}

pub(super) fn signature_matches_with_lookup<'a>(
    scope: SignatureScope<'_, '_>,
    identity: &ConcreteFunctionIdentity,
    semantic: &impl FunctionTypeFacts,
    cancel: &CancellationToken,
    lookup: &impl Fn(DefinitionId) -> Option<&'a NamedDeclaration>,
) -> bool {
    let Some(record) = lookup(identity.declaration.clone()) else {
        return true;
    };
    let NamedContract::Function(function) = &record.contract else {
        return false;
    };
    let arguments = &identity.arguments;
    if arguments.len() != function.signature.generic_params.len()
        || function.signature.params.len() != semantic.params().len()
    {
        return false;
    }
    let mut substitution = TypeSubstitution::default();
    for (parameter, argument) in function.signature.generic_params.iter().zip(arguments) {
        substitution.bind(&parameter.owner, parameter.position, argument);
    }
    let apply = |ty| substitution.apply(ty, cancel).ok();
    function
        .signature
        .params
        .iter()
        .enumerate()
        .all(|(index, parameter)| {
            apply(&parameter.ty)
                .zip(semantic.params().get(&index))
                .is_some_and(|(expected, actual)| scope.matches(&expected, actual, cancel))
        })
        && apply(&function.signature.return_type)
            .zip(semantic.result())
            .is_some_and(|(expected, actual)| scope.matches(&expected, actual, cancel))
}

#[cfg(test)]
mod tests;

#[cfg(test)]
mod projection_tests;
