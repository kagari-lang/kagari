//! Reference traversal of native module declarations.
use crate::declarations::path::{
    HostIndexSegmentDeclaration, HostPathContract, HostPathDeclaration, HostPathInput,
    HostPathSegmentContract, HostPathSegmentDeclaration, HostVirtualSegmentDeclaration,
    NativePathOperation,
};
use kagari_common::{
    cancellation::CancellationToken,
    identity::{
        definition::DefinitionId,
        references::{DefinitionReferenceError, DefinitionReferences, check_cancel},
    },
};

impl DefinitionReferences for NativePathOperation {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        self.path.visit_definition_ids(visit, cancel)
    }
}

impl DefinitionReferences for HostPathDeclaration {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        check_cancel(cancel)?;
        visit(&self.root)?;
        for value0 in &self.segments {
            (value0).visit_definition_ids(visit, cancel)?;
        }
        Ok(())
    }
}

impl DefinitionReferences for HostPathSegmentDeclaration {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        check_cancel(cancel)?;
        match self {
            Self::Field(field0) => {
                check_cancel(cancel)?;
                visit(field0)?;
            }
            Self::Index(field0) => {
                (field0).visit_definition_ids(visit, cancel)?;
            }
            Self::Virtual(field0) => {
                (field0).visit_definition_ids(visit, cancel)?;
            }
        }
        Ok(())
    }
}

impl DefinitionReferences for HostIndexSegmentDeclaration {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        check_cancel(cancel)?;
        self.collection.visit_definition_ids(visit, cancel)?;
        self.index.visit_definition_ids(visit, cancel)?;
        self.result.visit_definition_ids(visit, cancel)?;
        Ok(())
    }
}

impl DefinitionReferences for HostVirtualSegmentDeclaration {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        check_cancel(cancel)?;
        self.result.visit_definition_ids(visit, cancel)?;
        Ok(())
    }
}

impl DefinitionReferences for HostPathInput {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        check_cancel(cancel)?;
        match self {
            Self::Field { owner, .. } => {
                (owner).visit_definition_ids(visit, cancel)?;
            }
            Self::Index {
                slot: _,
                collection,
                index,
            } => {
                (collection).visit_definition_ids(visit, cancel)?;
                (index).visit_definition_ids(visit, cancel)?;
            }
            Self::Virtual { name: _ } => {}
        }
        Ok(())
    }
}

impl DefinitionReferences for HostPathSegmentContract {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        check_cancel(cancel)?;
        self.input.visit_definition_ids(visit, cancel)?;
        self.result.visit_definition_ids(visit, cancel)?;
        Ok(())
    }
}

impl DefinitionReferences for HostPathContract {
    fn visit_definition_ids(
        &self,
        visit: &mut impl FnMut(&DefinitionId) -> Result<(), DefinitionReferenceError>,
        cancel: &CancellationToken,
    ) -> Result<(), DefinitionReferenceError> {
        check_cancel(cancel)?;
        self.result.visit_definition_ids(visit, cancel)?;
        for value0 in &self.segments {
            (value0).visit_definition_ids(visit, cancel)?;
        }
        Ok(())
    }
}
