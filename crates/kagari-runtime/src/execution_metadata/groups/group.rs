//! Immutable storage for checked callable selections.
use crate::execution_metadata::{
    groups::{OperationGroupId, OperationId},
    operation::BoundOperation,
};

#[derive(Debug)]
pub(crate) struct OperationGroup {
    id: OperationGroupId,
    entries: Vec<BoundOperation>,
}

impl OperationGroup {
    pub(crate) fn id(&self) -> OperationGroupId {
        self.id
    }

    pub(in crate::execution_metadata) fn entries(&self) -> &[BoundOperation] {
        &self.entries
    }

    pub(super) fn new(entries: Vec<BoundOperation>, id: OperationGroupId) -> Self {
        Self { id, entries }
    }

    #[cfg(test)]
    pub(crate) fn operation_ids(&self) -> impl ExactSizeIterator<Item = OperationId> + '_ {
        (0..self.entries.len()).map(|member| OperationId {
            group: self.id,
            member,
        })
    }

    pub(crate) fn get(&self, id: OperationId) -> Option<&BoundOperation> {
        (id.group == self.id)
            .then(|| self.entries.get(id.member))
            .flatten()
    }
}
