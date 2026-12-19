//! Stable storage and per-cell publication compatibility. Index assignment is
//! independent of the ordering of descriptors in a new package.
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    evidence::{
        Cell,
        code::{self, Body, Comparison},
    },
    program::{
        CompactProgram,
        contract::{BodyRole, Key, Static},
    },
    verify::VerifiedCompactProgram,
};
use kagari_exec::{
    exec_types::ConcreteFunctionIdentity, statics::StaticDescriptor, updates::UpdateError,
};
use std::collections::{HashMap, HashSet};

use super::{BodyIndex, LinkError, StagedProgram, StaticBinding, poll};

#[derive(Debug)]
pub(super) struct StaticSlots(HashMap<Cell, u16>);

impl StaticSlots {
    pub(super) fn link(
        program: &CompactProgram,
        previous: Option<&StagedProgram>,
        cancel: &CancellationToken,
    ) -> Result<(Self, Box<[StaticBinding]>), LinkError> {
        let mut slots = HashMap::new();
        let mut bindings = Vec::new();
        if let Some(base) = previous {
            bindings.resize_with(base.image.static_bindings().len(), || None);
        }
        for module in &program.modules {
            for descriptor in &module.statics {
                poll(cancel)?;
                let contract = &descriptor.contract;
                if contract.supplier != module.identity {
                    continue;
                }
                let key = Cell::from(descriptor);
                let binding = StaticDescriptor {
                    contract: contract.clone(),
                    initializer: BodyIndex::from_wire(descriptor.initializer),
                };
                let slot = if let Some((old, slot)) = previous.and_then(|base| {
                    base.reload
                        .static_slots
                        .0
                        .get(&key)
                        .map(|slot| (base, *slot))
                }) {
                    if &old.image.static_bindings()[slot as usize].contract != contract {
                        return Err(LinkError::IncompatibleStatic(contract.declaration.clone()));
                    }
                    bindings[slot as usize] = Some(binding);
                    slot
                } else {
                    append(&mut bindings, binding)?
                };
                slots.insert(key, slot);
            }
        }
        let installed = bindings
            .into_iter()
            .enumerate()
            .map(|(slot, binding)| {
                poll(cancel)?;
                binding.ok_or_else(|| {
                    LinkError::IncompatibleStatic(
                        previous.expect("inherited slot").image.static_bindings()[slot]
                            .contract
                            .declaration
                            .clone(),
                    )
                })
            })
            .collect::<Result<_, _>>()?;
        Ok((Self(slots), installed))
    }

    #[cfg(test)]
    pub(super) fn patch(
        program: &CompactProgram,
        base: &StagedProgram,
        cancel: &CancellationToken,
    ) -> Result<(Self, Vec<StaticBinding>), LinkError> {
        let inherited = &base.reload.static_slots.0;
        let mut slots = HashMap::new();
        let mut additions = Vec::new();
        for module in &program.modules {
            for cell in &module.statics {
                poll(cancel)?;
                let key = Cell::from(cell);
                let slot = if let Some(&slot) = inherited.get(&key) {
                    slot
                } else if cell.contract.supplier == module.identity {
                    let offset = base
                        .image
                        .static_bindings()
                        .len()
                        .checked_add(additions.len())
                        .ok_or(LinkError::StaticSlotLimit)?;
                    let slot = next_slot(offset)?;
                    additions
                        .try_reserve(1)
                        .map_err(|_| LinkError::Allocation("static additions"))?;
                    additions.push(StaticDescriptor {
                        contract: cell.contract.clone(),
                        initializer: BodyIndex::from_wire(cell.initializer),
                    });
                    slot
                } else {
                    // A forward alias uses the same key as its new supplier.
                    continue;
                };
                slots
                    .try_reserve(1)
                    .map_err(|_| LinkError::Allocation("static operands"))?;
                slots.insert(key, slot);
            }
        }
        Ok((Self(slots), additions))
    }

    pub(super) fn slot(&self, cell: &Static) -> u16 {
        self.0[&Cell::from(cell)]
    }
}

fn append(
    bindings: &mut Vec<Option<StaticBinding>>,
    binding: StaticBinding,
) -> Result<u16, LinkError> {
    let slot = next_slot(bindings.len())?;
    bindings.push(Some(binding));
    Ok(slot)
}

fn next_slot(count: usize) -> Result<u16, LinkError> {
    u16::try_from(count).map_err(|_| LinkError::StaticSlotLimit)
}

#[derive(Debug, PartialEq, Eq)]
struct Commitment {
    initializer: ConcreteFunctionIdentity,
    direct: Vec<u8>,
    bindings: Vec<Key>,
}

#[derive(Debug)]
struct PublishedCell {
    recipe: Commitment,
    // None is module scope. Image-local children are checked by M4 on
    // their own image and can be replaced with the enclosing body.
    permitted: Option<HashSet<ConcreteFunctionIdentity>>,
}

#[derive(Debug, Default)]
pub(super) struct StaticReloadEvidence {
    reloadable: bool,
    recipes: HashMap<Cell, PublishedCell>,
    code: HashMap<ConcreteFunctionIdentity, Body>,
}

impl StaticReloadEvidence {
    pub(super) fn capture(
        product: &VerifiedCompactProgram,
        cancel: &CancellationToken,
    ) -> Result<Self, LinkError> {
        let program = product.program();
        let Some(section) = &program.reload else {
            return Ok(Self::default());
        };
        let mut roots = Vec::new();
        let mut recipes = HashMap::new();
        for item in &section.recipes {
            cancel
                .check()
                .map_err(|cause| static_evidence_error(cause.into()))?;
            let slot = &program.modules[item.cell.owner.index()].statics[item.cell.index as usize];
            let initializer = program.functions[slot.initializer.index()].identity.clone();
            let permitted = if let Some(grants) = &slot.permitted {
                let mut published = HashSet::new();
                for id in grants {
                    cancel
                        .check()
                        .map_err(|cause| static_evidence_error(cause.into()))?;
                    let body = &program.functions[id.index()];
                    if matches!(body.role, BodyRole::Ordinary | BodyRole::Initializer) {
                        published.insert(body.identity.clone());
                    }
                }
                Some(published)
            } else {
                None
            };
            roots.push(slot.initializer);
            recipes.insert(
                Cell::from(slot),
                PublishedCell {
                    recipe: Commitment {
                        initializer,
                        direct: item.direct.clone(),
                        bindings: item.bindings.clone(),
                    },
                    permitted,
                },
            );
        }
        let code = code::lexical(product, roots, cancel).map_err(static_evidence_error)?;
        Ok(Self {
            reloadable: true,
            recipes,
            code,
        })
    }

    pub(super) fn check_reload(
        &self,
        previous: &Self,
        cancel: &CancellationToken,
    ) -> Result<(), LinkError> {
        if !self.reloadable || !previous.reloadable {
            return Err(LinkError::MissingReloadContract);
        }
        for (key, prior) in &previous.recipes {
            poll(cancel)?;
            let Some(current) = self.recipes.get(key) else {
                return Err(LinkError::IncompatibleStatic(key.declaration.clone()));
            };
            if current.permitted != prior.permitted {
                return Err(LinkError::IncompatibleStatic(key.declaration.clone()));
            }
            if current.recipe != prior.recipe {
                return Err(static_evidence_error(UpdateError::InitializerChange {
                    declaration: key.declaration.clone(),
                }));
            }
        }
        let mut comparison = Comparison::default();
        for (key, body) in &previous.code {
            poll(cancel)?;
            let same = match self.code.get(key) {
                Some(current) => comparison
                    .body(body, current, cancel)
                    .map_err(static_evidence_error)?,
                None => false,
            };
            if !same {
                let declaration = previous
                    .recipes
                    .iter()
                    .find(|(_, x)| x.recipe.initializer == *key)
                    .map_or_else(
                        || key.declaration.clone(),
                        |(cell, _)| cell.declaration.clone(),
                    );
                return Err(static_evidence_error(UpdateError::InitializerChange {
                    declaration,
                }));
            }
        }
        Ok(())
    }
}

fn static_evidence_error(error: UpdateError) -> LinkError {
    match error {
        UpdateError::Cancelled => LinkError::Cancelled,
        error => LinkError::InitializerEvidence(error),
    }
}

#[cfg(test)]
mod tests {
    use super::{LinkError, next_slot};

    #[test]
    fn last_addressable_static_slot_is_u16_max() {
        let last = usize::from(u16::MAX);
        assert_eq!(next_slot(last), Ok(u16::MAX));
        assert_eq!(next_slot(last + 1), Err(LinkError::StaticSlotLimit));
    }
}
