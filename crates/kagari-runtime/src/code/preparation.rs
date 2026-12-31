//! Build execution records once for the supplied functions. Complete
//! installations and resolved deltas share the same body projection.

use std::{
    collections::HashSet,
    mem,
    sync::{Arc, atomic::Ordering},
};

use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{native::jit::ProjectionFacts, verify::VerifiedCompactParts};
use kagari_exec::{ids::FunctionRef, jit::JitBody};

use super::{
    AdmittedNatives, BodyFacts, BodyIndex, BodyLink, Boundary, ImageSymbols, InterfaceLink,
    LinkError, LinkModule, NEXT_IMAGE_ID, PreparedFunc, StaticSlots, WireSlots, poll, symbols,
};

pub(super) struct Batch<'a> {
    pub(super) slots: &'a WireSlots,
    pub(super) named: &'a mut HashSet<FunctionRef>,
    pub(super) statics: &'a StaticSlots,
    pub(super) interfaces: &'a mut InterfaceLink,
    pub(super) modules: Vec<LinkModule>,
    pub(super) natives: &'a mut AdmittedNatives,
    pub(super) projection: ProjectionFacts,
}

pub(super) struct Prepared {
    pub(super) image_id: u64,
    pub(super) bodies: Vec<PreparedFunc>,
    pub(super) edges: Vec<Vec<BodyIndex>>,
    pub(super) projected: Vec<Option<JitBody>>,
}

impl Batch<'_> {
    pub(super) fn prepare(
        mut self,
        parts: &mut VerifiedCompactParts,
        epoch: u64,
        cancel: &CancellationToken,
    ) -> Result<Prepared, LinkError> {
        let documents = symbols::documents(
            parts
                .program
                .source_manifest
                .take()
                .map_or_else(Vec::new, |manifest| manifest.documents),
            cancel,
        )?;
        let image_id = NEXT_IMAGE_ID
            .try_update(Ordering::Relaxed, Ordering::Relaxed, |id| id.checked_add(1))
            .map_err(|_| LinkError::IdentityExhausted)?;
        let symbols = Arc::new(ImageSymbols {
            image_id,
            epoch,
            documents,
            lazy_diagnostics: parts.lazy_diagnostics.take(),
        });

        let ProjectionFacts {
            projected,
            mut local_roots,
        } = self.projection;
        let VerifiedCompactParts {
            program,
            iterations,
            groups,
            decoded,
            starts,
            owners,
            closures,
            storage_layouts,
            self_tail_calls,
            frames,
            park_liveness,
            ..
        } = parts;
        let functions = mem::take(&mut program.functions);
        let count = functions.len();
        let mut edges = Vec::new();
        edges
            .try_reserve_exact(count)
            .map_err(|_| LinkError::Allocation("lexical edges"))?;
        edges.resize_with(count, Vec::new);
        let mut bodies = Vec::new();
        bodies
            .try_reserve_exact(count)
            .map_err(|_| LinkError::Allocation("prepared bodies"))?;
        for (i, (((body, owner), parks), positions)) in functions
            .into_iter()
            .zip(owners)
            .zip(mem::take(park_liveness))
            .zip(mem::take(starts))
            .enumerate()
        {
            poll(cancel)?;
            let owner = owner.index();
            bodies.push(PreparedFunc::link(
                body,
                BodyFacts {
                    starts: positions,
                    wire: FunctionRef::new(i),
                    iteration: iterations.get(&FunctionRef::new(i)),
                    groups: groups.get(&FunctionRef::new(i)),
                    values: frames.remove(&FunctionRef::new(i)),
                    decoded: &decoded[i],
                    closure: closures[i].as_ref(),
                    parks,
                    roots: local_roots[i].take(),
                    native_roots: projected
                        .get(i)
                        .and_then(Option::as_ref)
                        .and_then(|body| body.ssa.local_roots.as_ref())
                        .map(|facts| facts.map.clone()),
                    tail_calls: &self_tail_calls[i],
                },
                BodyLink {
                    overflow: program.overflow,
                    symbols: &symbols,
                    slots: self.slots,
                    children: &mut edges[i],
                    named: self.named,
                    statics: self.statics,
                    module: &program.modules[owner],
                    linked: &mut self.modules[owner],
                    storage_layouts,
                    owner,
                    interfaces: self.interfaces,
                    natives: self.natives,
                },
                cancel,
            )?);
        }

        for wire in groups.keys() {
            poll(cancel)?;
            Boundary::bind_calls(&mut bodies, wire.index(), &decoded[wire.index()], cancel)?;
        }
        Ok(Prepared {
            image_id: symbols.image_id,
            bodies,
            edges,
            projected,
        })
    }
}
