use std::collections::HashMap;

use kagari_base::{cancellation::CancellationToken, identity::definition::DefinitionId};
use kagari_bytecode::compact::program::CompactProgram;
use kagari_exec::{
    exec_types::named::{
        NamedContract, NamedDeclaration, correspondence::DeclarationCorrespondence,
    },
    ids::FunctionRef,
    statics::StaticDescriptor,
    updates::{
        UpdateEvidence,
        correspondence::import_verified_evidence,
        initializers::compare_initializers,
        limits::{Budget, UpdateError},
    },
};

use super::{LinkError, poll};

/// Only validated supplier descriptors own slots. Imports of the same
/// declaration resolve to this same slot; numbering is append-only in a lineage.
#[derive(Debug)]
pub(super) struct StaticTable {
    slots: HashMap<DefinitionId, u32>,
    pub(super) bindings: Box<[StaticDescriptor<FunctionRef>]>,
    evidence: Option<Box<StaticEvidence>>,
}

impl StaticTable {
    pub(super) fn link(
        program: &CompactProgram,
        previous: Option<&Self>,
        wire_functions: &[FunctionRef],
        cancel: &CancellationToken,
    ) -> Result<Self, LinkError> {
        let mut slots = HashMap::new();
        let mut bindings = Vec::new();
        if let Some(base) = previous {
            bindings.resize_with(base.bindings.len(), || None);
        }
        for module in &program.modules {
            for binding in &module.statics {
                poll(cancel)?;
                let contract = &binding.contract;
                if contract.supplier != module.identity {
                    continue;
                }
                let declaration = &contract.declaration;
                let binding = StaticDescriptor {
                    contract: contract.clone(),
                    initializer: wire_functions[binding.initializer.index()],
                };
                let slot = if let Some((base, slot)) =
                    previous.and_then(|base| base.slots.get(declaration).map(|&slot| (base, slot)))
                {
                    if base.bindings[slot as usize].contract != *contract {
                        return Err(LinkError::IncompatibleStatic(declaration.clone()));
                    }
                    bindings[slot as usize] = Some(binding);
                    slot
                } else {
                    // Frame return destinations reserve the top two bits as tags.
                    let slot = u32::try_from(bindings.len())
                        .ok()
                        .filter(|slot| *slot < 1 << 30)
                        .ok_or(LinkError::StaticSlotLimit)?;
                    bindings.push(Some(binding));
                    slot
                };
                slots.insert(declaration.clone(), slot);
            }
        }
        let mut installed = Vec::with_capacity(bindings.len());
        for (index, binding) in bindings.into_iter().enumerate() {
            poll(cancel)?;
            installed.push(binding.ok_or_else(|| {
                LinkError::IncompatibleStatic(
                    previous.expect("base static slot").bindings[index]
                        .contract
                        .declaration
                        .clone(),
                )
            })?);
        }
        let evidence = if installed.is_empty() {
            None
        } else {
            Some(Box::new(
                StaticEvidence::new(
                    program,
                    previous.and_then(|base| base.evidence.as_deref()),
                    cancel,
                )
                .map_err(static_evidence_error)?,
            ))
        };
        Ok(Self {
            slots,
            bindings: installed.into_boxed_slice(),
            evidence,
        })
    }

    pub(super) fn slot(&self, declaration: &DefinitionId) -> u32 {
        self.slots[declaration]
    }
}

#[derive(Debug)]
struct StaticEvidence {
    recipes: UpdateEvidence,
    headers: Vec<NamedDeclaration>,
}

impl StaticEvidence {
    fn new(
        program: &CompactProgram,
        previous: Option<&Self>,
        cancel: &CancellationToken,
    ) -> Result<Self, UpdateError> {
        let mut budget = Budget::new(Default::default(), cancel)?;
        let mut headers = Vec::new();
        for header in program
            .modules
            .iter()
            .flat_map(|module| &module.contract.named_declarations)
        {
            budget.visit()?;
            if matches!(header.contract, NamedContract::Implementation(_)) {
                headers.push(header.clone());
            }
        }
        let mut correspondence = DeclarationCorrespondence::new();
        let old = previous
            .map(|base| {
                import_verified_evidence(
                    &mut correspondence,
                    &base.recipes,
                    &base.headers,
                    &mut budget,
                )
            })
            .transpose()?;
        let next = import_verified_evidence(
            &mut correspondence,
            &program.update_evidence,
            &headers,
            &mut budget,
        )?;
        if let Some(old) = old {
            compare_initializers(&old, &next, &mut budget)?;
        }
        // Keep the original verified identity scope for correspondence with an
        // arbitrary successor, not the pair-specific normalized projection.
        let mut recipes = program.update_evidence.clone();
        recipes.source_manifest = None;
        Ok(Self { recipes, headers })
    }
}

fn static_evidence_error(error: UpdateError) -> LinkError {
    match error {
        UpdateError::Cancelled => LinkError::Cancelled,
        error => LinkError::InitializerEvidence(error),
    }
}
