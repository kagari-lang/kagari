use super::{Budget, ClosureEntry, VerifiedVTableAbi, VerifyError, require};
use crate::{
    catalog::{graph::Graph, reference_error},
    program::{CompactFunction, CompactModule, CompactProgram},
};
use kagari_base::identity::{ModuleIdentity, definition::DefinitionId};
use kagari_exec::{
    declarations::{
        FieldDef, TypeDeclaration, TypeDefKind, host::HostFieldRef, native::NativeStorageLayout,
    },
    exec_types::{ConcreteFunctionIdentity, PublicItem, proofs::ProofCatalog},
    source::AuthoredDeclaration,
};
use std::collections::{HashMap, hash_map::Entry};

pub(super) struct Product<'a> {
    program: &'a CompactProgram,
    graph: Graph<'a>,
    proofs: &'a [ProofCatalog<'a>],
    closures: &'a [Option<ClosureEntry>],
    vtables: &'a [Vec<VerifiedVTableAbi>],
    anchors: HashMap<&'a DefinitionId, &'a AuthoredDeclaration>,
    external_types: Vec<HashMap<&'a DefinitionId, &'a TypeDeclaration>>,
    task_storage: Option<usize>,
    fields: HashMap<(usize, u32), (&'a HostFieldRef, &'a FieldDef)>,
}

impl<'a> Product<'a> {
    pub(super) fn new(
        graph: Graph<'a>,
        proofs: &'a [ProofCatalog<'a>],
        closures: &'a [Option<ClosureEntry>],
        vtables: &'a [Vec<VerifiedVTableAbi>],
        budget: &Budget<'_>,
    ) -> Result<Self, VerifyError> {
        let program = graph.program;
        let mut external_types = Vec::with_capacity(program.modules.len());
        let mut task_storage = None;
        for (index, module) in program.modules.iter().enumerate() {
            budget.check()?;
            if module.identity.package() == "kagari-core" && module.identity.path_eq(&["task"]) {
                for item in &module.contract.public_items {
                    budget.check()?;
                    if matches!(item, PublicItem::Type(ty) if ty.name == "Task"
                        && ty.kind == TypeDefKind::NativeStorage(NativeStorageLayout::Task)
                        && ty.generic_params.len() == 1)
                    {
                        task_storage = Some(index);
                        break;
                    }
                }
            }
            let mut types = HashMap::new();
            for declared in &module.external_types {
                budget.check()?;
                types.insert(&declared.declaration, declared);
            }
            external_types.push(types);
        }
        let mut anchors = HashMap::new();
        if let Some(manifest) = &program.source_manifest {
            manifest
                .validate_limits(budget.cancel)
                .map_err(reference_error)?;
            for anchor in &manifest.declarations {
                budget.check()?;
                require(
                    anchors.insert(&anchor.declaration, anchor).is_none(),
                    "duplicate authored origin anchor",
                )?;
            }
        }
        Ok(Self {
            program,
            graph,
            proofs,
            closures,
            vtables,
            anchors,
            external_types,
            task_storage,
            fields: HashMap::new(),
        })
    }

    pub(super) fn module_index(&self, identity: &ModuleIdentity) -> Result<usize, VerifyError> {
        self.graph.owner(identity)
    }

    pub(super) fn module(&self, index: usize) -> &'a CompactModule {
        &self.program.modules[index]
    }

    pub(super) fn interface_vtable(
        &self,
        owner: usize,
        index: u32,
    ) -> Result<&VerifiedVTableAbi, VerifyError> {
        self.vtables
            .get(owner)
            .and_then(|tables| tables.get(index as usize))
            .ok_or(VerifyError::InvalidProduct(
                "compact interface vtable index",
            ))
    }

    pub(super) fn proofs(&self, owner: usize) -> Result<&ProofCatalog<'a>, VerifyError> {
        self.proofs
            .get(owner)
            .ok_or(VerifyError::InvalidProduct("compact interface proof scope"))
    }

    pub(super) fn graph(&self) -> &Graph<'a> {
        &self.graph
    }

    pub(super) fn program(&self) -> &'a CompactProgram {
        self.program
    }

    pub(super) fn closure(&self, index: usize) -> Option<&'a ClosureEntry> {
        self.closures.get(index)?.as_ref()
    }

    pub(super) fn anchor(&self, declaration: &DefinitionId) -> Option<&'a AuthoredDeclaration> {
        self.anchors.get(declaration).copied()
    }

    pub(super) fn named_value(
        &self,
        creator: &ConcreteFunctionIdentity,
        target: u32,
    ) -> Result<&'a CompactFunction, VerifyError> {
        let callee =
            self.program
                .functions
                .get(target as usize)
                .ok_or(VerifyError::InvalidProduct(
                    "named function value target index",
                ))?;
        require(
            !callee.is_async && self.graph.named_value_access(creator, &callee.identity),
            "named function value target is not local to the creator's declaration",
        )?;
        Ok(callee)
    }

    pub(super) fn has_task_storage(&self, accessor: usize) -> bool {
        self.task_storage
            .is_some_and(|owner| self.graph.scope(accessor).contains(&owner))
    }

    pub(super) fn future_body(
        &self,
        creator: &ConcreteFunctionIdentity,
        target: u32,
    ) -> Result<&'a CompactFunction, VerifyError> {
        let body = self
            .program
            .functions
            .get(target as usize)
            .ok_or(VerifyError::InvalidProduct("MakeFuture target index"))?;
        require(
            body.is_async && body.identity.matches_creation(Some(creator), true),
            "MakeFuture target is not this creator's Future body",
        )?;
        Ok(body)
    }

    pub(super) fn field(
        &mut self,
        module: usize,
        field: u32,
        budget: &mut Budget<'_>,
    ) -> Result<(&'a HostFieldRef, &'a FieldDef), VerifyError> {
        let invalid = VerifyError::InvalidProduct("host field descriptor");
        Ok(*match self.fields.entry((module, field)) {
            Entry::Occupied(entry) => entry.into_mut(),
            Entry::Vacant(entry) => {
                let id = self.program.modules[module]
                    .host_fields
                    .get(field as usize)
                    .ok_or(invalid)?;
                let owner = self.external_types[module].get(id.owner()).ok_or(invalid)?;
                budget.work(owner.definition.fields.len())?;
                let field = id.resolve(owner).map_err(|_| invalid)?;
                entry.insert((id, field))
            }
        })
    }
}
