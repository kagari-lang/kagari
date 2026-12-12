//! Concrete `Vec<T>` equality with live cursor semantics.

use std::ops::ControlFlow;

use kagari_runtime::{
    compact::{GenericAdapter, GenericCtx, GenericOutput, NativeFault},
    error::RuntimeError,
    native::bundled::{Binding, partial_eq_requirements},
};

use super::{BOOL, VEC, VecRef};

pub(super) fn binding() -> Binding {
    Binding::method(
        "impl<T> PartialEq for Vec<T> where T: PartialEq",
        "eq",
        compare(),
    )
    .with_requirements(|signature, catalog| {
        let item = signature
            .generic_params
            .first()
            .ok_or_else(|| RuntimeError::metadata_conflict("Vec item parameter"))?
            .as_type();
        partial_eq_requirements(catalog, vec![item])
    })
}

fn compare() -> GenericAdapter {
    GenericAdapter::plain(&[VEC, VEC], BOOL, |cx| {
        let equal = equal(cx)?;
        cx.scalar(equal).map(GenericOutput::Value)
    })
}

fn equal(cx: &mut GenericCtx<'_, '_>) -> Result<bool, NativeFault> {
    let left = VecRef::argument(cx, 0)?;
    let right = VecRef::argument(cx, 1)?;
    if left.len(cx)? != right.len(cx)? {
        return Ok(false);
    }
    let left_revision = left.revision(cx)?;
    let right_revision = right.revision(cx)?;
    let mut index = 0;
    loop {
        cx.check_cancel()?;
        let step = cx.with_temp_scope(|step| {
            // The final empty reads still validate revisions, left before right.
            let a = left.get_at_revision(step, index, left_revision)?;
            let b = right.get_at_revision(step, index, right_revision)?;
            match (a, b) {
                (Some(a), Some(b)) => {
                    let result = step.invoke_selected(0, &[&a, &b])?;
                    if step.read_scalar::<bool>(&result)? {
                        Ok(ControlFlow::Continue(()))
                    } else {
                        Ok(ControlFlow::Break(false))
                    }
                }
                (None, None) => Ok(ControlFlow::Break(true)),
                _ => Ok(ControlFlow::Break(false)),
            }
        })?;
        if let ControlFlow::Break(equal) = step {
            return Ok(equal);
        }
        index += 1;
    }
}
