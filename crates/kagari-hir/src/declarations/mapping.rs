//! Explicit traversal of the owning HIR records.

use crate::declarations::{BindingId, Declaration, DeclarationId, Declarations};
use kagari_common::{
    cancellation::CancellationToken,
    identity::{
        mapping::{DefinitionMapper, DefinitionMappingError, check_cancel},
        scoped::{DefinitionReferences, RemapDefinitions},
        table::DefinitionId,
    },
};

impl RemapDefinitions for DeclarationId {
    fn remap_definitions(
        &self,
        mapper: &mut DefinitionMapper<'_>,
    ) -> Result<Self, DefinitionMappingError> {
        Ok(match self {
            Self::Definition(field0) => DeclarationId::Definition(mapper.reference(field0)?),
            Self::GenericParameter { owner, position } => DeclarationId::GenericParameter {
                owner: mapper.reference(owner)?,
                position: *(position),
            },
            Self::Binding(field0) => DeclarationId::Binding(BindingId {
                body: mapper.reference(&field0.body)?,
                ..field0.clone()
            }),
        })
    }
}

impl DefinitionReferences for DeclarationId {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionMappingError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionMappingError> {
        check_cancel(cancel)?;
        match self {
            Self::Definition(field0) => {
                visit(field0)?;
            }
            Self::GenericParameter { owner, position: _ } => {
                visit(owner)?;
            }
            Self::Binding(binding) => visit(&binding.body)?,
        }
        Ok(())
    }
}

impl RemapDefinitions for Declaration {
    fn remap_definitions(
        &self,
        mapper: &mut DefinitionMapper<'_>,
    ) -> Result<Self, DefinitionMappingError> {
        Ok(Declaration {
            id: self.id.remap_definitions(mapper)?,
            name: self.name.clone(),
            origin: self.origin,
        })
    }
}

impl DefinitionReferences for Declaration {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionMappingError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionMappingError> {
        self.id.visit_definition_ids(visit, cancel)
    }
}

impl DefinitionReferences for Declarations {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionMappingError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionMappingError> {
        check_cancel(cancel)?;
        for id in self.language_items.values() {
            check_cancel(cancel)?;
            visit(id)?;
        }
        self.imported_types.visit_definition_ids(visit, cancel)?;
        for value0 in self.targets.values() {
            (value0).visit_definition_ids(visit, cancel)?;
        }
        for key0 in self.identities.keys() {
            (key0).visit_definition_ids(visit, cancel)?;
        }
        for value0 in self.impl_identities.values() {
            check_cancel(cancel)?;
            visit(value0)?;
        }

        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use crate::declarations::{Declaration, DeclarationId, DeclarationOrigin};
    use kagari_common::{
        identity::{
            DefinitionKind, ModuleIdentity, map::DefinitionContext, metadata::DefinitionMetadata,
        },
        span::Span,
    };
    use kagari_source::source::SourceFile;

    #[test]
    fn remapping_a_declaration_id_preserves_its_source_location() {
        let context = DefinitionContext::new().unwrap();
        let root = context
            .intern_root(&ModuleIdentity::single_file("origin.kgr"))
            .unwrap();
        let member = context
            .intern_child(root, DefinitionKind::AssociatedType, "Item", 0)
            .unwrap();
        let source = SourceFile::new("origin.kgr", "Item");
        let position = source.span(Span::new(0, 4)).unwrap();
        let metadata = DefinitionMetadata::checked(
            context.snapshot(),
            Declaration {
                id: DeclarationId::Definition(member),
                name: "Item".into(),
                origin: DeclarationOrigin::Source(position),
            },
            &Default::default(),
        )
        .unwrap();
        let target = DefinitionContext::new().unwrap();
        let remapped = metadata.import_into(&target, &Default::default()).unwrap();
        let path = metadata.definitions().resolve(member).unwrap().to_path();
        let id = target.snapshot().lookup(&path).unwrap();
        assert_ne!(id, member);
        assert_eq!(remapped.records().id, DeclarationId::Definition(id));
        assert_eq!(remapped.records().source_location(), Some(position));
    }
}
