//! Select by-value carriers from verified Compact after linking.
//! A whole connected value, including every incoming edge of a parameter
//! or result, must have a legal home. Other lifetimes in the same local
//! may keep their managed representation.

mod analysis;
mod assign;

use super::{
    VerifiedCompactProgram,
    lifetimes::{Components, EXTERNAL},
};
use crate::word::MAX_BANK;
use kagari_base::cancellation::{CancellationToken, Cancelled};
use kagari_exec::{ids::FunctionRef, layout::transport::ScalarPair};
use kagari_types::scalar::BuiltinType;
use std::collections::{BTreeMap, HashSet};

/// Each pair occupies adjacent scalar homes, ordinal first. Only a staging
/// offset is relative to the outgoing bank. Call bases are absolute.
#[derive(Clone, Copy, Debug)]
pub enum Action {
    Make {
        dst: u32,
        tag: u16,
        active: bool,
    },
    Copy {
        dst: u32,
        src: u32,
    },
    Stage {
        offset: u16,
        src: u32,
    },
    Tag {
        src: u32,
        dst: u32,
        expected: Option<u16>,
    },
    Payload {
        src: u32,
        dst: u32,
        tag: u16,
    },
    Call {
        base: Option<u16>,
        result: Option<u32>,
    },
    Return {
        src: u32,
    },
}

/// Physical additions to a verified body. Incoming words follow the
/// ordinary scalar prefix. Local words follow all other scalar locals.
#[derive(Debug, Default)]
pub struct Groups {
    params: Vec<ScalarPair>,
    result: Option<ScalarPair>,
    locals: Vec<BuiltinType>,
    outgoing: u16,
    actions: BTreeMap<usize, Action>,
    watches: BTreeMap<u16, (u16, ScalarPair)>,
}

impl Groups {
    /// Scalar home of a watched reference local with a uniform representation.
    pub fn watch(&self, slot: u16) -> Option<(u16, ScalarPair)> {
        self.watches.get(&slot).copied()
    }

    pub fn params(&self) -> &[ScalarPair] {
        &self.params
    }

    pub fn result(&self) -> Option<ScalarPair> {
        self.result
    }

    pub fn locals(&self) -> &[BuiltinType] {
        &self.locals
    }

    pub fn outgoing(&self) -> u16 {
        self.outgoing
    }

    pub fn action(&self, ordinal: usize) -> Option<Action> {
        self.actions.get(&ordinal).copied()
    }
}

#[derive(Default, Clone, Copy)]
struct Signature {
    params: usize,
    result: usize,
    shape: Option<ScalarPair>,
}

#[derive(Default, Clone, Copy)]
struct Site {
    // Reads and writes share one representation for moves. A call result
    // is independent of how the caller staged its operands.
    value: usize,
    arguments: usize,
    offset: usize,
}

struct Frame {
    signature: Signature,
    shapes: Vec<Option<ScalarPair>>,
    watches: BTreeMap<usize, usize>,
    sites: BTreeMap<usize, Site>,
}

impl Frame {
    // Reserve only once per typed home, even with many definitions. Exhaustion
    // leaves that component in the original banks, including at other bodies.
    fn budget(
        &self,
        program: &VerifiedCompactProgram,
        id: FunctionRef,
        graph: &mut Components,
        cancel: &CancellationToken,
    ) -> Result<(), Cancelled> {
        let body = &program.program.functions[id.index()];
        let extra = program.iteration(id).map_or(0, |p| p.locals().len());
        let mut locals = body.scalars.len() + extra;
        let mut outgoing = usize::from(body.max_out_scalars);
        let mut homes = vec![false; self.shapes.len()];
        let sig = self.signature;
        if graph.root(sig.params) != EXTERNAL {
            let count = program.flow(id).inputs[0] as usize;
            if locals + 2 * count + outgoing > MAX_BANK {
                graph.join(sig.params, EXTERNAL);
            } else {
                locals += 2 * count;
                homes[..count].fill(true);
            }
        }
        for (&i, site) in &self.sites {
            cancel.check()?;
            if graph.root(site.arguments) != EXTERNAL {
                if locals + site.offset > MAX_BANK {
                    graph.join(site.arguments, EXTERNAL);
                } else {
                    outgoing = outgoing.max(site.offset);
                }
            }
            if graph.root(site.value) == EXTERNAL {
                continue;
            }
            for slot in assign::slots(&program.flow(id).operands.operations[i]) {
                if !homes[slot] {
                    if locals + outgoing + 2 > MAX_BANK {
                        graph.join(site.value, EXTERNAL);
                        break;
                    }
                    locals += 2;
                    homes[slot] = true;
                }
            }
        }
        Ok(())
    }
}

pub(super) fn bind(
    program: &mut VerifiedCompactProgram,
    named: &HashSet<FunctionRef>,
    cancel: &CancellationToken,
) -> Result<(), Cancelled> {
    let mut graph = Components::new();
    let frames = analysis::analyze(program, named, &mut graph, cancel)?;
    for (&id, frame) in &frames {
        let id = FunctionRef::new(id);
        cancel.check()?;
        frame.budget(program, id, &mut graph, cancel)?;
    }
    for (id, frame) in frames {
        let id = FunctionRef::new(id);
        cancel.check()?;
        if let Some(plan) = frame.assign(program, id, &mut graph, cancel)? {
            program.groups.insert(id, plan);
        }
    }
    for reuse in &mut program.field_reuses {
        cancel.check()?;
        if let Some(plan) = program.groups.get(&reuse.function) {
            let extra = 2 * plan.params.len() as u16;
            let prefix = program.flow[reuse.function.index()].inputs[1] as u16 - extra;
            if reuse.source >= prefix {
                reuse.source += extra;
            }
        }
    }
    Ok(())
}
