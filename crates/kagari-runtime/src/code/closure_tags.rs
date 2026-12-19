//! Short identities for generated bodies seen by a dynamic JIT call.
//! Each defining unit owns its tag. Live callables and active address
//! directories keep that unit alive. A compiled guard records its target
//! among the entry's assumptions. Removing the target invalidates its
//! consumers before a successor can use them, and late batches must still
//! match the selected definitions. Retained entries cannot use private
//! closure dispatch. A batch alone therefore need not pin any tags.
use super::{LinkError, PreparedFunc, StagedProgram, poll};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::jit::{JitBody, JitInstruction, LeafExport};
use std::sync::{Arc, Mutex};

#[derive(Debug, Default)]
struct Pool {
    minted: usize,
    free: Vec<u16>,
}

#[derive(Debug)]
pub(super) struct Tag {
    id: u16,
    pool: Arc<Mutex<Pool>>,
}

impl Drop for Tag {
    fn drop(&mut self) {
        let mut pool = self.pool.lock().unwrap_or_else(|e| e.into_inner());
        pool.free.push(self.id);
    }
}

#[cfg(all(test, target_pointer_width = "64", target_endian = "little"))]
impl Tag {
    pub(super) fn fixture(id: u16) -> Box<Self> {
        Box::new(Self {
            id,
            pool: Arc::default(),
        })
    }
}

impl PreparedFunc {
    pub(crate) fn closure_tag(&self) -> u16 {
        self.closure_tag.as_ref().map_or(0, |tag| tag.id)
    }
}

#[derive(Debug, Default, Clone)]
pub(super) struct ClosureTags {
    pool: Arc<Mutex<Pool>>,
}

impl ClosureTags {
    pub(super) fn link(
        previous: Option<&StagedProgram>,
        projected: &[Option<JitBody>],
        bodies: &mut [PreparedFunc],
        cancel: &CancellationToken,
    ) -> Result<Option<Self>, LinkError> {
        let base = previous.and_then(|base| base.image.code.dispatch().closure_tags.as_ref());
        if projected.is_empty() {
            return Ok(base.cloned());
        }
        let tags = base.cloned().unwrap_or_default();
        // Failure to allocate optional guard metadata leaves every body
        // on ordinary dispatch. No partial bindings have been published.
        let mut marked = Vec::new();
        if marked.try_reserve_exact(projected.len()).is_err() {
            return Ok(Some(tags));
        }
        marked.resize(projected.len(), false);
        let mut count = 0;
        let mut mark = |wire: usize| {
            if !marked[wire] && projected[wire].is_some() {
                marked[wire] = true;
                count += 1;
            }
        };
        for (wire, body) in projected.iter().enumerate() {
            poll(cancel)?;
            let Some(body) = body else { continue };
            // A residual call can reach a generated target absent from
            // every guarded arm, including in a later compilation batch.
            if matches!(body.export_leaf, Some(LeafExport::Closure { .. })) {
                mark(wire);
            }
            for block in &body.blocks {
                poll(cancel)?;
                for op in &block.instructions {
                    poll(cancel)?;
                    if let JitInstruction::Dispatch(group) = op {
                        for site in &group.arms {
                            mark(site.target);
                        }
                    }
                }
            }
        }
        if count > 0 {
            let mut issued = tags.issue(count).into_iter();
            for (body, needed) in bodies.iter_mut().zip(marked) {
                poll(cancel)?;
                if needed {
                    body.closure_tag = issued.next().map(Box::new);
                }
            }
        }
        Ok(Some(tags))
    }

    fn issue(&self, count: usize) -> Vec<Tag> {
        let count = count.min(usize::from(u16::MAX - 1));
        let mut issued = Vec::new();
        if issued.try_reserve_exact(count).is_err() {
            return issued;
        }
        let mut pool = self.pool.lock().unwrap_or_else(|e| e.into_inner());
        let Pool { minted, free } = &mut *pool;
        // Zero uses the ordinary resolver and u16::MAX denotes a named function.
        let end = (*minted + count.saturating_sub(free.len())).min(usize::from(u16::MAX - 1));
        // Capacity covers every issued tag, including those in other leases.
        // If growth fails we can still use the already recycled suffix.
        if free.try_reserve(end - free.len()).is_ok() {
            free.extend((*minted + 1..=end).map(|n| n as u16));
            *minted = end;
        }
        let start = free.len().saturating_sub(count);
        issued.extend(free.drain(start..).map(|id| Tag {
            id,
            pool: Arc::clone(&self.pool),
        }));
        issued
    }
}

#[cfg(test)]
#[cfg(all(target_pointer_width = "64", target_endian = "little"))]
impl StagedProgram {
    /// Keep all currently unused tags busy without compiling 65k dummy closures.
    pub(crate) fn exhaust_closure_tags(&self) -> impl Sized + use<> {
        self.image
            .code
            .dispatch()
            .closure_tags
            .as_ref()
            .unwrap()
            .issue(usize::from(u16::MAX))
    }
}

#[cfg(test)]
mod tests {
    use super::ClosureTags;

    #[test]
    fn exhaustion_recovers_only_retired_tags_across_sibling_drafts() {
        let tags = ClosureTags::default();
        let retained = tags.issue(2);
        let mut draft = tags.clone().issue(3);
        let bridge = tags.clone();
        drop(bridge.issue(4));
        let current = bridge.issue(usize::from(u16::MAX));

        let mut live = [&retained, &draft, &current]
            .into_iter()
            .flat_map(|batch| batch.iter().map(|tag| tag.id))
            .collect::<Vec<_>>();
        live.sort_unstable();
        assert!(live.into_iter().eq(1..u16::MAX));
        assert!(tags.issue(1).is_empty());

        // Only this definition survives the draft's other units.
        let unit = draft.pop().unwrap();
        let mut retired = draft.iter().map(|tag| tag.id).collect::<Vec<_>>();
        drop(draft);
        let next = bridge.issue(4);
        retired.sort_unstable();
        let mut issued = next.iter().map(|tag| tag.id).collect::<Vec<_>>();
        issued.sort_unstable();
        assert_eq!(issued, retired);
        let id = unit.id;
        drop(unit);
        let last = bridge.issue(4);
        assert_eq!(last.len(), 1);
        assert_eq!(last[0].id, id);
    }
}
