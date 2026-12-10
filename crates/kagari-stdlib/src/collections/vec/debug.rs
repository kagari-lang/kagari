//! Concrete Vec Debug over live lane reads.

use kagari_runtime::{
    compact::{
        GenericCtx, GenericNativeFn, GenericOutput, GenericParam, GenericResult, NativeFault,
    },
    native::bundled::Binding,
};

use crate::collections::{STRING, debug_requirements, method};

use super::{VEC, get_at_revision, owner};

pub(super) fn binding() -> Binding {
    method::<Debug>("impl<T> Debug for Vec<T> where T: Debug", "debug")
        .with_requirements(debug_requirements)
}

struct Debug;

impl GenericNativeFn for Debug {
    const PARAMETERS: &'static [GenericParam] = &[VEC];
    const RESULT: GenericResult = STRING;

    fn call<'a>(cx: &mut GenericCtx<'a, '_>) -> Result<GenericOutput<'a>, NativeFault> {
        let (owner, lane) = owner(cx)?;
        let revision = cx.revision::<()>(&owner)?;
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
