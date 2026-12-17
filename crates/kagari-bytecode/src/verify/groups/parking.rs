//! A parked frame always saves the scalar prefix. Retire a reference
//! bit only when no lifetime of its logical slot needs a managed home.

use super::{Components, Groups};
use crate::verify::ParkLiveness;
use kagari_base::cancellation::{CancellationToken, Cancelled};
use kagari_exec::layout::transport::GroupLayout;
use std::collections::BTreeMap;

pub(super) fn constrain(
    sites: &[ParkLiveness],
    shapes: &[Option<GroupLayout>],
    uniform: &mut BTreeMap<usize, usize>,
    graph: &mut Components,
    cancel: &CancellationToken,
) -> Result<(), Cancelled> {
    let Some(first) = sites.first() else {
        return Ok(());
    };
    // Debug-only demand already participates through the local bindings.
    let mut parked = vec![0u64; first.ref_mask().len()];
    for site in sites {
        cancel.check()?;
        for (bits, live) in parked.iter_mut().zip(site.ref_mask()) {
            *bits |= live;
        }
    }
    for (lane, mut bits) in parked.into_iter().enumerate() {
        cancel.check()?;
        while bits != 0 {
            let slot = lane * 64 + bits.trailing_zeros() as usize;
            bits &= bits - 1;
            if shapes[slot].is_some_and(|layout| !layout.has_root()) {
                uniform.entry(slot).or_insert_with(|| graph.node());
            }
        }
    }
    Ok(())
}

pub(super) fn apply(
    sites: &mut [ParkLiveness],
    plan: &Groups,
    cancel: &CancellationToken,
) -> Result<(), Cancelled> {
    let Some(first) = sites.first().filter(|_| !plan.uniform.is_empty()) else {
        return Ok(());
    };
    let mut keep = vec![u64::MAX; first.ref_mask().len()];
    for (&slot, &(_, layout)) in &plan.uniform {
        cancel.check()?;
        if !layout.has_root() {
            keep[usize::from(slot) / 64] &= !(1u64 << (slot % 64));
        }
    }
    // Both masks use the same slot offsets. Mixed groups leave the
    // original root in place, null on a scalar alternative.
    for site in sites {
        cancel.check()?;
        for mask in site.masks.chunks_mut(keep.len()) {
            for (word, bits) in mask.iter_mut().zip(&keep) {
                *word &= bits;
            }
        }
    }
    Ok(())
}
