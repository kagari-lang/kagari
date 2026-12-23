//! Patch-local numbering. Function references follow supplied bodies. Static,
//! native and dispatch references precede additions in their module, so choose
//! those ordinals before lowering instructions and never rewrite the words.

use super::{Links, interfaces::Entry, invalid};
use crate::bytecode::compact_emit::{EmitError, EmittedPatch, check_cancel, check_limit};
use kagari_base::{cancellation::CancellationToken, identity::definition::DefinitionId};
use kagari_bytecode::{
    patch::{Contracts, Directory, Function, Grant, Part, Patch},
    program::{
        CompactProgram, ModuleRef,
        contract::{BodyRole, Row},
    },
};
use kagari_exec::{
    exec_types::ConcreteFunctionIdentity, ids::FunctionRef, native_import::NativeImport,
};
use kagari_mir::program::MirChanges;
use kagari_types::{callable::Signature, ty::Ty};
use std::{
    collections::{HashMap, HashSet},
    mem,
    sync::Mutex,
};

pub(super) struct Delta<'a> {
    base: &'a Contracts,
    pub(super) parts: Vec<Part>,
    cells: Vec<Vec<usize>>,
    supplied: usize,
    grant_rows: Vec<(Row, &'a DefinitionId)>,
    // Instructions and ABI bindings request references during emission. The
    // keys are the canonical identities used by this directory.
    references: Mutex<HashMap<ConcreteFunctionIdentity, FunctionRef>>,
}

impl<'a> Delta<'a> {
    pub(super) fn new(base: &'a Contracts, mir: &MirChanges, supplied: usize) -> Self {
        Self {
            base,
            parts: mir
                .modules()
                .iter()
                .map(|m| Part::new(m.identity.clone()))
                .collect(),
            cells: Vec::with_capacity(mir.modules().len()),
            supplied,
            grant_rows: Vec::new(),
            references: Mutex::default(),
        }
    }

    fn reference(&self, key: ConcreteFunctionIdentity) -> Result<FunctionRef, EmitError> {
        let mut refs = self.references.lock().unwrap();
        if let Some(&id) = refs.get(&key) {
            return Ok(id);
        }
        check_limit(
            refs.len() + 1,
            u32::MAX as usize - self.supplied,
            "compact function references",
        )?;
        let id = FunctionRef::new(self.supplied + refs.len());
        refs.insert(key, id);
        Ok(id)
    }
}

pub(super) fn import_key(import: &NativeImport) -> ConcreteFunctionIdentity {
    ConcreteFunctionIdentity {
        declaration: import.binding.clone(),
        arguments: import.instance.arguments.clone(),
        generated: None,
    }
}

impl<'a> Links<'a> {
    pub(super) fn base(&self) -> Option<&'a Contracts> {
        self.delta.as_ref().map(|d| d.base)
    }

    pub(in crate::bytecode::compact_emit) fn installed(
        &self,
        key: &ConcreteFunctionIdentity,
        cancel: &CancellationToken,
    ) -> Result<(FunctionRef, &'a Signature), EmitError> {
        let missing = || invalid(cancel, "missing concrete script application");
        let delta = self.delta.as_ref().ok_or_else(missing)?;
        let symbol = self.symbol(key, cancel)?;
        let signature = delta.base.signature(&symbol).ok_or_else(missing)?;
        Ok((delta.reference(symbol)?, signature))
    }

    pub(super) fn script_ref(
        &self,
        key: &ConcreteFunctionIdentity,
        cancel: &CancellationToken,
    ) -> Result<FunctionRef, EmitError> {
        if let Some(local) = self.mir.function(key) {
            return Ok(self.function_ref(local.module, local.function));
        }
        self.installed(key, cancel).map(|(id, _)| id)
    }

    pub(super) fn prepare_cells(&mut self, cancel: &CancellationToken) -> Result<(), EmitError> {
        let mut supplied = HashSet::new();
        if self.delta.is_some() {
            for initializer in &self.mir.update_evidence().initializers {
                check_cancel(cancel)?;
                supplied.insert(&initializer.declaration);
            }
        }
        let mut defining = HashMap::new();
        let mut additions = Vec::new();
        for (owner, module) in self.mir.modules().iter().enumerate() {
            let mut indices = Vec::new();
            for slot in &module.module_slots {
                check_cancel(cancel)?;
                let contract = &slot.contract;
                if let Some(local) = contract.local_owner() {
                    self.local_grants.entry(local).or_default();
                }
                let Some(delta) = &mut self.delta else {
                    continue;
                };
                let new = supplied.contains(&contract.declaration);
                if module.identity == contract.supplier && new {
                    additions.push((owner, indices.len()));
                    indices.push(0);
                    continue;
                }
                let declaration = self
                    .symbols
                    .definition(&contract.declaration)
                    .map_err(|_| invalid(cancel, "static name"))?;
                let key = Directory::cell_key(&declaration, &[])
                    .map_err(|_| invalid(cancel, "static key"))?;
                if !new && let Some(local) = contract.local_owner() {
                    // A relocated default can be the only reader in this edit.
                    // P4 always extends the supplier's grant. Intern its
                    // reference once regardless of importer traversal order.
                    let supplier = self.modules[&contract.supplier];
                    let index = *defining.entry(&contract.declaration).or_insert_with(|| {
                        let refs = &mut delta.parts[supplier].cell_refs;
                        let index = refs.len();
                        delta
                            .grant_rows
                            .push((Row::new(ModuleRef::new(supplier), index), local));
                        refs.push(key.clone());
                        index
                    });
                    if supplier == owner {
                        indices.push(index);
                        continue;
                    }
                }
                let refs = &mut delta.parts[owner].cell_refs;
                indices.push(refs.len());
                refs.push(key);
            }
            if let Some(delta) = &mut self.delta {
                delta.cells.push(indices);
            }
        }
        if let Some(delta) = &mut self.delta {
            let mut next = delta
                .parts
                .iter()
                .map(|part| part.cell_refs.len())
                .collect::<Vec<_>>();
            for (owner, index) in additions {
                check_cancel(cancel)?;
                delta.cells[owner][index] = next[owner];
                next[owner] += 1;
            }
        }
        if self.local_grants.is_empty() {
            return Ok(());
        }
        // Walk each lexical chain once, irrespective of how many cells the
        // owner declares. A sibling initializer can also read a local cell.
        for (index, module) in self.mir.modules().iter().enumerate() {
            for body in &module.functions {
                check_cancel(cancel)?;
                let id = self.function_ref(index, body.id);
                let mut source = self.authored_source(&body.instance).cloned();
                while let Some(owner) = source {
                    if let Some(grants) = self.local_grants.get_mut(&owner) {
                        grants.push(id);
                    }
                    source = owner.parent().cloned();
                }
            }
        }
        Ok(())
    }

    pub(in crate::bytecode::compact_emit) fn cell_index(
        &self,
        module: usize,
        index: usize,
    ) -> usize {
        self.delta
            .as_ref()
            .map_or(index, |d| d.cells[module][index])
    }

    pub(super) fn cell_reference(&self, module: usize, index: usize) -> bool {
        self.delta
            .as_ref()
            .is_some_and(|d| d.cells[module][index] < d.parts[module].cell_refs.len())
    }

    pub(super) fn prepare_imports(&mut self, cancel: &CancellationToken) -> Result<(), EmitError> {
        let Some(delta) = &mut self.delta else {
            return Ok(());
        };
        for (part, imports) in delta.parts.iter_mut().zip(&mut self.natives) {
            let mut added = Vec::new();
            for import in mem::take(&mut imports.values) {
                check_cancel(cancel)?;
                let key = import_key(&import);
                if delta.base.has_import(&part.module.identity, &key) {
                    part.import_refs.push(key);
                    imports.values.push(import);
                } else {
                    added.push(import);
                }
            }
            imports.values.extend(added);
            for (index, import) in imports.values.iter().enumerate() {
                check_cancel(cancel)?;
                *imports
                    .indices
                    .get_mut(&import.instance)
                    .expect("collected import") = index;
            }
        }
        Ok(())
    }

    pub(in crate::bytecode::compact_emit) fn import_prefix(&self, owner: usize) -> usize {
        self.delta
            .as_ref()
            .map_or(0, |d| d.parts[owner].import_refs.len())
    }

    pub(super) fn prepare_tables(&mut self, cancel: &CancellationToken) -> Result<(), EmitError> {
        if self.delta.is_none() {
            return Ok(());
        }
        // An alias is a key even if its provider is also being appended.
        // Resolve producers before partitioning invalidates their ordinals.
        let mut aliases = HashMap::new();
        for table in self.vtables.iter().flatten() {
            check_cancel(cancel)?;
            if matches!(table.entry, Entry::Alias) {
                let row = self.table(&table.application)?;
                let target = &self.vtables[row.owner.index()][row.index as usize];
                let key = match &target.entry {
                    Entry::Definition(t) => (t.receiver.clone(), Ty::interface(t.view.clone())),
                    Entry::Installed(receiver, view) => (receiver.clone(), view.clone()),
                    Entry::Alias => return Err(invalid(cancel, "dispatch alias chain")),
                };
                aliases.insert(table.application.clone(), key);
            }
        }
        let delta = self.delta.as_mut().expect("patch");
        self.suppliers.clear();
        for (part, tables) in delta.parts.iter_mut().zip(&mut self.vtables) {
            let mut added = Vec::new();
            for table in mem::take(tables) {
                check_cancel(cancel)?;
                match &table.entry {
                    Entry::Definition(_) => {
                        added.push(table);
                        continue;
                    }
                    Entry::Alias => part.row_refs.push(aliases[&table.application].clone()),
                    Entry::Installed(receiver, view) => {
                        part.row_refs.push((receiver.clone(), view.clone()))
                    }
                }
                tables.push(table);
            }
            tables.extend(added);
        }
        Ok(())
    }

    pub(super) fn table_prefix(&self, owner: usize) -> usize {
        self.delta
            .as_ref()
            .map_or(0, |d| d.parts[owner].row_refs.len())
    }

    pub(in crate::bytecode::compact_emit) fn finish_patch(
        self,
        mut program: CompactProgram,
        cancel: &CancellationToken,
    ) -> Result<EmittedPatch, EmitError> {
        // P3 numbers references after supplied bodies. Use that final order
        // for both edge collection and the portable function directory.
        let refs = mem::take(
            &mut *self
                .delta
                .as_ref()
                .expect("patch emission")
                .references
                .lock()
                .unwrap(),
        );
        let mut ordered = vec![None; refs.len()];
        for (key, id) in refs {
            check_cancel(cancel)?;
            if !self.modules.contains_key(key.module()) {
                return Err(invalid(cancel, "missing patch reference owner"));
            }
            ordered[id.index() - program.functions.len()] = Some(key);
        }
        self.dependencies(&mut program, &ordered, cancel)?;
        let delta = self.delta.expect("patch emission");
        let mut functions = Vec::new();
        for body in program.functions {
            check_cancel(cancel)?;
            functions.push(
                if body.role == BodyRole::Ordinary && delta.base.slot(&body.identity).is_some() {
                    Function::Replace(body)
                } else {
                    Function::Add(body)
                },
            );
        }
        for key in ordered {
            check_cancel(cancel)?;
            functions.push(Function::Reference(key.expect("dense patch references")));
        }
        let mut grants = Vec::new();
        if !delta.grant_rows.is_empty() {
            // Replacements inherit installed permissions. Filter those bodies
            // once per lexical owner even when it contains several cells.
            let mut locals = self.local_grants;
            for family in locals.values_mut() {
                check_cancel(cancel)?;
                family.retain(|id| matches!(functions[id.index()], Function::Add(_)));
            }
            for (cell, local) in delta.grant_rows {
                check_cancel(cancel)?;
                let permitted = &locals[local];
                if !permitted.is_empty() {
                    grants.push(Grant {
                        cell,
                        permitted: permitted.clone(),
                    });
                }
            }
        }
        let mut modules = delta.parts;
        let mut dependencies = Vec::with_capacity(modules.len());
        for (part, mut module) in modules.iter_mut().zip(program.modules) {
            check_cancel(cancel)?;
            dependencies.push(mem::take(&mut module.dependencies));
            part.module = module;
        }
        let reload = program
            .reload
            .ok_or_else(|| invalid(cancel, "missing patch obligations"))?;
        let patch = Patch {
            modules,
            functions,
            grants,
            recipes: reload.recipes,
            extra_layouts: reload.extra_layouts,
            source_manifest: program.source_manifest,
            reflection: program.reflection,
            source_text: None,
        };
        Ok(EmittedPatch {
            patch,
            dependencies,
        })
    }
}
