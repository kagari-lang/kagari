//! Authored named contracts retained independently of executable reachability.

pub mod correspondence;
pub mod origins;
mod references;
pub mod verify;
#[doc(hidden)]
pub mod wire;

use crate::declarations::{ConstDef, FnDecl};
use kagari_common::identity::definition::DefinitionId;
use kagari_types::{
    ty::{GenericBound, GenericParam, Ty},
    visibility::Visibility,
};

/// A source declaration, not an executable placement or public export capability.
/// For `fn outer() { fn local<T>(x: T) -> T { x } }`, `local` keeps its authored
/// identity under `outer`, even when a default body is placed in another module.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NamedDeclaration {
    pub declaration: DefinitionId,
    pub visibility: Visibility,
    /// Exact enclosing declaration text for ambiguous same-name locals only.
    /// Reload also requires unchanged indexed executable evidence for that scope;
    /// text alone never proves executable correspondence in a source-free artifact.
    pub ambiguous_local_body: Option<String>,
    pub contract: NamedContract,
}

/// An executable placement linked to its canonical authored declaration.
/// Inherited methods record a method declaration placement; relocated locals record
/// an exact executable application. Each is validated by its own semantic owner.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FunctionOrigin<P = DefinitionId> {
    pub placement: P,
    pub authored: DefinitionId,
}

/// The contract of a function, constant, transparent alias or implementation.
/// Nominal definitions and traits retain their existing owning record families.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum NamedContract {
    Function(FnDecl),
    Constant(ConstDef),
    Alias(AliasContract),
    Implementation(ImplementationContract),
}

/// A normalized transparent alias, including bounds on unused parameters.
/// `type Erased<T: Tag> = i32` retains one binder and its `Tag` bound, although
/// neither appears in `target`. This record creates no nominal type identity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct AliasContract {
    pub name: String,
    pub generic_params: Vec<GenericParam>,
    pub bounds: Vec<GenericBound>,
    pub target: Ty,
}

/// A checked impl header; member identities descend from its declaration ID.
/// Correspondence compares receiver/trait/bounds after replacing this owner's
/// binder identity, never the source-order occurrence assigned during analysis.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ImplementationContract {
    pub generic_params: Vec<GenericParam>,
    pub bounds: Vec<GenericBound>,
    pub receiver: Ty,
    pub trait_type: Option<Ty>,
}
