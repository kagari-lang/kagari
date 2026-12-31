//! Transitive Host retention is stricter than ordinary storage safety. Only
//! keep the answers for this admission's capture prefixes and reference banks.

use super::{ClosureEntry, VerifiedBody, VerifyError, allocate};
use crate::{
    catalog::check,
    program::{CompactFunction, contract::Layout},
};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::abi::representation::SlotType;
use kagari_types::ty::{Ty, TyKind};
use std::{collections::HashMap, mem, sync::Arc};

const LIMIT: VerifyError = VerifyError::Limit("Host retention graph");

struct Node<'a> {
    ty: &'a Ty,
    parents: Vec<usize>,
    dynamic: bool,
}

#[derive(Default)]
struct Graph<'a> {
    indices: HashMap<&'a Ty, usize>,
    nodes: Vec<Node<'a>>,
}

impl<'a> Graph<'a> {
    fn visit(&mut self, ty: &'a Ty, parent: Option<usize>) -> Result<(), VerifyError> {
        if matches!(ty.kind(), TyKind::Builtin(_)) {
            return Ok(());
        }
        let index = if let Some(&index) = self.indices.get(ty) {
            index
        } else {
            let index = self.nodes.len();
            self.nodes.try_reserve(1).map_err(|_| LIMIT)?;
            self.indices.try_reserve(1).map_err(|_| LIMIT)?;
            self.nodes.push(Node {
                ty,
                parents: Vec::new(),
                dynamic: false,
            });
            self.indices.insert(ty, index);
            index
        };
        if let Some(parent) = parent {
            let parents = &mut self.nodes[index].parents;
            parents.try_reserve(1).map_err(|_| LIMIT)?;
            parents.push(parent);
        }
        Ok(())
    }

    fn solve(
        &mut self,
        lookup: impl Fn(&Ty) -> Option<&'a Layout>,
        cancel: &CancellationToken,
    ) -> Result<(), VerifyError> {
        // Expand each applied layout once. Follow actual payloads, not nominal
        // arguments: the latter need not occur in a stored field.
        let mut index = 0;
        while index < self.nodes.len() {
            check(cancel)?;
            let ty = self.nodes[index].ty;
            match ty.kind() {
                TyKind::Tuple(items) => {
                    for item in items {
                        check(cancel)?;
                        self.visit(item, Some(index))?;
                    }
                }
                TyKind::Struct(_) | TyKind::ValueStruct(_) => {
                    if let Some(layout) = lookup(ty).and_then(Layout::structure) {
                        for field in &layout.fields {
                            check(cancel)?;
                            if field.mutable {
                                self.nodes[index].dynamic = true;
                                break;
                            }
                            self.visit(&field.ty, Some(index))?;
                        }
                    } else {
                        self.nodes[index].dynamic = true;
                    }
                }
                TyKind::Enum(_) => {
                    if let Some(layout) = lookup(ty).and_then(Layout::enumeration) {
                        for variant in &layout.variants {
                            check(cancel)?;
                            for item in &variant.payload {
                                check(cancel)?;
                                self.visit(item, Some(index))?;
                            }
                        }
                    } else {
                        self.nodes[index].dynamic = true;
                    }
                }
                // Arrays are mutable even through a readonly view. Functions
                // have no exact capture prefix here; Native includes Futures.
                _ => self.nodes[index].dynamic = true,
            }
            index += 1;
        }

        // Mark before enqueueing, so even a cycle with many incoming edges
        // enters the worklist at most once per node. Unmarked cycles are pure.
        let mut work = allocate(self.nodes.len(), "Host retention worklist")?;
        for (index, node) in self.nodes.iter().enumerate() {
            check(cancel)?;
            if node.dynamic {
                work.push(index);
            }
        }
        while let Some(child) = work.pop() {
            check(cancel)?;
            for parent in mem::take(&mut self.nodes[child].parents) {
                check(cancel)?;
                if !self.nodes[parent].dynamic {
                    self.nodes[parent].dynamic = true;
                    work.push(parent);
                }
            }
        }
        Ok(())
    }

    fn proves(&self, slot: &SlotType) -> bool {
        match slot {
            SlotType::Cell(_) => false,
            SlotType::Value(ty) => {
                matches!(ty.kind(), TyKind::Builtin(_))
                    || self
                        .indices
                        .get(ty)
                        .is_some_and(|&i| !self.nodes[i].dynamic)
            }
        }
    }
}

pub(super) fn bind<'a>(
    functions: &'a [CompactFunction],
    closures: &mut [Option<ClosureEntry>],
    bodies: &mut [VerifiedBody],
    lookup: impl Fn(&Ty) -> Option<&'a Layout>,
    cancel: &CancellationToken,
) -> Result<(), VerifyError> {
    let mut graph = Graph::default();
    for (index, body) in bodies.iter().enumerate() {
        check(cancel)?;
        let refs = &functions[index].refs;
        let roots = if body.park_liveness.is_empty() {
            &refs[..closures[index].as_ref().map_or(0, |entry| entry.refs)]
        } else {
            refs.as_slice()
        };
        for slot in roots {
            check(cancel)?;
            if let SlotType::Value(ty) = slot {
                graph.visit(ty, None)?;
            }
        }
    }
    graph.solve(lookup, cancel)?;
    for (index, body) in bodies.iter_mut().enumerate() {
        check(cancel)?;
        if let Some(entry) = &mut closures[index] {
            entry.host_free = true;
            for slot in entry.captures() {
                check(cancel)?;
                if !graph.proves(slot) {
                    entry.host_free = false;
                    break;
                }
            }
        }
        if body.park_liveness.is_empty() {
            continue;
        }
        let refs = &functions[index].refs;
        let mut words = allocate(refs.len().div_ceil(64), "Host retention mask")?;
        for chunk in refs.chunks(64) {
            check(cancel)?;
            let mut bits = 0;
            for (bit, slot) in chunk.iter().enumerate() {
                if graph.proves(slot) {
                    bits |= 1u64 << bit;
                }
            }
            words.push(bits);
        }
        let mask = Arc::new(words);
        for park in &mut body.park_liveness {
            check(cancel)?;
            park.host_free = Some(Arc::clone(&mask));
        }
    }
    Ok(())
}
