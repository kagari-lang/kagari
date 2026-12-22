//! Earlier authored headers in one file. Only a successful shape check
//! permits pruning. Invalid headers conflict conservatively at equal arity.

use crate::aggregates::candidates::{TypeHead, merge_by, type_head};
use kagari_base::{
    cancellation::{CancellationToken, Cancelled},
    identity::definition::DefinitionId,
    observe,
};
use kagari_types::ty::{NominalTy, Ty, matching::OverlapHeader, substitution::TypeTransformError};
use std::collections::HashMap;

#[derive(Default)]
pub(crate) struct LocalHeaders {
    traits: HashMap<(DefinitionId, usize), Headers>,
}

#[derive(Default)]
struct Headers {
    rows: Vec<Option<OverlapHeader>>,
    receivers: Heads,
    inputs: Heads,
}

#[derive(Default)]
struct Heads {
    exact: HashMap<TypeHead, Vec<usize>>,
    open: Vec<usize>,
}

impl Heads {
    fn get(&self, head: Option<&TypeHead>) -> Option<(&[usize], &[usize])> {
        let exact = self.exact.get(head?).map_or(&[][..], Vec::as_slice);
        Some((exact, &self.open))
    }

    fn add(&mut self, head: Option<TypeHead>, index: usize) {
        if let Some(head) = head {
            self.exact.entry(head).or_default().push(index);
        } else {
            self.open.push(index);
        }
    }
}

impl LocalHeaders {
    /// Record a header only if no preceding accepted header overlaps it.
    pub(crate) fn conflicts(
        &mut self,
        interface: &NominalTy,
        receiver: &Ty,
        cancel: &CancellationToken,
    ) -> Result<bool, Cancelled> {
        let args = &interface.arguments;
        let rows = self
            .traits
            .entry((interface.declaration.clone(), args.len()))
            .or_default();
        let header = match OverlapHeader::new(receiver, args, cancel) {
            Ok(header) => Some(header),
            Err(TypeTransformError::Cancelled) => return Err(Cancelled),
            Err(_) => None,
        };
        let head = header.as_ref().and_then(|_| type_head(receiver));
        // With two closed receivers the matcher reaches the first argument
        // without binder expansion. Open receivers can exhaust its budget
        // first, so keep them in every applicable input search.
        let input = header
            .as_ref()
            .filter(|_| receiver.is_concrete())
            .and_then(|_| args.first())
            .and_then(type_head);
        let candidates = [
            rows.receivers.get(head.as_ref()),
            rows.inputs.get(input.as_ref()),
        ]
        .into_iter()
        .flatten()
        .min_by_key(|(same, open)| same.len() + open.len());
        let overlaps = |index: usize| -> Result<bool, Cancelled> {
            cancel.check()?;
            observe::count("sema.local_overlap", 1);
            Ok(match (&rows.rows[index], &header) {
                (Some(old), Some(new)) => old.overlaps(new),
                _ => true,
            })
        };
        if let Some((same, open)) = candidates {
            for index in merge_by(same, open, |index| *index) {
                if overlaps(index)? {
                    return Ok(true);
                }
            }
        } else {
            for index in 0..rows.rows.len() {
                if overlaps(index)? {
                    return Ok(true);
                }
            }
        }
        let index = rows.rows.len();
        rows.receivers.add(head, index);
        if !args.is_empty() {
            rows.inputs.add(input, index);
        }
        rows.rows.push(header);
        Ok(false)
    }
}
