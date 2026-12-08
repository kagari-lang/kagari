use crate::compact::{
    catalog::{check, layout_error, local_callable_owner, reference_error, require},
    program::CompactProgram,
    verify::VerifyError,
    word::MAX_INTERFACE_CONTRACT,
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
    declarations::{FnDecl, TraitDef, TypeDef},
    decode_limits::{MAX_FUNCTIONS, MAX_MODULES, MAX_NESTED_RECORDS, MAX_TABLE_RECORDS},
    exec_types::{
        ConcreteFunctionIdentity, InterfaceTable, PublicItem,
        bridges::InterfaceTableKey,
        identity::AbiDeclarations,
        named::{NamedContract, NamedDeclaration},
        verify,
    },
};
use kagari_types::{ty::TyKind, visibility::Visibility};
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
    methods: HashMap<DefinitionId, MethodBinding<'a>>,
    interface_abis: HashMap<&'a InterfaceTableKey, InterfaceBinding<'a>>,
    inherited: HashMap<&'a DefinitionId, InheritedMethod<'a>>,
}

pub(in crate::compact) struct InheritedMethod<'a> {
    pub(in crate::compact) authored: &'a DefinitionId,
    pub(in crate::compact) table: &'a InterfaceTable,
}

struct InterfaceBinding<'a> {
    owner: usize,
    item_index: usize,
    abi: &'a InterfaceTable,
}

struct MethodBinding<'a> {
    member: &'a FnDecl,
    interface: Option<&'a DefinitionId>,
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
        let mut methods = HashMap::new();
        let mut interface_abis = HashMap::new();
        let mut inherited = HashMap::new();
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
                contract.function_origins.len(),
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
            for (item_index, item) in contract.public_items.iter().enumerate() {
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
                    PublicItem::InterfaceTable(table) => {
                        require(
                            interface_abis
                                .insert(
                                    &table.key,
                                    InterfaceBinding {
                                        owner: index,
                                        item_index,
                                        abi: table,
                                    },
                                )
                                .is_none(),
                            "duplicate interface ABI",
                        )?;
                        if let (Some(implementation), TyKind::Trait(interface)) =
                            (table.key.authored(), table.trait_type.kind())
                        {
                            for origin in &table.method_origins {
                                work.charge(1)?;
                                require(
                                    inherited
                                        .insert(
                                            &origin.placement,
                                            InheritedMethod {
                                                authored: &origin.authored,
                                                table,
                                            },
                                        )
                                        .is_none(),
                                    "duplicate compact inherited method placement",
                                )?;
                            }
                            add_methods(
                                &mut methods,
                                implementation,
                                &table.methods,
                                Some(&interface.declaration),
                                &mut work,
                            )?;
                        }
                    }
                    PublicItem::InherentTable(table) => {
                        add_methods(
                            &mut methods,
                            &table.declaration,
                            &table.methods,
                            None,
                            &mut work,
                        )?;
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
            if function.interface_calls.len() > MAX_INTERFACE_CONTRACT as usize + 1 {
                return Err(VerifyError::Limit("interface call contracts"));
            }
            work.charge(
                function.signature.params.len()
                    + function.refs.len()
                    + function.scalars.len()
                    + function.interface_calls.len(),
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
            methods,
            interface_abis,
            inherited,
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

    pub(in crate::compact) fn interface_abi(
        &self,
        owner: usize,
        implementation: &InterfaceTableKey,
    ) -> Option<(usize, &'a InterfaceTable)> {
        let binding = self.interface_abis.get(implementation)?;
        (binding.owner == owner).then_some((binding.item_index, binding.abi))
    }

    pub(super) fn callable_trait(&self, id: &DefinitionId, owner: usize) -> Option<&'a TraitDef> {
        self.scoped_trait(id, owner)
            .filter(|record| record.public || record.owner == owner)
            .map(|record| record.abi)
    }

    pub(super) fn ancestry_trait(&self, id: &DefinitionId, owner: usize) -> Option<&'a TraitDef> {
        self.scoped_trait(id, owner).map(|record| record.abi)
    }

    pub(super) fn method_member(&self, id: &DefinitionId) -> Option<&'a FnDecl> {
        self.methods.get(id).map(|binding| binding.member)
    }

    pub(in crate::compact) fn inherited_method(
        &self,
        id: &DefinitionId,
    ) -> Option<&InheritedMethod<'a>> {
        self.inherited.get(id)
    }

    pub(in crate::compact) fn authored_source<'b>(
        &self,
        identity: &'b ConcreteFunctionIdentity,
    ) -> Option<&'b DefinitionId>
    where
        'a: 'b,
    {
        let placement = identity.enclosing_declaration()?;
        Some(
            self.inherited_method(placement)
                .map_or(placement, |method| method.authored),
        )
    }

    pub(in crate::compact) fn inherited_arity(&self, id: &DefinitionId) -> Option<usize> {
        let inherited = self.inherited_method(id)?;
        let member = self.method_member(id)?;
        Some(inherited.table.generic_params.len() + member.signature.generic_params.len())
    }

    /// A relocated local remains scoped to its authored lexical declaration.
    /// The receiving module owns the body, but does not declare a new callable.
    pub(in crate::compact) fn relocated_local_visible(
        local: &DefinitionId,
        mut source: &DefinitionId,
    ) -> bool {
        let Some(owner) = local.parent() else {
            return false;
        };
        loop {
            if source == owner {
                return true;
            }
            let Some(parent) = source.parent() else {
                return false;
            };
            source = parent;
        }
    }

    pub(in crate::compact) fn relocated_access(
        &self,
        local: &DefinitionId,
        caller: &ConcreteFunctionIdentity,
        supplier: &ModuleIdentity,
    ) -> bool {
        caller.module() == supplier
            && self
                .authored_source(caller)
                .is_some_and(|source| Self::relocated_local_visible(local, source))
    }

    pub(in crate::compact) fn named_value_access(
        &self,
        caller: &ConcreteFunctionIdentity,
        target: &ConcreteFunctionIdentity,
    ) -> bool {
        if let Some(local) = target.relocated_local() {
            return self.relocated_access(local, caller, target.module());
        }
        target.generated.is_none()
            && target.arguments.is_empty()
            && caller.generated.is_none()
            && self
                .named(&target.declaration)
                .and_then(local_callable_owner)
                == Some(&caller.declaration)
    }

    pub(super) fn inherited_access(&self, id: &DefinitionId, accessor: usize) -> bool {
        self.inherited_method(id).is_some_and(|method| {
            method.authored.parent().is_some_and(|interface| {
                self.owner(id.module())
                    .is_ok_and(|supplier| self.scope(accessor).contains(&supplier))
                    && self.trait_member_access(id, interface, accessor)
            })
        })
    }

    /// Static dispatch targets the impl placement. For a materialized default's
    /// outgoing calls, ordinary names instead use the trait body's lexical scope;
    /// the default can also select a checked member of its own concrete impl.
    pub(in crate::compact) fn script_access(
        &self,
        target: &ConcreteFunctionIdentity,
        owner: usize,
        caller: Option<&ConcreteFunctionIdentity>,
    ) -> bool {
        let id = &target.declaration;
        let access = |accessor| {
            if let Some(record) = self.named(id) {
                return self.callable_access(record, accessor);
            }
            self.inherited_access(id, accessor)
        };
        let Some(mut caller) = caller else {
            return access(owner);
        };
        if let Some(local) = target.relocated_local() {
            return self.relocated_access(local, caller, target.module());
        }
        if let Some(source) = caller
            .enclosing_declaration()
            .filter(|source| source.module() != caller.module())
        {
            return self.owner(source.module()).is_ok_and(access);
        }
        let Some(source) = caller
            .enclosing_declaration()
            .and_then(|placement| self.inherited_method(placement))
        else {
            return access(owner);
        };
        let Ok(lexical) = self.owner(source.authored.module()) else {
            return false;
        };
        if access(lexical) {
            return true;
        }
        if id.parent() != source.table.key.authored() || !access(owner) {
            return false;
        }
        // A method selected on the substituted Self may use its placement's
        // authority, but not a different application of the same impl header.
        while let Some(parent) = caller.enclosing() {
            caller = parent;
        }
        let arity = source.table.generic_params.len();
        caller
            .arguments
            .get(..arity)
            .is_some_and(|args| target.arguments.get(..arity) == Some(args))
    }

    /// Trait implementations use the checked trait's access, not the synthetic
    /// private visibility of the implementation's member declaration.
    pub(in crate::compact) fn callable_access(
        &self,
        record: &NamedDeclaration,
        accessor: usize,
    ) -> bool {
        let id = &record.declaration;
        let Ok(owner) = self.owner(id.module()) else {
            return false;
        };
        if !self.scope(accessor).contains(&owner) {
            return false;
        }
        let visible = record
            .visibility
            .allows(id.module(), &self.program.modules[accessor].identity);
        if id.kind() != Some(DefinitionKind::Method) {
            return visible;
        }
        let Some(NamedContract::Implementation(header)) = id
            .parent()
            .and_then(|parent| self.named(parent))
            .map(|parent| &parent.contract)
        else {
            return false;
        };
        let member = self.methods.get(id);
        if let Some(TyKind::Trait(interface)) = header.trait_type.as_ref().map(|ty| ty.kind()) {
            return self.trait_member_access(id, &interface.declaration, accessor);
        }
        visible
            && (record.visibility != Visibility::Public
                || member.is_some_and(|member| member.interface.is_none()))
    }

    fn trait_member_access(
        &self,
        id: &DefinitionId,
        interface: &DefinitionId,
        accessor: usize,
    ) -> bool {
        self.methods
            .get(id)
            .is_some_and(|member| member.interface == Some(interface))
            && self.callable_trait(interface, accessor).is_some()
    }

    pub(super) fn public_trait(&self, id: &DefinitionId, accessor: usize) -> Option<&'a TraitDef> {
        self.scoped_trait(id, accessor)
            .filter(|binding| binding.public)
            .map(|binding| binding.abi)
    }

    pub(in crate::compact) fn public_type(
        &self,
        id: &DefinitionId,
        accessor: usize,
    ) -> Option<&'a PublicItem> {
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

fn add_methods<'a>(
    index: &mut HashMap<DefinitionId, MethodBinding<'a>>,
    implementation: &DefinitionId,
    methods: &'a [FnDecl],
    interface: Option<&'a DefinitionId>,
    work: &mut Work<'_>,
) -> Result<(), VerifyError> {
    for member in methods {
        work.charge(1)?;
        let id = implementation
            .child(DefinitionKind::Method, &member.signature.name, 0)
            .map_err(|_| VerifyError::InvalidProduct("script method table identity"))?;
        require(
            index
                .insert(id, MethodBinding { member, interface })
                .is_none(),
            "duplicate script method table member",
        )?;
    }
    Ok(())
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
