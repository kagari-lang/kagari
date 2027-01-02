//! Installation records have no references to code, former revisions or
//! producer-owned ordinal tables.

use super::{
    Contracts, Directory, Error, Operands, Reference,
    exports::Exports,
    grants::{Installed, Witness},
};
use crate::{
    catalog::check,
    program::{
        CompactFunction, CompactProgram, ModuleRef,
        contract::{BodyRole, Key, Layout, Native, Row, Static, Table, View},
    },
    verify::VerifyError,
    wire::names,
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, PackageId, definition::DefinitionId},
};
use kagari_exec::{exec_types::ConcreteFunctionIdentity, ids::FunctionRef};
use kagari_types::{
    callable::Signature,
    ty::{NominalTy, Ty, TyKind},
    visibility::Visibility,
};
use rpds::{HashTrieMapSync, HashTrieSetSync};
use std::{
    collections::{HashMap, HashSet},
    hash::Hash,
    sync::Arc,
};

pub(super) const CAPACITY: VerifyError = VerifyError::Limit("installed Compact directory");

#[derive(Debug)]
pub(super) struct Owner {
    parent: bool,
    pub(super) dormant: bool,
    pub(super) realization: Option<PackageId>,
    pub(super) imports: Arc<HashSet<ModuleIdentity>>,
}

pub(super) fn owners(
    program: &CompactProgram,
    libraries: Option<&HashSet<ModuleIdentity>>,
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
                parent: false,
                dormant: false,
                realization: module.realization_of.clone(),
                imports: Arc::new(imports),
            },
        );
    }
    if let Some(libraries) = libraries {
        let client = program.modules[program.root.index()].identity.package();
        let empty = Arc::new(HashSet::new());
        for id in libraries {
            check(cancel)?;
            if !owners.contains_key(id) {
                owners.try_reserve(1).map_err(|_| CAPACITY)?;
                owners.insert(
                    id.clone(),
                    Owner {
                        parent: false,
                        dormant: true,
                        realization: (id.package() != client).then(|| client.clone()),
                        imports: Arc::clone(&empty),
                    },
                );
            }
        }
    }
    for id in program
        .modules
        .iter()
        .map(|m| &m.identity)
        .chain(libraries.into_iter().flatten())
    {
        check(cancel)?;
        let mut parent = id.parent();
        while let Some(id) = parent {
            if let Some(owner) = owners.get_mut(&id) {
                if owner.parent {
                    break;
                }
                owner.parent = true;
            }
            parent = id.parent();
        }
    }
    Ok(owners)
}

#[derive(Debug, Clone)]
pub(super) struct Contract {
    pub(super) slot: FunctionRef,
    pub(super) signature: Signature,
    pub(super) access: Visibility,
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
    functions: Families<ConcreteFunctionIdentity, Contract>,
    slots: usize,
    layouts: Families<Ty, Layout>,
    views: Families<NominalTy, View>,
    pub(super) cells: HashTrieMapSync<Key, Static>,
    pub(super) grants: HashTrieMapSync<Key, Permissions>,
    // P3 cannot name a particular ordinal when the same importer has
    // several installed bindings for one key. Keep the collision occupied.
    pub(super) imports: HashTrieMapSync<(ModuleIdentity, ConcreteFunctionIdentity), Option<Native>>,
    pub(super) tables: HashTrieMapSync<(Ty, Ty), (ModuleIdentity, Table)>,
    pub(super) exports: Exports,
}

pub(super) fn cell_key(cell: &Static) -> Result<Key, Error> {
    Directory::cell_key(&cell.contract.declaration, &cell.arguments)
}

/// Group by declaration so editing a generic or introducing an alias
/// enumerates just that family. Singletons need no second allocation.
type Families<K, V> = HashTrieMapSync<DefinitionId, Applications<K, V>>;

#[derive(Debug, Clone)]
enum Applications<K: Eq + Hash, V> {
    One(K, V),
    Many(HashTrieMapSync<K, V>),
}

impl<K: Clone + Hash + Eq, V: Clone> Applications<K, V> {
    fn get(&self, id: &K) -> Option<&V> {
        match self {
            Self::One(key, value) => (key == id).then_some(value),
            Self::Many(group) => group.get(id),
        }
    }

    fn insert(map: &mut Families<K, V>, declaration: &DefinitionId, key: K, value: V) {
        match map.get_mut(declaration) {
            None => map.insert_mut(declaration.clone(), Self::One(key, value)),
            Some(Self::Many(group)) => group.insert_mut(key, value),
            Some(current) => {
                let mut group = HashTrieMapSync::default();
                if let Self::One(old, contract) = current {
                    group.insert_mut(old.clone(), contract.clone());
                }
                group.insert_mut(key, value);
                *current = Self::Many(group);
            }
        }
    }

    fn keys(&self) -> impl Iterator<Item = &K> {
        let (one, many) = match self {
            Self::One(id, _) => (Some(id), None),
            Self::Many(group) => (None, Some(group)),
        };
        one.into_iter()
            .chain(many.into_iter().flat_map(|group| group.keys()))
    }
}

impl Records {
    pub(super) fn slot_count(&self) -> usize {
        self.slots
    }

    pub(super) fn contract(&self, id: &ConcreteFunctionIdentity) -> Option<&Contract> {
        self.functions.get(&id.declaration)?.get(id)
    }

    pub(super) fn layout(&self, ty: &Ty) -> Option<&Layout> {
        let declaration = match ty.kind() {
            TyKind::Struct(id)
            | TyKind::ValueStruct(id)
            | TyKind::Enum(id)
            | TyKind::Host(id)
            | TyKind::NativeObject(id) => &id.declaration,
            _ => return None,
        };
        self.layouts.get(declaration)?.get(ty)
    }

    pub(super) fn view(&self, id: &NominalTy) -> Option<&View> {
        self.views.get(&id.declaration)?.get(id)
    }

    pub(super) fn has_declaration(&self, id: &DefinitionId) -> bool {
        self.layouts.contains_key(id)
    }

    pub(super) fn has_trait(&self, id: &DefinitionId) -> bool {
        self.views.contains_key(id)
    }

    /// The initial catalog or P3 binding has established freshness.
    pub(super) fn append(&mut self, body: &CompactFunction) -> Result<FunctionRef, VerifyError> {
        u32::try_from(self.slots).map_err(|_| CAPACITY)?;
        let slot = FunctionRef::new(self.slots);
        self.slots = self.slots.checked_add(1).ok_or(CAPACITY)?;
        let contract = Contract {
            slot,
            signature: body.signature.clone(),
            access: body.access,
        };
        Applications::insert(
            &mut self.functions,
            &body.identity.declaration,
            body.identity.clone(),
            contract,
        );
        Ok(slot)
    }

    pub(super) fn initial(
        program: &CompactProgram,
        cancel: &CancellationToken,
    ) -> Result<Self, Error> {
        let mut records = Self::default();
        for body in &program.functions {
            check(cancel)?;
            if body.role == BodyRole::Ordinary {
                records.append(body)?;
            }
        }
        records.capture(program, &[], &Operands::default(), true, cancel)?;
        Ok(records)
    }

    pub(super) fn capture(
        &mut self,
        program: &CompactProgram,
        references: &[Reference],
        facts: &Operands,
        initial: bool,
        cancel: &CancellationToken,
    ) -> Result<(), Error> {
        for (owner, module) in program.modules.iter().enumerate() {
            check(cancel)?;
            let id = &module.identity;
            let row = |i| Row::new(ModuleRef::new(owner), i);
            for layout in &module.layouts {
                check(cancel)?;
                let ty = layout.ty();
                if !facts.layouts.contains(&ty) {
                    let id = layout.declaration().expect("verified layout declaration");
                    Applications::insert(&mut self.layouts, id, ty, layout.clone());
                }
            }
            for view in &module.interfaces {
                check(cancel)?;
                if !facts.views.contains(&view.interface) {
                    Applications::insert(
                        &mut self.views,
                        &view.interface.declaration,
                        view.interface.clone(),
                        view.clone(),
                    );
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
        }
        self.exports.extend(program, references, initial, cancel)?;
        Ok(())
    }
}

impl Contracts {
    /// Installed ordinary applications, including specializations whose
    /// last source caller disappeared. Iteration order is unspecified.
    pub fn applications(
        &self,
        declaration: &DefinitionId,
    ) -> impl Iterator<Item = &ConcreteFunctionIdentity> + '_ {
        self.installed
            .functions
            .get(declaration)
            .into_iter()
            .flat_map(Applications::keys)
    }

    /// Closed applications available when adding a new public type path.
    pub fn types(&self, declaration: &DefinitionId) -> impl Iterator<Item = Ty> + '_ {
        let layouts = self
            .installed
            .layouts
            .get(declaration)
            .into_iter()
            .flat_map(Applications::keys)
            .cloned();
        let views = self
            .installed
            .views
            .get(declaration)
            .into_iter()
            .flat_map(Applications::keys)
            .cloned()
            .map(Ty::interface);
        layouts.chain(views)
    }

    pub fn signature(&self, identity: &ConcreteFunctionIdentity) -> Option<&Signature> {
        Some(&self.installed.contract(identity)?.signature)
    }

    pub fn realization(&self, owner: &ModuleIdentity) -> Option<&PackageId> {
        self.owners.get(owner)?.realization.as_ref()
    }

    /// Descendant-visible private names use package access in Compact.
    pub fn is_parent(&self, owner: &ModuleIdentity) -> bool {
        self.owners.get(owner).is_some_and(|owner| owner.parent)
    }

    pub fn has_layout(&self, ty: &Ty) -> bool {
        self.installed.layout(ty).is_some()
    }

    /// The verified applied interface, including its public access and parents.
    pub fn view(&self, view: &NominalTy) -> Option<&View> {
        self.installed.view(view)
    }

    pub fn has_table(&self, receiver: &Ty, view: &Ty) -> bool {
        self.installed
            .tables
            .contains_key(&(receiver.clone(), view.clone()))
    }

    pub fn has_import(&self, owner: &ModuleIdentity, id: &ConcreteFunctionIdentity) -> bool {
        self.installed
            .imports
            .contains_key(&(owner.clone(), id.clone()))
    }
}

impl Directory {
    /// Encode a checked static declaration in the same namespace as P3.
    pub fn cell_key(declaration: &DefinitionId, arguments: &[Ty]) -> Result<Key, Error> {
        Ok(Key {
            owner: declaration.module().clone(),
            symbol: names::symbol(declaration, DefinitionKind::Static)?,
            arguments: arguments.to_vec(),
        })
    }
}

#[cfg(all(test, target_pointer_width = "64"))]
mod tests {
    use super::*;
    use crate::patch::{
        Function, Part, Patch,
        tests::{Script, installation},
    };

    #[test]
    fn exhausting_the_last_slot_only_blocks_new_applications() {
        let cancel = CancellationToken::default();
        let (mut directory, template) = installation(&cancel);
        let owner = template.identity.module().clone();
        let body = |name| {
            let mut body = template.clone();
            body.identity.declaration = DefinitionId::root(owner.clone())
                .unwrap()
                .child(DefinitionKind::Function, name, 0)
                .unwrap();
            body
        };
        let patch = |entry| Patch {
            modules: vec![Part::new(owner.clone())],
            functions: vec![entry],
            ..Patch::default()
        };
        // Model the preceding slots without allocating their unrelated contracts.
        directory.contracts.installed.slots = u32::MAX as usize;
        let last = body("last");
        let add = patch(Function::Add(last.clone()));
        let verified = directory
            .verify(add, &Script(true), false, &cancel)
            .unwrap();
        directory.commit(verified.extension, &cancel).unwrap();
        let current = directory.predecessor();
        let extra = body("extra");
        let add = patch(Function::Add(extra.clone()));
        assert!(matches!(
            directory.verify(add, &Script(true), false, &cancel),
            Err(Error::Verify(VerifyError::Limit(
                "installed Compact directory"
            )))
        ));
        assert_eq!(directory.predecessor(), current);
        assert_eq!(directory.slot(&extra.identity), None);

        let replace = patch(Function::Replace(last));
        let bytes = replace.encode(current, &cancel).unwrap();
        let verified = directory
            .verify_bytes(&bytes, &Script(true), false, &cancel)
            .unwrap();
        assert_eq!(verified.slots, [Some(FunctionRef::new(u32::MAX as usize))]);
        directory.commit(verified.extension, &cancel).unwrap();
        assert_ne!(directory.predecessor(), current);
    }
}
