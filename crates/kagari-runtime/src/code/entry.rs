//! Lineage-stable named bindings for explicit entries and implicit DTO calls.

use std::{collections::BTreeMap, slice};

use kagari_base::{cancellation::CancellationToken, identity::definition::DefinitionId};
use kagari_bytecode::evidence::Target;
use kagari_exec::{
    declarations::collection::CollectionDemand, exec_types::ConcreteFunctionIdentity,
    ids::FunctionRef,
};
use kagari_types::ty::{Ty, TyKind};

use crate::vm::dto::schema::DtoSchemas;

use super::{
    ActiveSlot, FunctionSlots, History, LinkError, NamedEntry, PreparedFunc, ProgramImage,
    StagedProgram, poll, reload::ReloadFacts,
};

impl NamedEntry {
    fn bind(lineage_id: u64, active: &ActiveSlot, slot: FunctionRef) -> Option<Self> {
        Some(Self {
            lineage_id,
            slot,
            introduced_in: active.introduced_in,
        })
    }
}

impl ProgramImage {
    /// Only compatible signatures can inherit a slot. The introduction proof
    /// additionally rejects a binding made against a sibling candidate.
    pub(crate) fn resolve_named(&self, entry: &NamedEntry) -> Option<FunctionRef> {
        let active = self.code.dispatch().active_funcs.get(entry.slot.index())?;
        (entry.lineage_id == self.code.lineage_id() && entry.introduced_in == active.introduced_in)
            .then_some(entry.slot)
    }
}

impl StagedProgram {
    pub(crate) fn function_ref(&self, identity: &ConcreteFunctionIdentity) -> Option<FunctionRef> {
        match &self.reload.history {
            History::Complete(state) => state.slots.get(identity).copied(),
            #[cfg(any(test, feature = "patch-tests"))]
            History::Incremental(directory) => directory.slot(identity),
        }
    }

    pub(crate) fn bind_named(&self, identity: &ConcreteFunctionIdentity) -> Option<NamedEntry> {
        let slot = self.function_ref(identity)?;
        NamedEntry::bind(
            self.image.code.lineage_id(),
            self.image.code.dispatch().active_funcs.get(slot.index())?,
            slot,
        )
    }

    /// Resolve a verified public path, then require a closed named body.
    pub(crate) fn bind_export(&self, path: &str) -> Option<NamedEntry> {
        let declaration = self
            .reload
            .facts
            .exports
            .function(&self.reload.root, path, &[])
            .ok()?
            .declaration
            .clone();
        self.bind_named(&ConcreteFunctionIdentity {
            declaration,
            arguments: Vec::new(),
            generated: None,
        })
    }
}

/// The caller's lease owns the checked field and method identities. An inner
/// call still selects the current implementation of the same declaration.
#[derive(Clone, Debug)]
pub(crate) struct CollectionCodec {
    pub(crate) collection: Ty,
    pub(crate) entries: Ty,
    pub(crate) from_entries: NamedEntry,
    pub(crate) to_entries: NamedEntry,
}

#[derive(Debug, Default)]
pub(crate) struct CollectionBindings(BTreeMap<DefinitionId, BTreeMap<String, CollectionCodec>>);

impl CollectionBindings {
    pub(crate) fn field(&self, owner: &Ty, name: &str) -> Option<&CollectionCodec> {
        let TyKind::Struct(owner) = owner.kind() else {
            return None;
        };
        self.0.get(&owner.declaration)?.get(name)
    }
}

pub(super) struct EntryLink<'a> {
    pub(super) lineage_id: u64,
    pub(super) active: &'a [ActiveSlot],
    pub(super) slots: &'a FunctionSlots,
    pub(super) bodies: &'a [PreparedFunc],
    pub(super) facts: &'a ReloadFacts,
}

impl EntryLink<'_> {
    pub(super) fn collections(
        &self,
        schemas: &DtoSchemas,
        cancel: &CancellationToken,
    ) -> Result<CollectionBindings, LinkError> {
        let mut bindings = CollectionBindings::default();
        for demand in schemas.demands() {
            poll(cancel)?;
            let adapter = self.adapter(demand, cancel).map_err(|operation| {
                if cancel.check().is_err() {
                    LinkError::Cancelled
                } else {
                    LinkError::DtoCollection {
                        demand: Box::new(demand.clone()),
                        operation,
                    }
                }
            })?;
            bindings
                .0
                .entry(demand.owner.clone())
                .or_default()
                .insert(demand.field.clone(), adapter);
        }
        Ok(bindings)
    }

    fn adapter(
        &self,
        demand: &CollectionDemand,
        cancel: &CancellationToken,
    ) -> Result<CollectionCodec, &'static str> {
        let target = |name, has_receiver| {
            let export = self.facts.exports.member(&demand.collection, name, &[])?;
            let Target::Script(key) = &export.target else {
                return None;
            };
            (export.has_receiver == has_receiver && key.module() == demand.provider())
                .then_some(key)
        };
        if cancel.check().is_err() {
            return Err(CollectionDemand::CONSTRUCTOR);
        }
        let constructor =
            target(CollectionDemand::CONSTRUCTOR, false).ok_or(CollectionDemand::CONSTRUCTOR)?;
        let exporter =
            target(CollectionDemand::EXPORTER, true).ok_or(CollectionDemand::EXPORTER)?;
        let collection = &demand.collection;
        let entries = &demand.entries;
        Ok(CollectionCodec {
            from_entries: self
                .operation(constructor, entries, collection)
                .ok_or(CollectionDemand::CONSTRUCTOR)?,
            to_entries: self
                .operation(exporter, collection, entries)
                .ok_or(CollectionDemand::EXPORTER)?,
            collection: collection.clone(),
            entries: entries.clone(),
        })
    }

    fn operation(
        &self,
        identity: &ConcreteFunctionIdentity,
        input: &Ty,
        output: &Ty,
    ) -> Option<NamedEntry> {
        let slot = *self.slots.get(identity)?;
        let active = self.active.get(slot.index())?;
        let body = self.bodies.get(active.body.index() as usize)?;
        if body.is_async
            || body.closure_captures.is_some()
            || body.signature.params.as_slice() != slice::from_ref(input)
            || &body.signature.result != output
        {
            return None;
        }
        NamedEntry::bind(self.lineage_id, active, slot)
    }
}
