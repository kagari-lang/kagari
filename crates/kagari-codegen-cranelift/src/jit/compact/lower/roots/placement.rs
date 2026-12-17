//! Estimate shadow-bank traffic after installation. This only chooses
//! homes. Calls still synchronize live roots and returns publish the result home.

use super::{BodyLowering, check_cancel};
use crate::jit::compact::lower::Expansion;
use kagari_codegen::diagnostic::BackendCompileError;
use kagari_exec::{
    jit::{JitBody, JitInstruction},
    roots::Point,
};

pub(super) fn costs(
    lower: &BodyLowering<'_>,
    body: &JitBody,
) -> Result<Vec<usize>, BackendCompileError> {
    let Some(facts) = &body.ssa.local_roots else {
        return Ok(Vec::new());
    };
    let mut points = Vec::new();
    for op in body.blocks.iter().flat_map(|b| &b.instructions) {
        check_cancel(lower.cancel)?;
        let site = match op {
            // General entries replay even sealed operations.
            JitInstruction::Primitive { pc, .. } if lower.plan.expansion == Expansion::None => {
                Some(*pc as u32)
            }
            _ => lower.plan.summary.guards.transfer_pc(op),
        };
        if let Some(pc) = site {
            points.extend([Point::before(pc), Point::after(pc)]);
        }
    }
    points.sort_unstable();
    let mut costs = vec![0; facts.usage.len()];
    if points.is_empty() {
        return Ok(costs);
    }
    // Count a whole live interval at its endpoints. Crossing a transfer
    // never requires walking the locals or even the unchanged live bits.
    for (runs, lane) in facts.map.lanes.iter().zip(costs.chunks_mut(64)) {
        let mut opened = [0; 64];
        let mut live = 0;
        let mut start = 0;
        for run in runs {
            check_cancel(lower.cancel)?;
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
    Ok(costs)
}
