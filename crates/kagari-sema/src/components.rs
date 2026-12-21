//! Iterative Kosaraju traversal over the owner's vertex ordinals.

use kagari_base::cancellation::{CancellationToken, Cancelled};

/// Assign in reverse finish order. The caller chooses the compact label
/// type and any stable renumbering required for publication.
pub(crate) fn partition<'a, N: Copy + 'a>(
    reverse: &[Vec<N>],
    forward: impl Fn(usize) -> &'a [N],
    offset: impl Fn(N) -> usize,
    mut assign: impl FnMut(usize, usize),
    cancel: &CancellationToken,
) -> Result<usize, Cancelled> {
    let mut visited = vec![false; reverse.len()];
    let mut finish = Vec::with_capacity(reverse.len());
    let mut frames = Vec::new();
    for root in 0..reverse.len() {
        cancel.check()?;
        if visited[root] {
            continue;
        }
        visited[root] = true;
        frames.push((root, 0));
        while let Some((vertex, next)) = frames.last_mut() {
            cancel.check()?;
            if let Some(&target) = forward(*vertex).get(*next) {
                *next += 1;
                let index = offset(target);
                if !visited[index] {
                    visited[index] = true;
                    frames.push((index, 0));
                }
            } else {
                finish.push(*vertex);
                frames.pop();
            }
        }
    }
    drop(frames);
    // Every vertex has been visited. Clear its bit as soon as assigned.
    let mut count = 0;
    let mut pending = Vec::new();
    for root in finish.into_iter().rev() {
        cancel.check()?;
        if !visited[root] {
            continue;
        }
        visited[root] = false;
        pending.push(root);
        while let Some(vertex) = pending.pop() {
            cancel.check()?;
            assign(vertex, count);
            for &target in &reverse[vertex] {
                cancel.check()?;
                let index = offset(target);
                if visited[index] {
                    visited[index] = false;
                    pending.push(index);
                }
            }
        }
        count += 1;
    }
    Ok(count)
}
