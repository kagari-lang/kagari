//! Concrete hash equality uses the right table's checked lookup policy.

use std::ops::ControlFlow;

use kagari_runtime::{
    compact::{
        GenericCtx, GenericNativeFn, GenericOutput, GenericParam, GenericResult, NativeFault,
    },
    native::bundled::Binding,
};

use crate::collections::{hash::table::Table, method};

use super::{BOOL, owner_param, probe_requirements};

const MAP_EQ_IMPL: &str = "impl<K, V> PartialEq for HashMap<K, V> where K: Eq + Hash, V: PartialEq";
const SET_EQ_IMPL: &str = "impl<T> PartialEq for HashSet<T> where T: Eq + Hash";
const VALUE_EQ_CALLBACK: usize = 2;

pub(super) fn binding<const MAP: bool>() -> Binding {
    let header = if MAP { MAP_EQ_IMPL } else { SET_EQ_IMPL };
    method::<Equal<MAP>>(header, "eq").with_requirements(probe_requirements::<MAP>)
}

struct Equal<const MAP: bool>;

impl<const MAP: bool> GenericNativeFn for Equal<MAP> {
    const PARAMETERS: &'static [GenericParam] = &[owner_param(MAP), owner_param(MAP)];
    const RESULT: GenericResult = BOOL;

    fn call<'a>(cx: &mut GenericCtx<'a, '_>) -> Result<GenericOutput<'a>, NativeFault> {
        let equal = equal::<MAP>(cx)?;
        cx.scalar(equal).map(GenericOutput::Value)
    }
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
            let key = left.key(step, row)?;
            let value = MAP.then(|| left.value(step, row)).transpose()?;
            let (_, candidate) = right.probe(step, &key)?;
            let Some(candidate) = candidate else {
                return Ok(ControlFlow::Break(false));
            };
            // The right probe guard has ended before invoking value equality.
            if let Some(value) = value {
                let candidate = right.value(step, candidate)?;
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
