//! Source declaration metadata and checked contracts without body node storage.

use crate::{
    aggregates::implementations::ImplementationSignature,
    compile_input::program::SourceInputError,
    declarations::Declarations,
    typeck::{GenericBounds, constraints, scalar::ScalarValue, table::SignatureFacts},
    types::NamedGenericParam,
};
use kagari_base::identity::definition::DefinitionId;
use kagari_hir::hir::item::{Module, behavior::Impl};
use kagari_types::ty::{NominalTy, Ty};
use std::borrow::Cow;

/// The type and evaluated value of one local scalar constant.
///
/// `const STEP: i32 = 2` supplies `i32` and the decoded integer value. No consumer
/// needs to lower or evaluate the initializer to construct a declaration contract.
#[derive(Clone, Copy)]
pub struct ConstantValue<'a> {
    /// Declared or inferred semantic type in this module's definition scope.
    pub ty: &'a Ty,
    /// Evaluated scalar; no source expression or runtime initialization is required.
    pub value: &'a ScalarValue,
}

/// Receiver and binder contract of one trait or inherent implementation header.
///
/// Trait implementations borrow their existing aggregate contract. Inherent impls
/// have no trait entry, so admission gathers their already resolved header facts
/// using checking's bound projection. This also represents an empty inherent impl;
/// inferring the header from its first method would lose that declaration.
///
/// For `impl<T: Read> Box<T>`, `receiver` is `Box<T>`, `interface` is `None`, and
/// `bounds` retains the `T: Read` requirement under the impl's binder identity.
#[derive(Clone)]
pub struct ImplementationInput<'a> {
    /// Canonical identity of the implementation, not a member method.
    pub declaration: DefinitionId,
    /// Receiver pattern before instance-specific substitution.
    pub receiver: &'a Ty,
    /// Applied implemented trait, or `None` for inherent declarations.
    pub interface: Option<&'a NominalTy>,
    /// Impl-owned binders in declaration order; method binders are separate.
    pub generic_params: Cow<'a, [NamedGenericParam]>,
    /// Checked inline and where-clause constraints, still parameterized.
    pub bounds: Cow<'a, GenericBounds>,
}

impl<'a> ImplementationInput<'a> {
    /// Borrows the checked header shared by authored and generated trait implementations.
    pub fn trait_implementation(signature: &'a ImplementationSignature) -> Self {
        Self {
            declaration: signature.id.clone(),
            receiver: &signature.for_type,
            interface: Some(&signature.trait_type),
            generic_params: Cow::Borrowed(&signature.generic_params),
            bounds: Cow::Borrowed(&signature.bounds),
        }
    }

    pub(super) fn inherent(
        module: &Module,
        header: &Impl,
        declarations: &Declarations,
        types: &'a SignatureFacts,
    ) -> Result<Self, SourceInputError> {
        let invalid =
            || SourceInputError::InvalidModule("incomplete inherent implementation header");
        let declaration = declarations
            .impl_identity(header.id)
            .ok_or_else(invalid)?
            .clone();
        let receiver = &types
            .type_ref(header.for_type.ok_or_else(invalid)?)
            .ok_or_else(invalid)?
            .ty;
        if receiver.is_unresolved() {
            return Err(invalid());
        }
        let mut parameters = Vec::with_capacity(header.generic_params.len());
        for parameter in &header.generic_params {
            parameters.push(declarations.generic_type(*parameter).ok_or_else(invalid)?);
            for bound in &module.headers.generic_parameter(*parameter).bounds {
                types.constraint(bound.ty).ok_or_else(invalid)?;
            }
        }
        for bound in &header.bounds {
            let target = &types.type_ref(bound.target_ref).ok_or_else(invalid)?.ty;
            if target.is_unresolved() {
                return Err(invalid());
            }
            for requirement in &bound.traits {
                types.constraint(requirement.ty).ok_or_else(invalid)?;
            }
        }
        Ok(Self {
            declaration,
            receiver,
            interface: None,
            generic_params: Cow::Owned(parameters),
            bounds: Cow::Owned(constraints::implementation_bounds(
                module,
                header,
                declarations,
                types,
            )),
        })
    }
}
