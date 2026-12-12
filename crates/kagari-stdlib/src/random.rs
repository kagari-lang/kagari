//! Explicitly seeded, edge-free state for the authored `std::random` module.

#[cfg(test)]
mod tests;

use std::num::NonZeroU64;

use kagari_runtime::{
    compact::{
        GenericAdapter, GenericCtx, GenericLane, GenericOutput, GenericParam, GenericResult,
        NativeFault, NativeTarget, Scalar,
    },
    native::bundled::{NativeModule, StorageBinding},
    native_data,
};
use kagari_types::scalar::BuiltinType;

const RNG_TARGET: NativeTarget = NativeTarget::new("kagari-std", &["random"], "Rng");
const RNG: GenericParam = GenericParam::Managed {
    target: RNG_TARGET,
    arguments: &[],
};
const U64: GenericParam = GenericParam::Builtin(BuiltinType::U64);
const I64: GenericParam = GenericParam::Builtin(BuiltinType::I64);
const INVALID_RANGE: NativeFault = NativeFault::Failed("Rng range requires min < max");

native_data! {
    struct State { words: [u64; 4] }
}

impl State {
    fn from_seed(mut seed: u64) -> Self {
        // SplitMix64 reference: https://prng.di.unimi.it/splitmix64.c
        let words = [(); 4].map(|()| {
            seed = seed.wrapping_add(0x9e37_79b9_7f4a_7c15);
            let mut z = seed;
            z = (z ^ (z >> 30)).wrapping_mul(0xbf58_476d_1ce4_e5b9);
            z = (z ^ (z >> 27)).wrapping_mul(0x94d0_49bb_1331_11eb);
            z ^ (z >> 31)
        });
        Self { words }
    }

    fn next_u64(&mut self) -> u64 {
        // Xoshiro256++ reference: https://prng.di.unimi.it/xoshiro256plusplus.c
        let [s0, s1, s2, s3] = self.words;
        let result = s0.wrapping_add(s3).rotate_left(23).wrapping_add(s0);
        let s2 = s2 ^ s0;
        let s3 = s3 ^ s1;
        self.words = [s0 ^ s3, s1 ^ s2, s2 ^ (s1 << 17), s3.rotate_left(45)];
        result
    }

    fn sample_below(
        mut self,
        bound: NonZeroU64,
        mut check_cancel: impl FnMut() -> Result<(), NativeFault>,
    ) -> Result<(Self, u64), NativeFault> {
        let bound = bound.get();
        // The accepted suffix has a length divisible by bound.
        let threshold = bound.wrapping_neg() % bound;
        loop {
            check_cancel()?;
            let word = self.next_u64();
            if word >= threshold {
                return Ok((self, word % bound));
            }
        }
    }

    fn range_i64(
        self,
        min: i64,
        max: i64,
        check_cancel: impl FnMut() -> Result<(), NativeFault>,
    ) -> Result<(Self, i64), NativeFault> {
        let span = NonZeroU64::new(max.abs_diff(min))
            .filter(|_| min < max)
            .ok_or(INVALID_RANGE)?;
        let (state, offset) = self.sample_below(span, check_cancel)?;
        // The sum is in [min, max), including when the offset exceeds i64::MAX.
        let result = (i128::from(min) + i128::from(offset)) as i64;
        Ok((state, result))
    }
}

pub(crate) fn register(m: &mut NativeModule) {
    // The bundled checked storage API requires a lane. This Unit lane stays empty;
    // the entire stream state is in the fixed-size payload.
    m.storage(StorageBinding::generic::<State>(
        RNG_TARGET,
        &[GenericLane::Scalar(BuiltinType::Unit)],
    ));

    let header = "impl Rng";
    m.method(header, "from_seed", from_seed());
    m.method(header, "next_u64", next_u64());
    m.method(header, "next_f64", next_f64());
    m.method(header, "next_bool", next_bool());
    m.method(header, "range_i64", range_i64());
    m.method(header, "sample_below", sample_below());
}

fn advance<'a, T: Scalar>(
    cx: &mut GenericCtx<'a, '_>,
    generate: impl FnOnce(State, &GenericCtx<'_, '_>) -> Result<(State, T), NativeFault>,
) -> Result<GenericOutput<'a>, NativeFault> {
    let owner = cx.arg(0)?;
    let owner = cx.bind_storage::<State>(&owner, 1)?;
    let state = cx.read(&owner, |state| *state)?;
    let (next, result) = generate(state, cx)?;
    let result = cx.scalar(result)?;
    cx.check_cancel()?;
    cx.edit(&owner, |state| *state = next)?;
    Ok(GenericOutput::Value(result))
}

fn advance_one<'a, T: Scalar>(
    cx: &mut GenericCtx<'a, '_>,
    project: impl FnOnce(u64) -> T,
) -> Result<GenericOutput<'a>, NativeFault> {
    advance(cx, |mut state, _| {
        let word = state.next_u64();
        Ok((state, project(word)))
    })
}

fn unit_f64(word: u64) -> f64 {
    (word >> 11) as f64 * (1.0 / (1u64 << 53) as f64)
}

fn most_significant_bit(word: u64) -> bool {
    word >> 63 != 0
}

fn from_seed() -> GenericAdapter {
    GenericAdapter::plain(&[U64], GenericResult::Value(RNG), |cx| {
        let seed = cx.scalar_arg(0)?;
        cx.alloc(State::from_seed(seed)).map(GenericOutput::Value)
    })
}

fn next_u64() -> GenericAdapter {
    GenericAdapter::plain(&[RNG], GenericResult::Value(U64), |cx| {
        advance_one(cx, |word| word)
    })
}

fn next_f64() -> GenericAdapter {
    GenericAdapter::plain(
        &[RNG],
        GenericResult::Value(GenericParam::Builtin(BuiltinType::F64)),
        |cx| advance_one(cx, unit_f64),
    )
}

fn next_bool() -> GenericAdapter {
    GenericAdapter::plain(
        &[RNG],
        GenericResult::Value(GenericParam::Builtin(BuiltinType::Bool)),
        |cx| advance_one(cx, most_significant_bit),
    )
}

fn range_i64() -> GenericAdapter {
    GenericAdapter::plain(&[RNG, I64, I64], GenericResult::Value(I64), |cx| {
        let min = cx.scalar_arg(1)?;
        let max = cx.scalar_arg(2)?;
        advance(cx, |state, cx| {
            state.range_i64(min, max, || cx.check_cancel())
        })
    })
}

fn sample_below() -> GenericAdapter {
    GenericAdapter::plain(&[RNG, U64], GenericResult::Value(U64), |cx| {
        let bound = NonZeroU64::new(cx.scalar_arg(1)?)
            .ok_or(NativeFault::Failed("Rng sample bound must be nonzero"))?;
        advance(cx, |state, cx| {
            state.sample_below(bound, || cx.check_cancel())
        })
    })
}
