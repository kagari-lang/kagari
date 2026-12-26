//! The named type selected by type definition and type hierarchy.

use crate::{
    file::{FileQueries, SelectedBody},
    ide::constructors::{FieldOwner, field_type},
    snapshot::{CursorTarget, SnapshotQueries},
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, definition::DefinitionId},
};
use kagari_sema::{analysis::error::AnalysisError, declarations::DeclarationId};
use kagari_source::identity::FileId;
use kagari_types::ty::{Ty, TyKind};

impl SnapshotQueries<'_> {
    /// Follows a resolved name to its outer nominal type. Trivia and missing
    /// names cannot inherit a type from an enclosing block or constructor.
    pub fn nominal_type_at(
        &self,
        file: FileId,
        offset: usize,
        cancel: &CancellationToken,
    ) -> Result<Option<DefinitionId>, AnalysisError> {
        let Some(module) = self.analysis_at(file, offset) else {
            return Ok(None);
        };
        let body = SelectedBody::at(module, offset, cancel)?;
        let query = body.as_ref().map(|body| body.queries(cancel));
        let target = self.cursor_target(module, query.as_ref(), offset, cancel)?;
        cancel.check()?;
        let declaration = match target {
            Some(CursorTarget::Declaration(declaration)) => declaration,
            Some(CursorTarget::Parameter(site)) => return Ok(nominal(&site.parameter.ty)),
            _ => return Ok(None),
        };
        // In Alias::make() the qualifier names the owner even when the
        // associated function returns an unrelated type.
        match declaration.id {
            DeclarationId::GenericParameter { .. } => return Ok(None),
            DeclarationId::Binding(_) => {}
            DeclarationId::Definition(id) => match id.kind() {
                Some(
                    DefinitionKind::Struct
                    | DefinitionKind::Enum
                    | DefinitionKind::HostType
                    | DefinitionKind::NativeType
                    | DefinitionKind::Trait,
                ) => return Ok(Some(id)),
                Some(DefinitionKind::TypeAlias) => {
                    return self.alias_nominal_at(&id, file, offset, cancel);
                }
                Some(DefinitionKind::Field) => {
                    return self.field_nominal(&id, query.as_ref(), offset, cancel);
                }
                _ => {}
            },
        }
        let ty = match query {
            Some(query) => query.type_at(offset),
            None => self.signature_type_at(module, offset, cancel)?,
        };
        cancel.check()?;
        Ok(ty.as_ref().and_then(nominal))
    }

    pub(super) fn alias_nominal_at(
        &self,
        id: &DefinitionId,
        file: FileId,
        offset: usize,
        cancel: &CancellationToken,
    ) -> Result<Option<DefinitionId>, AnalysisError> {
        let Some(owner) = self.analysis.module_by_identity(id.module()) else {
            return Ok(None);
        };
        let aliases = owner.signature_declarations(cancel)?.imported_types();
        let Some(alias) = aliases
            .alias(id)
            .filter(|alias| alias.error.is_none() && !alias.target.is_unresolved())
        else {
            return Ok(None);
        };
        // Id<T> = T has a nominal head only at a concrete use. Both type
        // navigation and implementation search need that checked application.
        if matches!(alias.target.kind(), TyKind::Parameter(_)) {
            return Ok(self
                .type_at(file, offset, cancel)?
                .as_ref()
                .and_then(nominal));
        }
        Ok(nominal(&alias.target))
    }

    fn field_nominal(
        &self,
        id: &DefinitionId,
        query: Option<&FileQueries<'_>>,
        offset: usize,
        cancel: &CancellationToken,
    ) -> Result<Option<DefinitionId>, AnalysisError> {
        let catalog = self.analysis.aggregates(cancel)?.scope(cancel)?;
        let Some(field) = catalog.field(id) else {
            return Ok(None);
        };
        let Some(query) = query else {
            return Ok(nominal(&field.ty));
        };
        let applied = query.type_at(offset);
        if query.field_at(offset).as_ref() == Some(id) {
            // Reads and assignment places already have their instantiated type.
            return Ok(applied.as_ref().and_then(nominal));
        }
        // A written label instead sits inside the constructor or pattern.
        let owner = FieldOwner {
            declaration: &field.owner,
            applied,
        };
        let ty = field_type(&field.ty, owner.substitution().as_ref(), cancel)?;
        Ok(ty.as_ref().and_then(nominal))
    }
}

fn nominal(ty: &Ty) -> Option<DefinitionId> {
    match ty.kind() {
        TyKind::SelfType(id) => Some(id.clone()),
        _ => ty.nominal_identity().map(|(id, _)| id.clone()),
    }
}
