//! Concrete definitions and typed operands of a Compact graph (M1–M4, L1–L4).
//! Indices address the supplying module's table, never a source declaration list.

use super::{CompactModule, CompactTarget, ModuleRef};
use kagari_base::identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId};
use kagari_exec::{
    declarations::{
        native::{NativeStorageLayout, is_buffer_declaration},
        reference::ReferenceAccess,
    },
    exec_types::ConcreteFunctionIdentity,
    ids::FunctionRef,
    layout::{EnumLayout, StructLayout},
    statics::StaticContract,
};
use kagari_types::{
    callable::Signature,
    ty::{NominalTy, Ty, TyKind},
    visibility::Visibility,
};
use std::sync::Arc;

/// Function and method keys share Compact's callable namespace.
pub(crate) fn callable_symbol(id: &DefinitionId) -> bool {
    matches!(
        id.kind(),
        Some(DefinitionKind::Function | DefinitionKind::Method)
    )
}

/// Compact has three scopes. In particular owner access excludes child modules.
pub(crate) fn permits(access: Visibility, owner: &CompactModule, caller: &CompactModule) -> bool {
    match access {
        Visibility::Public => true,
        Visibility::PublicCrate => owner.package() == caller.package(),
        Visibility::Private => owner.identity == caller.identity,
        Visibility::PublicSuper => false,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum BodyRole {
    Ordinary,
    Captured,
    Resume,
    Helper,
    Initializer,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Call {
    pub interface: NominalTy,
    pub method_slot: u32,
}

/// An uninterpreted symbol in a module's binding namespace.
#[derive(Debug, Clone, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Key {
    pub owner: ModuleIdentity,
    pub symbol: String,
    pub arguments: Vec<Ty>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Row {
    pub owner: ModuleRef,
    pub index: u32,
}

impl Row {
    pub fn new(owner: ModuleRef, index: usize) -> Self {
        Self {
            owner,
            index: index as u32,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Static {
    pub contract: StaticContract,
    pub arguments: Vec<Ty>,
    pub initializer: FunctionRef,
    /// None denotes module scope. Local grants are exact body indices.
    pub permitted: Option<Vec<FunctionRef>>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Export {
    pub name: String,
    pub target: ExportTarget,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum ExportTarget {
    Module(ModuleRef),
    Function(FunctionRef),
    Type {
        ty: Ty,
        inputs: Vec<Ty>,
    },
    Static(Row),
    Native(Row),
    Constant(Row),
    Member {
        receiver: Ty,
        arguments: Vec<Ty>,
        has_receiver: bool,
        target: CompactTarget,
    },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ServiceRole {
    Host,
    Traced,
    Storage,
    Future,
    Task,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Layout {
    pub access: Visibility,
    pub shape: Shape,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Shape {
    Structure(StructLayout),
    /// Empty positional variants and unit variants have different wire shapes.
    Enumeration {
        layout: EnumLayout,
        units: Vec<bool>,
    },
    Service {
        ty: Ty,
        binding: Key,
        role: ServiceRole,
    },
}

pub fn nominal(declaration: &DefinitionId, arguments: &[Ty]) -> NominalTy {
    NominalTy {
        declaration: declaration.clone(),
        arguments: arguments.to_vec(),
        associated_types: Default::default(),
    }
}

impl Layout {
    /// Match the exact service key and storage role. The installation
    /// separately supplies and authorizes opaque storage.
    pub fn native_storage(&self) -> Option<NativeStorageLayout> {
        let Shape::Service { ty, binding, role } = &self.shape else {
            return None;
        };
        let TyKind::NativeObject(item) = ty.kind() else {
            return None;
        };
        let id = &item.declaration;
        let storage = NativeStorageLayout::from_definition(id);
        let expected = match storage {
            NativeStorageLayout::Future => ServiceRole::Future,
            NativeStorageLayout::Task => ServiceRole::Task,
            NativeStorageLayout::Opaque if is_buffer_declaration(id) => ServiceRole::Storage,
            NativeStorageLayout::TaskScope | NativeStorageLayout::Opaque => ServiceRole::Traced,
        };
        (storage.valid_for(id, item.arguments.len())
            && binding.owner == *id.module()
            && id.name() == Some(binding.symbol.as_str())
            && binding.arguments == item.arguments
            && *role == expected)
            .then_some(storage)
    }

    pub fn structure(&self) -> Option<&StructLayout> {
        match &self.shape {
            Shape::Structure(layout) => Some(layout),
            _ => None,
        }
    }

    pub fn enumeration(&self) -> Option<&EnumLayout> {
        match &self.shape {
            Shape::Enumeration { layout, .. } => Some(layout),
            _ => None,
        }
    }

    pub fn ty(&self) -> Ty {
        match &self.shape {
            Shape::Structure(item) => Ty::structure(nominal(&item.declaration, &item.arguments)),
            Shape::Enumeration { layout, .. } => {
                Ty::enumeration(nominal(&layout.declaration, &layout.arguments))
            }
            Shape::Service { ty, .. } => ty.clone(),
        }
    }

    pub fn declaration(&self) -> Option<&DefinitionId> {
        match &self.shape {
            Shape::Structure(item) => Some(&item.declaration),
            Shape::Enumeration { layout, .. } => Some(&layout.declaration),
            Shape::Service { ty, .. } => match ty.kind() {
                TyKind::Host(item) | TyKind::NativeObject(item) => Some(&item.declaration),
                _ => None,
            },
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct View {
    pub interface: NominalTy,
    pub access: Visibility,
    pub parents: Vec<NominalTy>,
    pub methods: Vec<Method>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Method {
    pub symbol: String,
    /// Parameters exclude the implicit receiver.
    pub signature: Signature,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Table {
    pub access: Visibility,
    pub receiver: Ty,
    pub view: NominalTy,
    pub targets: Vec<CompactTarget>,
    pub parents: Vec<Row>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Native {
    /// The concrete binding key. Only the selected installation supplies its policy.
    pub instance: ConcreteFunctionIdentity,
    pub access: Visibility,
    pub signature: Signature,
    pub receiver_access: Option<ReferenceAccess>,
    pub callbacks: Vec<CompactTarget>,
    pub result_adapter: Option<Row>,
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct HostField {
    pub owner: Ty,
    pub binding: Arc<str>,
    pub ty: Ty,
    pub read: bool,
    pub write: bool,
}
