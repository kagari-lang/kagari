//! Candidate-scoped historical demands and routing into the ordinary module planner.

use crate::source::{
    admission::CheckedCompilation,
    lower::{LoweringRequests, MirLoweringError},
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{
        DefinitionKind, ModuleIdentity,
        definition::DefinitionId,
        references::{DefinitionReferenceError, check_cancel},
    },
};
use kagari_exec::{
    exec_types::{
        ConcreteFunctionIdentity, InterfaceTableApplication, ModuleContract, PublicItem,
        named::{
            NamedDeclaration,
            correspondence::{
                DeclarationCorrespondence,
                normalization::{DefinitionNormalization, NormalizeDefinitions},
            },
        },
        proofs::{ProofCatalog, implementation::Implementation},
    },
    layout::EnumLayout,
    updates::{DemandEnvelope, DemandRequests, NativeWitness},
};

use kagari_types::ty::{Ty, TyKind, substitution::TypeTransformError};
use std::collections::{HashMap, HashSet};

/// Borrow candidate proof facts only; historical declarations are not proof authority.
pub(super) fn proof_catalog<'a>(
    modules: impl IntoIterator<Item = (&'a ModuleIdentity, &'a ModuleContract, &'a [EnumLayout])>,
    cancel: &CancellationToken,
) -> Result<ProofCatalog<'a>, TypeTransformError> {
    let mut implementations = Vec::new();
    let mut contracts = Vec::new();
    let mut enums = Vec::new();
    let mut natives = Vec::new();
    for (identity, abi, enumerations) in modules {
        cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
        let root = DefinitionId::root(identity.clone())
            .map_err(|_| TypeTransformError::InvalidContract)?;
        for item in &abi.public_items {
            cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
            match item {
                PublicItem::InterfaceTable(table) => {
                    implementations.push(Implementation::Interface(table.as_ref()));
                }
                PublicItem::Trait(contract) => {
                    let owner = root
                        .child(DefinitionKind::Trait, &contract.name, 0)
                        .map_err(|_| TypeTransformError::InvalidContract)?;
                    contracts.push((owner, contract));
                }
                _ => {}
            }
        }
        contracts.extend(
            abi.trait_contracts
                .iter()
                .map(|contract| (contract.declaration.clone(), &contract.abi)),
        );
        enums.extend(enumerations);
        natives.extend(&abi.native_declarations);
    }
    ProofCatalog::new(implementations, enums, contracts, natives, cancel)
}

/// Project historical implementation-owned demands onto the current authored headers.
/// Ordinary declaration names are already portable; correspondence is not admission.
pub(super) fn import_retained(
    retained: &DemandEnvelope,
    headers: &[NamedDeclaration],
    candidate: &[NamedDeclaration],
    cancel: &CancellationToken,
) -> Result<DemandEnvelope, DefinitionReferenceError> {
    check_cancel(cancel)?;
    if retained.is_empty() {
        return Ok(DemandEnvelope::default());
    }
    let mut correspondence = DeclarationCorrespondence::new();
    let current = correspondence.import(&candidate.to_vec(), candidate.iter().cloned(), cancel)?;
    let old = correspondence.import(retained, headers.iter().cloned(), cancel)?;
    let mut targets = HashMap::new();
    for (source, mapped) in candidate.iter().zip(current) {
        check_cancel(cancel)?;
        let entry = targets
            .entry(mapped.declaration)
            .or_insert(Some(&source.declaration));
        if *entry != Some(&source.declaration) {
            // Equivalent inherent blocks can split or merge. Prefer their unambiguous
            // named children; never pick an occurrence arbitrarily.
            *entry = None;
        }
    }
    old.normalize_definitions(&mut DefinitionNormalization::new(
        &mut |id| project_retained(id, &targets, cancel),
        cancel,
    ))
}

fn project_retained(
    id: &DefinitionId,
    targets: &HashMap<DefinitionId, Option<&DefinitionId>>,
    cancel: &CancellationToken,
) -> Result<DefinitionId, DefinitionReferenceError> {
    check_cancel(cancel)?;
    let segments = id.segments();
    if segments
        .first()
        .is_none_or(|part| part.kind != DefinitionKind::Impl)
    {
        return Ok(id.clone());
    }
    let mut ancestor = id;
    while let Some(parent) = ancestor.parent() {
        if let Some(Some(target)) = targets.get(ancestor) {
            let mut target = (*target).clone();
            for segment in &segments[ancestor.depth()..] {
                check_cancel(cancel)?;
                target = target
                    .child(segment.kind, segment.name, segment.occurrence)
                    .map_err(|_| DefinitionReferenceError::LimitExceeded)?;
            }
            return Ok(target);
        }
        ancestor = parent;
    }
    Err(DefinitionReferenceError::InvalidContract)
}

pub(super) struct RequestQueue {
    modules: HashMap<ModuleIdentity, ModuleRequests>,
}

#[derive(Default)]
struct ModuleRequests {
    requests: DemandRequests,
    boxes: Vec<InterfaceTableApplication>,
    seen_boxes: HashSet<InterfaceTableApplication>,
    delivered_boxes: usize,
    native_witnesses: HashSet<NativeWitness>,
    delivered: RequestCursor,
}

#[derive(Default)]
struct RequestCursor {
    functions: usize,
    native_witnesses: usize,
    constructions: usize,
    layouts: usize,
}

impl RequestCursor {
    fn at(requests: &DemandRequests) -> Self {
        Self {
            functions: requests.functions.len(),
            native_witnesses: requests.native_witnesses.len(),
            constructions: requests.constructions.len(),
            layouts: requests.layouts.len(),
        }
    }

    fn has_pending(&self, requests: &DemandRequests) -> bool {
        self.functions < requests.functions.len()
            || self.native_witnesses < requests.native_witnesses.len()
            || self.constructions < requests.constructions.len()
            || self.layouts < requests.layouts.len()
    }
}

impl RequestQueue {
    pub fn new(compilation: &CheckedCompilation<'_>) -> Self {
        Self {
            modules: compilation
                .modules()
                .iter()
                .map(|module| {
                    (
                        module.source().module_identity().clone(),
                        ModuleRequests::default(),
                    )
                })
                .collect(),
        }
    }

    /// Deliver only newly appended requests; retain the inventory for deduplication.
    pub fn take_pending(
        &mut self,
        owner: &ModuleIdentity,
    ) -> Result<LoweringRequests, MirLoweringError> {
        let module = self.module_mut(owner)?;
        let requests = &module.requests;
        let cursor = &mut module.delivered;
        let delta = DemandRequests {
            functions: requests.functions[cursor.functions..].to_vec(),
            native_witnesses: requests.native_witnesses[cursor.native_witnesses..].to_vec(),
            constructions: requests.constructions[cursor.constructions..].to_vec(),
            layouts: requests.layouts[cursor.layouts..].to_vec(),
        };
        *cursor = RequestCursor::at(requests);
        let boxes = module.boxes[module.delivered_boxes..].to_vec();
        module.delivered_boxes = module.boxes.len();
        Ok(LoweringRequests {
            products: delta,
            boxes,
        })
    }

    pub fn has_pending(&self) -> bool {
        self.modules.values().any(|module| {
            module.delivered.has_pending(&module.requests)
                || module.delivered_boxes < module.boxes.len()
        })
    }

    fn module_mut(
        &mut self,
        owner: &ModuleIdentity,
    ) -> Result<&mut ModuleRequests, MirLoweringError> {
        self.modules
            .get_mut(owner)
            .ok_or(MirLoweringError::MissingBinding("requested output module"))
    }

    fn declaration_requests(
        &mut self,
        id: &DefinitionId,
    ) -> Result<&mut DemandRequests, MirLoweringError> {
        let owner = id.module();
        Ok(&mut self.module_mut(owner)?.requests)
    }

    pub fn function(
        &mut self,
        instance: ConcreteFunctionIdentity,
    ) -> Result<bool, MirLoweringError> {
        let requests = &mut self.module_mut(instance.module())?.requests;
        Ok(insert(&mut requests.functions, instance))
    }

    pub fn construction(
        &mut self,
        instance: InterfaceTableApplication,
    ) -> Result<bool, MirLoweringError> {
        let requests = &mut self.module_mut(instance.key.module())?.requests;
        Ok(insert(&mut requests.constructions, instance))
    }

    pub fn boxing(
        &mut self,
        instance: InterfaceTableApplication,
    ) -> Result<bool, MirLoweringError> {
        let module = self.module_mut(instance.key.module())?;
        if !module.seen_boxes.insert(instance.clone()) {
            return Ok(false);
        }
        module.boxes.push(instance);
        Ok(true)
    }

    pub fn layout(&mut self, ty: Ty) -> Result<bool, MirLoweringError> {
        let (TyKind::Struct(nominal) | TyKind::Enum(nominal)) = ty.kind() else {
            return Err(MirLoweringError::MissingBinding(
                "retained aggregate layout",
            ));
        };
        let requests = self.declaration_requests(&nominal.declaration)?;
        Ok(insert(&mut requests.layouts, ty))
    }

    pub fn apply(
        &mut self,
        batch: DemandRequests,
        cancel: &CancellationToken,
    ) -> Result<bool, MirLoweringError> {
        let mut changed = false;
        for instance in batch.functions {
            check_cancel(cancel)?;
            changed |= self.function(instance)?;
        }
        for witness in batch.native_witnesses {
            check_cancel(cancel)?;
            let module = self.module_mut(&witness.importer)?;
            if module.native_witnesses.insert(witness.clone()) {
                module.requests.native_witnesses.push(witness);
                changed = true;
            }
        }
        for instance in batch.constructions {
            check_cancel(cancel)?;
            changed |= self.construction(instance)?;
        }
        for ty in batch.layouts {
            check_cancel(cancel)?;
            changed |= self.layout(ty)?;
        }

        Ok(changed)
    }
}

#[cfg(test)]
mod tests;

fn insert<T: PartialEq>(values: &mut Vec<T>, value: T) -> bool {
    if values.contains(&value) {
        false
    } else {
        values.push(value);
        true
    }
}
