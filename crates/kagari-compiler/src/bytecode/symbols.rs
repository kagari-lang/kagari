//! Translate compiler placements to opaque Compact symbols. Only this side of
//! the boundary knows that two differently numbered impls have the same owner.
use blake3::Hasher;
use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        DefinitionKind,
        definition::DefinitionId,
        references::{DefinitionReferenceError, DefinitionReferences, check_cancel},
        wire::PortableDefinitionTable,
    },
};
use kagari_exec::{
    canonical,
    exec_types::{
        ConcreteFunctionIdentity,
        named::{
            NamedContract, NamedDeclaration,
            correspondence::{
                DeclarationCorrespondence,
                normalization::{DefinitionNormalization, NormalizeDefinitions},
            },
        },
        wire::module::ConcreteFunctionIdentityRecord,
    },
};
use std::collections::HashMap;

pub(crate) struct Symbols {
    owners: HashMap<DefinitionId, DefinitionId>,
}

impl Symbols {
    pub(crate) fn new<'a>(
        items: impl Iterator<Item = &'a NamedDeclaration>,
        cancel: &CancellationToken,
    ) -> Result<Self, DefinitionReferenceError> {
        let mut owners = HashMap::new();
        let mut keys = DeclarationCorrespondence::new();
        for item in items {
            check_cancel(cancel)?;
            if matches!(item.contract, NamedContract::Implementation(_)) {
                owners.insert(
                    item.declaration.clone(),
                    keys.implementation_id(item, cancel)?,
                );
            }
        }
        Ok(Self { owners })
    }

    pub(crate) fn definition(
        &self,
        id: &DefinitionId,
    ) -> Result<DefinitionId, DefinitionReferenceError> {
        let mut first = id;
        while first.depth() > 1 {
            first = first
                .parent()
                .ok_or(DefinitionReferenceError::InvalidContract)?;
        }
        let Some(owner) = self.owners.get(first) else {
            return Ok(id.clone());
        };
        let mut key = owner.clone();
        for part in id.segments().into_iter().skip(1) {
            key = key
                .child(part.kind, part.name, part.occurrence)
                .map_err(|_| DefinitionReferenceError::LimitExceeded)?;
        }
        Ok(key)
    }

    pub(crate) fn function(
        &self,
        id: &ConcreteFunctionIdentity,
        cancel: &CancellationToken,
    ) -> Result<ConcreteFunctionIdentity, DefinitionReferenceError> {
        let mut key = id.normalize_definitions(&mut DefinitionNormalization::new(
            &mut |id| self.definition(id),
            cancel,
        ))?;
        if key.generated.is_some() || key.declaration.kind() == Some(DefinitionKind::Static) {
            // Use a stable producer encoding for the name, never a declaration
            // proof, compiler ordinal, file position or Debug rendering.
            let mut definitions = Vec::new();
            key.visit_definition_ids(
                &mut |id| {
                    definitions.push(id.clone());
                    Ok(())
                },
                cancel,
            )?;
            let encoding = PortableDefinitionTable::encode(&definitions)
                .map_err(|_| DefinitionReferenceError::InvalidContract)?;
            let identity = ConcreteFunctionIdentityRecord::encode(&key, &encoding, cancel)?;
            let mut hash = Hasher::new();
            canonical::write(&mut hash, &(encoding.table, identity))
                .map_err(|_| DefinitionReferenceError::InvalidContract)?;
            let symbol = format!("$body.{}", hash.finalize().to_hex());
            key.declaration = DefinitionId::root(id.module().clone())
                .and_then(|root| root.child(DefinitionKind::Function, &symbol, 0))
                .map_err(|_| DefinitionReferenceError::LimitExceeded)?;
            key.generated = None;
        }
        Ok(key)
    }
}
