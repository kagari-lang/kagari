//! Resolve P3 row references once. Imported uses are aliases to the actual
//! supplier. Only incoming definitions can introduce a relationship.

use super::{
    Authority, Directory, Operands, Patch,
    directory::CAPACITY,
    scope::{Owners, supplying},
};
use crate::{
    catalog::check,
    program::{CompactVTable, ModuleRef, contract::Row},
    verify::{Rule, VerifyError},
};
use kagari_base::cancellation::CancellationToken;
use kagari_types::ty::{Ty, TyKind};
use std::collections::{HashMap, HashSet};

pub(super) fn resolve(
    base: &Directory,
    patch: &mut Patch,
    facts: &mut Operands,
    owners: &mut Owners,
    authority: &impl Authority,
    cancel: &CancellationToken,
) -> Result<(), VerifyError> {
    let mut targets = HashMap::new();
    let mut pending = Vec::new();
    let mut fresh = HashSet::new();
    for part in &patch.modules {
        for layout in &part.module.layouts {
            check(cancel)?;
            if let Some(id) = layout.declaration()
                && !base.installed.declarations.contains(id)
            {
                fresh.insert(id);
            }
        }
    }

    // Appended suppliers used for ABI derivation have no input ordinal.
    let valid = |row: Row| {
        patch
            .modules
            .get(row.owner.index())
            .is_some_and(|p| (row.index as usize) < p.row_refs.len() + p.module.vtables.len())
    };
    for (owner, part) in patch.modules.iter().enumerate() {
        check(cancel)?;
        let module = &part.module;
        let owner = ModuleRef::new(owner);
        let mut seen = HashSet::new();
        for key in &part.row_refs {
            check(cancel)?;
            Rule::Link.require(seen.insert(key.clone()), "duplicate table operand")?;
            pending.push(key.clone());
        }
        for (index, entry) in module.vtables.iter().enumerate() {
            check(cancel)?;
            let row = Row::new(owner, part.row_refs.len() + index);
            let def = entry
                .definition()
                .ok_or(Rule::Link.invalid("expected table addition"))?;
            for parent in &def.parents {
                Rule::Link.require(valid(*parent), "parent table index")?;
            }
            let key = (def.receiver.clone(), Ty::interface(def.view.clone()));
            Rule::Update.require(
                seen.insert(key.clone())
                    && !base.installed.tables.contains_key(&key)
                    && targets.insert(key, row).is_none(),
                "installed or duplicate dispatch definition",
            )?;
            let new = match def.receiver.kind() {
                TyKind::Struct(item) | TyKind::Enum(item) => {
                    fresh.contains(&item.declaration)
                        && item.declaration.module() == &module.identity
                }
                _ => false,
            };
            Rule::Link.require(
                new || authority.relationship(patch, row),
                "unauthorized receiver relationship",
            )?;
        }
        for import in &module.native_imports {
            if let Some(row) = import.result_adapter {
                Rule::Link.require(valid(row), "native adapter table index")?;
            }
        }
    }
    drop(fresh);
    while let Some(key) = pending.pop() {
        check(cancel)?;
        if targets.contains_key(&key) {
            continue;
        }
        let (id, table) = base
            .installed
            .tables
            .get(&key)
            .ok_or(Rule::Link.invalid("unknown dispatch reference"))?;
        supplying(base, patch, owners, facts, id)?;
        let owner = owners[id];
        let part = &mut patch.modules[owner.index()];
        let offset = part
            .row_refs
            .len()
            .checked_add(part.module.vtables.len())
            .ok_or(CAPACITY)?;
        u32::try_from(offset).map_err(|_| CAPACITY)?;
        let row = Row::new(owner, offset);
        facts.tables.insert(row);
        targets.insert(key, row);
        part.module.vtables.try_reserve(1).map_err(|_| CAPACITY)?;
        part.module
            .vtables
            .push(CompactVTable::Definition(table.clone()));
        for parent in &base.installed.views[&table.view].parents {
            pending.push((table.receiver.clone(), Ty::interface(parent.clone())));
        }
    }
    for part in &mut patch.modules {
        check(cancel)?;
        let local = &mut part.module.vtables;
        local
            .try_reserve(part.row_refs.len())
            .map_err(|_| CAPACITY)?;
        for key in &part.row_refs {
            check(cancel)?;
            local.push(CompactVTable::Alias(targets[key]));
        }
        local.rotate_right(part.row_refs.len());
    }
    Ok(())
}
