//! A flat heterogeneous tree bounds method/construction dependencies before decoding.
use crate::{
    call_contracts::{
        construction::{
            evidence::{ConstructionSelection, ConstructionWitness},
            wire::ConstructionRequirementRecord,
        },
        evidence::EvidenceRef,
    },
    exec_types::wire::module::InterfaceTableApplicationRecord,
    native_import::{callables::NativeCallableApplication, wire::NativeCallableApplicationRecord},
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        references::{DefinitionReferenceError, check_cancel},
        wire::{DefinitionDecoding, DefinitionEncoding},
    },
};
use serde::{Deserialize, Serialize};

/// File-local facts only. The requested root kind and all linked proofs are checked
/// independently; a construction node cannot occupy a method-operation position.
#[derive(Serialize, Deserialize)]
pub struct EvidenceRecord {
    #[serde(
        deserialize_with = "crate::decode_limits::nested",
        serialize_with = "crate::decode_limits::write_nested"
    )]
    nodes: Vec<Node>,
}

#[derive(Serialize, Deserialize)]
enum Node {
    Selected(Box<NativeCallableApplicationRecord>),
    Construction {
        requirement: ConstructionRequirementRecord,
        selection: Selection,
    },
}

#[derive(Serialize, Deserialize)]
enum Selection {
    Declared {
        implementation: InterfaceTableApplicationRecord,
        operations: u32,
        constructions: u32,
    },
    Interface,
}

enum Evidence {
    Operation(NativeCallableApplication),
    Construction(ConstructionWitness),
}

impl EvidenceRecord {
    pub fn encode_operation(
        value: &NativeCallableApplication,
        encoding: &DefinitionEncoding,
        cancel: &CancellationToken,
    ) -> Result<Self, DefinitionReferenceError> {
        Self::encode(EvidenceRef::Operation(value), encoding, cancel)
    }

    pub fn encode_construction(
        value: &ConstructionWitness,
        encoding: &DefinitionEncoding,
        cancel: &CancellationToken,
    ) -> Result<Self, DefinitionReferenceError> {
        Self::encode(EvidenceRef::Construction(value), encoding, cancel)
    }

    fn encode(
        value: EvidenceRef<'_>,
        encoding: &DefinitionEncoding,
        cancel: &CancellationToken,
    ) -> Result<Self, DefinitionReferenceError> {
        value.check_shape(cancel)?;
        let mut pending = vec![value];
        let mut nodes = Vec::new();
        while let Some(value) = pending.pop() {
            check_cancel(cancel)?;
            let (operations, constructions) = value.children();
            pending.extend(constructions.iter().rev().map(EvidenceRef::Construction));
            pending.extend(operations.iter().rev().map(EvidenceRef::Operation));
            nodes.push(match value {
                EvidenceRef::Operation(value) => Node::Selected(Box::new(
                    NativeCallableApplicationRecord::encode(value, encoding, cancel)?,
                )),
                EvidenceRef::Construction(value) => Node::Construction {
                    requirement: ConstructionRequirementRecord::encode(
                        &value.requirement,
                        encoding,
                        cancel,
                    )?,
                    selection: match &value.selection {
                        ConstructionSelection::Declared { implementation, .. } => {
                            Selection::Declared {
                                implementation: InterfaceTableApplicationRecord::encode(
                                    implementation,
                                    encoding,
                                    cancel,
                                )?,
                                operations: operations.len() as u32,
                                constructions: constructions.len() as u32,
                            }
                        }
                        ConstructionSelection::Interface => Selection::Interface,
                    },
                },
            });
        }
        Ok(Self { nodes })
    }

    pub fn decode_operation(
        self,
        decoding: &DefinitionDecoding,
        cancel: &CancellationToken,
    ) -> Result<NativeCallableApplication, DefinitionReferenceError> {
        match self.decode(decoding, cancel)? {
            Evidence::Operation(value) => Ok(value),
            _ => Err(DefinitionReferenceError::InvalidContract),
        }
    }

    pub fn decode_construction(
        self,
        decoding: &DefinitionDecoding,
        cancel: &CancellationToken,
    ) -> Result<ConstructionWitness, DefinitionReferenceError> {
        match self.decode(decoding, cancel)? {
            Evidence::Construction(value) => Ok(value),
            _ => Err(DefinitionReferenceError::InvalidContract),
        }
    }

    fn decode(
        self,
        decoding: &DefinitionDecoding,
        cancel: &CancellationToken,
    ) -> Result<Evidence, DefinitionReferenceError> {
        if self.nodes.len() > 4096 {
            return Err(DefinitionReferenceError::LimitExceeded);
        }
        let mut pending: Vec<(Evidence, usize)> = Vec::new();
        for node in self.nodes.into_iter().rev() {
            check_cancel(cancel)?;
            let (operation_count, construction_count) = match &node {
                Node::Construction {
                    selection:
                        Selection::Declared {
                            operations,
                            constructions,
                            ..
                        },
                    ..
                } => (*operations as usize, *constructions as usize),
                _ => (0, 0),
            };
            if operation_count > pending.len()
                || construction_count > pending.len() - operation_count
            {
                return Err(DefinitionReferenceError::InvalidContract);
            }
            let mut depth = 0;
            let mut operations = Vec::new();
            let mut constructions = Vec::new();
            for index in 0..operation_count + construction_count {
                let (child, child_depth) = pending
                    .pop()
                    .ok_or(DefinitionReferenceError::InvalidContract)?;
                depth = depth.max(child_depth + 1);
                if depth > 64 {
                    return Err(DefinitionReferenceError::LimitExceeded);
                }
                match child {
                    Evidence::Operation(value) if index < operation_count => operations.push(value),
                    Evidence::Construction(value) if index >= operation_count => {
                        constructions.push(value)
                    }
                    _ => return Err(DefinitionReferenceError::InvalidContract),
                }
            }
            let value = match node {
                Node::Selected(value) => Evidence::Operation(value.decode(decoding, cancel)?),
                Node::Construction {
                    requirement,
                    selection,
                } => Evidence::Construction(ConstructionWitness {
                    requirement: requirement.decode(decoding, cancel)?,
                    selection: match selection {
                        Selection::Declared { implementation, .. } => {
                            ConstructionSelection::Declared {
                                implementation: implementation.decode(decoding, cancel)?,
                                operations,
                                constructions,
                            }
                        }
                        Selection::Interface => ConstructionSelection::Interface,
                    },
                }),
            };
            pending.push((value, depth));
        }
        if pending.len() != 1 {
            return Err(DefinitionReferenceError::InvalidContract);
        }
        Ok(pending
            .pop()
            .ok_or(DefinitionReferenceError::InvalidContract)?
            .0)
    }
}

#[cfg(test)]
mod construction_tests;
