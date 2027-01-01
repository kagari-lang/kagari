//! Simultaneous loans for synchronous inferred functions. Entry identity
//! is independent of the managed proxy and its readonly bit.

use kagari_types::ty::Ty;

use crate::host::{HostAccess, HostBorrow, HostFault, HostHandle, Payload};

use super::{Reservation, StoredPayload};

pub(crate) enum Loan<'a> {
    Read(&'a Payload),
    Write(&'a mut Payload),
}

pub(crate) type Request<'a> = (HostHandle, &'a Ty, HostBorrow);

// The inferred closure adapter has at most sixteen user arguments.
const ARITY: usize = 16;

pub(crate) struct Batch<'a> {
    views: [Option<Loan<'a>>; ARITY],
    _guards: [Option<Reservation<'a>>; ARITY],
}

impl Batch<'_> {
    pub(crate) fn views(&mut self) -> impl Iterator<Item = Loan<'_>> {
        self.views.iter_mut().flatten().map(|loan| match loan {
            Loan::Read(payload) => Loan::Read(*payload),
            Loan::Write(payload) => Loan::Write(*payload),
        })
    }
}

impl HostAccess<'_> {
    pub(crate) fn reserve_batch(
        &mut self,
        requests: &[Request<'_>],
    ) -> Result<Batch<'_>, HostFault> {
        if requests.len() > ARITY {
            return Err(HostFault::BorrowConflict);
        }
        let mut order = [0; ARITY];
        for (index, &(handle, ty, kind)) in requests.iter().enumerate() {
            self.validate_ingress(handle, ty)?;
            let entry = self.store.entry(handle)?;
            let mut state = entry.borrow.get();
            for &(prior, _, loan) in &requests[..index] {
                if prior.slot == handle.slot {
                    state = state.acquire(prior, loan)?;
                }
            }
            state.acquire(handle, kind)?;
            order[index] = index;
        }
        let order = &mut order[..requests.len()];
        order.sort_unstable_by_key(|&i| requests[i].0.slot);

        // Split once per distinct slot. The guards borrow only the state
        // cells, so the disjoint payloads can be lent after all reservations.
        let mut guards = [const { None }; ARITY];
        let mut payloads = [const { None }; ARITY];
        let mut tail = self.store.slots.as_mut_slice();
        let mut base = 0;
        for group in order.chunk_by(|&i, &j| requests[i].0.slot == requests[j].0.slot) {
            let handle = requests[group[0]].0;
            let slot = handle.slot as usize;
            let (head, rest) = tail.split_at_mut(slot + 1 - base);
            let entry = head[slot - base].entry_mut(handle)?;
            tail = rest;
            base = slot + 1;
            for &index in group {
                let (handle, _, kind) = requests[index];
                guards[index] = Some(Reservation::acquire(&entry.borrow, handle, kind)?);
            }
            payloads[group[0]] = Some(&mut entry.payload);
        }

        let mut scoped = self.scoped.as_mut();
        let mut views = [const { None }; ARITY];
        for group in order.chunk_by(|&i, &j| requests[i].0.slot == requests[j].0.slot) {
            let first = group[0];
            let payload: &mut Payload =
                match payloads[first].take().ok_or(HostFault::StaleHandle)? {
                    StoredPayload::Durable(value) => value.as_mut(),
                    StoredPayload::Scoped => scoped.take().ok_or(HostFault::StaleHandle)?.value,
                };
            if requests[first].2 == HostBorrow::Unique {
                views[first] = Some(Loan::Write(payload));
            } else {
                for &index in group {
                    views[index] = Some(Loan::Read(payload));
                }
            }
        }
        Ok(Batch {
            views,
            _guards: guards,
        })
    }
}
