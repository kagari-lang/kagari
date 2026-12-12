//! Element callbacks for equality and debug formatting in logical deque order.

use std::ops::ControlFlow;

use kagari_runtime::{
    compact::{
        GenericAdapter, GenericCtx, GenericOutput, GenericParam, GenericResult, NativeFault,
    },
    error::RuntimeError,
    native::bundled::{Binding, partial_eq_requirements},
};
use kagari_types::scalar::BuiltinType;

use crate::collections::{STRING, debug_requirements};

use super::{DEQUE, DequeRef};

pub(super) fn equality_binding() -> Binding {
    Binding::method(
        "impl<T> PartialEq for VecDeque<T> where T: PartialEq",
        "eq",
        compare(),
    )
    .with_requirements(|signature, catalog| {
        let item = signature
            .generic_params
            .first()
            .ok_or_else(|| RuntimeError::metadata_conflict("VecDeque item parameter"))?
            .as_type();
        partial_eq_requirements(catalog, vec![item])
    })
}

pub(super) fn debug_binding() -> Binding {
    Binding::method(
        "impl<T> Debug for VecDeque<T> where T: Debug",
        "debug",
        format_debug(),
    )
    .with_requirements(debug_requirements)
}

fn compare() -> GenericAdapter {
    GenericAdapter::plain(
        &[DEQUE, DEQUE],
        GenericResult::Value(GenericParam::Builtin(BuiltinType::Bool)),
        |cx| {
            let equal = equal(cx)?;
            cx.scalar(equal).map(GenericOutput::Value)
        },
    )
}

fn equal(cx: &mut GenericCtx<'_, '_>) -> Result<bool, NativeFault> {
    let left = DequeRef::argument(cx, 0)?;
    let right = DequeRef::argument(cx, 1)?;
    if left.len(cx)? != right.len(cx)? {
        return Ok(false);
    }
    let left_revision = left.revision(cx)?;
    let right_revision = right.revision(cx)?;
    let mut index = 0;
    loop {
        cx.check_cancel()?;
        let step = cx.with_temp_scope(|step| {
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

fn format_debug() -> GenericAdapter {
    GenericAdapter::plain(&[DEQUE], STRING, |cx| {
        let owner = DequeRef::argument(cx, 0)?;
        let revision = owner.revision(cx)?;
        cx.with_string_builder(|builder| {
            let mut index = 0;
            loop {
                builder.check_cancel()?;
                let rendered = builder.with_temp_scope(|step| {
                    let Some(item) = owner.get_at_revision(step, index, revision)? else {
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
    })
}
