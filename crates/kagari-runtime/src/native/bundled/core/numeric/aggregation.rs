//! Resolve ordered callable requirements for checked numeric reductions.
use std::collections::BTreeMap;

use crate::{
    error::RuntimeError,
    native::bundled::{NativeResult, RequirementCatalog, core::identity},
};
use kagari_types::{
    declaration::FnSignatureCore,
    language::operation::NativeCallableRequirement,
    ty::{NominalTy, Ty},
};

pub(super) fn requirements(
    function: &FnSignatureCore,
    catalog: &RequirementCatalog,
) -> NativeResult<Vec<NativeCallableRequirement>> {
    let [source] = function.params.as_slice() else {
        return Err(invalid());
    };
    let item = &function.return_type;
    let iterable = catalog.trait_reference(&identity::trait_id("Iterable"))?;
    let iterator = catalog.trait_reference(&identity::trait_id("Iterator"))?;
    let iterable_id = iterable.id();
    let iterator_id = iterator.id();
    let iterable_item = iterable.associated_type("Item")?;
    let iterable_bound = function
        .bounds
        .iter()
        .filter(|bound| bound.ty == source.ty)
        .flat_map(|bound| &bound.constraints)
        .find(|bound| {
            bound.declaration == iterable_id
                && bound.associated_types.get(&iterable_item) == Some(item)
        })
        .ok_or_else(|| {
            RuntimeError::metadata_conflict("numeric reduction requires Iterable<Item = result>")
        })?;

    let iterator_item = iterator.associated_type("Item")?;
    let iterator_bound = NominalTy {
        declaration: iterator_id,
        arguments: vec![],
        associated_types: BTreeMap::from([(iterator_item, item.clone())]),
    };

    // The callback selects iter at slot 0 and next at slot 1.
    Ok(vec![
        NativeCallableRequirement {
            receiver: source.ty.clone(),
            interface: iterable_bound.clone(),
            member: iterable.method("iter")?,
            arguments: vec![],
        },
        NativeCallableRequirement {
            receiver: Ty::interface(iterator_bound.clone()),
            interface: iterator_bound,
            member: iterator.method("next")?,
            arguments: vec![],
        },
    ])
}

fn invalid() -> RuntimeError {
    RuntimeError::module_validation("foundation construction contract")
}
