//! Fixed-size digest kernels. No input borrow or Rust state crosses a call.

use crc32fast::hash as crc32;
use kagari_runtime::{
    compact::{
        Converted, ManagedOutput, NativeArray, NativeCtx, NativeFault, NativeFn, NativeRef, typed,
    },
    native::bundled::NativeModule,
};
use sha2::{
    Digest, Sha256,
    digest::common::hazmat::{SerializableState, SerializedState},
};

type Bytes = NativeArray<u8>;
type Input<'call> = NativeRef<'call, Bytes>;
type Output = ManagedOutput<Converted<Vec<u8>>>;

pub(crate) fn register(module: &mut NativeModule) {
    module.function("crc32", typed::<Crc32>());
    module.function("sha256", typed::<Hash>());
    module.function("initial", typed::<Initial>());
    module.function("append", typed::<Append>());
    module.function("snapshot", typed::<Snapshot>());
}

struct Crc32;

impl NativeFn for Crc32 {
    type Args = (Bytes,);
    type Output = u32;

    fn call<'call>(
        cx: &mut NativeCtx<'call, '_>,
        (input,): (Input<'call>,),
    ) -> Result<u32, NativeFault> {
        Ok(crc32(cx.bytes(&input)?))
    }
}

struct Hash;

impl NativeFn for Hash {
    type Args = (Bytes,);
    type Output = Output;

    fn call<'call>(
        cx: &mut NativeCtx<'call, '_>,
        (input,): (Input<'call>,),
    ) -> Result<Output, NativeFault> {
        let digest = Sha256::digest(cx.bytes(&input)?);
        cx.encode_value(digest.to_vec())
    }
}

struct Initial;

impl NativeFn for Initial {
    type Args = ();
    type Output = Output;

    fn call(cx: &mut NativeCtx<'_, '_>, (): ()) -> Result<Output, NativeFault> {
        cx.encode_value(Sha256::new().serialize().to_vec())
    }
}

fn restore(bytes: &[u8]) -> Result<Sha256, NativeFault> {
    const INVALID: NativeFault = NativeFault::Failed("invalid SHA-256 stream state");
    let state: &SerializedState<Sha256> = bytes.try_into().map_err(|_| INVALID)?;
    Sha256::deserialize(state).map_err(|_| INVALID)
}

struct Append;

impl NativeFn for Append {
    type Args = (Bytes, Bytes);
    type Output = Output;

    fn call<'call>(
        cx: &mut NativeCtx<'call, '_>,
        (state, input): (Input<'call>, Input<'call>),
    ) -> Result<Output, NativeFault> {
        let mut hasher = restore(cx.bytes(&state)?)?;
        hasher.update(cx.bytes(&input)?);
        cx.encode_value(hasher.serialize().to_vec())
    }
}

struct Snapshot;

impl NativeFn for Snapshot {
    type Args = (Bytes,);
    type Output = Output;

    fn call<'call>(
        cx: &mut NativeCtx<'call, '_>,
        (state,): (Input<'call>,),
    ) -> Result<Output, NativeFault> {
        let hasher = restore(cx.bytes(&state)?)?;
        cx.encode_value(hasher.finalize().to_vec())
    }
}
