//! Move a pure rejecting predicate ahead of the final allocation of
//! an already selected factory. All decisions expire with this image.
use super::{Admission, Call, Pending, Plan, check_cancel};
use crate::{internal_error, jit::compact::abi::Entry};
use cranelift_module::Module;
use kagari_base::cancellation::CancellationToken;
use kagari_codegen::{
    compact::{FrameExposure, objects::guard},
    diagnostic::BackendCompileError,
};
use kagari_exec::jit::{Allocation, JitBody, JitInstruction, JitSlot};
use std::collections::{BTreeMap, BTreeSet, btree_map::Entry as MapEntry};

pub(in crate::jit::compact) struct Placement {
    pub(in crate::jit::compact) allocation: Allocation,
    pub(in crate::jit::compact) predicate: usize,
    pub(in crate::jit::compact) root: usize,
    pub(in crate::jit::compact) sources: Vec<usize>,
    pub(in crate::jit::compact) on_true: bool,
}

// Choose private signatures before any declarations. A predicate always
// has its own leaf implementation, regardless of whether its ordinary call
// also fits inside the consumer. It adds no framed or recursive dependency.
pub(super) fn select(
    module: &mut impl Module,
    pending: &[(usize, &JitBody, Pending<'_>)],
    bodies: &[Option<JitBody>],
    plans: &mut [Plan],
    cancel: &CancellationToken,
) -> Result<(), BackendCompileError> {
    let mut factories = BTreeMap::new();
    let mut guards = BTreeMap::new();
    let mut predicates = BTreeSet::new();
    for &(i, body, ref calls) in pending {
        check_cancel(cancel)?;
        if !calls.expand
            || calls.surviving.is_empty()
            || plans[i].exposure != FrameExposure::DuringCall
            || !plans[i]
                .calls
                .iter()
                .any(|(_, c)| matches!(c, Call::Expand { .. }))
        {
            continue;
        }
        let expanded: BTreeSet<_> = plans[i]
            .calls
            .iter()
            .filter_map(|(key, c)| matches!(c, Call::Expand { .. }).then_some(*key))
            .collect();
        let surviving: BTreeSet<_> = calls
            .surviving
            .iter()
            .filter_map(|(site, dynamic)| (!dynamic).then_some((site.pc, site.target)))
            .collect();
        for block in &body.blocks {
            check_cancel(cancel)?;
            for pair in block.instructions.windows(2) {
                check_cancel(cancel)?;
                let [
                    JitInstruction::Direct(factory),
                    JitInstruction::Direct(call),
                ] = pair
                else {
                    continue;
                };
                let target = call.target;
                if !expanded.contains(&(factory.pc, factory.target))
                    || !surviving.contains(&(call.pc, target))
                    || plans[target].exposure != FrameExposure::DuringCall
                    || plans[target].literals.is_some()
                {
                    continue;
                }
                let Some(key) = guard::argument(body, factory, call) else {
                    continue;
                };
                let child = bodies[target].as_ref().expect("surviving target");
                if child.export_leaf.is_some() || Admission::framed(body, call, child).is_none() {
                    continue;
                }
                let producer = match factories.entry(factory.target) {
                    MapEntry::Occupied(entry) => *entry.get(),
                    MapEntry::Vacant(entry) => {
                        let original = bodies[factory.target].as_ref().expect("expanded target");
                        *entry.insert(
                            guard::producer(original, cancel).map_err(|_| {
                                internal_error("Compact native compilation cancelled")
                            })?,
                        )
                    }
                };
                let Some(producer) = producer else { continue };
                let facts = match guards.entry((target, key, factory.target)) {
                    MapEntry::Occupied(entry) => entry.into_mut(),
                    MapEntry::Vacant(entry) => entry.insert(
                        guard::consumer(child, bodies, key, producer.fields, cancel)
                            .map_err(|_| internal_error("Compact native compilation cancelled"))?,
                    ),
                };
                let Some(test) = facts.as_ref() else { continue };
                let predicate = test.predicate.target;
                let leaf = bodies[predicate].as_ref().expect("checked predicate");
                let JitSlot::Scalar(result) = test.predicate.result else {
                    unreachable!()
                };
                let guarded = Entry::Guarded {
                    successor: test.pass,
                    test: result,
                    on_true: test.on_true,
                };
                if plans[predicate].exposure != FrameExposure::Never
                    || leaf.export_leaf.is_some()
                    || plans[predicate].literals.is_some()
                {
                    continue;
                }
                #[cfg(feature = "jit-dump")]
                if let Some(log) = &mut plans[i].remarks {
                    log.push_str(&format!(
                        "pc={} guard before allocation predicate={} consumer={}\n",
                        factory.pc, predicate, call.pc
                    ));
                }
                predicates.insert(predicate);
                // Union all proved formals before declaring this single core.
                // A cold caller cannot displace an earlier key or vice versa.
                let entry = &mut plans[predicate].entry;
                if matches!(entry, Entry::Ordinary) {
                    *entry = Entry::Fields(BTreeMap::new());
                }
                let Entry::Fields(groups) = entry else {
                    unreachable!()
                };
                groups.insert(test.predicate_key, producer.fields.width());
                plans[target].entry = guarded;
                plans[i].placements.insert(
                    factory.pc,
                    Placement {
                        allocation: producer.allocation,
                        predicate,
                        root: test.predicate_key,
                        sources: test.sources.clone(),
                        on_true: test.on_true,
                    },
                );
            }
        }
    }
    for id in predicates {
        check_cancel(cancel)?;
        plans[id].declare(module, bodies[id].as_ref().expect("predicate"), cancel)?;
    }
    Ok(())
}
