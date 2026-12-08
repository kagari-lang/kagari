//! Cold bindings for public inherent Script members.

use std::{marker::PhantomData, sync::Arc};

use kagari_types::ty::Ty;
use thiserror::Error;

use crate::kernel::{
    api::value::{FutureRoot, Parameter, Parameters, ValueType},
    code::{
        StagedProgram,
        reflection::{ReflectedStruct, TypeMetadataError},
    },
};

use super::{AsyncFunc, BindError, ExportBinding, Program, SharedProgram, TypedFunc};

/// A verified instance method with a script struct receiver and typed trailing arguments.
pub struct StructMethod<A, R> {
    pub(in crate::kernel::api) function: TypedFunc<A, R>,
    pub(in crate::kernel::api) layout: Arc<ReflectedStruct>,
}

/// A verified instance factory returning a typed Future.
pub struct AsyncStructMethod<A, R>(pub(in crate::kernel::api) StructMethod<A, FutureRoot<R>>);

#[derive(Debug, Error, PartialEq, Eq)]
pub enum InherentBindError {
    #[error(transparent)]
    Type(#[from] TypeMetadataError),

    #[error(transparent)]
    Function(#[from] BindError),

    #[error("the selected member has a different receiver kind")]
    ReceiverKind,
}

impl Program {
    /// Bind an existing public instance application. The Rust argument tuple excludes self.
    pub fn bind_method<A: Parameters, R: ValueType>(
        &self,
        type_path: &str,
        type_arguments: &[Ty],
        name: &str,
        method_arguments: &[Ty],
    ) -> Result<StructMethod<A, R>, InherentBindError> {
        MemberBinding::new(
            &self.linked,
            type_path,
            type_arguments,
            name,
            method_arguments,
        )?
        .instance(R::ty())
    }

    /// Bind an instance member whose existing body returns the exact Future.
    pub fn bind_async_method<A: Parameters, R: ValueType>(
        &self,
        type_path: &str,
        type_arguments: &[Ty],
        name: &str,
        method_arguments: &[Ty],
    ) -> Result<AsyncStructMethod<A, R>, InherentBindError> {
        MemberBinding::new(
            &self.linked,
            type_path,
            type_arguments,
            name,
            method_arguments,
        )?
        .instance(FutureRoot::<R>::ty())
        .map(AsyncStructMethod)
    }

    /// Bind an existing public associated Script function as an ordinary typed entry.
    pub fn bind_associated_function<A: Parameters, R: ValueType>(
        &self,
        type_path: &str,
        type_arguments: &[Ty],
        name: &str,
        method_arguments: &[Ty],
    ) -> Result<TypedFunc<A, R>, InherentBindError> {
        MemberBinding::new(
            &self.linked,
            type_path,
            type_arguments,
            name,
            method_arguments,
        )?
        .associated(R::ty())
    }

    /// Bind an associated Script function that returns the exact Future.
    pub fn bind_async_associated_function<A: Parameters, R: ValueType>(
        &self,
        type_path: &str,
        type_arguments: &[Ty],
        name: &str,
        method_arguments: &[Ty],
    ) -> Result<AsyncFunc<A, R>, InherentBindError> {
        MemberBinding::new(
            &self.linked,
            type_path,
            type_arguments,
            name,
            method_arguments,
        )?
        .associated(FutureRoot::<R>::ty())
        .map(AsyncFunc)
    }
}

impl SharedProgram {
    /// Bind an instance member from the current committed image.
    pub fn bind_method<A: Parameters, R: ValueType>(
        &self,
        type_path: &str,
        type_arguments: &[Ty],
        name: &str,
        method_arguments: &[Ty],
    ) -> Result<StructMethod<A, R>, InherentBindError> {
        MemberBinding::new(
            &self.publication.committed(),
            type_path,
            type_arguments,
            name,
            method_arguments,
        )?
        .instance(R::ty())
    }

    /// Bind an instance Future factory from the current committed image.
    pub fn bind_async_method<A: Parameters, R: ValueType>(
        &self,
        type_path: &str,
        type_arguments: &[Ty],
        name: &str,
        method_arguments: &[Ty],
    ) -> Result<AsyncStructMethod<A, R>, InherentBindError> {
        MemberBinding::new(
            &self.publication.committed(),
            type_path,
            type_arguments,
            name,
            method_arguments,
        )?
        .instance(FutureRoot::<R>::ty())
        .map(AsyncStructMethod)
    }

    /// Bind an associated Script function from the current committed image.
    pub fn bind_associated_function<A: Parameters, R: ValueType>(
        &self,
        type_path: &str,
        type_arguments: &[Ty],
        name: &str,
        method_arguments: &[Ty],
    ) -> Result<TypedFunc<A, R>, InherentBindError> {
        MemberBinding::new(
            &self.publication.committed(),
            type_path,
            type_arguments,
            name,
            method_arguments,
        )?
        .associated(R::ty())
    }

    /// Bind an associated Future factory from the current committed image.
    pub fn bind_async_associated_function<A: Parameters, R: ValueType>(
        &self,
        type_path: &str,
        type_arguments: &[Ty],
        name: &str,
        method_arguments: &[Ty],
    ) -> Result<AsyncFunc<A, R>, InherentBindError> {
        MemberBinding::new(
            &self.publication.committed(),
            type_path,
            type_arguments,
            name,
            method_arguments,
        )?
        .associated(FutureRoot::<R>::ty())
        .map(AsyncFunc)
    }
}

struct MemberBinding {
    layout: ReflectedStruct,
    binding: ExportBinding,
    has_receiver: bool,
}

impl MemberBinding {
    fn new(
        program: &StagedProgram,
        type_path: &str,
        type_arguments: &[Ty],
        name: &str,
        method_arguments: &[Ty],
    ) -> Result<Self, InherentBindError> {
        let layout = program.reflected_struct(type_path, type_arguments)?;
        let (entry, has_receiver) = program
            .bind_inherent(layout.ty(), name, method_arguments)
            .ok_or(BindError::Missing)?;
        Ok(Self {
            layout,
            binding: ExportBinding {
                entry,
                image: program.image.clone(),
            },
            has_receiver,
        })
    }

    fn associated<A: Parameters, R>(
        self,
        result: Ty,
    ) -> Result<TypedFunc<A, R>, InherentBindError> {
        if self.has_receiver {
            return Err(InherentBindError::ReceiverKind);
        }
        Ok(self.binding.typed(result)?)
    }

    fn instance<A: Parameters, R>(
        self,
        result: Ty,
    ) -> Result<StructMethod<A, R>, InherentBindError> {
        if !self.has_receiver {
            return Err(InherentBindError::ReceiverKind);
        }
        self.binding.check_signature(result, |parameters| {
            matches!(parameters, [receiver, arguments @ ..] if receiver == self.layout.ty() && A::matches(arguments))
        })?;
        Ok(StructMethod {
            function: TypedFunc {
                entry: self.binding.entry,
                signature: PhantomData,
            },
            layout: Arc::new(self.layout),
        })
    }
}
