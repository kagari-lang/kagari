//! Element callbacks for equality and debug formatting in logical deque order.

use std::ops::ControlFlow;

use kagari_runtime::{
    compact::{
        GenericCtx, GenericNativeFn, GenericOutput, GenericParam, GenericResult, NativeFault,
    },
    error::RuntimeError,
    native::bundled::{Binding, partial_eq_requirements},
};
use kagari_types::scalar::BuiltinType;

use crate::collections::{STRING, debug_requirements, method};

use super::{DEQUE, get_at_revision, owner};

pub(super) fn equality_binding() -> Binding {
    method::<Equal>("impl<T> PartialEq for VecDeque<T> where T: PartialEq", "eq").with_requirements(
        |signature, catalog| {
            let item = signature
                .generic_params
                .first()
                .ok_or_else(|| RuntimeError::metadata_conflict("VecDeque item parameter"))?
                .as_type();
            partial_eq_requirements(catalog, vec![item])
        },
    )
}

pub(super) fn debug_binding() -> Binding {
    method::<Debug>("impl<T> Debug for VecDeque<T> where T: Debug", "debug")
        .with_requirements(debug_requirements)
}

struct Equal;

impl GenericNativeFn for Equal {
    const PARAMETERS: &'static [GenericParam] = &[DEQUE, DEQUE];
    const RESULT: GenericResult = GenericResult::Value(GenericParam::Builtin(BuiltinType::Bool));

    fn call<'a>(cx: &mut GenericCtx<'a, '_>) -> Result<GenericOutput<'a>, NativeFault> {
        let equal = equal(cx)?;
        cx.scalar(equal).map(GenericOutput::Value)
    }
}

fn equal(cx: &mut GenericCtx<'_, '_>) -> Result<bool, NativeFault> {
    let (left, left_lane) = owner(cx)?;
    let right = cx.arg(1)?;
    let right_lane = cx.ring_lane(&right, 0)?;
    if cx.ring_len::<()>(&left, left_lane)? != cx.ring_len::<()>(&right, right_lane)? {
        return Ok(false);
    }
    let left_revision = cx.ring_revision::<()>(&left, left_lane)?;
    let right_revision = cx.ring_revision::<()>(&right, right_lane)?;
    let mut index = 0;
    loop {
        cx.check_cancel()?;
        let step = cx.with_temp_scope(|step| {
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

struct Debug;

impl GenericNativeFn for Debug {
    const PARAMETERS: &'static [GenericParam] = &[DEQUE];
    const RESULT: GenericResult = STRING;

    fn call<'a>(cx: &mut GenericCtx<'a, '_>) -> Result<GenericOutput<'a>, NativeFault> {
        let (owner, lane) = owner(cx)?;
        let revision = cx.ring_revision::<()>(&owner, lane)?;
        cx.with_string_builder(|builder| {
            let mut index = 0;
            loop {
                builder.check_cancel()?;
                let rendered = builder.with_temp_scope(|step| {
                    let Some(item) = get_at_revision(step, &owner, lane, index, revision)? else {
                        return Ok(false);
                    };
                    let text = step.invoke_selected(0, &[&item])?;
                    step.append_text(if index == 0 { "[" } else { ", " })?;
                    step.append_string(&text)?;
                    Ok(true)
                })?;
                if !rendered {
                    break;
                }
                index += 1;
            }
            builder.append_text(if index == 0 { "[]" } else { "]" })
        })
        .map(GenericOutput::Value)
    }
}
