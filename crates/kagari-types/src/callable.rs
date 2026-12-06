//! Callable kinds and signatures, without binding identities or receiver access policy.

mod references;

use crate::ty::{Ty, TyKind};

/// Distinguishes requirements and the two body kinds without selecting an entry.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum CallableKind {
    Required,
    Script,
    Native,
}

/// A declared receiver loan names a nominal receiver or its checked binder.
/// Executable call validation separately checks the installed storage form.
pub fn receiver_type_valid(ty: &Ty) -> bool {
    matches!(
        (ty).kind(),
        TyKind::Struct(_) | TyKind::NativeObject(_) | TyKind::Parameter(_) | TyKind::SelfType(_)
    )
}

/// Parameter and result semantics, independent of an executable target.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Signature {
    pub params: Vec<Ty>,
    pub result: Ty,
}
