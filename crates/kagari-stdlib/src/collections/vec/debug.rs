//! Concrete Vec Debug over live lane reads.

use kagari_runtime::{
    compact::{GenericAdapter, GenericOutput},
    native::bundled::Binding,
};

use crate::collections::{STRING, debug_requirements};

use super::{VEC, VecRef};

pub(super) fn binding() -> Binding {
    Binding::method(
        "impl<T> Debug for Vec<T> where T: Debug",
        "debug",
        format_debug(),
    )
    .with_requirements(debug_requirements)
}

fn format_debug() -> GenericAdapter {
    GenericAdapter::plain(&[VEC], STRING, |cx| {
        let owner = VecRef::argument(cx, 0)?;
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
