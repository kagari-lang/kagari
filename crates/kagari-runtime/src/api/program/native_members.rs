//! Cold binding of Native inherent members to already-retained exact imports.

use std::marker::PhantomData;

use kagari_base::identity::{ModuleIdentity, definition::DefinitionId};
use kagari_types::{callable::Signature, ty::Ty};
use thiserror::Error;

use crate::{
    api::value::{Parameters, ValueType},
    code::{NativeMemberEntry, StagedProgram},
    heap::storage::native::NativePayload,
    native::{binding::storage::NativeStorageFault, managed::NativeIdentity},
};

use super::{Program, SharedProgram};

/// Select a public Native member by name or its exact authored declaration.
#[derive(Clone, Copy)]
pub enum NativeMemberSelector<'a> {
    Name(&'a str),
    Declaration(&'a DefinitionId),
}

impl NativeMemberSelector<'_> {
    fn selects(self, declaration: &DefinitionId, name: &str) -> bool {
        match self {
            Self::Name(expected) => name == expected,
            Self::Declaration(expected) => declaration == expected,
        }
    }
}

/// A retained Native member with an exact managed receiver. The Rust argument
/// tuple excludes the receiver.
pub struct NativeMethod<T, A, R> {
    pub(in crate::api) entry: NativeMemberEntry,
    signature: PhantomData<fn(T, A) -> R>,
}

/// An associated Native function with an existing, independently linked witness.
pub struct NativeAssociatedFunction<A, R> {
    pub(in crate::api) entry: NativeMemberEntry,
    signature: PhantomData<fn(A) -> R>,
}

#[derive(Debug, Error, PartialEq, Eq)]
#[non_exhaustive]
pub enum NativeMemberBindError {
    #[error("no retained public Native member application in the selected importer")]
    Missing,

    #[error("the selected member has a different receiver kind")]
    ReceiverKind,

    #[error("the verified Native signature does not match the requested carriers")]
    Signature,

    #[error(transparent)]
    Storage(#[from] NativeStorageFault),
}

#[allow(
    private_bounds,
    reason = "public managed payload carriers implement the sealed storage contract"
)]
impl Program {
    /// Bind a public instance member that an exact verified call in `importer` retains.
    pub fn bind_native_method<T, A, R>(
        &self,
        importer: &ModuleIdentity,
        member: NativeMemberSelector<'_>,
        method_arguments: &[Ty],
    ) -> Result<NativeMethod<T, A, R>, NativeMemberBindError>
    where
        T: NativePayload + NativeIdentity,
        A: Parameters,
        R: ValueType,
    {
        NativeMemberBinding::new::<T>(&self.linked, importer, member, method_arguments)?.method()
    }

    /// Bind a public associated member using an exact call witness in `importer`.
    pub fn bind_native_associated_function<T, A, R>(
        &self,
        importer: &ModuleIdentity,
        member: NativeMemberSelector<'_>,
        method_arguments: &[Ty],
    ) -> Result<NativeAssociatedFunction<A, R>, NativeMemberBindError>
    where
        T: NativePayload + NativeIdentity,
        A: Parameters,
        R: ValueType,
    {
        NativeMemberBinding::new::<T>(&self.linked, importer, member, method_arguments)?
            .associated()
    }
}

#[allow(
    private_bounds,
    reason = "public managed payload carriers implement the sealed storage contract"
)]
impl SharedProgram {
    /// Bind an exact retained instance member against the committed publication.
    pub fn bind_native_method<T, A, R>(
        &self,
        importer: &ModuleIdentity,
        member: NativeMemberSelector<'_>,
        method_arguments: &[Ty],
    ) -> Result<NativeMethod<T, A, R>, NativeMemberBindError>
    where
        T: NativePayload + NativeIdentity,
        A: Parameters,
        R: ValueType,
    {
        NativeMemberBinding::new::<T>(
            &self.publication.committed(),
            importer,
            member,
            method_arguments,
        )?
        .method()
    }

    /// Bind an exact retained associated member against the committed publication.
    pub fn bind_native_associated_function<T, A, R>(
        &self,
        importer: &ModuleIdentity,
        member: NativeMemberSelector<'_>,
        method_arguments: &[Ty],
    ) -> Result<NativeAssociatedFunction<A, R>, NativeMemberBindError>
    where
        T: NativePayload + NativeIdentity,
        A: Parameters,
        R: ValueType,
    {
        NativeMemberBinding::new::<T>(
            &self.publication.committed(),
            importer,
            member,
            method_arguments,
        )?
        .associated()
    }
}

struct NativeMemberBinding {
    entry: NativeMemberEntry,
    signature: Signature,
    receiver_type: Ty,
    has_receiver: bool,
}

impl NativeMemberBinding {
    fn new<T: NativePayload + NativeIdentity>(
        program: &StagedProgram,
        importer: &ModuleIdentity,
        member: NativeMemberSelector<'_>,
        method_arguments: &[Ty],
    ) -> Result<Self, NativeMemberBindError> {
        let storage = program.image.native_storage();
        let receiver_type = T::exact_type()
            .or_else(|| storage.payload_type::<T>())
            .ok_or(NativeStorageFault::Missing)?;
        let (entry, has_receiver) = program
            .bind_native_inherent(&receiver_type, importer, method_arguments, |id, name| {
                member.selects(id, name)
            })
            .ok_or(NativeMemberBindError::Missing)?;
        storage.tag::<T>(&receiver_type)?;
        let linked = program
            .image
            .check_native_member(entry)
            .ok_or(NativeMemberBindError::Missing)?;
        Ok(Self {
            entry,
            signature: linked.signature.clone(),
            receiver_type,
            has_receiver,
        })
    }

    fn method<T, A: Parameters, R: ValueType>(
        self,
    ) -> Result<NativeMethod<T, A, R>, NativeMemberBindError> {
        if !self.has_receiver {
            return Err(NativeMemberBindError::ReceiverKind);
        }
        if self.signature.result != R::ty()
            || !matches!(self.signature.params.as_slice(), [receiver, tail @ ..] if *receiver == self.receiver_type && A::matches(tail))
        {
            return Err(NativeMemberBindError::Signature);
        }
        Ok(NativeMethod {
            entry: self.entry,
            signature: PhantomData,
        })
    }

    fn associated<A: Parameters, R: ValueType>(
        self,
    ) -> Result<NativeAssociatedFunction<A, R>, NativeMemberBindError> {
        if self.has_receiver {
            return Err(NativeMemberBindError::ReceiverKind);
        }
        if self.signature.result != R::ty() || !A::matches(&self.signature.params) {
            return Err(NativeMemberBindError::Signature);
        }
        Ok(NativeAssociatedFunction {
            entry: self.entry,
            signature: PhantomData,
        })
    }
}
