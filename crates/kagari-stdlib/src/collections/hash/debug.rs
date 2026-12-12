//! Concrete HashMap and HashSet Debug over dense rows in cursor order.

use kagari_runtime::{
    compact::{GenericAdapter, GenericOutput},
    native::bundled::Binding,
};

use crate::collections::{STRING, debug_requirements, hash::table::Table};

use super::owner_param;

const MAP_IMPL: &str = "impl<K, V> Debug for HashMap<K, V> where K: Eq + Hash + Debug, V: Debug";
const SET_IMPL: &str = "impl<T> Debug for HashSet<T> where T: Eq + Hash + Debug";

pub(super) fn binding<const MAP: bool>() -> Binding {
    Binding::method(
        if MAP { MAP_IMPL } else { SET_IMPL },
        "debug",
        format_debug::<MAP>(),
    )
    .with_requirements(debug_requirements)
}

fn format_debug<const MAP: bool>() -> GenericAdapter {
    GenericAdapter::plain(const { &[owner_param(MAP)] }, STRING, |cx| {
        let table = Table::new(cx, MAP)?;
        let revision = table.revision(cx)?;
        let (prefix, empty) = if MAP {
            ("HashMap(", "HashMap()")
        } else {
            ("HashSet(", "HashSet()")
        };
        cx.with_string_builder(|builder| {
            let mut index = 0;
            loop {
                builder.check_cancel()?;
                let rendered = builder.with_temp_scope(|step| {
                    let Some(row) = table.cursor_row(step, index, revision)? else {
                        return Ok(false);
                    };
                    // A key callback can replace or remove the row. As with
                    // the cursor, the value from this read still renders next.
                    let (key, value) = table.fields(step, row)?;
                    let key_text = step.invoke_selected(0, &[&key])?;
                    let value_text = value
                        .as_ref()
                        .map(|value| step.invoke_selected(1, &[value]))
                        .transpose()?;
                    step.append_text(if index == 0 { prefix } else { ", " })?;
                    step.append_string(&key_text)?;
                    if let Some(text) = value_text {
                        step.append_text(": ")?;
                        step.append_string(&text)?;
                    }
                    Ok(true)
                })?;
                if !rendered {
                    break;
                }
                index += 1;
            }
            builder.append_text(if index == 0 { empty } else { ")" })
        })
        .map(GenericOutput::Value)
    })
}
