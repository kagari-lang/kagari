use crate::compact::{
    catalog::{check, layout_error, reference_error, require},
    program::CompactProgram,
    verify::VerifyError,
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        DefinitionKind, ModuleIdentity,
        definition::DefinitionId,
        references::{DefinitionReferenceError, DefinitionReferences},
        wire::MAX_PORTABLE_IDENTITY_RECORDS,
    },
};
use kagari_exec::{
    declarations::{TraitDef, TypeDef},
    decode_limits::{MAX_FUNCTIONS, MAX_MODULES, MAX_NESTED_RECORDS, MAX_TABLE_RECORDS},
    exec_types::{PublicItem, identity::AbiDeclarations, named::NamedDeclaration, verify},
};
use std::collections::{HashMap, HashSet, btree_set::BTreeSet};

pub(in crate::compact) struct Graph<'a> {
    pub(in crate::compact) program: &'a CompactProgram,
    owners: HashMap<&'a ModuleIdentity, usize>,
    scopes: Vec<BTreeSet<usize>>,
    declarations: Vec<HashSet<DefinitionId>>,
    named: HashMap<&'a DefinitionId, &'a NamedDeclaration>,
    public_types: HashMap<DefinitionId, &'a PublicItem>,
    private_types: HashMap<&'a DefinitionId, &'a TypeDef>,
    traits: HashMap<DefinitionId, TraitBinding<'a>>,
}

struct TraitBinding<'a> {
    owner: usize,
    abi: &'a TraitDef,
    public: bool,
}

impl<'a> Graph<'a> {
    pub(in crate::compact) fn new(
        program: &'a CompactProgram,
        cancel: &CancellationToken,
    ) -> Result<Self, VerifyError> {
        check(cancel)?;
        if program.modules.len() > MAX_MODULES || program.functions.len() > MAX_FUNCTIONS {
            return Err(VerifyError::Limit("compact modules or functions"));
        }
        require(program.root.index() < program.modules.len(), "root module")?;
        let mut owners = HashMap::new();
        let mut declarations = Vec::new();
        let mut named = HashMap::new();
        let mut public_types = HashMap::new();
        let mut private_types = HashMap::new();
        let mut traits = HashMap::new();
        let mut work = Work::new(cancel);
        let mut remaining = MAX_PORTABLE_IDENTITY_RECORDS;
        for (index, module) in program.modules.iter().enumerate() {
            check(cancel)?;
            require(
                module.identity.within_path_limit()
                    && !module.identity.package().as_str().is_empty()
                    && module.identity.segments().all(|name| !name.is_empty())
                    && owners.insert(&module.identity, index).is_none(),
                "module identity",
            )?;
            work.charge(module.dependencies.len())?;
            let mut seen = HashSet::new();
            for dependency in &module.dependencies {
                check(cancel)?;
                require(
                    dependency.index() < program.modules.len()
                        && dependency.index() != index
                        && seen.insert(*dependency),
                    "module dependency",
                )?;
            }
            let contract = &module.contract;
            if [
                module.structures.len(),
                module.enumerations.len(),
                module.statics.len(),
                module.vtables.len(),
                module.native_imports.len(),
                module.host_fields.len(),
            ]
            .into_iter()
            .any(|count| count > usize::from(u16::MAX))
            {
                return Err(VerifyError::Limit("compact module short-indexed tables"));
            }
            for count in [
                contract.named_declarations.len(),
                contract.private_types.len(),
                contract.native_declarations.len(),
                contract.public_items.len(),
                contract.trait_references.len(),
                contract.trait_contracts.len(),
                module.statics.len(),
                module.external_types.len(),
                module.structures.len(),
                module.enumerations.len(),
                module.constants.len(),
                module.host_fields.len(),
                module.native_imports.len(),
                module.vtables.len(),
            ] {
                work.charge(count)?;
            }
            let mut inventory = AbiDeclarations::from(contract)
                .collect(&module.identity, cancel)
                .map_err(reference_error)?;
            for record in &contract.named_declarations {
                check(cancel)?;
                require(
                    named.insert(&record.declaration, record).is_none(),
                    "duplicate named declaration",
                )?;
            }
            let root = DefinitionId::root(module.identity.clone())
                .map_err(|_| VerifyError::InvalidProduct("module identity"))?;
            let mut public_names = HashSet::new();
            for item in &contract.public_items {
                check(cancel)?;
                if !matches!(
                    item,
                    PublicItem::InterfaceTable(_) | PublicItem::InherentTable(_)
                ) {
                    require(
                        public_names.insert((item.category(), item.name())),
                        "duplicate public ABI record",
                    )?;
                }
                match item {
                    PublicItem::Type(definition) => {
                        let id = root
                            .child(definition.kind.definition_kind(), &definition.name, 0)
                            .map_err(|_| VerifyError::InvalidProduct("public type identity"))?;
                        public_types.insert(id, item);
                    }
                    PublicItem::Trait(abi) => {
                        let id = root
                            .child(DefinitionKind::Trait, &abi.name, 0)
                            .map_err(|_| VerifyError::InvalidProduct("trait identity"))?;
                        traits.insert(
                            id,
                            TraitBinding {
                                owner: index,
                                abi,
                                public: true,
                            },
                        );
                    }
                    _ => {}
                }
            }
            for record in &contract.trait_contracts {
                check(cancel)?;
                require(
                    traits
                        .insert(
                            record.declaration.clone(),
                            TraitBinding {
                                owner: index,
                                abi: &record.abi,
                                public: false,
                            },
                        )
                        .is_none(),
                    "duplicate trait declaration",
                )?;
            }
            for declaration in &contract.private_types {
                check(cancel)?;
                require(
                    private_types
                        .insert(&declaration.declaration, &declaration.definition)
                        .is_none(),
                    "duplicate private type identity",
                )?;
            }
            // Only supplier-owned, structurally valid static descriptors can declare a
            // private storage name. Storage admission separately proves every binding.
            for slot in &module.statics {
                check(cancel)?;
                if slot.contract.supplier == module.identity {
                    require(slot.contract.valid(cancel), "static declaration")?;
                    inventory.insert(slot.contract.declaration.clone());
                }
            }
            remaining = remaining
                .checked_sub(inventory.len())
                .ok_or(VerifyError::Limit("declaration inventory"))?;
            declarations.push(inventory);
        }
        for function in &program.functions {
            check(cancel)?;
            if function.signature.params.len() > MAX_NESTED_RECORDS
                || function.refs.len() > usize::from(u16::MAX)
                || function.scalars.len() > usize::from(u16::MAX)
            {
                return Err(VerifyError::Limit("compact body header"));
            }
            work.charge(
                function.signature.params.len() + function.refs.len() + function.scalars.len(),
            )?;
        }
        let scopes = (0..program.modules.len())
            .map(|index| closure(program, index, &mut work))
            .collect::<Result<Vec<_>, _>>()?;
        require(
            scopes[program.root.index()].len() == program.modules.len(),
            "unreachable compact module",
        )?;
        Ok(Self {
            program,
            owners,
            scopes,
            declarations,
            named,
            public_types,
            private_types,
            traits,
        })
    }

    pub(in crate::compact) fn owner(&self, id: &ModuleIdentity) -> Result<usize, VerifyError> {
        self.owners
            .get(id)
            .copied()
            .ok_or(VerifyError::InvalidProduct("unknown module owner"))
    }

    pub(in crate::compact) fn scope(&self, index: usize) -> &BTreeSet<usize> {
        &self.scopes[index]
    }

    pub(in crate::compact) fn named(&self, id: &DefinitionId) -> Option<&'a NamedDeclaration> {
        self.named.get(id).copied()
    }

    pub(super) fn public_type(&self, id: &DefinitionId, accessor: usize) -> Option<&'a PublicItem> {
        let item = self.public_types.get(id).copied()?;
        self.scope(accessor)
            .contains(&self.owner(id.module()).ok()?)
            .then_some(item)
    }

    pub(super) fn nominal(&self, id: &DefinitionId, accessor: usize) -> Option<&'a TypeDef> {
        if let Some(PublicItem::Type(definition)) = self.public_type(id, accessor) {
            return Some(definition);
        }
        self.scope(accessor)
            .contains(&self.owner(id.module()).ok()?)
            .then(|| self.private_types.get(id).copied())
            .flatten()
    }

    /// Admit foreign references by shape, dependency scope and exact owner ABI.
    pub(super) fn bind_trait_references(
        &self,
        accessor: usize,
        cancel: &CancellationToken,
    ) -> Result<VisibleTraits<'_, 'a>, VerifyError> {
        let module = &self.program.modules[accessor];
        let references = &module.contract.trait_references;
        verify::validate_trait_references(references, &module.identity, cancel)
            .map_err(layout_error)?;
        let mut imported = HashSet::new();
        for reference in references {
            check(cancel)?;
            require(
                self.scoped_trait(&reference.declaration, accessor)
                    .is_some_and(|binding| binding.abi == &reference.abi),
                "external trait differs from its owner",
            )?;
            imported.insert(&reference.declaration);
        }
        Ok(VisibleTraits {
            graph: self,
            accessor,
            imported,
        })
    }

    fn scoped_trait(&self, id: &DefinitionId, accessor: usize) -> Option<&TraitBinding<'a>> {
        let binding = self.traits.get(id)?;
        self.scope(accessor)
            .contains(&binding.owner)
            .then_some(binding)
    }

    pub(in crate::compact) fn declaration(
        &self,
        id: &DefinitionId,
        accessor: usize,
    ) -> Result<(), VerifyError> {
        let owner = self.owner(id.module())?;
        require(
            self.scope(accessor).contains(&owner) && self.declarations[owner].contains(id),
            "definition outside declaration scope",
        )
    }

    pub(in crate::compact) fn references(
        &self,
        record: &impl DefinitionReferences,
        accessor: usize,
        cancel: &CancellationToken,
    ) -> Result<(), VerifyError> {
        record
            .visit_definition_ids(
                &mut |id| {
                    cancel
                        .check()
                        .map_err(|_| DefinitionReferenceError::Cancelled)?;
                    let owner = *self
                        .owners
                        .get(id.module())
                        .ok_or(DefinitionReferenceError::InvalidContract)?;
                    if self.scope(accessor).contains(&owner)
                        && self.declarations[owner].contains(id)
                    {
                        Ok(())
                    } else {
                        Err(DefinitionReferenceError::InvalidContract)
                    }
                },
                cancel,
            )
            .map_err(reference_error)
    }
}

/// A module's declaration lookup, including foreign private traits only after
/// their carried reference has matched the reachable owner ABI.
pub(super) struct VisibleTraits<'g, 'a> {
    graph: &'g Graph<'a>,
    accessor: usize,
    imported: HashSet<&'a DefinitionId>,
}

impl<'a> VisibleTraits<'_, 'a> {
    pub(super) fn get(&self, id: &DefinitionId) -> Option<&'a TraitDef> {
        let binding = self.graph.scoped_trait(id, self.accessor)?;
        (binding.public || binding.owner == self.accessor || self.imported.contains(id))
            .then_some(binding.abi)
    }
}

fn closure(
    program: &CompactProgram,
    index: usize,
    work: &mut Work<'_>,
) -> Result<BTreeSet<usize>, VerifyError> {
    let mut seen = BTreeSet::from([index]);
    let mut pending = vec![index];
    while let Some(index) = pending.pop() {
        let module = &program.modules[index];
        work.charge(1 + module.dependencies.len())?;
        for next in &module.dependencies {
            if seen.insert(next.index()) {
                pending.push(next.index());
            }
        }
    }
    Ok(seen)
}

pub(super) struct Work<'a> {
    cancel: &'a CancellationToken,
    remaining: usize,
}

impl<'a> Work<'a> {
    pub(super) fn new(cancel: &'a CancellationToken) -> Self {
        Self {
            cancel,
            remaining: MAX_TABLE_RECORDS,
        }
    }

    pub(super) fn charge(&mut self, count: usize) -> Result<(), VerifyError> {
        check(self.cancel)?;
        self.remaining = self
            .remaining
            .checked_sub(count)
            .ok_or(VerifyError::Limit("compact catalog work"))?;
        Ok(())
    }
}
