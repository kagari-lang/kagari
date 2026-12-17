//! Rank independently qualified whole regions within one caller.
use super::{Call, Expansion, Pending, Plan, RegionEffects, qualify};
use crate::internal_error;
use kagari_base::cancellation::CancellationToken;
use kagari_codegen::{
    compact::{FrameExposure, check_cancel, objects, repetition},
    diagnostic::BackendCompileError,
};
use kagari_exec::jit::{DirectCall, JitBody, JitInstruction, JitSlot, NativeEffect};
#[cfg(feature = "jit-dump")]
use kagari_exec::{abi::native_call::EXECUTION_CANCELLATION, jit::CallTarget};
#[cfg(feature = "jit-dump")]
use std::fmt::Write;
use std::{collections::BTreeSet, slice};

struct Candidate<'a> {
    site: &'a DirectCall,
    block: usize,
    dynamic: bool,
    ordered: bool,
    effects: RegionEffects,
    growth: usize,
    repeated: Option<bool>,
}

impl Candidate<'_> {
    // One avoided entry plus each resolved nested dispatch check.
    // Do not also credit a child call that may expand independently,
    // speculative allocation removal or an unobserved trip count.
    fn benefit(&self) -> usize {
        (1 + self.effects.selections.len()) * if self.repeated == Some(true) { 2 } else { 1 }
    }
}

fn rank(
    body: &JitBody,
    candidates: &mut [Candidate<'_>],
    remaining: usize,
    cancel: &CancellationToken,
) -> Result<(), BackendCompileError> {
    // The common case needs neither a graph walk nor a sort.
    if candidates.len() < 2 || candidates.iter().map(|c| c.growth).sum::<usize>() <= remaining {
        return Ok(());
    }
    let repeated = body
        .blocks
        .iter()
        .any(|block| block.terminator.is_latch())
        .then(|| repetition::repeating(body, cancel))
        .transpose()?;
    for candidate in candidates.iter_mut() {
        check_cancel(cancel)?;
        candidate.repeated = Some(
            repeated
                .as_ref()
                .is_some_and(|blocks| blocks[candidate.block]),
        );
    }
    // Both factors are bounded by qualification. Compare exact ratios,
    // then use persistent word positions instead of traversal order.
    candidates.sort_unstable_by(|a, b| {
        (b.benefit() * a.growth.max(1))
            .cmp(&(a.benefit() * b.growth.max(1)))
            .then_with(|| {
                (a.growth, a.site.pc, a.site.target).cmp(&(b.growth, b.site.pc, b.site.target))
            })
    });
    Ok(())
}

pub(super) fn select_sites<'a>(
    i: usize,
    body: &'a JitBody,
    bodies: &[Option<JitBody>],
    plans: &mut [Plan],
    pending: &mut Pending<'a>,
    ops: impl Iterator<Item = (usize, &'a JitInstruction)>,
    cancel: &CancellationToken,
) -> Result<(), BackendCompileError> {
    let mut candidates = Vec::new();
    let limit = pending.limit;
    for (block, op) in ops {
        check_cancel(cancel)?;

        let (sites, dynamic) = match op {
            #[cfg(feature = "jit-dump")]
            JitInstruction::Call(site) if matches!(site.target, CallTarget::Closure(_)) => {
                if let Some(log) = &mut plans[i].remarks {
                    writeln!(
                        log,
                        "stage=plan rule=region wire={i} pc={} \
                                outcome=missed reason=dynamic_receiver receiver={:?}",
                        site.pc, site.target,
                    )
                    .unwrap();
                }
                continue;
            }
            JitInstruction::Direct(site) => (slice::from_ref(site.as_ref()), false),
            JitInstruction::Dispatch(group) => (group.arms.as_ref(), true),
            // Only the current entry may assume the installed adapter.
            JitInstruction::Primitive { kind, .. } if kind.effect() != NativeEffect::Runtime => {
                if plans[i].expansion == Expansion::None {
                    plans[i].expansion = Expansion::Acyclic;
                }
                continue;
            }
            // All verified literal indices in this body use one table.
            JitInstruction::Literal { owner, .. } => {
                plans[i].literals = Some(*owner);
                continue;
            }
            _ => continue,
        };
        for site in sites {
            // Untagged arms use the original call. A proven Direct
            // constructor needs no tag, even when it has captures.
            if dynamic && site.captures.is_none_or(|c| c.dispatch_tag == 0) {
                continue;
            }
            let Some(Some(child)) = bodies.get(site.target) else {
                #[cfg(feature = "jit-dump")]
                if let Some(log) = &mut plans[i].remarks {
                    writeln!(
                        log,
                        "stage=plan rule=region wire={i} pc={} target={} guarded={dynamic} \
                         outcome=missed reason=missing_body",
                        site.pc, site.target,
                    )
                    .unwrap();
                }
                plans[i].exposure = FrameExposure::DuringCall;
                continue;
            };
            if !pending.expand {
                pending.surviving.push((site, dynamic));
                #[cfg(feature = "jit-dump")]
                if let Some(log) = &mut plans[i].remarks {
                    let reason = if EXECUTION_CANCELLATION {
                        "cancellation_poll"
                    } else {
                        "regions_disabled"
                    };
                    writeln!(log, "stage=plan rule=region wire={i} pc={} target={} guarded={dynamic} outcome=missed reason={reason}", site.pc, site.target).unwrap();
                }
                continue;
            }
            let bindings = if !dynamic && site.captures.is_none() {
                plans[i]
                    .summary
                    .closures
                    .bind(body, site, child, &plans[site.target].summary)
            } else {
                None
            };
            let ordered = bindings.is_some();
            // An arm still needs a tag test and retains the original
            // fallback. An unconditional replacement removes one call.
            // Discovery never uses a previous candidate's remainder.
            let allowance = if dynamic { limit - 1 } else { limit + 1 };
            let mut budget = allowance;
            if let Some(effects) = qualify(bodies, plans, site, bindings, &mut budget, None) {
                candidates.push(Candidate {
                    site,
                    block,
                    dynamic,
                    ordered,
                    effects,
                    growth: limit.saturating_sub(budget),
                    repeated: None,
                });
            } else {
                #[cfg(feature = "jit-dump")]
                if plans[i].remarks.is_some() {
                    let reason = if plans[site.target].exceeds_scalar_limit(site) {
                        "scalar_limit"
                    } else if site.args.roots != 0 && !site.args.deferred {
                        "published_arguments"
                    } else {
                        "region_ineligible"
                    };
                    if let Some(log) = &mut plans[i].remarks {
                        writeln!(
                            log,
                            "stage=plan rule=region wire={i} pc={} target={} guarded={dynamic} \
                             outcome=missed reason={reason} limit={limit}",
                            site.pc, site.target,
                        )
                        .unwrap();
                    }
                }
                pending.surviving.push((site, dynamic));
            }
        }
    }

    let mut factories = Vec::new();
    let mut remaining = pending.remaining;
    rank(body, &mut candidates, remaining, cancel)?;
    for (rank, candidate) in candidates.into_iter().enumerate() {
        check_cancel(cancel)?;
        let site = candidate.site;
        let growth = candidate.growth;
        let dynamic = candidate.dynamic;
        #[cfg(feature = "jit-dump")]
        if let Some(log) = &mut plans[i].remarks {
            let outcome = if growth <= remaining {
                "applied reason=qualified"
            } else {
                "missed reason=growth_budget"
            };
            let selected = candidate.effects.selections.len();
            let forwarded = selected != 0;
            let benefit = candidate.benefit();
            let evidence = match candidate.repeated {
                Some(true) => "cycle",
                Some(false) => "acyclic",
                None => "uncontested",
            };
            writeln!(log,
                "stage=plan rule=region wire={i} pc={} target={} guarded={dynamic} \
                 forwarded={forwarded} outcome={outcome} selected={selected} growth={growth} \
                 available={remaining} limit={limit} benefit={benefit} evidence={evidence} rank={rank}",
                site.pc, site.target,
            ).unwrap();
        }
        #[cfg(not(feature = "jit-dump"))]
        let _ = rank;
        let Some(next) = remaining.checked_sub(growth) else {
            pending.surviving.push((site, dynamic));
            continue;
        };
        remaining = next;
        let effects = candidate.effects;
        let ordered = candidate.ordered;

        let plan = &mut plans[i];
        if effects.has_loop {
            plan.expansion = Expansion::Loop;
        } else if plan.expansion == Expansion::None {
            plan.expansion = Expansion::Acyclic;
        }
        let route = if ordered {
            Call::Terminal(effects.selections.into_boxed_slice())
        } else {
            if !dynamic && !effects.skipped && matches!(site.result, JitSlot::Root(_)) {
                factories.push((plan.calls.len(), site));
            }
            plan.exposure = FrameExposure::DuringCall;
            Call::Expand {
                defer_entry: effects.prefix != 0,
            }
        };
        plan.calls.push(((site.pc, site.target), route));
    }
    if !plans[i].calls.is_empty() {
        let mut terminal = BTreeSet::new();
        for &((pc, _), ref route) in &plans[i].calls {
            check_cancel(cancel)?;
            if matches!(route, Call::Terminal(_)) {
                terminal.insert(pc);
            }
        }
        let replacements = objects::promote(
            body,
            bodies,
            |index| &plans[index].summary,
            i,
            factories.into_iter(),
            &terminal,
            cancel,
        )
        .map_err(|_| internal_error("Compact native compilation cancelled"))?;
        for object in replacements {
            check_cancel(cancel)?;
            if let Some(producer) = object.producer {
                plans[i].calls[producer].1 = Call::Terminal(Box::default());
            }
            plans[i].fields.insert(object.home, object.words);
        }
    }
    pending.remaining = remaining;
    Ok(())
}
