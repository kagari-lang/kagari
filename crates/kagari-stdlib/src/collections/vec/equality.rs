//! Concrete `Vec<T>` equality with live cursor semantics.

use std::ops::ControlFlow;

use kagari_runtime::{
    compact::{
        GenericCtx, GenericNativeFn, GenericOutput, GenericParam, GenericResult, NativeFault,
    },
    error::RuntimeError,
    native::bundled::{Binding, partial_eq_requirements},
};

use crate::collections::method;

use super::{BOOL, VEC, get_at_revision, owner};

pub(super) fn binding() -> Binding {
    method::<Equal>("impl<T> PartialEq for Vec<T> where T: PartialEq", "eq").with_requirements(
        |signature, catalog| {
            let item = signature
                .generic_params
                .first()
                .ok_or_else(|| RuntimeError::metadata_conflict("Vec item parameter"))?
                .as_type();
            partial_eq_requirements(catalog, vec![item])
        },
    )
}

struct Equal;

impl GenericNativeFn for Equal {
    const PARAMETERS: &'static [GenericParam] = &[VEC, VEC];
    const RESULT: GenericResult = BOOL;

    fn call<'a>(cx: &mut GenericCtx<'a, '_>) -> Result<GenericOutput<'a>, NativeFault> {
        let equal = equal(cx)?;
        cx.scalar(equal).map(GenericOutput::Value)
    }
}

fn equal(cx: &mut GenericCtx<'_, '_>) -> Result<bool, NativeFault> {
    let (left, left_lane) = owner(cx)?;
    let right = cx.arg(1)?;
    let right_lane = cx.lane(&right, 0)?;
    if cx.len::<()>(&left, left_lane)? != cx.len::<()>(&right, right_lane)? {
        return Ok(false);
    }
    let left_revision = cx.revision::<()>(&left)?;
    let right_revision = cx.revision::<()>(&right)?;
    let mut index = 0;
    loop {
        cx.check_cancel()?;
        let step = cx.with_temp_scope(|step| {
            // The final empty reads still validate revisions, left before right.
            let a = get_at_revision(step, &left, left_lane, index, left_revision)?;
            let b = get_at_revision(step, &right, right_lane, index, right_revision)?;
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
