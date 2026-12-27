//! Keep existing namespace edges and report newly exported owners.

use super::{CheckedProgram, Result, SourceChanges, check, reject};
use crate::program::exports::{ExportNamespace, TypeExport};
use kagari_base::cancellation::CancellationToken;
use std::{collections::BTreeMap, ptr, sync::Arc};

pub(super) fn compare(
    old: &CheckedProgram,
    new: &CheckedProgram,
    changes: &mut SourceChanges,
    cancel: &CancellationToken,
) -> Result<()> {
    if ptr::eq(old.exports(), new.exports()) {
        return Ok(());
    }
    if old.exports().entry() != new.exports().entry() {
        return Err(reject("changed source root or entry"));
    }
    let previous = old.exports().namespaces();
    let current = new.exports().namespaces();
    for id in previous.keys() {
        check(cancel)?;
        if !current.contains_key(id) {
            return Err(reject(format!("removed public namespace {id}")));
        }
    }
    let empty = ExportNamespace::default();
    for (id, after) in current {
        check(cancel)?;
        let before = previous.get(id).map_or(&empty, Arc::as_ref);
        if ptr::eq(before, after.as_ref()) {
            continue;
        }
        // The successor retains new constructors for the next source comparison.
        // They introduce no executable path or materialization request.
        let mut added = ExportNamespace::default();
        if !preserves(&before.constructors, &after.constructors, cancel)?
            || !additions(&before.modules, &after.modules, &mut added.modules, cancel)?
            || !additions(
                &before.functions,
                &after.functions,
                &mut added.functions,
                cancel,
            )?
            || !additions(&before.types, &after.types, &mut added.types, cancel)?
            || !additions(&before.data, &after.data, &mut added.data, cancel)?
        {
            return Err(reject(format!("changed public paths in {id}")));
        }
        if added.modules.is_empty()
            && added.functions.is_empty()
            && added.types.is_empty()
            && added.data.is_empty()
        {
            continue;
        }
        for target in added.functions.values().chain(added.data.values()) {
            check(cancel)?;
            changes.new_exports.insert(target.clone());
        }
        for export in added.types.values() {
            check(cancel)?;
            if let TypeExport::Declaration(target) = export {
                changes.new_exports.insert(target.clone());
            }
        }
        changes.export_paths.insert(id.clone(), Arc::new(added));
    }
    Ok(())
}

fn preserves<T: Eq>(
    before: &BTreeMap<String, T>,
    after: &BTreeMap<String, T>,
    cancel: &CancellationToken,
) -> Result<bool> {
    for (name, target) in before {
        check(cancel)?;
        if after.get(name) != Some(target) {
            return Ok(false);
        }
    }
    Ok(true)
}

fn additions<T: Clone + Eq>(
    before: &BTreeMap<String, T>,
    after: &BTreeMap<String, T>,
    added: &mut BTreeMap<String, T>,
    cancel: &CancellationToken,
) -> Result<bool> {
    if !preserves(before, after, cancel)? {
        return Ok(false);
    }
    if before.len() != after.len() {
        for (name, target) in after {
            check(cancel)?;
            if !before.contains_key(name) {
                added.insert(name.clone(), target.clone());
            }
        }
    }
    Ok(true)
}
