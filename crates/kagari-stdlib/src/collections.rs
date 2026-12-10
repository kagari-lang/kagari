//! Bind the authored collection storage operations and length-contract trap.

mod deque;
mod hash;
mod vec;

use std::convert::Infallible;

use kagari_runtime::{
    compact::{GenericNativeFn, GenericParam, GenericResult, NativeCtx, NativeFault, NativeFn},
    native::bundled::{
        Binding, CompactBinding, NativeResult, RequirementCatalog, StorageBinding,
        debug_requirement,
    },
};
use kagari_types::{
    declaration::FnSignatureCore, language::operation::NativeCallableRequirement,
    scalar::BuiltinType,
};

const UNIT: GenericResult = GenericResult::Value(GenericParam::Builtin(BuiltinType::Unit));
const STRING: GenericResult = GenericResult::Value(GenericParam::Builtin(BuiltinType::String));

fn debug_requirements(
    signature: &FnSignatureCore,
    catalog: &RequirementCatalog,
) -> NativeResult<Vec<NativeCallableRequirement>> {
    signature
        .generic_params
        .iter()
        .map(|param| debug_requirement(catalog, param.as_type()))
        .collect()
}

fn function<N: GenericNativeFn>(name: &str) -> Binding {
    Binding::function(name, CompactBinding::generic::<N>())
}

fn method<N: GenericNativeFn>(header: &str, name: &str) -> Binding {
    Binding::method(header, name, CompactBinding::generic::<N>())
}

const fn mutation_result(owner: GenericParam, fluent: bool) -> GenericResult {
    if fluent {
        GenericResult::Value(owner)
    } else {
        UNIT
    }
}

pub(crate) fn storage() -> Vec<StorageBinding> {
    let [map, set] = hash::storage();
    vec![vec::storage(), map, set, deque::storage()]
}

pub(crate) fn source_bindings(bindings: &mut Vec<Binding>) {
    vec::source_bindings(bindings);
    hash::source_bindings(bindings);
    deque::source_bindings(bindings);
    bindings.push(Binding::function(
        "inconsistent_collection_length",
        CompactBinding::typed::<InconsistentCollectionLength>(),
    ));
}

struct InconsistentCollectionLength;

impl NativeFn for InconsistentCollectionLength {
    type Args = ();
    type Output = Infallible;

    fn call(_: &mut NativeCtx<'_, '_>, (): ()) -> Result<Infallible, NativeFault> {
        Err(NativeFault::Failed(
            "collection iteration differs from its declared length",
        ))
    }
}
