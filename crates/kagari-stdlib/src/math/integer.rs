use kagari_runtime::{
    compact::{NativeCtx, NativeFault, NativeFn},
    native::bundled::{Binding, CompactBinding},
};

const MAGNITUDE_OVERFLOW: &str = "i64::MIN has no representable i64 magnitude";
const LCM_OVERFLOW: &str = "least common multiple exceeds u64";

pub(super) fn source_bindings(bindings: &mut Vec<Binding>) {
    bindings.extend([
        Binding::function("gcd", CompactBinding::typed::<Gcd>()),
        Binding::function("lcm", CompactBinding::typed::<Lcm>()),
    ]);
}

struct Gcd;

impl NativeFn for Gcd {
    type Args = (i64, i64);
    type Output = u64;

    fn call(_: &mut NativeCtx<'_, '_>, (left, right): Self::Args) -> Result<u64, NativeFault> {
        let (left, right) = magnitudes(left, right)?;
        Ok(gcd(left, right))
    }
}

struct Lcm;

impl NativeFn for Lcm {
    type Args = (i64, i64);
    type Output = u64;

    fn call(_: &mut NativeCtx<'_, '_>, (left, right): Self::Args) -> Result<u64, NativeFault> {
        let (left, right) = magnitudes(left, right)?;
        if left == 0 || right == 0 {
            return Ok(0);
        }
        (left / gcd(left, right))
            .checked_mul(right)
            .ok_or(NativeFault::Failed(LCM_OVERFLOW))
    }
}

fn magnitudes(left: i64, right: i64) -> Result<(u64, u64), NativeFault> {
    if left == i64::MIN || right == i64::MIN {
        return Err(NativeFault::Failed(MAGNITUDE_OVERFLOW));
    }
    Ok((left.unsigned_abs(), right.unsigned_abs()))
}

fn gcd(mut left: u64, mut right: u64) -> u64 {
    while right != 0 {
        (left, right) = (right, left % right);
    }
    left
}
