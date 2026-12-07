use super::{Budget, VerifyError, require};
use crate::compact::program::{CompactFunction, CompactModule, CompactProgram};
use kagari_base::identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId};
use kagari_exec::{
    declarations::{
        FieldDef, TypeDeclaration, callable::CallableImplementation, host::HostFieldRef,
    },
    exec_types::{
        ConcreteFunctionIdentity, GeneratedEntry,
        named::{NamedContract, NamedDeclaration},
    },
    source::AuthoredDeclaration,
};
use std::collections::{HashMap, hash_map::Entry};

pub(super) struct Product<'a> {
    program: &'a CompactProgram,
    modules: HashMap<&'a ModuleIdentity, usize>,
    reachable: Vec<Option<Vec<bool>>>,
    names: HashMap<&'a DefinitionId, &'a NamedDeclaration>,
    anchors: HashMap<&'a DefinitionId, &'a AuthoredDeclaration>,
    external_types: Vec<HashMap<&'a DefinitionId, &'a TypeDeclaration>>,
    fields: HashMap<(usize, u32), (&'a HostFieldRef, &'a FieldDef)>,
}

impl<'a> Product<'a> {
    pub(super) fn new(
        program: &'a CompactProgram,
        budget: &Budget<'_>,
    ) -> Result<Self, VerifyError> {
        let mut modules = HashMap::new();
        let mut names = HashMap::new();
        let mut external_types = Vec::with_capacity(program.modules.len());
        for (index, module) in program.modules.iter().enumerate() {
            budget.check()?;
            modules.insert(&module.identity, index);
            for named in &module.contract.named_declarations {
                budget.check()?;
                names.insert(&named.declaration, named);
            }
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
            modules,
            reachable: vec![None; program.modules.len()],
            names,
            anchors,
            external_types,
            fields: HashMap::new(),
        })
    }

    pub(super) fn module_index(&self, identity: &ModuleIdentity) -> Result<usize, VerifyError> {
        self.modules
            .get(identity)
            .copied()
            .ok_or(VerifyError::InvalidProduct("function owner module"))
    }

    pub(super) fn module(&self, index: usize) -> &'a CompactModule {
        &self.program.modules[index]
    }

    pub(super) fn program(&self) -> &'a CompactProgram {
        self.program
    }

    pub(super) fn anchor(&self, declaration: &DefinitionId) -> Option<&'a AuthoredDeclaration> {
        self.anchors.get(declaration).copied()
    }

    pub(super) fn callee(
        &mut self,
        owner: usize,
        target: u32,
        budget: &mut Budget<'_>,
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
        let named = self.names.get(declaration).ok_or(invalid)?;
        require(
            !callee.is_async
                && callee.identity.generated.is_none()
                && declaration.kind() == Some(DefinitionKind::Function)
                && declaration.depth() == 1
                && matches!(&named.contract, NamedContract::Function(function)
                    if function.implementation == CallableImplementation::Script),
            "direct call target must be a synchronous named script body",
        )?;
        let supplier = self.module_index(callee.identity.module())?;
        if supplier != owner {
            if self.reachable[owner].is_none() {
                self.reachable[owner] = Some(dependency_closure(self.program, owner, budget)?);
            }
            let reachable = self.reachable[owner].as_ref().unwrap();
            require(reachable[supplier], "direct call target dependency")?;
        }
        require(
            named
                .visibility
                .allows(declaration.module(), &self.module(owner).identity),
            "direct call target visibility",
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

fn dependency_closure(
    program: &CompactProgram,
    owner: usize,
    budget: &mut Budget<'_>,
) -> Result<Vec<bool>, VerifyError> {
    let mut seen = vec![false; program.modules.len()];
    seen[owner] = true;
    let mut pending = vec![owner];
    while let Some(module) = pending.pop() {
        let dependencies = &program.modules[module].dependencies;
        budget.work(1 + dependencies.len())?;
        for dependency in dependencies {
            let visited = seen
                .get_mut(dependency.index())
                .ok_or(VerifyError::InvalidProduct("dependency module index"))?;
            if !*visited {
                *visited = true;
                pending.push(dependency.index());
            }
        }
    }
    Ok(seen)
}
