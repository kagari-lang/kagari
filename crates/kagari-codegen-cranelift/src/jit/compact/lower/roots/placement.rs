//! Choose local SSA homes using estimated transfer traffic. Mixed call
//! destinations also have a physical lifetime until result validation.

use super::{BodyLowering, check_cancel};
use kagari_base::cancellation::CancellationToken;
use kagari_codegen::{compact::physical::call::Admission, diagnostic::BackendCompileError};
use kagari_exec::{
    jit::{JitBody, JitInstruction, JitSlot},
    roots::{LocalRoots, Point},
};

pub(super) fn prepare(
    lower: &mut BodyLowering<'_>,
    body: &JitBody,
) -> Result<(), BackendCompileError> {
    let Some(facts) = &body.ssa.local_roots else {
        return Ok(());
    };
    let mut points = Vec::new();
    for op in body.blocks.iter().flat_map(|b| &b.instructions) {
        check_cancel(lower.cancel)?;
        let result = match op {
            JitInstruction::Call(site) => Some((site.pc, site.result)),
            JitInstruction::Direct(site) => Some((site.pc as u32, site.result)),
            JitInstruction::Dispatch(group) => Some((group.call.pc, group.call.result)),
            JitInstruction::Primitive { pc, result, .. } => Some((*pc as u32, *result)),
            _ => None,
        };
        if let Some((pc, JitSlot::Group(_, Some(id)))) = result {
            let home = lower.flow.root(id)?;
            if home < lower.outgoing_refs.start {
                lower.frame.groups.insert(pc, home);
            }
        }
        let site = match op {
            JitInstruction::Direct(site)
                if lower.plan.route(site).is_some_and(|route| {
                    matches!(route.1, Admission::Reserved) && !route.0.framed()
                }) =>
            {
                None
            }
            // General entries replay even sealed operations.
            JitInstruction::Primitive { pc, .. } if !lower.plan.installed => Some(*pc as u32),
            _ => lower.plan.guards.transfer_pc(op),
        };
        if let Some(pc) = site {
            points.extend([Point::before(pc), Point::after(pc)]);
        }
    }
    points.sort_unstable();
    let mut costs = vec![0; facts.usage.len()];
    lower.sync_masks.resize(body.refs.len().div_ceil(64), 0);
    if !points.is_empty() {
        count(&facts.map, &points, &mut costs, lower.cancel)?;
    }
    for (slot, (&cost, usage)) in costs.iter().zip(&facts.usage).enumerate() {
        check_cancel(lower.cancel)?;
        if cost <= usage.reads as usize + usage.writes as usize + usize::from(slot < body.ref_count)
        {
            lower.sync_masks[slot / 64] |= 1 << (slot % 64);
        }
    }
    // The old destination is not necessarily an SSA use. Retain its
    // initialized physical word, including null for an inactive variant.
    for &home in lower.frame.groups.values() {
        lower.sync_masks[home as usize / 64] &= !(1 << (home % 64));
    }
    Ok(())
}

fn count(
    map: &LocalRoots,
    points: &[Point],
    costs: &mut [usize],
    cancel: &CancellationToken,
) -> Result<(), BackendCompileError> {
    // Count a whole live interval at its endpoints. Crossing a transfer
    // never requires walking the locals or even the unchanged live bits.
    for (runs, lane) in map.lanes.iter().zip(costs.chunks_mut(64)) {
        let mut opened = [0; 64];
        let mut live = 0;
        let mut start = 0;
        for run in runs {
            check_cancel(cancel)?;
            let mut changed = live ^ run.live;
            while changed != 0 {
                let bit = changed.trailing_zeros() as usize;
                changed &= changed - 1;
                if live & (1 << bit) == 0 {
                    opened[bit] = start;
                } else {
                    lane[bit] += start - opened[bit];
                }
            }
            live = run.live;
            start = points.partition_point(|&p| p <= run.through);
        }
        while live != 0 {
            let bit = live.trailing_zeros() as usize;
            live &= live - 1;
            lane[bit] += start - opened[bit];
        }
    }
    Ok(())
}

// Only local positions can survive handoff. The child owns all outgoing
// arguments, including a last-use receiver that aliases its destination.
pub(super) fn suspended(
    map: Option<&LocalRoots>,
    locals: u32,
    pc: u32,
    old: Option<u32>,
    cancel: &CancellationToken,
) -> Result<Vec<u32>, BackendCompileError> {
    let Some(map) = map else {
        // Without a map the entire initialized local prefix is live.
        return Ok((0..locals).collect());
    };
    let mut homes = Vec::new();
    for (lane, mut mask) in map.masks(Point::suspended(pc)).enumerate() {
        check_cancel(cancel)?;
        if let Some(home) = old.filter(|&home| home as usize / 64 == lane) {
            mask |= 1 << (home % 64);
        }
        while mask != 0 {
            homes.push(lane as u32 * 64 + mask.trailing_zeros());
            mask &= mask - 1;
        }
    }
    Ok(homes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use kagari_exec::roots::Run;

    #[test]
    fn suspended_excludes_consumed_inputs_and_retains_one_old_group_root() {
        let cancel = CancellationToken::default();
        let map = LocalRoots {
            locals: 67,
            lanes: Box::new([
                Box::new([
                    Run {
                        through: Point::before(7),
                        live: 3,
                    },
                    Run {
                        through: Point::suspended(7),
                        live: 2,
                    },
                    Run {
                        through: Point::after(7),
                        live: 6,
                    },
                ]),
                Box::new([Run {
                    through: Point::after(7),
                    live: 4,
                }]),
            ]),
        };
        let homes = |old| suspended(Some(&map), 67, 7, old, &cancel).unwrap();
        assert_eq!(homes(None), [1, 66]);
        assert_eq!(homes(Some(65)), [1, 65, 66]);
        assert_eq!(homes(Some(66)), [1, 66]);
        assert_eq!(suspended(None, 3, 7, None, &cancel).unwrap(), [0, 1, 2]);
        assert!(suspended(None, 0, 7, None, &cancel).unwrap().is_empty());
    }
}
