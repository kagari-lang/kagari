use crate::{
    abi::representation::{ValueType, semantic_representation},
    call_contracts::interface::InterfaceCallContract,
    declarations::{ConstDef, FnDecl, NativeDeclaration, TraitDef, TypeDeclaration, TypeDef},
    exec_types::{
        bridges::InterfaceTableKey, identity::last_segment, inherent::InherentTable,
        wire::bridge::InterfaceTableKeyRecord,
    },
    statics::StaticContract,
};
use bincode::{DefaultOptions, Options};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        DefinitionKind, ModuleIdentity,
        definition::DefinitionId,
        references::DefinitionReferences,
        wire::{PortableDefinitionError, PortableDefinitionTable},
    },
};
use kagari_types::declaration::FnSignatureCore;
use kagari_types::{
    declaration::{AssociatedTypeFamily, Param},
    ty::{
        GenericBound, GenericParam, NominalTy, Ty, substitution::TypeSubstitution,
        validation::types_in_scope,
    },
};
use serde::{Deserialize, Serialize};
use std::{fmt::Write, sync::Arc};

pub mod applications;
pub mod bridges;
pub mod identity;
pub mod inherent;
pub mod key_limits;
pub mod matching;
pub mod materialization;
pub mod named;
pub mod proofs;
pub mod verify;

#[doc(hidden)]
pub mod wire;

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ModuleContract {
    pub native_declarations: Vec<NativeDeclaration>,
    /// Authored named contracts, independent of public paths and reachability.
    pub named_declarations: Vec<named::NamedDeclaration>,
    /// Explicit imported-local executable placement to authored declaration links.
    pub function_origins: Vec<named::FunctionOrigin<ConcreteFunctionIdentity>>,
    pub public_items: Vec<PublicItem>,
    /// Retained private nominal declarations for linked type and layout proofs.
    /// These belong to this module and never grant public export authority.
    pub private_types: Vec<TypeDeclaration>,
    /// Exact foreign source requirements; these do not define or export a trait.
    pub trait_references: Vec<TraitContract>,
    pub trait_contracts: Vec<TraitContract>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum PublicItem {
    Function(FnDecl),
    Const(ConstDef),
    Static(StaticContract),
    Type(TypeDef),
    Trait(TraitDef),
    InterfaceTable(Box<InterfaceTable>),
    InherentTable(Box<InherentTable>),
}

impl PublicItem {
    pub fn name(&self) -> &str {
        match self {
            Self::Function(item) => &item.signature.name,
            Self::Const(item) => &item.name,
            Self::Static(item) => &item.name,
            Self::Type(item) => &item.name,
            Self::Trait(item) => &item.name,
            Self::InterfaceTable(item) => &item.name,
            Self::InherentTable(item) => &item.name,
        }
    }

    pub fn category(&self) -> &'static str {
        match self {
            Self::Function(_) => "function",
            Self::Const(_) => "const",
            Self::Static(_) => "static",
            Self::Type(_) => "type",
            Self::Trait(_) => "trait",
            Self::InterfaceTable(_) => "interface_table",
            Self::InherentTable(_) => "inherent_table",
        }
    }
}

impl PublicItem {
    pub fn fingerprint_name(&self) -> Result<String, PortableDefinitionError> {
        let declaration = match self {
            Self::InterfaceTable(table) => table.key.authored(),
            Self::InherentTable(table) => Some(&table.declaration),
            _ => None,
        };
        let codec = DefaultOptions::new()
            .with_fixint_encoding()
            .with_little_endian();
        let encoded = if let Some(declaration) = declaration {
            let encoding = PortableDefinitionTable::encode([declaration])?;
            codec.serialize(&(encoding.reference(declaration)?, encoding.table))
        } else if let Self::InterfaceTable(table) = self {
            let cancel = CancellationToken::default();
            let mut references = Vec::new();
            table
                .key
                .visit_definition_ids(
                    &mut |id| {
                        references.push(id.clone());
                        Ok(())
                    },
                    &cancel,
                )
                .map_err(|_| PortableDefinitionError::InvalidRecord)?;
            let encoding = PortableDefinitionTable::encode(&references)?;
            let key = InterfaceTableKeyRecord::encode(&table.key, &encoding, &cancel)
                .map_err(|_| PortableDefinitionError::InvalidRecord)?;
            codec.serialize(&(key, encoding.table))
        } else {
            return Ok(format!("{}:{}", self.category(), self.name()));
        }
        .map_err(|_| PortableDefinitionError::InvalidRecord)?;
        let mut name = format!("{}:", self.category());
        for byte in encoded {
            write!(name, "{byte:02x}").expect("writing to a String cannot fail");
        }
        Ok(name)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct InterfaceTable {
    /// Canonical authored methods supplying omitted implementation members.
    pub method_origins: Vec<named::FunctionOrigin>,
    pub associated_type_families: Vec<AssociatedTypeFamily>,
    pub associated_consts: Vec<ConstDef>,
    pub key: InterfaceTableKey,
    pub name: String,
    pub generic_params: Vec<GenericParam>,
    pub bounds: Vec<GenericBound>,
    pub trait_type: Ty,
    pub for_type: Ty,
    pub methods: Vec<FnDecl>,
}

impl InterfaceTable {
    /// Substitute a selected impl's concrete arguments into its call contract.
    /// Method-owned generics remain scoped templates until their application is
    /// selected. Associated output projections retain their substituted receivers
    /// until the linked proof catalog resolves them. Implementation bounds retain
    /// their concrete substitutions for downstream method applications. The verifier proves template
    /// validity, bounds and method slots.
    pub fn instantiate(&self, arguments: &[Ty], parameters: &[GenericParam]) -> Option<Self> {
        if arguments.len() != self.generic_params.len()
            || !types_in_scope(arguments, parameters, &CancellationToken::default())
        {
            return None;
        }
        let cancel = CancellationToken::default();
        let mut substitution = TypeSubstitution::default();
        for (parameter, argument) in self.generic_params.iter().zip(arguments) {
            substitution.bind(&parameter.owner, parameter.position, argument);
        }
        let apply = |ty: &Ty| substitution.apply(ty, &cancel).ok();
        let methods = self
            .methods
            .iter()
            .map(|method| {
                Some(FnDecl {
                    host_policy: method.host_policy.clone(),
                    method_policy: method.method_policy,
                    implementation: method.implementation.clone(),
                    signature: FnSignatureCore {
                        name: method.signature.name.clone(),
                        generic_params: method
                            .signature
                            .generic_params
                            .iter()
                            .filter(|parameter| !self.generic_params.contains(parameter))
                            .cloned()
                            .collect(),
                        bounds: substitution
                            .apply_bounds(&method.signature.bounds, &cancel)
                            .ok()?,
                        params: method
                            .signature
                            .params
                            .iter()
                            .map(|param| {
                                Some(Param {
                                    name: param.name.clone(),
                                    mutable: param.mutable,
                                    ty: substitution.apply(&param.ty, &cancel).ok()?,
                                })
                            })
                            .collect::<Option<_>>()?,
                        return_type: substitution
                            .apply(&method.signature.return_type, &cancel)
                            .ok()?,
                    },
                })
            })
            .collect::<Option<Vec<_>>>()?;
        Some(Self {
            method_origins: self.method_origins.clone(),
            associated_type_families: self
                .associated_type_families
                .iter()
                .map(|family| {
                    Some(AssociatedTypeFamily {
                        declaration: family.declaration.clone(),
                        generic_params: family.generic_params.clone(),
                        bounds: substitution.apply_bounds(&family.bounds, &cancel).ok()?,
                        value: substitution.apply(&family.value, &cancel).ok()?,
                    })
                })
                .collect::<Option<_>>()?,
            associated_consts: self.associated_consts.clone(),
            key: self.key.clone(),
            name: self.name.clone(),
            generic_params: Vec::new(),
            bounds: substitution.apply_bounds(&self.bounds, &cancel).ok()?,
            trait_type: apply(&self.trait_type)?,
            for_type: apply(&self.for_type)?,
            methods,
        })
    }
}

/// The physical call contract of a method on a concrete applied interface.
/// The first argument is the boxed receiver; the runtime unwraps it only after
/// checking the interface identity and selected method slot.
pub fn interface_method_types(
    owner: &ModuleIdentity,
    public_items: &[PublicItem],
    trait_contracts: &[TraitContract],
    interface: &NominalTy,
    slot: usize,
) -> Option<(Vec<ValueType>, ValueType)> {
    let (params, result) =
        interface_method_semantics(owner, public_items, trait_contracts, interface, slot)?;
    Some((
        params.iter().map(semantic_representation).collect(),
        semantic_representation(&result),
    ))
}

pub fn interface_method_semantics(
    owner: &ModuleIdentity,
    public_items: &[PublicItem],
    trait_contracts: &[TraitContract],
    interface: &NominalTy,
    slot: usize,
) -> Option<(Vec<Ty>, Ty)> {
    if (interface.declaration).module() != owner {
        return None;
    }
    let contract = trait_contract(owner, public_items, trait_contracts, &interface.declaration)?;
    let call = InterfaceCallContract {
        constructions: vec![],
        normalizations: vec![],
        receiver: None,
        operations: vec![],
        interface: interface.clone(),
        method_slot: u32::try_from(slot).ok()?,
        arguments: vec![],
    };
    let signature = call
        .signature(contract, &CancellationToken::default())
        .ok()?;
    if !signature
        .params
        .iter()
        .chain([&signature.result])
        .all(Ty::is_concrete)
    {
        return None;
    }
    Some((signature.params, signature.result))
}

/// Scoped common trait facts. The containing definition/reference list determines
/// ownership; a reference never supplies the defining trait or script defaults.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TraitContract {
    pub declaration: DefinitionId,
    pub abi: TraitDef,
}

/// Concrete executable identity; diagnostic function names are not binding keys.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct ConcreteFunctionIdentity {
    pub declaration: DefinitionId,
    pub arguments: Vec<Ty>,
    /// Generated entries use the receiving module root for placement, not as an
    /// authored callable declaration. Their role carries the complete key.
    pub generated: Option<Arc<GeneratedEntry>>,
}

impl ConcreteFunctionIdentity {
    /// Module whose verified executable supplies this exact body placement.
    pub fn module(&self) -> &ModuleIdentity {
        self.declaration.module()
    }

    /// Check the key of a monomorphic initializer against its authored static.
    /// This does not establish that the supplier binds the body to a storage slot.
    pub fn initializes_static(&self, declaration: &DefinitionId) -> bool {
        self.declaration == *declaration
            && self.declaration.kind() == Some(DefinitionKind::Static)
            && self.arguments.is_empty()
            && self.generated.is_none()
    }

    /// The immediately enclosing instance, or the exact Future factory for a resume.
    pub fn enclosing(&self) -> Option<&Self> {
        self.generated
            .as_deref()
            .and_then(GeneratedEntry::enclosing)
    }

    /// The exact authored local carried by a relocated terminal entry.
    pub fn relocated_local(&self) -> Option<&DefinitionId> {
        match self.generated.as_deref() {
            Some(GeneratedEntry::RelocatedLocal { authored }) => Some(authored),
            _ => None,
        }
    }

    /// Candidate for named dispatch, subject to independent declaration and body checks.
    pub fn named_declaration(&self) -> Option<&DefinitionId> {
        match self.generated.as_deref() {
            Some(GeneratedEntry::RelocatedLocal { authored }) => Some(authored),
            None if matches!(
                self.declaration.kind(),
                Some(DefinitionKind::Function | DefinitionKind::Method)
            ) =>
            {
                Some(&self.declaration)
            }
            _ => None,
        }
    }

    /// The declaration that owns this executable chain, not necessarily its authored
    /// origin (an imported body can have separate placement and origin records).
    pub fn enclosing_declaration(&self) -> Option<&DefinitionId> {
        let mut entry = self;
        for _ in 0..MAX_EXECUTABLE_NESTING {
            match entry.enclosing() {
                Some(parent) => entry = parent,
                None => {
                    return entry
                        .relocated_local()
                        .or_else(|| entry.generated.is_none().then_some(&entry.declaration));
                }
            }
        }
        None
    }

    /// Check bounded, same-module placement. Callers must also verify declaration
    /// and concrete parent membership, callable facts, and source provenance.
    pub fn valid_placement(&self, module: &ModuleIdentity) -> bool {
        let mut entry = self;
        for depth in 0..MAX_EXECUTABLE_NESTING {
            if entry.declaration.module() != module || !entry.arguments.iter().all(Ty::is_concrete)
            {
                return false;
            }
            let Some(generated) = entry.generated.as_deref() else {
                return match entry.declaration.kind() {
                    Some(DefinitionKind::Function | DefinitionKind::Method) => true,
                    Some(DefinitionKind::Static) => entry.arguments.is_empty(),
                    _ => false,
                };
            };
            if !entry.declaration.is_root()
                || (entry.relocated_local().is_none() && !entry.arguments.is_empty())
            {
                return false;
            }
            if let GeneratedEntry::AsyncResume { factory } = generated
                && !match factory.generated.as_deref() {
                    None => matches!(
                        factory.declaration.kind(),
                        Some(DefinitionKind::Function | DefinitionKind::Method)
                    ),
                    Some(
                        GeneratedEntry::RelocatedLocal { .. }
                        | GeneratedEntry::Closure {
                            kind: ClosureKind::AsyncFactory,
                            ..
                        },
                    ) => true,
                    _ => false,
                }
            {
                return false;
            }
            match generated.enclosing() {
                Some(parent) => entry = parent,
                None => {
                    if let Some(authored) = entry.relocated_local() {
                        return authored.module() != module
                            && authored.kind() == Some(DefinitionKind::Function)
                            && authored.parent().is_some_and(|parent| {
                                matches!(
                                    parent.kind(),
                                    Some(
                                        DefinitionKind::Function
                                            | DefinitionKind::Method
                                            | DefinitionKind::Static
                                            | DefinitionKind::Const
                                    )
                                )
                            });
                    }
                    return depth == 0
                        && match generated {
                            GeneratedEntry::ProtocolHelper(helper) => helper.valid(),
                            GeneratedEntry::BridgeWrapper(wrapper) => {
                                wrapper.table.module() == module && wrapper.valid()
                            }
                            _ => false,
                        };
                }
            }
        }
        false
    }

    /// Generated entries have a fixed suspension role, even if optimization
    /// removed every creation site or the body never executes an `await`.
    pub fn matches_suspension(&self, may_suspend: bool) -> bool {
        self.generated
            .as_deref()
            .is_none_or(|entry| entry.is_future_body() == may_suspend)
    }

    /// Generated entries can only be created by their exact owner and with the
    /// corresponding instruction. Named functions, including relocated locals, can
    /// be packaged as capture-free callable values without a lexical creator.
    pub fn matches_creation(&self, creator: Option<&Self>, future: bool) -> bool {
        match self.generated.as_deref() {
            Some(GeneratedEntry::RelocatedLocal { .. }) => !future,
            Some(entry) => entry
                .enclosing()
                .is_some_and(|owner| entry.is_future_body() == future && creator == Some(owner)),
            None => !future,
        }
    }
}

/// A closure expression's executable role. An async block is itself a Future body;
/// an async closure first creates a callable factory with its own resume entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum ClosureKind {
    Sync,
    AsyncFactory,
    AsyncBlock,
}

/// An executable entry without a declaration of its own.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum GeneratedEntry {
    Closure {
        owner: Arc<ConcreteFunctionIdentity>,
        /// Non-trivia token position within the enclosing lexical body.
        site: u32,
        kind: ClosureKind,
    },
    AsyncResume {
        factory: Arc<ConcreteFunctionIdentity>,
    },
    CallableAdapter(CallableAdapterKey),
    /// Local `fn` placed in a different module; its instance has only its own
    /// application arguments, never those of the default body that references it.
    RelocatedLocal {
        authored: DefinitionId,
    },
    ProtocolHelper(bridges::ProtocolHelper),
    BridgeWrapper(bridges::BridgeWrapper),
}

impl GeneratedEntry {
    pub fn enclosing(&self) -> Option<&ConcreteFunctionIdentity> {
        match self {
            Self::Closure { owner, .. }
            | Self::CallableAdapter(CallableAdapterKey { owner, .. }) => Some(owner),
            Self::AsyncResume { factory } => Some(factory),
            Self::RelocatedLocal { .. } | Self::ProtocolHelper(_) | Self::BridgeWrapper(_) => None,
        }
    }

    /// Whether this is the body run by a Future, rather than an ordinary callable.
    pub fn is_future_body(&self) -> bool {
        matches!(
            self,
            Self::AsyncResume { .. }
                | Self::Closure {
                    kind: ClosureKind::AsyncBlock,
                    ..
                }
        )
    }
}

/// Structural identity of a callable coercion, independent of its debug span.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct CallableAdapterKey {
    pub owner: Arc<ConcreteFunctionIdentity>,
    pub site: u32,
    pub receiver: Ty,
    pub interface: NominalTy,
}

/// Maximum number of executable entries in a complete enclosing instance key.
pub const MAX_EXECUTABLE_NESTING: usize = 64;

/// An interface implementation or bridge table applied to its binder arguments.
/// Declaration-owned parent views may use the declaring table's parameters.
/// Executable and retained table selections always use closed arguments.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct InterfaceTableApplication {
    pub key: InterfaceTableKey,
    pub arguments: Vec<Ty>,
}

/// Resolve a trait only within its defining executable module. Standard traits
/// follow the same carried-contract path; a well-known ID is not a declaration.
pub fn trait_contract<'a>(
    owner: &ModuleIdentity,
    public_items: &'a [PublicItem],
    private: &'a [TraitContract],
    id: &DefinitionId,
) -> Option<&'a TraitDef> {
    let view = &id;
    let part = last_segment(view)?;
    if view.module() != owner
        || view.depth() != 1
        || part.kind != DefinitionKind::Trait
        || part.occurrence != 0
    {
        return None;
    }
    private
        .iter()
        .find(|record| record.declaration == *id)
        .map(|record| &record.abi)
        .or_else(|| {
            public_items.iter().find_map(|item| match item {
                PublicItem::Trait(record) if record.name == part.name => Some(record),
                _ => None,
            })
        })
}

/// Find a declared nominal type by its exact owning identity.
pub fn type_contract<'a>(
    owner: &ModuleIdentity,
    items: &'a [PublicItem],
    id: &DefinitionId,
) -> Option<&'a TypeDef> {
    let view = &id;
    let part = last_segment(view)?;
    if view.module() != owner || view.depth() != 1 || part.occurrence != 0 {
        return None;
    }
    items.iter().find_map(|item| match item {
        PublicItem::Type(record)
            if record.name == part.name && record.kind.definition_kind() == part.kind =>
        {
            Some(record)
        }
        _ => None,
    })
}

mod references;

#[cfg(test)]
mod native_tests;

#[cfg(test)]
mod inheritance_tests;

#[cfg(test)]
mod tests;
