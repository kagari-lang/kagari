//! Resolve only operand identities used by this input. A defining layout
//! can bring further layout dependencies, never any old implementation.

use super::{
    Authority, Directory, Error, Function, Operands, Part, Patch,
    directory::{CAPACITY, Owner, Records, cell_key},
    grants::Resolved,
};
use crate::{
    catalog::check,
    program::{
        CompactModule, ModuleRef,
        contract::{Layout, Row, ServiceRole, Shape, Static},
    },
    verify::{Rule, VerifyError},
};
use kagari_base::{cancellation::CancellationToken, identity::ModuleIdentity};
use kagari_exec::declarations::native::NativeStorageLayout;
use kagari_types::{
    ty::{Ty, TyKind},
    visibility::Visibility,
};
use std::{
    collections::{HashMap, HashSet},
    mem,
    sync::Arc,
};

pub(super) type Owners = HashMap<ModuleIdentity, ModuleRef>;

fn register(
    base: &Directory,
    module: &CompactModule,
    installed: &Owner,
    owners: &mut Owners,
    facts: &mut Operands,
) -> Result<ModuleRef, VerifyError> {
    Rule::Link.require(
        module.realization_of == installed.realization && module.dependencies.is_empty(),
        "patch owner or dependency change",
    )?;
    let index = owners.len();
    u32::try_from(index).map_err(|_| CAPACITY)?;
    let id = ModuleRef::new(index);
    owners.try_reserve(1).map_err(|_| CAPACITY)?;
    Rule::Link.require(
        owners.insert(module.identity.clone(), id).is_none(),
        "duplicate patch owner",
    )?;
    facts
        .imports_by_owner
        .try_reserve(1)
        .map_err(|_| CAPACITY)?;
    facts.imports_by_owner.push(Arc::clone(&installed.imports));
    if base.exposed(&module.identity) {
        facts.exposed.insert(id);
    }
    Ok(id)
}

pub(super) fn owners<'a>(
    base: &Directory,
    patch: &Patch,
    authority: &'a impl Authority,
    facts: &mut Operands<'a>,
    cancel: &CancellationToken,
) -> Result<Owners, VerifyError> {
    let mut owners = Owners::new();
    u32::try_from(patch.modules.len()).map_err(|_| CAPACITY)?;
    facts.selected = authority.dependencies();
    Rule::Link.require(
        facts.selected.is_empty() || facts.selected.len() == patch.modules.len(),
        "patch selection module count",
    )?;
    for part in &patch.modules {
        check(cancel)?;
        let module = &part.module;
        let installed = base
            .owners
            .get(&module.identity)
            .ok_or(Rule::Link.invalid("unknown patch owner"))?;
        Rule::Link.require(
            !installed.dormant || !facts.selected.is_empty(),
            "unselected fixed module",
        )?;
        register(base, module, installed, &mut owners, facts)?;
        let writes = !module.statics.is_empty()
            || !module.vtables.is_empty()
            || !module.layouts.is_empty()
            || !module.interfaces.is_empty()
            || !module.native_imports.is_empty()
            || !module.exports.is_empty()
            || !module.host_fields.is_empty();
        Rule::Link.require(
            !writes || base.writable(authority, &module.identity),
            "unauthorized module changes",
        )?;
        for (prefix, suffix) in [
            (part.cell_refs.len(), module.statics.len()),
            (part.row_refs.len(), module.vtables.len()),
            (part.import_refs.len(), module.native_imports.len()),
            (module.constants.len(), part.public_constants.len()),
        ] {
            u32::try_from(prefix.checked_add(suffix).ok_or(CAPACITY)?).map_err(|_| CAPACITY)?;
        }
    }
    for grant in &patch.grants {
        check(cancel)?;
        Rule::Link.require(
            patch
                .modules
                .get(grant.cell.owner.index())
                .is_some_and(|part| base.writable(authority, &part.module.identity)),
            "unauthorized grant",
        )?;
    }
    Ok(owners)
}

pub(super) fn operands(
    patch: &mut Patch,
    facts: &mut Operands,
    records: &mut Records,
    mut grants: Resolved,
    cancel: &CancellationToken,
) -> Result<(), Error> {
    let mut additions = HashMap::new();
    let mut relocated = HashMap::new();
    for part in &patch.modules {
        for cell in &part.module.statics {
            check(cancel)?;
            let key = cell_key(cell)?;
            // P4 validated the defining grant. Partition it by actual
            // supplier once, even if many modules have local descriptors.
            for &id in cell.permitted.iter().flatten() {
                check(cancel)?;
                let owner = patch.functions[id.index()].identity().module();
                if owner != &part.module.identity {
                    relocated
                        .entry((key.clone(), owner.clone()))
                        .or_insert_with(Vec::new)
                        .push(id);
                }
            }
            let descriptor = Static {
                contract: cell.contract.clone(),
                arguments: cell.arguments.clone(),
                initializer: cell.initializer,
                permitted: cell.permitted.as_ref().map(|_| Vec::new()),
            };
            Rule::Update.require(
                key.owner == part.module.identity
                    && !records.cells.contains_key(&key)
                    && additions.insert(key, descriptor).is_none(),
                "new static collision or owner",
            )?;
        }
    }
    for (row, ids) in grants.additions {
        check(cancel)?;
        if ids.is_empty() {
            continue;
        }
        let part = &patch.modules[row.owner.index()];
        let key = &part.cell_refs[row.index as usize];
        let permissions = records
            .grants
            .get_mut(key)
            .expect("P4 installed local grant");
        for (id, access) in ids {
            check(cancel)?;
            permissions.add(id, access);
        }
    }
    for (i, part) in patch.modules.iter_mut().enumerate() {
        check(cancel)?;
        let module = &mut part.module;
        let row = |index| Row::new(ModuleRef::new(i), index);
        let mut names = HashSet::new();
        let mut cells = Vec::new();
        cells
            .try_reserve_exact(part.cell_refs.len() + module.statics.len())
            .map_err(|_| CAPACITY)?;
        for (index, key) in part.cell_refs.iter().enumerate() {
            check(cancel)?;
            Rule::Link.require(names.insert(key), "duplicate static operand")?;
            if let Some(installed) = records.cells.get(key) {
                facts.cells.insert(row(index));
                let mut cell = installed.clone();
                cell.permitted = grants.permitted.remove(&row(index));
                cells.push(cell);
            } else {
                let mut cell = additions
                    .get(key)
                    .ok_or(Rule::Link.invalid("unknown patch static"))?
                    .clone();
                if cell.permitted.is_some() {
                    let subset = relocated
                        .remove(&(key.clone(), module.identity.clone()))
                        .ok_or(Rule::Link.invalid("missing relocated static grant"))?;
                    cell.permitted = Some(subset);
                }
                cells.push(cell);
            }
        }
        cells.append(&mut module.statics);
        module.statics = cells;
        let mut constants = HashSet::new();
        for name in &part.public_constants {
            check(cancel)?;
            Rule::Link.require(
                constants.insert(name),
                "duplicate installed constant operand",
            )?;
            let value = records
                .exports
                .constant(&module.identity, name)
                .ok_or(Rule::Link.invalid("unknown defining public constant"))?;
            facts.constants.insert(row(module.constants.len()));
            module.constants.try_reserve(1).map_err(|_| CAPACITY)?;
            module.constants.push(value.clone());
        }
        let mut imports = Vec::new();
        let mut keys = HashSet::new();
        imports
            .try_reserve_exact(part.import_refs.len() + module.native_imports.len())
            .map_err(|_| CAPACITY)?;
        for (index, id) in part.import_refs.iter().enumerate() {
            check(cancel)?;
            Rule::Link.require(keys.insert(id.clone()), "duplicate installed import")?;
            let import = records
                .imports
                .get(&(module.identity.clone(), id.clone()))
                .ok_or(Rule::Link.invalid("unavailable importer binding"))?
                .as_ref()
                .ok_or(Rule::Link.invalid("ambiguous importer binding"))?;
            imports.push(import.clone());
            facts.imports.insert(row(index));
        }
        for import in mem::take(&mut module.native_imports) {
            check(cancel)?;
            let id = &import.instance;
            Rule::Update.require(
                keys.insert(id.clone())
                    && !records
                        .imports
                        .contains_key(&(module.identity.clone(), id.clone())),
                "new import collision",
            )?;
            imports.push(import);
        }
        module.native_imports = imports;
    }
    Ok(())
}

pub(super) fn supplying<'a>(
    base: &Directory,
    patch: &'a mut Patch,
    owners: &mut Owners,
    facts: &mut Operands,
    id: &ModuleIdentity,
) -> Result<&'a mut CompactModule, VerifyError> {
    let owner = if let Some(owner) = owners.get(id) {
        *owner
    } else {
        let mut part = Part::new(id.clone());
        let installed = base
            .owners
            .get(id)
            .ok_or(Rule::Link.invalid("unknown type supplier"))?;
        part.module.realization_of = installed.realization.clone();
        let index = register(base, &part.module, installed, owners, facts)?;
        patch.modules.try_reserve(1).map_err(|_| CAPACITY)?;
        patch.modules.push(part);
        index
    };
    Ok(&mut patch.modules[owner.index()].module)
}

// P4 permits an application, never a registration. Future and Task have
// intrinsic storage. Buffer needs the installed family and its live binding.
fn permits_layout(old: &Records, layout: &Layout, has_buffer: bool) -> bool {
    let Shape::Service { role, .. } = &layout.shape else {
        return true;
    };
    if layout.access != Visibility::Public {
        return false;
    }
    match layout.native_storage() {
        Some(NativeStorageLayout::Future | NativeStorageLayout::Task) => true,
        Some(NativeStorageLayout::Opaque) if *role == ServiceRole::Storage && has_buffer => layout
            .declaration()
            .is_some_and(|id| old.has_declaration(id)),
        _ => false,
    }
}

pub(super) fn types(
    base: &Directory,
    has_buffer: bool,
    patch: &mut Patch,
    owners: &mut Owners,
    facts: &mut Operands,
    cancel: &CancellationToken,
) -> Result<(), VerifyError> {
    let mut pending = Vec::new();
    let old = &base.installed;
    for part in &patch.modules {
        check(cancel)?;
        for layout in &part.module.layouts {
            check(cancel)?;
            // T1 makes any one installed application a category witness.
            if let Some(structure) = layout.structure()
                && let Some(previous) = base.types(&structure.declaration).next()
            {
                Rule::Update.require(
                    structure.is_value == matches!(previous.kind(), TyKind::ValueStruct(_)),
                    "installed struct category change",
                )?;
            }
            Rule::Update.require(
                old.layout(&layout.ty()).is_none() && permits_layout(old, layout, has_buffer),
                "installed layout or new service",
            )?;
        }
        for view in &part.module.interfaces {
            check(cancel)?;
            Rule::Update.require(
                old.view(&view.interface).is_none()
                    && (old.has_trait(&view.interface.declaration)
                        || facts.approved_views.contains(&view.interface)),
                "installed view or new interface",
            )?;
        }
        part.module.visit_types(&mut |ty| pending.push(ty.clone()));
    }
    for body in patch.functions.iter().filter_map(Function::body) {
        check(cancel)?;
        body.visit_types(&mut |ty| pending.push(ty.clone()));
    }
    pending.extend(patch.extra_layouts.iter().cloned());
    for recipe in &patch.recipes {
        for key in &recipe.bindings {
            check(cancel)?;
            pending.extend(key.arguments.iter().cloned());
        }
    }
    let mut seen = HashSet::new();
    while let Some(ty) = pending.pop() {
        check(cancel)?;
        if !seen.insert(ty.clone()) {
            continue;
        }
        ty.for_each_child(|child| pending.push(child.clone()));
        if let TyKind::Trait(view) = ty.kind()
            && let Some(contract) = old.view(view)
        {
            let module = supplying(base, patch, owners, facts, view.declaration.module())?;
            facts.views.insert(view.clone());
            for parent in &contract.parents {
                pending.push(Ty::interface(parent.clone()));
            }
            for method in &contract.methods {
                check(cancel)?;
                pending.extend(method.signature.params.iter().cloned());
                pending.push(method.signature.result.clone());
            }
            module.interfaces.push(contract.clone());
        } else if let Some(layout) = old.layout(&ty) {
            let declaration = layout.declaration().expect("installed layout");
            let module = supplying(base, patch, owners, facts, declaration.module())?;
            facts.layouts.insert(ty);
            match &layout.shape {
                Shape::Structure(item) => {
                    pending.extend(item.fields.iter().map(|field| field.ty.clone()))
                }
                Shape::Enumeration { layout, .. } => pending.extend(
                    layout
                        .variants
                        .iter()
                        .flat_map(|variant| variant.payload.iter().cloned()),
                ),
                Shape::Service { binding, .. } => pending.extend(binding.arguments.iter().cloned()),
            }
            module.layouts.push(layout.clone());
        }
    }
    Ok(())
}
