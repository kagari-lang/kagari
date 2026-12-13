//! Bind the length-contract trap used by Script collections.

use std::convert::Infallible;

use kagari_runtime::{
    compact::{NativeCtx, NativeFault, NativeFn, typed},
    native::bundled::NativeModule,
};

pub(crate) fn register(m: &mut NativeModule) {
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
