//! Bind a boxed result and checked methods of an existing public interface view.

use std::marker::PhantomData;

use kagari_types::ty::Ty;

use crate::kernel::{
    api::{
        runtime::reflection::InterfaceRoot,
        value::{FutureRoot, Parameter, Parameters, ValueType},
    },
    code::{NamedEntry, StagedProgram, interfaces::ReflectedInterfaceCall},
};

use super::{BindError, ExportBinding, Program, SharedProgram};

/// A checked named function returning one exact public interface application.
pub struct InterfaceFunc<A> {
    pub(in crate::kernel::api) entry: NamedEntry,
    pub(in crate::kernel::api) view: Ty,
    pub(in crate::kernel::api) lineage: u64,
    parameters: PhantomData<fn(A)>,
}

/// A checked method of a public applied interface. The Rust arguments exclude self.
pub struct InterfaceMethod<A, R> {
    pub(in crate::kernel::api) binding: ReflectedInterfaceCall,
    signature: PhantomData<fn(A) -> R>,
}

/// A checked interface method returning an exact Future.
pub struct AsyncInterfaceMethod<A, R>(pub(in crate::kernel::api) InterfaceMethod<A, FutureRoot<R>>);

impl Program {
    /// Bind a named function that returns an already-boxed public interface.
    pub fn bind_interface_func<A: Parameters>(
        &self,
        path: &str,
    ) -> Result<InterfaceFunc<A>, BindError> {
        bind_interface_func(&self.linked, path)
    }

    /// Select a method for this exact boxed interface view, including public parents.
    pub fn bind_interface_method<A: Parameters, R: ValueType>(
        &self,
        view: &InterfaceRoot,
        name: &str,
    ) -> Result<InterfaceMethod<A, R>, BindError> {
        bind_interface_method(&self.linked, view, name, R::ty())
    }

    /// Select a method of this view that returns the exact Future.
    pub fn bind_async_interface_method<A: Parameters, R: ValueType>(
        &self,
        view: &InterfaceRoot,
        name: &str,
    ) -> Result<AsyncInterfaceMethod<A, R>, BindError> {
        bind_interface_method(&self.linked, view, name, FutureRoot::<R>::ty())
            .map(AsyncInterfaceMethod)
    }
}

impl SharedProgram {
    /// Bind a boxed interface result against the current committed image.
    pub fn bind_interface_func<A: Parameters>(
        &self,
        path: &str,
    ) -> Result<InterfaceFunc<A>, BindError> {
        bind_interface_func(&self.publication.committed(), path)
    }

    /// Select a boxed interface method from the current committed image.
    pub fn bind_interface_method<A: Parameters, R: ValueType>(
        &self,
        view: &InterfaceRoot,
        name: &str,
    ) -> Result<InterfaceMethod<A, R>, BindError> {
        bind_interface_method(&self.publication.committed(), view, name, R::ty())
    }

    /// Select an interface Future factory from the current committed image.
    pub fn bind_async_interface_method<A: Parameters, R: ValueType>(
        &self,
        view: &InterfaceRoot,
        name: &str,
    ) -> Result<AsyncInterfaceMethod<A, R>, BindError> {
        bind_interface_method(
            &self.publication.committed(),
            view,
            name,
            FutureRoot::<R>::ty(),
        )
        .map(AsyncInterfaceMethod)
    }
}

fn bind_interface_func<A: Parameters>(
    program: &StagedProgram,
    path: &str,
) -> Result<InterfaceFunc<A>, BindError> {
    let entry = program.bind_export(path).ok_or(BindError::Missing)?;
    let body = program
        .image
        .resolve_named(&entry)
        .and_then(|slot| program.image.function(slot))
        .ok_or(BindError::Missing)?;
    let view = body.signature.result.clone();
    if !program.reflected_interface(&view) {
        return Err(BindError::Signature);
    }
    let binding = ExportBinding {
        entry,
        image: program.image.clone(),
    };
    binding.check_signature(view.clone(), A::matches)?;
    Ok(InterfaceFunc {
        entry,
        view,
        lineage: program.image.code.lineage_id(),
        parameters: PhantomData,
    })
}

fn bind_interface_method<A: Parameters, R>(
    program: &StagedProgram,
    view: &InterfaceRoot,
    name: &str,
    result: Ty,
) -> Result<InterfaceMethod<A, R>, BindError> {
    if view.lineage() != program.image.code.lineage_id() {
        return Err(BindError::Missing);
    }
    let (binding, signature) = program
        .reflected_interface_method(view.ty(), name)
        .ok_or(BindError::Missing)?;
    if result != signature.result || !A::matches(&signature.params) {
        return Err(BindError::Signature);
    }
    Ok(InterfaceMethod {
        binding,
        signature: PhantomData,
    })
}
