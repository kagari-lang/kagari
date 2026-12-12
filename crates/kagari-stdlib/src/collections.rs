//! Bind the authored collection storage operations and length-contract trap.

mod deque;
pub(crate) mod hash;
pub(crate) mod vec;

use std::convert::Infallible;

use kagari_runtime::{
    compact::{GenericParam, GenericResult, NativeCtx, NativeFault, NativeFn, typed},
    native::bundled::{NativeModule, NativeResult, RequirementCatalog, debug_requirement},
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

const fn mutation_result(owner: GenericParam, fluent: bool) -> GenericResult {
    if fluent {
        GenericResult::Value(owner)
    } else {
        UNIT
    }
}

pub(crate) fn register(m: &mut NativeModule) {
    vec::register(m);
    hash::register(m);
    deque::register(m);
    m.function(
        "inconsistent_collection_length",
        typed::<InconsistentCollectionLength>(),
    );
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
