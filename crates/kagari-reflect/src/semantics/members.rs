//! Checked callable and record members. Substitution is limited to a type
//! already written in the selected project. Recursive fields stay references.

use super::{QueryError, Signatures};
use crate::{declaration::Declaration, syntax::WrittenType};
use kagari_base::cancellation::CancellationToken;
use kagari_hir::hir::item::Item;
use kagari_sema::{
    aggregates::FieldSignature, analysis::error::AnalysisError, resolver::resolved::ResolvedName,
    semantic::signatures::TypedFunction, typeck::GenericBounds,
    typed_imports::types::aliases::CanonicalAlias, types::NamedGenericParam,
};
use kagari_types::ty::{
    Ty, TyKind,
    substitution::{TypeSubstitution, TypeTransformError},
};

/// A checked function or method signature. Source-level calling and
/// implementation flags remain available from the written declaration.
#[derive(Debug, Clone, Copy)]
pub struct Callable<'a> {
    signature: &'a TypedFunction,
}

impl<'a> Callable<'a> {
    /// Parameters in calling order, including the checked receiver type.
    pub fn parameters(self) -> impl ExactSizeIterator<Item = (&'a str, &'a Ty)> + 'a {
        self.signature
            .params
            .iter()
            .map(|p| (p.name.as_str(), &p.ty))
    }

    /// The actual call result, including unit or the async result wrapper.
    pub fn result(self) -> &'a Ty {
        &self.signature.return_type
    }

    /// The full semantic binder environment, including inherited parameters.
    pub fn generics(self) -> &'a [NamedGenericParam] {
        &self.signature.generic_params
    }

    pub fn bounds(self) -> &'a GenericBounds {
        &self.signature.bounds
    }
}

/// One direct member of a particular written type application.
/// For `Cell<i32>`, `field.ty` may still be `T` while `ty` is `i32`.
#[derive(Debug)]
pub struct AppliedField<'a> {
    pub field: &'a FieldSignature,
    pub ty: Ty,
}

impl<'a> Signatures<'a> {
    /// Read an explicit type alias's binder environment and expanded template.
    /// Other declaration kinds return `None`.
    pub fn alias(
        self,
        declaration: Declaration<'a>,
        cancel: &CancellationToken,
    ) -> Result<Option<&'a CanonicalAlias>, QueryError<'a>> {
        self.check(declaration.module)?;
        let identities = declaration.module.view.signature_declarations(cancel)?;
        let Item::TypeAlias(id) = declaration.item else {
            return Ok(None);
        };
        let target = identities
            .definition(ResolvedName::TypeAlias(id))
            .and_then(|id| identities.imported_types().alias(id))
            .filter(|alias| alias.error.is_none() && !alias.target.is_unresolved())
            .ok_or_else(|| QueryError::Unavailable(declaration.span()))?;
        Ok(Some(target))
    }

    /// Checked constraints on a struct, enum, provider type or trait.
    /// Callable, alias and implementation bounds live on their own signatures.
    pub fn type_bounds(
        self,
        declaration: Declaration<'a>,
        cancel: &CancellationToken,
    ) -> Result<Option<&'a GenericBounds>, QueryError<'a>> {
        let id = self.definition(declaration, cancel)?;
        Ok(declaration.module.view.signatures(cancel)?.type_bounds(id))
    }

    /// Get the checked contract of a free function or an associated method.
    /// Returns `None` for a declaration of a different kind.
    pub fn callable(
        self,
        declaration: Declaration<'a>,
        cancel: &CancellationToken,
    ) -> Result<Option<Callable<'a>>, QueryError<'a>> {
        self.check(declaration.module)?;
        let table = declaration.module.view.signatures(cancel)?;
        let Item::Function(id) = declaration.item else {
            return Ok(None);
        };
        let signature = table
            .function(id)
            .ok_or_else(|| QueryError::Unavailable(declaration.span()))?;
        Ok(Some(Callable { signature }))
    }

    /// Substitute a struct or provider type's recorded arguments in its
    /// direct fields. An open argument stays open. Returns `None` for other
    /// types and an empty vector for a record without fields.
    ///
    /// Applies one binder layer with the shared type transform's depth
    /// and node limits. Closed members share their original type.
    /// Does not prove obligations or recursively visit referenced records.
    pub fn applied_fields(
        self,
        written: WrittenType<'a>,
        cancel: &CancellationToken,
    ) -> Result<Option<Vec<AppliedField<'a>>>, QueryError<'a>> {
        let resolved = self.resolve(written, cancel)?;
        let catalog = self
            .project
            .aggregates(cancel)?
            .scope(cancel)
            .map_err(AnalysisError::from)?;
        let (nominal, fields) = match resolved.ty.kind() {
            TyKind::Struct(n) | TyKind::ValueStruct(n) => {
                (n, catalog.structure(&n.declaration).map(|s| &s.fields))
            }
            TyKind::NativeObject(n) | TyKind::Host(n) => {
                (n, catalog.native_type(&n.declaration).map(|s| &s.fields))
            }
            _ => return Ok(None),
        };
        let fields = fields.ok_or_else(|| QueryError::Unavailable(written.span()))?;
        let substitution = TypeSubstitution::for_owner(&nominal.declaration, &nominal.arguments);
        let mut result = Vec::with_capacity(fields.len());
        for field in fields {
            cancel.check().map_err(AnalysisError::from)?;
            let ty = if nominal.arguments.is_empty() || !field.ty.contains_parameter() {
                field.ty.clone()
            } else {
                substitution
                    .apply(&field.ty, cancel)
                    .map_err(|error| match error {
                        TypeTransformError::Cancelled => {
                            QueryError::Analysis(AnalysisError::Cancelled)
                        }
                        reason => QueryError::Substitution {
                            site: written.span(),
                            reason,
                        },
                    })?
            };
            result.push(AppliedField { field, ty });
        }
        Ok(Some(result))
    }
}
