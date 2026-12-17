//! Recompile a retained loop against the ordinary callees of one adoption.
//! The defining lease supplies the caller, never an address or a capture.
//! The current publication owns the optional compilation and its code.
use super::{
    ActiveSlot, BodyIndex, CodeLease, CompiledCode, LinkError, PreparedFunc, StagedProgram, poll,
};
use crate::compact::jit::{
    JitPreparationConfig,
    tier::{Queue, Rebinding, Tiered},
};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::{
    abi::native_call::EXECUTION_CANCELLATION,
    ids::FunctionRef,
    jit::{
        CallTarget, ConstructorKind, JitBody, JitEntry, JitInstruction, LeafExport,
        ScalarTerminator,
    },
};
use std::sync::{Arc, Weak};

#[derive(Debug)]
pub(super) struct Template {
    wire: u32,
    source: Arc<JitBody>,
    slots: Vec<FunctionRef>,
}

#[derive(Debug, Default)]
pub(crate) struct Retained {
    sources: Vec<Weak<CodeLease>>,
    keys: Vec<(u64, u32)>,
    tier: Option<Tiered>,
}

impl Retained {
    pub(super) fn link(
        previous: Option<&StagedProgram>,
        compiled: &CompiledCode,
        jit: &JitPreparationConfig,
        mut projected: Vec<Option<JitBody>>,
        prepared: &[PreparedFunc],
        active: &[ActiveSlot],
        cancel: &CancellationToken,
    ) -> Result<(Vec<Template>, Self), LinkError> {
        let mut templates = Vec::new();
        let mut result = Self::default();
        let CompiledCode::Jit(code) = compiled else {
            return Ok((templates, result));
        };
        if EXECUTION_CANCELLATION {
            return Ok((templates, result));
        }
        for (wire, body) in projected.iter_mut().enumerate() {
            poll(cancel)?;
            if prepared[wire].closure_captures.is_some()
                && code.image.entry(wire).is_some()
                && let Some(root) = body
                && root.has_loop()
                && let Some(slots) = ordinary_slots(root, cancel)?
            {
                templates.push(Template {
                    wire: wire as u32,
                    source: Arc::new(body.take().expect("selected loop")),
                    slots,
                });
            }
        }
        let Some(base) = previous.map(|base| &base.image) else {
            return Ok((templates, result));
        };
        let mut roots = Vec::new();
        // Only independent, already unframed exports may enter this
        // batch. A pending frame needs an adopted parent for publication.
        for (wire, body) in projected.iter_mut().enumerate() {
            poll(cancel)?;
            if code.image.entry(wire).and_then(JitEntry::leaf).is_some()
                && let Some(leaf) = body
                && matches!(leaf.export_leaf, Some(LeafExport::Slot(_)))
                && independent(leaf)
            {
                leaf.export_leaf = None;
            } else {
                *body = None;
            }
        }
        let mut needed = vec![false; projected.len()];
        // Publication IDs increase along a lineage. Sibling drafts share no
        // keys and no executable ownership. Drop expired sources on relink.
        for source in base
            .retained
            .sources
            .iter()
            .filter_map(Weak::upgrade)
            .chain([Arc::clone(&base.code)])
        {
            poll(cancel)?;
            if source.templates.is_empty() {
                continue;
            }
            result.sources.push(Arc::downgrade(&source));
            for template in &source.templates {
                poll(cancel)?;
                let targets = template
                    .slots
                    .iter()
                    .map(|slot| {
                        let target = active[slot.index()].body.index() as usize;
                        projected[target].as_ref()?;
                        (source.function(*slot)?.transport() == prepared[target].transport())
                            .then_some(target)
                    })
                    .collect::<Option<Vec<_>>>();
                if let Some(targets) = targets {
                    for &target in &targets {
                        needed[target] = true;
                    }
                    result.keys.push((source.image_id(), template.wire));
                    roots.push(Rebinding::new(&template.source, targets));
                }
            }
        }
        if !roots.is_empty() {
            let worker = base
                .retained
                .tier
                .as_ref()
                .map(Tiered::worker)
                .or_else(|| Queue::start(Arc::clone(jit.backend.as_ref()?)).ok());
            if let Some(queue) = worker {
                for (body, keep) in projected.iter_mut().zip(needed) {
                    if !keep {
                        *body = None;
                    }
                }
                result.tier = Some(Tiered::with_retained(queue, projected, roots));
            }
        }
        Ok((templates, result))
    }

    pub(crate) fn epoch(&self) -> u64 {
        self.tier.as_ref().map_or(0, Tiered::epoch)
    }

    pub(crate) fn entry(
        &self,
        lease: &CodeLease,
        body: BodyIndex,
        epoch: u64,
    ) -> Option<&JitEntry> {
        let tier = self.tier.as_ref()?;
        let index = self
            .keys
            .binary_search(&(lease.image_id(), body.index()))
            .ok()?;
        let root = tier.shared() + index;
        tier.sample(root);
        tier.image(root, epoch)?.entry(root)
    }
}

fn independent(body: &JitBody) -> bool {
    !body
        .blocks
        .iter()
        .flat_map(|b| &b.instructions)
        .any(|op| matches!(op, JitInstruction::Direct(_) | JitInstruction::Dispatch(_)))
}

// A body with a product-local substitution needs canonical projection
// before rebinding. Memory proofs are derived only after slot selection.
fn ordinary_slots(
    body: &mut JitBody,
    cancel: &CancellationToken,
) -> Result<Option<Vec<FunctionRef>>, LinkError> {
    let mut calls = Vec::new();
    for block in &mut body.blocks {
        if matches!(block.terminator, ScalarTerminator::NativeFailure { .. }) {
            return Ok(None);
        }
        for op in &mut block.instructions {
            poll(cancel)?;
            match op {
                JitInstruction::Direct(site) => {
                    let Some(slot) = site.slot else {
                        return Ok(None);
                    };
                    calls.push(slot);
                }
                JitInstruction::Call(site) => {
                    if let CallTarget::Interface { implementation, .. } = &mut site.target {
                        *implementation = None;
                    }
                }
                JitInstruction::Construct(site)
                    if matches!(site.kind, ConstructorKind::Closure(_)) =>
                {
                    return Ok(None);
                }
                // Even an empty arm list can carry a signature ID
                // meaningful only in the defining image.
                JitInstruction::Dispatch(_)
                | JitInstruction::Primitive { .. }
                | JitInstruction::Allocate(_) => return Ok(None),
                _ => {}
            }
        }
    }
    body.export_leaf = None;
    Ok((!calls.is_empty()).then_some(calls))
}
