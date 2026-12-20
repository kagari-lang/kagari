//! Anonymous impls use occurrence IDs. Match their written headers first, then
//! let signature comparison prove that the resolved declarations still agree.
use super::{CheckedProgram, Result, check, preparation_error, reject};
use crate::db::ProjectView;
use kagari_base::cancellation::CancellationToken;
use kagari_hir::{collections::HashMap, hir::item::Item};
use std::ptr;

impl ProjectView {
    pub(in crate::program) fn align_implementations(
        &self,
        baseline: &CheckedProgram,
        cancel: &CancellationToken,
    ) -> Result<Self> {
        let mut orders = HashMap::default();
        let mut refs = Vec::new();
        for old in baseline.modules() {
            check(cancel)?;
            let before = &old.lowered.module;
            let installed = &before.headers.impls;
            if installed.is_empty() {
                continue;
            }
            let Some(file) = self.module_by_identity(old.lowered.source.module_identity()) else {
                continue;
            };
            let current = &file.lowered().module;
            let same = ptr::eq(before, current);
            if same && !old.declarations.reordered_impls() {
                continue;
            }
            let mut prior = HashMap::default();
            let mut order = Vec::with_capacity(current.headers.impls.len());
            for item in installed {
                check(cancel)?;
                let occurrence = old
                    .declarations
                    .impl_identity(item.id)
                    .and_then(|id| id.occurrence())
                    .expect("installed impl");
                if same {
                    order.push(occurrence);
                } else {
                    let header = before.item_contract(Item::Impl(item.id), &mut refs);
                    prior
                        .entry(header)
                        .or_insert_with(Vec::new)
                        .push(occurrence);
                }
            }
            if !same {
                let mut fresh = installed.len();
                for item in &current.headers.impls {
                    check(cancel)?;
                    let header = current.item_contract(Item::Impl(item.id), &mut refs);
                    if let Some(matches) = prior.get_mut(&header) {
                        if matches.len() != 1 {
                            return Err(reject("ambiguous installed implementation"));
                        }
                        order.push(matches.pop().expect("one prior occurrence"));
                    } else {
                        order.push(
                            u32::try_from(fresh)
                                .map_err(|_| reject("implementation identity overflow"))?,
                        );
                        fresh += 1;
                    }
                }
                if fresh != order.len() {
                    return Err(reject("removed or changed installed implementation"));
                }
            }
            if order
                .iter()
                .enumerate()
                .any(|(slot, &id)| slot != id as usize)
            {
                orders.insert(file.source().id(), order);
            }
        }
        self.with_implementation_orders(&orders, cancel)
            .map_err(preparation_error)
    }
}
