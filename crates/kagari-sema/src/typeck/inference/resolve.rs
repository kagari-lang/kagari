//! Iterative expansion and occurs checks over the inference binding graph.

use kagari_base::cancellation::{CancellationToken, Cancelled};
use kagari_hir::collections::{HashMap, HashSet};
use kagari_types::ty::Ty;
use smallvec::{SmallVec, smallvec};

use super::{InferVar, InferenceTable, VarSlot};

impl InferenceTable {
    /// Preserve the fast path for closed types and avoid rebuilding unchanged
    /// children. A structured binding shared by several leaves expands once.
    pub(in crate::typeck) fn deep_resolve(&self, ty: &Ty) -> Ty {
        if !ty.has_infer() {
            return ty.clone();
        }
        if let Some(id) = InferVar::of(ty) {
            match &self.slots[self.root(id).index()] {
                VarSlot::Unbound(state) => return state.ty.clone(),
                VarSlot::Resolved { value, .. } if !value.has_infer() => return value.clone(),
                _ => {}
            }
        }
        self.resolve_nested(ty)
    }

    fn resolve_nested(&self, ty: &Ty) -> Ty {
        enum Step<'a> {
            Visit(&'a Ty),
            Rebuild(&'a Ty, usize),
            Remember(InferVar, &'a Ty),
        }

        let mut pending: SmallVec<[Step<'_>; 16]> = smallvec![Step::Visit(ty)];
        // None means the original node can be reused by its parent.
        let mut output: SmallVec<[Option<Ty>; 8]> = SmallVec::new();
        let mut expanded: HashMap<InferVar, Ty> = HashMap::default();
        while let Some(step) = pending.pop() {
            match step {
                Step::Visit(ty) if !ty.has_infer() => output.push(None),
                Step::Visit(ty) => {
                    if let Some(id) = InferVar::of(ty) {
                        let root = self.root(id);
                        match &self.slots[root.index()] {
                            VarSlot::Unbound(state) => {
                                output.push((id != root).then(|| state.ty.clone()));
                            }
                            VarSlot::Resolved { value, .. } if !value.has_infer() => {
                                output.push(Some(value.clone()));
                            }
                            VarSlot::Resolved { value, .. } => {
                                if let Some(value) = expanded.get(&root) {
                                    output.push(Some(value.clone()));
                                } else {
                                    pending.push(Step::Remember(root, value));
                                    pending.push(Step::Visit(value));
                                }
                            }
                            VarSlot::Link(_) => unreachable!("representative is not a link"),
                        }
                    } else {
                        pending.push(Step::Rebuild(ty, output.len()));
                        let start = pending.len();
                        ty.for_each_child(|child| pending.push(Step::Visit(child)));
                        pending[start..].reverse();
                    }
                }
                Step::Rebuild(ty, start) => {
                    if output[start..].iter().all(Option::is_none) {
                        output.truncate(start);
                        output.push(None);
                    } else {
                        let rebuilt = {
                            let mut children = output.drain(start..);
                            ty.map_children(|old| {
                                children
                                    .next()
                                    .expect("one result per child")
                                    .unwrap_or_else(|| old.clone())
                            })
                        };
                        output.push(Some(rebuilt));
                    }
                }
                Step::Remember(root, original) => {
                    let value = output
                        .pop()
                        .expect("resolved binding")
                        .unwrap_or_else(|| original.clone());
                    expanded.insert(root, value.clone());
                    output.push(Some(value));
                }
            }
        }
        output
            .pop()
            .expect("root result")
            .unwrap_or_else(|| ty.clone())
    }

    pub(super) fn occurs_in(
        &self,
        needle: InferVar,
        ty: &Ty,
        cancel: &CancellationToken,
    ) -> Result<bool, Cancelled> {
        if !ty.has_infer() {
            return Ok(false);
        }
        let mut pending: SmallVec<[&Ty; 8]> = smallvec![ty];
        let mut seen = HashSet::default();
        while let Some(ty) = pending.pop() {
            cancel.check()?;
            if let Some(id) = InferVar::of(ty) {
                let root = self.root(id);
                if root == needle {
                    return Ok(true);
                }
                if let VarSlot::Resolved { value, .. } = &self.slots[root.index()]
                    && value.has_infer()
                    && seen.insert(root)
                {
                    pending.push(value);
                }
            } else {
                ty.for_each_child(|child| {
                    if child.has_infer() {
                        pending.push(child);
                    }
                });
            }
        }
        Ok(false)
    }
}
