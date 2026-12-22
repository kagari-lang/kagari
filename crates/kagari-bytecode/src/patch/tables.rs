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
    facts
        .table_counts
        .try_reserve_exact(patch.modules.len())
        .map_err(|_| CAPACITY)?;
    for part in &patch.modules {
        check(cancel)?;
        // The combined length was checked when registering this owner.
        facts
            .table_counts
            .push(part.row_refs.len() + part.module.vtables.len());
        for layout in &part.module.layouts {
            check(cancel)?;
            if let Some(id) = layout.declaration()
                && !base.installed.has_declaration(id)
            {
                fresh.insert(id);
            }
        }
    }

    // Appended suppliers used for ABI derivation have no input ordinal.
    let valid = |row: Row| {
        facts
            .table_counts
            .get(row.owner.index())
            .is_some_and(|&n| (row.index as usize) < n)
    };
    for (owner, part) in patch.modules.iter().enumerate() {
        check(cancel)?;
        let module = &part.module;
        let owner = ModuleRef::new(owner);
        let mut seen = HashSet::new();
        for (index, key) in part.row_refs.iter().enumerate() {
            check(cancel)?;
            Rule::Link.require(seen.insert(key.clone()), "duplicate table operand")?;
            if let Some((id, table)) = base.installed.tables.get(key)
                && *id == module.identity
            {
                // The operand is already at the supplier. Its row can
                // serve every importer and derived ABI directly.
                let row = Row::new(owner, index);
                targets.insert(key.clone(), row);
                facts.tables.insert(row);
                for parent in &base
                    .installed
                    .view(&table.view)
                    .expect("installed table view")
                    .parents
                {
                    check(cancel)?;
                    pending.push((table.receiver.clone(), Ty::interface(parent.clone())));
                }
            } else {
                pending.push(key.clone());
            }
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
                TyKind::Struct(item) | TyKind::ValueStruct(item) | TyKind::Enum(item) => {
                    fresh.contains(&item.declaration)
                        && item.declaration.module() == &module.identity
                }
                _ => false,
            };
            // P4: only an independently approved relationship establishes
            // an existing trait absent from the closed directory. Each
            // parent has its own defining row under L1–L4.
            if !new || base.installed.view(&def.view).is_none() {
                let approved = authority.relationship(patch, row);
                Rule::Link.require(new || approved, "unauthorized receiver relationship")?;
                if approved {
                    facts.approved_views.try_reserve(1).map_err(|_| CAPACITY)?;
                    facts.approved_views.insert(def.view.clone());
                }
            }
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
        for parent in &base
            .installed
            .view(&table.view)
            .expect("installed table view")
            .parents
        {
            check(cancel)?;
            pending.push((table.receiver.clone(), Ty::interface(parent.clone())));
        }
    }
    for (owner, part) in patch.modules.iter_mut().enumerate() {
        check(cancel)?;
        let local = &mut part.module.vtables;
        local
            .try_reserve(part.row_refs.len())
            .map_err(|_| CAPACITY)?;
        for key in &part.row_refs {
            check(cancel)?;
            let target = targets[key];
            local.push(if target.owner.index() == owner {
                CompactVTable::Definition(base.installed.tables[key].1.clone())
            } else {
                CompactVTable::Alias(target)
            });
        }
        local.rotate_right(part.row_refs.len());
    }
    Ok(())
}
