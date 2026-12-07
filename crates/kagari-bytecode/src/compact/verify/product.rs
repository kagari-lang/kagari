use super::{Budget, ClosureEntry, VerifyError, require};
use crate::compact::{
    catalog::{direct_script, graph::Graph, local_callable_owner},
    program::{CompactFunction, CompactModule, CompactProgram},
};
use kagari_base::identity::{ModuleIdentity, definition::DefinitionId};
use kagari_exec::{
    declarations::{FieldDef, TypeDeclaration, host::HostFieldRef},
    exec_types::{ConcreteFunctionIdentity, GeneratedEntry},
    source::AuthoredDeclaration,
};
use std::collections::{HashMap, hash_map::Entry};

pub(super) struct Product<'a> {
    program: &'a CompactProgram,
    graph: Graph<'a>,
    closures: &'a [Option<ClosureEntry>],
    anchors: HashMap<&'a DefinitionId, &'a AuthoredDeclaration>,
    external_types: Vec<HashMap<&'a DefinitionId, &'a TypeDeclaration>>,
    fields: HashMap<(usize, u32), (&'a HostFieldRef, &'a FieldDef)>,
}

impl<'a> Product<'a> {
    pub(super) fn new(
        graph: Graph<'a>,
        closures: &'a [Option<ClosureEntry>],
        budget: &Budget<'_>,
    ) -> Result<Self, VerifyError> {
        let program = graph.program;
        let mut external_types = Vec::with_capacity(program.modules.len());
        for module in &program.modules {
            budget.check()?;
            let mut types = HashMap::new();
            for declared in &module.external_types {
                budget.check()?;
                types.insert(&declared.declaration, declared);
            }
            external_types.push(types);
        }
        let mut anchors = HashMap::new();
        if let Some(manifest) = &program.update_evidence.source_manifest {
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
            closures,
            anchors,
            external_types,
            fields: HashMap::new(),
        })
    }

    pub(super) fn module_index(&self, identity: &ModuleIdentity) -> Result<usize, VerifyError> {
        self.graph.owner(identity)
    }

    pub(super) fn module(&self, index: usize) -> &'a CompactModule {
        &self.program.modules[index]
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

    pub(super) fn callee(
        &self,
        owner: usize,
        target: u32,
    ) -> Result<&'a CompactFunction, VerifyError> {
        let callee = self
            .program
            .functions
            .get(target as usize)
            .ok_or(VerifyError::InvalidProduct("direct call target index"))?;
        let invalid = VerifyError::InvalidProduct(
            "direct call target must be a synchronous named script body",
        );
        let declaration = &callee.identity.declaration;
        let named = self.graph.named(declaration).ok_or(invalid)?;
        require(
            !callee.is_async && callee.identity.generated.is_none() && direct_script(named),
            "direct call target must be a synchronous named script body",
        )?;
        let supplier = self.module_index(callee.identity.module())?;
        require(
            self.graph.scope(owner).contains(&supplier),
            "direct call target dependency",
        )?;
        require(
            self.graph.callable_access(named, owner),
            "direct call target visibility",
        )?;
        Ok(callee)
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
        let owner = self
            .graph
            .named(&callee.identity.declaration)
            .and_then(local_callable_owner);
        require(
            !callee.is_async
                && callee.identity.generated.is_none()
                && callee.identity.arguments.is_empty()
                && creator.generated.is_none()
                && owner == Some(&creator.declaration),
            "named function value target is not local to the creator's declaration",
        )?;
        Ok(callee)
    }

    pub(super) fn resume(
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
            body.is_async
                && matches!(body.identity.generated.as_deref(),
                    Some(GeneratedEntry::AsyncResume { factory }) if factory.as_ref() == creator),
            "MakeFuture target is not this factory's async resume",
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
