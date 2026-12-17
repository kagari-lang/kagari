//! Structural repetition in a verified Compact control-flow graph.
use kagari_base::cancellation::{CancellationToken, Cancelled};
use kagari_exec::jit::JitBody;

/// Mark blocks on a nonempty path back to themselves, indexed by block ID.
/// This is a placement hint for the current graph. It says nothing about
/// branch feasibility, trip counts, recursion or observed call frequency.
/// Cancellation discards the partial classification.
pub fn repeating(body: &JitBody, cancel: &CancellationToken) -> Result<Vec<bool>, Cancelled> {
    cancel.check()?;
    let mut repeated = vec![false; body.blocks.len()];
    let mut ranks = vec![0; body.blocks.len()];
    let mut open = Vec::new();
    let mut frames = Vec::new();

    // Iterative Tarjan traversal. Ranks are one-based positions in the
    // open stack. A closed component cannot lower any later rank. Keeping
    // the successor cursor in each frame visits even a large switch once.
    let enter = |block: usize, open: &mut Vec<usize>, ranks: &mut [usize]| {
        open.push(block);
        ranks[block] = open.len();
        (
            block,
            open.len(),
            body.blocks[block].terminator.successors(),
        )
    };
    for start in 0..body.blocks.len() {
        cancel.check()?;
        if ranks[start] != 0 {
            continue;
        }
        frames.push(enter(start, &mut open, &mut ranks));
        while let Some((block, low, edges)) = frames.last_mut() {
            cancel.check()?;
            if let Some(next) = edges.next() {
                if next == *block {
                    repeated[next] = true;
                } else if ranks[next] == 0 {
                    frames.push(enter(next, &mut open, &mut ranks));
                } else {
                    *low = (*low).min(ranks[next]);
                }
                continue;
            }
            let (block, low, _) = frames.pop().expect("active traversal");
            if low == ranks[block] {
                let multiple = open.len() > low;
                for member in open.drain(low - 1..) {
                    cancel.check()?;
                    ranks[member] = usize::MAX;
                    repeated[member] |= multiple;
                }
            } else if let Some((_, parent, _)) = frames.last_mut() {
                *parent = (*parent).min(low);
            }
        }
    }
    Ok(repeated)
}

#[cfg(test)]
mod tests {
    use super::*;
    use kagari_exec::{
        abi::representation::ValueType,
        jit::{Home, JitBlock, JitSlot, NativeSsa, ScalarTerminator},
    };

    #[test]
    fn cycles_exclude_the_bridge_between_two_repeating_regions() {
        let switch = |default, cases: &[usize]| ScalarTerminator::Switch {
            slot: 0,
            default,
            cases: cases
                .iter()
                .enumerate()
                .map(|(i, &to)| (i as u64, to))
                .collect(),
        };
        // Both 4 and 2 enter the first cycle. After exploring 2, the
        // sibling edge 6 -> 2 still belongs to the same open component.
        // Its exit 1 can reach the self-loop at 5 but cannot repeat.
        let blocks = [
            switch(4, &[2]),
            switch(5, &[3]),
            switch(4, &[1]),
            ScalarTerminator::Return {
                pc: 3,
                value: JitSlot::Empty,
            },
            switch(2, &[6]),
            switch(3, &[5]),
            switch(2, &[2, 1]),
        ]
        .into_iter()
        .map(|terminator| JitBlock {
            parameters: Default::default(),
            staged_entry: 0,
            instructions: vec![],
            terminator,
        })
        .collect();
        let body = JitBody {
            group_result: None,
            export_leaf: None,
            scalar_receiver: false,
            overflow: Default::default(),
            slots: vec![ValueType::U64],
            param_count: 1,
            refs: Box::default(),
            ref_count: 0,
            outgoing_refs: 0,
            outgoing_scalars: 0,
            ssa: NativeSsa {
                homes: Box::new([Home::Scalar(0)]),
                ..NativeSsa::default()
            },
            blocks,
        };
        let cancel = CancellationToken::default();
        assert_eq!(
            repeating(&body, &cancel).unwrap(),
            [false, false, true, false, true, true, true]
        );
        cancel.cancel();
        assert_eq!(repeating(&body, &cancel), Err(Cancelled));
    }
}
