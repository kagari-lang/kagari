//! Candidate-scoped historical demands and routing into the ordinary module planner.

use crate::source::lower::MirLoweringError;
use kagari_common::{
    cancellation::CancellationToken,
    identity::{
        DefinitionKind, ModuleIdentity,
        map::DefinitionContext,
        mapping::{DefinitionMapper, DefinitionMappingError, check_cancel},
        metadata::DefinitionMetadata,
        scoped::{DefinitionReferences, RemapDefinitions},
        table::{DefinitionId, DefinitionTable, DefinitionTableError, DefinitionTableId},
    },
};
use kagari_contract::{
    types::{
        ConcreteFunctionIdentity, PublicItem,
        named::{NamedDeclaration, correspondence::DeclarationCorrespondence},
        proofs::{ProofCatalog, implementation::Implementation},
    },
    updates::{BodyApplication, DemandEnvelope, DemandRequests, InterfaceRequest},
};
use kagari_hir::{
    aggregates::{AggregateCatalog, implementations::ImplementationSearchLimits},
    compile_input::program::CheckedCompilation,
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

/// Borrow only candidate proof facts, retaining the shared identity scope that also
/// names historical caller binders. Historical declarations are not proof authority.
pub(super) fn proof_catalog<'a>(
    modules: &'a [VerifiedMirModule],
    definitions: &DefinitionTable,
    cancel: &CancellationToken,
) -> Result<ProofCatalog<'a>, TypeTransformError> {
    let mut implementations = Vec::new();
    let mut contracts = Vec::new();
    for module in modules {
        cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
        for item in &module.abi.public_items {
            cancel.check().map_err(|_| TypeTransformError::Cancelled)?;
            match item {
                PublicItem::InterfaceTable(table) => {
                    implementations.push(Implementation::Interface(table.as_ref()));
                }
                PublicItem::Trait(contract) => {
                    let owner = definitions
                        .lookup_root(&module.identity)
                        .and_then(|root| {
                            definitions.lookup_child(root, DefinitionKind::Trait, &contract.name, 0)
                        })
                        .ok_or(TypeTransformError::InvalidContract)?;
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
                .map(|contract| (contract.declaration, &contract.abi)),
        );
    }
    ProofCatalog::new(
        implementations,
        modules.iter().flat_map(|module| &module.enumerations),
        contracts,
        modules
            .iter()
            .flat_map(|module| &module.abi.native_declarations),
        definitions,
        cancel,
    )
}

/// Runtime supplies the metadata and its semantic implementation headers together.
/// Only identities are imported here; an interned path never grants a callable target.
pub(super) fn import_retained(
    retained: &DefinitionMetadata<DemandEnvelope>,
    headers: &[NamedDeclaration],
    candidate: &[NamedDeclaration],
    context: &DefinitionContext,
    cancel: &CancellationToken,
) -> Result<DemandEnvelope, DefinitionMappingError> {
    let mut correspondence = DeclarationCorrespondence::new()?;
    let current = correspondence.import(
        &candidate.to_vec(),
        candidate.iter().cloned(),
        &context.snapshot(),
        cancel,
    )?;
    let old = correspondence.import(
        retained.records(),
        headers.iter().cloned(),
        retained.definitions(),
        cancel,
    )?;
    let mut targets = HashMap::new();
    for (source, mapped) in candidate.iter().zip(current.records()) {
        check_cancel(cancel)?;
        let entry = targets
            .entry(mapped.declaration)
            .or_insert(Some(source.declaration));
        if *entry != Some(source.declaration) {
            // Equivalent inherent blocks can split or merge. Their unambiguous
            // named children are mapped first; never pick an occurrence arbitrarily.
            *entry = None;
        }
    }
    let definitions = old.definitions();
    let mut mapped = HashMap::new();
    old.records().visit_definition_ids(
        &mut |id| {
            check_cancel(cancel)?;
            if mapped.contains_key(id) {
                return Ok(());
            }
            let view = definitions.resolve(*id)?;
            let target = if view
                .segments()
                .next()
                .is_some_and(|part| part.kind == DefinitionKind::Impl)
            {
                let mut ancestor = *id;
                let mut suffix = Vec::new();
                let parent = loop {
                    if let Some(Some(target)) = targets.get(&ancestor) {
                        break *target;
                    }
                    let view = definitions.resolve(ancestor)?;
                    let segment = view.last().ok_or(DefinitionMappingError::InvalidContract)?;
                    if segment.kind == DefinitionKind::Impl {
                        return Err(DefinitionMappingError::InvalidContract);
                    }
                    suffix.push(segment);
                    ancestor = definitions
                        .parent(ancestor)?
                        .ok_or(DefinitionMappingError::InvalidContract)?;
                };
                let mut target = parent;
                for segment in suffix.into_iter().rev() {
                    target = context.intern_child(
                        target,
                        segment.kind,
                        segment.name,
                        segment.occurrence,
                    )?;
                }
                target
            } else {
                context.intern(&view.to_name())?
            };
            mapped.insert(*id, target);
            Ok(())
        },
        cancel,
    )?;
    old.records().remap_definitions(&mut DefinitionMapper::new(
        &mut |id| {
            mapped
                .get(id)
                .copied()
                .ok_or(DefinitionMappingError::InvalidContract)
        },
        &context.snapshot(),
        cancel,
    ))
}

pub(super) struct RequestQueue {
    scope: DefinitionTableId,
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
        let root = compilation
            .module(compilation.root())
            .expect("checked root module");
        Self {
            scope: root.environment().definitions().id(),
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
        id: DefinitionId,
        definitions: &DefinitionTable,
    ) -> Result<&mut DemandRequests, MirLoweringError> {
        self.check_scope(definitions)?;
        let owner = definitions
            .resolve(id)
            .map_err(DefinitionMappingError::from)?
            .module();
        Ok(&mut self.module_mut(owner)?.requests)
    }

    fn check_scope(&self, definitions: &DefinitionTable) -> Result<(), MirLoweringError> {
        if self.scope != definitions.id() {
            return Err(DefinitionMappingError::from(DefinitionTableError::ForeignTable).into());
        }
        Ok(())
    }

    pub fn function(
        &mut self,
        instance: ConcreteFunctionIdentity,
        definitions: &DefinitionTable,
    ) -> Result<bool, MirLoweringError> {
        let requests = self.declaration_requests(instance.declaration, definitions)?;
        Ok(insert(&mut requests.functions, instance))
    }

    pub fn construction(
        &mut self,
        instance: ConcreteFunctionIdentity,
        definitions: &DefinitionTable,
    ) -> Result<bool, MirLoweringError> {
        let requests = self.declaration_requests(instance.declaration, definitions)?;
        Ok(insert(&mut requests.constructions, instance))
    }

    pub fn shared(
        &mut self,
        application: BodyApplication,
        definitions: &DefinitionTable,
    ) -> Result<bool, MirLoweringError> {
        let requests = self.declaration_requests(application.body.declaration, definitions)?;
        Ok(insert(&mut requests.shared, application))
    }

    pub fn layout(
        &mut self,
        ty: Ty,
        definitions: &DefinitionTable,
    ) -> Result<bool, MirLoweringError> {
        let (Ty::Struct(nominal) | Ty::Enum(nominal)) = &ty else {
            return Err(MirLoweringError::MissingBinding(
                "retained aggregate layout",
            ));
        };
        let requests = self.declaration_requests(nominal.declaration, definitions)?;
        Ok(insert(&mut requests.layouts, ty))
    }

    pub fn apply(
        &mut self,
        batch: DemandRequests,
        catalog: &AggregateCatalog,
        definitions: &DefinitionTable,
        root: &ModuleIdentity,
        cancel: &CancellationToken,
    ) -> Result<bool, MirLoweringError> {
        self.check_scope(definitions)?;
        let mut changed = false;
        for instance in batch.functions {
            check_cancel(cancel)?;
            changed |= self.function(instance, definitions)?;
        }
        for instance in batch.constructions {
            check_cancel(cancel)?;
            changed |= self.construction(instance, definitions)?;
        }
        for application in batch.shared {
            check_cancel(cancel)?;
            changed |= self.shared(application, definitions)?;
        }
        for ty in batch.layouts {
            check_cancel(cancel)?;
            changed |= self.layout(ty, definitions)?;
        }
        for request in batch.interfaces {
            check_cancel(cancel)?;
            changed |= self.interface(request, catalog, definitions, root, cancel)?;
        }
        Ok(changed)
    }

    fn interface(
        &mut self,
        request: InterfaceRequest,
        catalog: &AggregateCatalog,
        definitions: &DefinitionTable,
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
                if let Some(implementation) =
                    catalog.implementation_signature(&instance.declaration)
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
            left.canonical_cmp(right, definitions, cancel)
                .unwrap_or_else(|error| {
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
                definitions,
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
                self.declaration_requests(declaration, definitions)?
            } else if catalog.intrinsic_implementation(
                definitions,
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
