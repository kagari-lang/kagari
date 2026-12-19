//! Installation records have no references to code, former revisions or
//! producer-owned ordinal tables.

use super::{
    Error, Operands, Reference,
    grants::{Installed, Witness},
};
use crate::{
    catalog::check,
    program::{
        CompactProgram, ModuleRef, TypedConstant,
        contract::{BodyRole, ExportTarget, Key, Layout, Native, Row, Static, Table, View},
    },
    verify::{Rule, VerifyError},
    wire::names,
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, PackageId, definition::DefinitionId},
};
use kagari_exec::{exec_types::ConcreteFunctionIdentity, ids::FunctionRef};
use kagari_types::{
    callable::Signature,
    ty::{NominalTy, Ty},
    visibility::Visibility,
};
use rpds::{HashTrieMapSync, HashTrieSetSync};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

pub(super) const CAPACITY: VerifyError = VerifyError::Limit("installed Compact directory");

#[derive(Debug)]
pub(super) struct Owner {
    pub(super) realization: Option<PackageId>,
    pub(super) imports: Arc<HashSet<ModuleIdentity>>,
}

pub(super) fn owners(
    program: &CompactProgram,
    cancel: &CancellationToken,
) -> Result<HashMap<ModuleIdentity, Owner>, VerifyError> {
    let mut owners = HashMap::new();
    owners
        .try_reserve(program.modules.len())
        .map_err(|_| CAPACITY)?;
    for module in &program.modules {
        check(cancel)?;
        let mut imports = HashSet::new();
        imports
            .try_reserve(module.dependencies.len())
            .map_err(|_| CAPACITY)?;
        for dep in &module.dependencies {
            check(cancel)?;
            imports.insert(program.modules[dep.index()].identity.clone());
        }
        owners.insert(
            module.identity.clone(),
            Owner {
                realization: module.realization_of.clone(),
                imports: Arc::new(imports),
            },
        );
    }
    Ok(owners)
}

#[derive(Debug)]
pub(super) struct Contract {
    pub(super) slot: FunctionRef,
    pub(super) signature: Signature,
    pub(super) access: Visibility,
}

#[derive(Debug, PartialEq, Eq, Hash)]
enum Space {
    Module,
    Value(Vec<Ty>),
    Type(Vec<Ty>),
    Member(Ty, Vec<Ty>),
}

#[derive(Debug, Default, Clone)]
pub(super) struct Permissions {
    named: HashTrieSetSync<ConcreteFunctionIdentity>,
    witness: Option<(ConcreteFunctionIdentity, Visibility)>,
}

impl Permissions {
    pub(super) fn installed(&self) -> Installed<'_> {
        Installed {
            witness: self.witness.as_ref().map(|(identity, access)| Witness {
                identity,
                access: *access,
            }),
            permitted: &self.named,
        }
    }

    pub(super) fn add(&mut self, id: ConcreteFunctionIdentity, access: Visibility) {
        if self.named.is_empty() {
            self.witness = Some((id.clone(), access));
        } else if let Some((old, previous)) = &self.witness
            && (old.declaration != id.declaration
                || old.arguments.len() != id.arguments.len()
                || *previous != access)
        {
            self.witness = None;
        }
        self.named.insert_mut(id);
    }
}

/// Each index shares its nodes with the preceding snapshot. Draft writes
/// copy only shared paths, including within an existing cell's grants.
#[derive(Debug, Default, Clone)]
pub(super) struct Records {
    pub(super) functions: HashTrieMapSync<ConcreteFunctionIdentity, Contract>,
    pub(super) layouts: HashTrieMapSync<Ty, Layout>,
    pub(super) declarations: HashTrieSetSync<DefinitionId>,
    pub(super) views: HashTrieMapSync<NominalTy, View>,
    pub(super) traits: HashTrieSetSync<DefinitionId>,
    pub(super) cells: HashTrieMapSync<Key, Static>,
    pub(super) grants: HashTrieMapSync<Key, Permissions>,
    // P3 cannot name a particular ordinal when the same importer has
    // several installed bindings for one key. Keep the collision occupied.
    pub(super) imports: HashTrieMapSync<(ModuleIdentity, ConcreteFunctionIdentity), Option<Native>>,
    pub(super) tables: HashTrieMapSync<(Ty, Ty), (ModuleIdentity, Table)>,
    pub(super) exposed: HashTrieSetSync<ModuleIdentity>,
    pub(super) constants: HashTrieMapSync<(ModuleIdentity, String), TypedConstant>,
    exports: HashTrieSetSync<(Option<ModuleIdentity>, String, Space)>,
}

pub(super) fn cell_key(cell: &Static) -> Result<Key, Error> {
    Ok(Key {
        owner: cell.contract.supplier.clone(),
        symbol: names::symbol(&cell.contract.declaration, DefinitionKind::Static)?,
        arguments: cell.arguments.clone(),
    })
}

impl Records {
    pub(super) fn initial(
        program: &CompactProgram,
        cancel: &CancellationToken,
    ) -> Result<Self, Error> {
        let mut records = Self::default();
        for body in &program.functions {
            check(cancel)?;
            if body.role == BodyRole::Ordinary {
                records.functions.insert_mut(
                    body.identity.clone(),
                    Contract {
                        signature: body.signature.clone(),
                        access: body.access,
                        slot: FunctionRef::new(records.functions.size()),
                    },
                );
            }
        }
        records.capture(program, &[], &Operands::default(), None, cancel)?;
        Ok(records)
    }

    pub(super) fn capture(
        &mut self,
        program: &CompactProgram,
        references: &[Reference],
        facts: &Operands,
        base: Option<&Self>,
        cancel: &CancellationToken,
    ) -> Result<(), Error> {
        for (owner, module) in program.modules.iter().enumerate() {
            check(cancel)?;
            let id = &module.identity;
            let row = |i| Row::new(ModuleRef::new(owner), i);
            for layout in &module.layouts {
                check(cancel)?;
                if !facts.layouts.contains(&layout.ty()) {
                    if let Some(declaration) = layout.declaration() {
                        self.declarations.insert_mut(declaration.clone());
                    }
                    self.layouts.insert_mut(layout.ty(), layout.clone());
                }
            }
            for view in &module.interfaces {
                check(cancel)?;
                if !facts.views.contains(&view.interface) {
                    self.traits.insert_mut(view.interface.declaration.clone());
                    self.views.insert_mut(view.interface.clone(), view.clone());
                }
            }
            for (index, cell) in module.statics.iter().enumerate() {
                check(cancel)?;
                if cell.contract.supplier != *id || facts.cells.contains(&row(index)) {
                    continue;
                }
                let key = cell_key(cell)?;
                if let Some(allowed) = &cell.permitted {
                    let mut permissions = Permissions::default();
                    for f in allowed {
                        check(cancel)?;
                        let body = &program.functions[f.index()];
                        if body.role == BodyRole::Ordinary {
                            permissions.add(body.identity.clone(), body.access);
                        }
                    }
                    self.grants.insert_mut(key.clone(), permissions);
                }
                // Runtime's installed slot owns the initializer selection.
                let descriptor = Static {
                    arguments: cell.arguments.clone(),
                    contract: cell.contract.clone(),
                    initializer: cell.initializer,
                    permitted: None,
                };
                self.cells.insert_mut(key, descriptor);
            }
            for (index, import) in module.native_imports.iter().enumerate() {
                check(cancel)?;
                if !facts.imports.contains(&row(index)) {
                    // Callback and result bindings belong to runtime dispatch.
                    let key = (id.clone(), import.instance.clone());
                    let signature = (!self.imports.contains_key(&key)).then(|| Native {
                        instance: import.instance.clone(),
                        access: import.access,
                        signature: import.signature.clone(),
                        receiver_access: import.receiver_access,
                        callbacks: Vec::new(),
                        result_adapter: None,
                    });
                    self.imports.insert_mut(key, signature);
                }
            }
            for (index, table) in module.vtables.iter().enumerate() {
                check(cancel)?;
                if !facts.tables.contains(&row(index))
                    && let Some(def) = table.definition()
                {
                    let key = (def.receiver.clone(), Ty::interface(def.view.clone()));
                    let descriptor = Table {
                        access: def.access,
                        receiver: def.receiver.clone(),
                        view: def.view.clone(),
                        targets: Vec::new(),
                        parents: Vec::new(),
                    };
                    self.tables.insert_mut(key, (id.clone(), descriptor));
                }
            }
            for export in &module.exports {
                check(cancel)?;
                let application = |f: FunctionRef| {
                    program.functions.get(f.index()).map_or_else(
                        || &references[f.index() - program.functions.len()].identity,
                        |body| &body.identity,
                    )
                };
                let space = match &export.target {
                    ExportTarget::Module(m) => {
                        if m.index() == owner {
                            self.exposed.insert_mut(id.clone());
                        }
                        Space::Module
                    }
                    ExportTarget::Constant(r) => {
                        if r.owner.index() == owner {
                            self.constants.insert_mut(
                                (id.clone(), export.name.clone()),
                                module.constants[r.index as usize].clone(),
                            );
                        }
                        Space::Value(Vec::new())
                    }
                    ExportTarget::Function(f) => Space::Value(application(*f).arguments.clone()),
                    ExportTarget::Static(r) => Space::Value(
                        program.modules[r.owner.index()].statics[r.index as usize]
                            .arguments
                            .clone(),
                    ),
                    ExportTarget::Native(r) => Space::Value(
                        program.modules[r.owner.index()].native_imports[r.index as usize]
                            .instance
                            .arguments
                            .clone(),
                    ),
                    ExportTarget::Type { inputs, .. } => Space::Type(inputs.clone()),
                    ExportTarget::Member {
                        receiver,
                        arguments,
                        ..
                    } => Space::Member(receiver.clone(), arguments.clone()),
                };
                let key = (!matches!(space, Space::Member(..))).then(|| id.clone());
                let name = (key, export.name.clone(), space);
                Rule::Update.require(
                    !base.is_some_and(|base| base.exports.contains(&name)),
                    "installed export collision",
                )?;
                self.exports.insert_mut(name);
            }
        }
        Ok(())
    }
}
