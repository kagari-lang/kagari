//! Owner-scoped collection using the existing signature and implementation lowerers.
pub mod defaults;
mod inherent;
pub mod script;
pub mod traits;
use crate::native::{
    assembly::{
        TypeHeaders,
        authoring::{MethodDefinition, PendingBinding},
        conflict,
        draft::{
            defaults::DefaultIntent,
            traits::{
                OverrideBody, OverrideDefinition, OverrideIntent, TraitImplementationDefinition,
            },
        },
        function::FunctionDefinition,
        references::{DraftMember, DraftReference, ReferenceKind},
    },
    binding::NativeResult,
    builder::inherent::InherentMethodsBuilder,
    catalog::DeclarationCatalog,
    declarations::{FunctionBuilder, MethodDecl, normalize_bounds},
    storage::NativeStorage,
    types::{FunctionRef, Type},
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_exec::declarations::{
    FnDecl, TraitDef, TypeDef, TypeDefKind,
    callable::CallableImplementation,
    module::{ImplDecl, ModuleDecl},
    names::ExportName,
};
use kagari_types::{
    language::constructors::NativeTypeConstructor,
    ty::{GenericBound, GenericParam, Ty, TyKind},
};
use std::collections::{BTreeMap, BTreeSet};

pub(crate) struct DraftState {
    pub(crate) declaration: ModuleDecl,
    pub(crate) bindings: BTreeMap<DefinitionId, PendingBinding>,
    pub(crate) storage: BTreeMap<DefinitionId, NativeStorage>,
    pub(crate) references: Vec<DraftReference>,
    pub(crate) members: Vec<DraftMember>,
    pub(crate) trait_intents: BTreeMap<usize, Vec<OverrideIntent>>,
    pub(crate) default_intents: Vec<DefaultIntent>,
}

impl DraftState {
    pub(crate) fn new(identity: ModuleIdentity) -> Self {
        Self {
            declaration: ModuleDecl::new(identity),
            bindings: BTreeMap::new(),
            storage: BTreeMap::new(),
            references: vec![],
            members: vec![],
            trait_intents: BTreeMap::new(),
            default_intents: vec![],
        }
    }
}

/// A recipe's only mutable view. It cannot change its canonical module owner or
/// inspect incomplete contracts as a checked provider catalog.
pub struct ModuleDraft<'a> {
    providers: &'a DeclarationCatalog,
    headers: &'a TypeHeaders,
    state: &'a mut DraftState,
}

impl<'a> ModuleDraft<'a> {
    pub(crate) fn new(
        providers: &'a DeclarationCatalog,
        headers: &'a TypeHeaders,
        state: &'a mut DraftState,
    ) -> Self {
        Self {
            providers,
            headers,
            state,
        }
    }

    pub fn identity(&self) -> &ModuleIdentity {
        &self.state.declaration.identity
    }

    pub fn documentation(&mut self, text: impl Into<String>) {
        self.state.declaration.module_documentation = text.into();
    }

    /// Attach Markdown to a local declaration or member identity. Names owned
    /// by another module are rejected.
    pub fn document(&mut self, id: DefinitionId, text: impl Into<String>) -> NativeResult<()> {
        self.check_local(&id)?;
        self.state.declaration.documentation.insert(id, text.into());
        Ok(())
    }

    pub fn package_alias(&mut self, alias: impl Into<String>) {
        self.state.declaration.package_alias = Some(alias.into());
    }

    pub fn prelude(&mut self, enabled: bool) {
        self.state.declaration.prelude = enabled;
    }

    /// Require a module provider, including an empty or export-only owner. Sealing
    /// checks that the batch or providers actually supply it. An exact name alone
    /// does not establish ownership. Self-dependencies reject.
    pub fn dependency(&mut self, owner: ModuleIdentity) -> NativeResult<()> {
        if &owner == self.identity() {
            return Err(conflict("module cannot depend on itself"));
        }
        DefinitionId::root(owner.clone()).map_err(conflict)?;
        self.state.declaration.dependencies.insert(owner);
        Ok(())
    }

    /// Export a canonical declaration, possibly before its owner's recipe runs.
    /// The ordinary export checks at seal validate existence, namespace and category.
    pub fn export_declaration(
        &mut self,
        name: ExportName,
        target: &DefinitionId,
    ) -> NativeResult<()> {
        let target = target.clone();
        self.export(name, target)
    }

    /// Construct a direct local identity, without claiming that it is defined.
    /// Intended for binder/member records, not reservation inventories.
    pub fn definition(&self, kind: DefinitionKind, name: &str) -> NativeResult<DefinitionId> {
        self.state
            .declaration
            .definition(kind, name)
            .map_err(conflict)
    }

    pub fn member(
        &self,
        owner: DefinitionId,
        kind: DefinitionKind,
        name: &str,
    ) -> NativeResult<DefinitionId> {
        self.check_local(&owner)?;
        owner.child(kind, name, 0).map_err(conflict)
    }

    /// Select the owner's declared type, including an explicitly published forward
    /// header. Neither the caller nor a source alias determines representation or arity.
    pub fn reference_type(
        &mut self,
        owner: &ModuleIdentity,
        name: &str,
    ) -> NativeResult<DraftReference> {
        let shape = self
            .headers
            .get(owner)
            .and_then(|h| h.get(name))
            .copied()
            .or_else(|| {
                (owner == self.identity())
                    .then(|| self.state.declaration.types.iter().find(|t| t.name == name))
                    .flatten()
                    .map(|t| (t.kind, t.generic_params.len()))
            });
        let (kind, arity) = match shape {
            Some(header) => header,
            None => {
                let ty = self.providers.named_type(owner, name)?;
                (ty.declaration.kind, ty.declaration.generic_params.len())
            }
        };
        let root = DefinitionId::root(owner.clone()).map_err(conflict)?;
        let id = root
            .child(kind.definition_kind(), name, 0)
            .map_err(conflict)?;
        Ok(self.retain_reference(id, ReferenceKind::Type(kind), arity))
    }

    pub fn reference_trait(
        &mut self,
        declaration: &DefinitionId,
        arity: usize,
    ) -> NativeResult<DraftReference> {
        if declaration.depth() != 1
            || declaration.kind() != Some(DefinitionKind::Trait)
            || declaration.occurrence() != Some(0)
        {
            return Err(conflict(
                "forward reference category differs from its identity",
            ));
        }
        let id = declaration.clone();
        Ok(self.retain_reference(id, ReferenceKind::Trait, arity))
    }

    fn retain_reference(
        &mut self,
        id: DefinitionId,
        kind: ReferenceKind,
        arity: usize,
    ) -> DraftReference {
        let reference = DraftReference { id, kind, arity };
        self.state.references.push(reference.clone());
        reference
    }

    /// Collect a nominal record under its final binder. The callback runs once;
    /// semantic validation is deferred until reciprocal contracts are available.
    pub fn define_type(
        &mut self,
        name: &str,
        kind: TypeDefKind,
        arity: usize,
        configure: impl FnOnce(&mut TypeDef) -> NativeResult<()>,
    ) -> NativeResult<DraftReference> {
        self.check_type_name(name)?;
        let id = self.definition(kind.definition_kind(), name)?;
        let mut record = TypeDef {
            name: name.into(),
            kind,
            generic_params: (0..arity)
                .map(|position| GenericParam {
                    owner: (&id).into(),
                    position,
                })
                .collect(),
            bounds: vec![],
            fields: vec![],
            variants: vec![],
        };
        configure(&mut record)?;
        if record.name != name || record.kind != kind || record.generic_params.len() != arity {
            return Err(conflict("type configuration changed its identity or arity"));
        }

        self.state.declaration.types.push(record);
        self.state
            .declaration
            .declared_definitions(&CancellationToken::default())
            .map_err(conflict)?;
        Ok(DraftReference {
            id,

            kind: ReferenceKind::Type(kind),
            arity,
        })
    }

    /// Constructor metadata establishes builtin receiver ownership, not heap storage.
    pub fn define_constructor(
        &mut self,
        name: &str,
        constructor: NativeTypeConstructor,
    ) -> NativeResult<DraftReference> {
        self.define_type(
            name,
            TypeDefKind::Native(constructor),
            constructor.arity(),
            |_| Ok(()),
        )
    }

    /// Collect a trait record, including conversion authority and required methods.
    /// Add complete native defaults with `define_trait_default`; seal lowers their
    /// intents against the complete records using the shared semantic lowerer.
    pub fn define_trait(
        &mut self,
        name: &str,
        arity: usize,
        configure: impl FnOnce(&mut TraitDef) -> NativeResult<()>,
    ) -> NativeResult<DraftReference> {
        self.check_type_name(name)?;
        let id = self.definition(DefinitionKind::Trait, name)?;
        let mut record = TraitDef {
            name: name.into(),
            conversion_adapter: None,
            generic_params: (0..arity)
                .map(|position| GenericParam {
                    owner: (&id).into(),
                    position,
                })
                .collect(),
            bounds: vec![],
            supertraits: vec![],
            methods: vec![],
            associated_types: vec![],
            associated_consts: vec![],
        };
        configure(&mut record)?;
        if record.name != name || record.generic_params.len() != arity {
            return Err(conflict(
                "trait configuration changed its identity or arity",
            ));
        }

        self.state.declaration.traits.push(record);
        self.state
            .declaration
            .declared_definitions(&CancellationToken::default())
            .map_err(conflict)?;
        Ok(DraftReference {
            id,

            kind: ReferenceKind::Trait,
            arity,
        })
    }

    /// Lower a trait method through the same MethodDecl lowering used by builders.
    pub fn trait_method(
        &self,
        owner: DefinitionId,
        declaration: MethodDecl,
    ) -> NativeResult<FnDecl> {
        self.check_local(&owner)?;
        let receiver = Type::from_semantic(Ty::self_type(owner));
        declaration.lower(receiver)
    }

    pub fn export(&mut self, name: ExportName, target: DefinitionId) -> NativeResult<()> {
        if self.state.declaration.exports.contains_key(&name) {
            return Err(conflict("duplicate export name"));
        }
        self.state.declaration.exports.insert(name, target);
        Ok(())
    }

    pub fn export_variants(&mut self, reference: &DraftReference) -> NativeResult<()> {
        self.check_local(&reference.id)?;
        if reference.kind != ReferenceKind::Type(TypeDefKind::Enum) {
            return Err(conflict("variant exports require an enum"));
        }

        let name = reference.id.name().expect("enum identity");
        if !self.state.declaration.variant_exports.insert(name.into()) {
            return Err(conflict("duplicate variant export"));
        }
        Ok(())
    }

    pub fn bind_storage(
        &mut self,
        reference: &DraftReference,
        storage: NativeStorage,
    ) -> NativeResult<()> {
        self.check_local(&reference.id)?;
        if reference.kind != ReferenceKind::Type(TypeDefKind::NativeStorage(storage.layout()))
            || !storage.layout().valid_parameters(reference.arity)
            || self.state.storage.contains_key(&reference.id)
        {
            return Err(conflict("storage differs from its local declaration"));
        }
        self.state.storage.insert(reference.id.clone(), storage);
        Ok(())
    }

    /// Submit a complete free function under its final binder. Configuration
    /// failure publishes no signature, callable facts or pending binding.
    pub fn define_function(
        &mut self,
        definition: impl Into<FunctionDefinition>,
    ) -> NativeResult<FunctionRef> {
        let FunctionDefinition {
            mut declaration,
            concrete_result,
            configure,
            binding,
        } = definition.into();
        if self
            .state
            .declaration
            .functions
            .iter()
            .any(|item| item.signature.name == declaration.name)
        {
            return Err(conflict("duplicate function declaration"));
        }
        let id = self.definition(DefinitionKind::Function, &declaration.name)?;
        let documentation = declaration.documentation.take();
        let mut signature = declaration.lower(CallableImplementation::Native(id.clone()))?;
        let mut concrete_results = BTreeMap::new();
        let mut requirements = vec![];
        let mut names = vec![];
        let mut function = FunctionBuilder {
            id: id.clone(),

            signature: &mut signature,
            concrete_results: &mut concrete_results,
            requirements: &mut requirements,
            names: &mut names,
        };
        if let Some(result) = concrete_result {
            function.produces(result)?;
        }
        if let Some(configure) = configure {
            configure(&mut function)?;
        }
        normalize_bounds(&mut signature)?;

        self.state.declaration.functions.push(signature);
        self.state
            .declaration
            .concrete_results
            .extend(concrete_results);
        if !requirements.is_empty() {
            self.state
                .declaration
                .callable_requirements
                .insert(id.clone(), requirements);
        }
        if let Some(text) = documentation {
            self.state
                .declaration
                .documentation
                .insert(id.clone(), text);
        }
        self.state.bindings.insert(id.clone(), binding);
        Ok(FunctionRef { id })
    }

    /// Record direct overrides; omitted members keep existing trait defaults.
    /// Lowering waits for every trait contract, not recipe execution order.
    pub fn trait_implementation(
        &mut self,
        receiver: Type,
        interface: Type,
        bindings: Vec<(String, PendingBinding)>,
    ) -> NativeResult<()> {
        self.trait_implementation_with(0, |_| {
            Ok(TraitImplementation {
                receiver,
                interface,
                bounds: vec![],
                bindings,
            })
        })
    }

    /// Author a generic implementation under its actual implementation binder.
    /// Parameters are supplied once; no registration-order IDs or completed fake
    /// trait handles are needed to express forward associated outputs.
    pub fn trait_implementation_with<I: Into<TraitImplementationDefinition>>(
        &mut self,
        arity: usize,
        configure: impl FnOnce(&[Type]) -> NativeResult<I>,
    ) -> NativeResult<()> {
        let owner = self.next_implementation_id()?;
        let parameters = (0..arity)
            .map(|position| GenericParam {
                owner: (&owner).into(),
                position,
            })
            .collect::<Vec<_>>();
        let arguments = parameters
            .iter()
            .map(|parameter| Type::from_semantic(parameter.as_type()))
            .collect::<Vec<_>>();
        let TraitImplementationDefinition {
            implementation,
            overrides,
        } = configure(&arguments)?.into();
        let TraitImplementation {
            receiver,
            interface,
            bounds,
            bindings,
        } = implementation;
        let TyKind::Trait(interface) = interface.abi().clone().into_kind() else {
            return Err(conflict("implementation requires a trait application"));
        };
        let receiver = receiver.abi().clone();
        let mut names = BTreeSet::new();
        let mut identities = vec![];
        let mut pending = vec![];
        for (name, binding) in bindings {
            if !names.insert(name.clone()) {
                return Err(conflict("duplicate trait override"));
            }
            let id = owner
                .child(DefinitionKind::Method, &name, 0)
                .map_err(conflict)?;
            identities.push(OverrideIntent {
                name,
                id: id.clone(),
                body: None,
            });
            pending.push((id, binding));
        }
        for entry in overrides {
            let member = entry.member();
            if member.kind != DefinitionKind::Method || member.owner.id != interface.declaration {
                return Err(conflict(
                    "override member belongs to another trait or category",
                ));
            }
            let name = member.name.clone();
            if !names.insert(name.clone()) {
                return Err(conflict("duplicate trait override"));
            }
            let id = owner
                .child(DefinitionKind::Method, &name, 0)
                .map_err(conflict)?;
            let body = match entry {
                OverrideDefinition::Native(entry) => {
                    let (facts, binding) = entry.lower()?;
                    pending.push((id.clone(), binding));
                    OverrideBody::Native(facts)
                }
                OverrideDefinition::Script(_, build) => OverrideBody::Script(build),
            };
            identities.push(OverrideIntent {
                name,
                id,
                body: Some(body),
            });
        }
        self.state
            .trait_intents
            .insert(self.state.declaration.implementations.len(), identities);
        self.state.declaration.implementations.push(ImplDecl {
            generic_params: parameters,
            bounds,
            trait_type: Some(interface),
            for_type: receiver,
            methods: vec![],
        });
        self.state.bindings.extend(pending);
        Ok(())
    }

    fn next_implementation_id(&self) -> NativeResult<DefinitionId> {
        self.state
            .declaration
            .implementation_id(self.state.declaration.implementations.len())
            .map_err(conflict)
    }

    fn check_local(&self, id: &DefinitionId) -> NativeResult<()> {
        if id.module() != self.identity() {
            return Err(conflict("definition belongs to another module"));
        }
        Ok(())
    }

    fn check_type_name(&self, name: &str) -> NativeResult<()> {
        if self
            .state
            .declaration
            .types
            .iter()
            .any(|item| item.name == name)
            || self
                .state
                .declaration
                .traits
                .iter()
                .any(|item| item.name == name)
        {
            return Err(conflict("duplicate type or trait declaration"));
        }
        Ok(())
    }
}

/// Semantic implementation inputs collected independently of adapter preparation.
pub struct TraitImplementation {
    pub receiver: Type,
    pub interface: Type,
    pub bounds: Vec<GenericBound>,
    pub bindings: Vec<(String, PendingBinding)>,
}

/// An inherent group commits only after its callback succeeds. Each complete
/// method is lowered transactionally, so a rejected method does not reserve a name.
pub struct MethodDraft {
    builder: InherentMethodsBuilder,
    bounds: Vec<GenericBound>,
    bindings: BTreeMap<DefinitionId, PendingBinding>,
}

impl MethodDraft {
    pub fn define(&mut self, definition: MethodDefinition) -> NativeResult<FunctionRef> {
        let mut candidate = InherentMethodsBuilder {
            catalog: self.builder.catalog.clone(),
            owner: self.builder.owner.clone(),
            receiver: self.builder.receiver.clone(),
            receiver_codec: None,
            methods: BTreeMap::new(),
            documentation: BTreeMap::new(),
            method_parameters: BTreeMap::new(),
            requirements: BTreeMap::new(),
            concrete_results: BTreeMap::new(),
            bindings: BTreeMap::new(),
        };
        let reference = candidate.define_method(definition.declaration)?;
        if self.builder.methods.contains_key(&reference.id) {
            return Err(conflict("duplicate inherent method declaration"));
        }
        candidate.method(&reference, |function| {
            if let Some(ty) = definition.concrete_result {
                function.produces(ty)?;
            }
            if let Some(configure) = definition.configure {
                configure(function)?;
            }
            Ok(())
        })?;
        self.builder.methods.extend(candidate.methods);
        self.builder.documentation.extend(candidate.documentation);
        self.builder
            .method_parameters
            .extend(candidate.method_parameters);
        self.builder.requirements.extend(candidate.requirements);
        self.builder
            .concrete_results
            .extend(candidate.concrete_results);
        self.bindings
            .insert(reference.id.clone(), definition.binding);
        Ok(reference)
    }
}
