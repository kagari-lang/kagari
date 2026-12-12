//! Concrete hash equality uses the right table's checked lookup policy.

use std::ops::ControlFlow;

use kagari_runtime::{
    compact::{GenericAdapter, GenericCtx, GenericOutput, NativeFault},
    native::bundled::Binding,
};

use crate::collections::hash::table::Table;

use super::{BOOL, owner_param, probe_requirements};

const MAP_EQ_IMPL: &str = "impl<K, V> PartialEq for HashMap<K, V> where K: Eq + Hash, V: PartialEq";
const SET_EQ_IMPL: &str = "impl<T> PartialEq for HashSet<T> where T: Eq + Hash";
const VALUE_EQ_CALLBACK: usize = 2;

pub(super) fn binding<const MAP: bool>() -> Binding {
    let header = if MAP { MAP_EQ_IMPL } else { SET_EQ_IMPL };
    Binding::method(header, "eq", compare::<MAP>()).with_requirements(probe_requirements::<MAP>)
}

fn compare<const MAP: bool>() -> GenericAdapter {
    GenericAdapter::plain(
        const { &[owner_param(MAP), owner_param(MAP)] },
        BOOL,
        |cx| {
            let equal = equal::<MAP>(cx)?;
            cx.scalar(equal).map(GenericOutput::Value)
        },
    )
}

fn equal<const MAP: bool>(cx: &mut GenericCtx<'_, '_>) -> Result<bool, NativeFault> {
    let left = Table::new(cx, MAP)?;
    let right_owner = cx.arg(1)?;
    let right = Table::from_owner(cx, right_owner, MAP)?;
    if left.len(cx)? != right.len(cx)? {
        return Ok(false);
    }
    let revision = left.revision(cx)?;
    let mut index = 0;
    loop {
        cx.check_cancel()?;
        let step = cx.with_temp_scope(|step| {
            let Some(row) = left.cursor_row(step, index, revision)? else {
                return Ok(ControlFlow::Break(true));
            };
            // Hash/Eq can edit the left table. Both fields must already be rooted.
            let (key, value) = left.fields(step, row)?;
            let Some(candidate) = right.probe(step, &key)?.hit() else {
                return Ok(ControlFlow::Break(false));
            };
            // The right probe guard has ended before invoking value equality.
            if let Some(value) = value {
                let candidate = right.value(step, candidate.row)?;
                let result = step.invoke_selected(VALUE_EQ_CALLBACK, &[&value, &candidate])?;
                if !step.read_scalar::<bool>(&result)? {
                    return Ok(ControlFlow::Break(false));
                }
            }
            Ok(ControlFlow::Continue(()))
        })?;
        if let ControlFlow::Break(equal) = step {
            return Ok(equal);
        }
        index += 1;
    }
}
