//! Candidate-scoped historical demands and routing into the ordinary module planner.

use crate::source::{admission::CheckedCompilation, lower::MirLoweringError};
use kagari_common::{
    cancellation::CancellationToken,
    identity::{
        DefinitionKind, ModuleIdentity,
        definition::DefinitionId,
        references::{DefinitionReferenceError, check_cancel},
    },
};
use kagari_contract::{
    types::{
        ConcreteFunctionIdentity, InterfaceTableApplication, PublicItem,
        named::{
            NamedDeclaration,
            correspondence::{
                DeclarationCorrespondence,
                normalization::{DefinitionNormalization, NormalizeDefinitions},
            },
        },
        proofs::{ProofCatalog, implementation::Implementation},
    },
    updates::{BodyApplication, DemandEnvelope, DemandRequests, InterfaceRequest},
};
use kagari_hir::{
    aggregates::{AggregateCatalog, implementations::ImplementationSearchLimits},
    types::{
        TypeSubstitution,
        semantic::{lower_type, raise_nominal_type, raise_type},
    },
};
use kagari_mir::verify::VerifiedMirModule;
use kagari_types::ty::{Ty, substitution::TypeTransformError};
use std::{
    cmp::Ordering,
    collections::{HashMap, HashSet},
};

/// Borrow candidate proof facts only; historical declarations are not proof authority.
pub(super) fn proof_catalog<'a>(
    modules: &'a [VerifiedMirModule],
    cancel: &CancellationToken,
) -> Result<ProofCatalog<'a>, TypeTransformError> {
    let mut implementations = Vec::new();
    let mut contracts = Vec::new();
    for module in modules {
        cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
        let root = DefinitionId::root(module.identity.clone())
            .map_err(|_| TypeTransformError::InvalidContract)?;
        for item in &module.abi.public_items {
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
            module
                .abi
                .trait_contracts
                .iter()
                .map(|contract| (contract.declaration.clone(), &contract.abi)),
        );
    }
    ProofCatalog::new(
        implementations,
        modules.iter().flat_map(|module| &module.enumerations),
        contracts,
        modules
            .iter()
            .flat_map(|module| &module.abi.native_declarations),
        cancel,
    )
}

/// Project historical implementation-owned demands onto the current authored headers.
/// Ordinary declaration names are already portable; correspondence is not admission.
pub(super) fn import_retained(
    retained: &DemandEnvelope,
    headers: &[NamedDeclaration],
    candidate: &[NamedDeclaration],
    cancel: &CancellationToken,
) -> Result<DemandEnvelope, DefinitionReferenceError> {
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
    delivered: RequestCursor,
}

#[derive(Default)]
struct RequestCursor {
    functions: usize,
    constructions: usize,
    shared: usize,
    layouts: usize,
    interfaces: usize,
}

impl RequestCursor {
    fn at(requests: &DemandRequests) -> Self {
        Self {
            functions: requests.functions.len(),
            constructions: requests.constructions.len(),
            shared: requests.shared.len(),
            layouts: requests.layouts.len(),
            interfaces: requests.interfaces.len(),
        }
    }

    fn has_pending(&self, requests: &DemandRequests) -> bool {
        self.functions < requests.functions.len()
            || self.constructions < requests.constructions.len()
            || self.shared < requests.shared.len()
            || self.layouts < requests.layouts.len()
            || self.interfaces < requests.interfaces.len()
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

    #[cfg(test)]
    pub fn module(&self, owner: &ModuleIdentity) -> Option<&DemandRequests> {
        self.modules.get(owner).map(|module| &module.requests)
    }

    /// Deliver only newly appended requests; retain the complete receiver inventory.
    pub fn take_pending(
        &mut self,
        owner: &ModuleIdentity,
    ) -> Result<DemandRequests, MirLoweringError> {
        let module = self.module_mut(owner)?;
        let requests = &module.requests;
        let cursor = &mut module.delivered;
        let delta = DemandRequests {
            functions: requests.functions[cursor.functions..].to_vec(),
            constructions: requests.constructions[cursor.constructions..].to_vec(),
            shared: requests.shared[cursor.shared..].to_vec(),
            layouts: requests.layouts[cursor.layouts..].to_vec(),
            interfaces: requests.interfaces[cursor.interfaces..].to_vec(),
        };
        *cursor = RequestCursor::at(requests);
        Ok(delta)
    }

    pub fn has_pending(&self) -> bool {
        self.modules
            .values()
            .any(|module| module.delivered.has_pending(&module.requests))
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

    pub fn shared(&mut self, application: BodyApplication) -> Result<bool, MirLoweringError> {
        let requests = &mut self.module_mut(application.body.module())?.requests;
        Ok(insert(&mut requests.shared, application))
    }

    pub fn layout(&mut self, ty: Ty) -> Result<bool, MirLoweringError> {
        let (Ty::Struct(nominal) | Ty::Enum(nominal)) = &ty else {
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
        catalog: &AggregateCatalog,
        root: &ModuleIdentity,
        cancel: &CancellationToken,
    ) -> Result<bool, MirLoweringError> {
        let mut changed = false;
        for instance in batch.functions {
            check_cancel(cancel)?;
            changed |= self.function(instance)?;
        }
        for instance in batch.constructions {
            check_cancel(cancel)?;
            changed |= self.construction(instance)?;
        }
        for application in batch.shared {
            check_cancel(cancel)?;
            changed |= self.shared(application)?;
        }
        for ty in batch.layouts {
            check_cancel(cancel)?;
            changed |= self.layout(ty)?;
        }
        for request in batch.interfaces {
            check_cancel(cancel)?;
            changed |= self.interface(request, catalog, root, cancel)?;
        }
        Ok(changed)
    }

    fn interface(
        &mut self,
        request: InterfaceRequest,
        catalog: &AggregateCatalog,
        root: &ModuleIdentity,
        cancel: &CancellationToken,
    ) -> Result<bool, MirLoweringError> {
        let mut receivers = HashSet::new();
        if let Some(receiver) = &request.receiver {
            receivers.insert(receiver.clone());
        } else {
            // Dynamic requests cover every currently admitted concrete receiver,
            // not an arbitrary specialization of an unused generic implementation.
            for implementation in catalog.implementations() {
                check_cancel(cancel)?;
                if implementation.generic_params.is_empty() {
                    receivers.insert(lower_type(&implementation.for_type));
                }
            }
            for instance in self
                .modules
                .values()
                .flat_map(|module| &module.requests.constructions)
            {
                check_cancel(cancel)?;
                if let Some(implementation) = instance
                    .key
                    .authored()
                    .and_then(|id| catalog.implementation_signature(id))
                {
                    let bindings: TypeSubstitution = implementation
                        .generic_params
                        .iter()
                        .cloned()
                        .zip(instance.arguments.iter().map(raise_type))
                        .collect();
                    receivers.insert(lower_type(&implementation.for_type.instantiate(&bindings)));
                }
            }
        }
        let interface = raise_nominal_type(&request.interface);
        let mut changed = false;
        let mut found = false;
        let mut receivers = receivers.into_iter().collect::<Vec<_>>();
        // Deterministic module queues preserve function placement across hash seeds.
        let mut order_error = None;
        receivers.sort_by(|left, right| {
            left.canonical_cmp(right, cancel).unwrap_or_else(|error| {
                order_error = Some(error);
                Ordering::Equal
            })
        });
        if let Some(error) = order_error {
            return Err(match error {
                TypeTransformError::Cancelled => MirLoweringError::Cancelled,
                _ => MirLoweringError::MissingBinding("retained receiver ordering"),
            });
        }
        for receiver in receivers {
            check_cancel(cancel)?;
            let source_receiver = raise_type(&receiver);
            let selected = catalog.concrete_interface_implementation(
                &interface,
                &source_receiver,
                &Default::default(),
                ImplementationSearchLimits {
                    max_checks: 100_000,
                    max_depth: 64,
                },
                cancel,
            )?;
            let requests = if let Some((declaration, _)) = selected {
                self.declaration_requests(&declaration)?
            } else if catalog.intrinsic_implementation(
                &interface,
                &source_receiver,
                &Default::default(),
            ) {
                &mut self.module_mut(root)?.requests
            } else {
                continue;
            };
            found = true;
            let concrete = InterfaceRequest {
                receiver: Some(receiver),
                ..request.clone()
            };
            changed |= insert(&mut requests.interfaces, concrete);
        }
        if !found {
            return Err(MirLoweringError::MissingBinding(
                "retained interface implementation",
            ));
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
