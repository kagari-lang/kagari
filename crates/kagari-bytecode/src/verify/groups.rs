//! Select by-value carriers from verified Compact after linking.
//! A local component needs a uniform home. Each direct caller can
//! independently use the callee's physical shape, or keep its managed
//! window and convert at the transfer. Only the latter edge pays.

mod analysis;
mod assign;
mod captures;
mod parking;
mod views;
mod windows;

use super::{
    VerifiedCompactProgram,
    lifetimes::{Components, EXTERNAL},
};
use crate::word::MAX_BANK;
use kagari_base::cancellation::{CancellationToken, Cancelled};
use kagari_exec::{ids::FunctionRef, layout::transport::GroupLayout};
use kagari_types::scalar::BuiltinType;
use std::collections::{BTreeMap, HashMap, HashSet};

/// Each group occupies adjacent scalar homes in component order. Only a staging
/// offset is relative to the outgoing bank. Call bases are absolute.
#[derive(Clone, Copy, Debug)]
pub enum Action {
    /// A scalar pair in a physical struct tail. Keep the receiver rooted.
    WideField {
        home: u32,
        offset: u16,
    },
    /// A physical constructor can compact the root window and
    /// interleave ordinary scalar inputs with expanded fields.
    RelocateStage {
        dst: u16,
    },
    /// The staging banks already match the physical tail.
    Window {
        base: u16,
        keep_refs: bool,
    },
    /// The cell stays rooted. Its payload is a complete scalar group.
    Cell {
        home: u32,
        width: u16,
    },
    /// Use the two contiguous scalar words starting at home for the element.
    WideArray {
        home: u32,
    },
    /// A sealed read defines both words. A store consumes both after the index.
    WideBuffer {
        base: Option<u16>,
        result: Option<u16>,
    },
    /// A contiguous sequence of tag and integer pairs in the scalar bank.
    WideLiteral {
        base: u16,
    },
    Make {
        mixed: bool,
        dst: u32,
        tag: u16,
        payload: u16,
        width: u16,
        base: Option<u16>,
    },
    Tuple {
        mixed: bool,
        dst: u32,
        width: u16,
    },
    Field {
        src: u32,
        dst: u32,
    },
    Copy {
        mixed: bool,
        dst: u32,
        src: u32,
        width: u16,
    },
    Stage {
        mixed: bool,
        offset: u16,
        src: u32,
        width: u16,
    },
    Tag {
        binary: bool,
        src: u32,
        dst: u32,
        expected: Option<u16>,
    },
    Payload {
        offset: u16,
        src: u32,
        dst: u32,
        tag: u16,
        width: u16,
    },
    RootField {
        src: u32,
        dst: u32,
    },
    RootPayload {
        src: u32,
        root: u32,
        dst: u32,
        tag: u16,
    },
    Call {
        keep_refs: bool,
        split_inputs: bool,
        managed: Option<FunctionRef>,
        base: Option<u16>,
        result: Option<u32>,
    },
    /// A managed return of a proved fieldless variant. The caller still
    /// receives its normal reference, with no backing object.
    ReturnEmpty {
        tag: u16,
    },
    Return {
        root: Option<u32>,
        src: u32,
    },
}

/// Physical additions to a verified body. Incoming words follow the
/// ordinary scalar prefix. Local words follow all other scalar locals.
#[derive(Debug, Default)]
pub struct Groups {
    result_roots: Vec<(u16, u16)>,
    params: Vec<GroupLayout>,
    capture_at: Option<u16>,
    param_words: u16,
    result: Option<GroupLayout>,
    locals: Vec<BuiltinType>,
    outgoing: u16,
    actions: BTreeMap<usize, Action>,
    uniform: BTreeMap<u16, (u16, GroupLayout)>,
}

impl Groups {
    /// Local scalar destinations paired with their original root homes.
    /// A frame can change these coordinates without changing its signature.
    pub fn result_roots(&self) -> &[(u16, u16)] {
        &self.result_roots
    }

    /// Scalar home of a watched reference local with a uniform representation.
    pub fn watch(&self, slot: u16) -> Option<(u16, GroupLayout)> {
        self.uniform.get(&slot).copied()
    }

    /// Groups belonging to direct user arguments. A generated closure
    /// supplies its own hidden prefix before all user arguments.
    pub fn params(&self) -> &[GroupLayout] {
        if self.capture_at.is_some() {
            &[]
        } else {
            &self.params
        }
    }

    /// Original scalar capture count when this insertion precedes user parameters.
    pub fn capture_at(&self) -> Option<u16> {
        self.capture_at
    }

    pub(crate) fn incoming(&self) -> &[GroupLayout] {
        &self.params
    }

    /// Scalar words inserted into the incoming bank.
    pub fn param_words(&self) -> u16 {
        self.param_words
    }

    pub fn result(&self) -> Option<GroupLayout> {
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
    // Keep ordinary roots in place. All groups form a single suffix.
    prefix: u16,
    capture_at: Option<u16>,
    managed_entry: bool,
    params: usize,
    result: usize,
    shape: Option<GroupLayout>,
}

#[derive(Default, Clone, Copy)]
struct Site {
    // Reads and writes share one representation for moves. A call result
    // is independent of how the caller staged its operands.
    value: usize,
    arguments: usize,
    // Required callee components for the argument window and result.
    target: [usize; 2],
    managed: Option<FunctionRef>,
    offset: usize,
    window_start: usize,
    retained_roots: u16,
}

#[derive(Default, Clone)]
struct Frame {
    signature: Signature,
    shapes: Vec<Option<GroupLayout>>,
    uniform: BTreeMap<usize, usize>,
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
            let mut words = 0;
            let first = usize::from(sig.prefix);
            for shape in &self.shapes[first..count] {
                cancel.check()?;
                words += shape.expect("grouped parameter").width();
            }
            if locals + words + outgoing > MAX_BANK {
                graph.join(sig.params, EXTERNAL);
            } else {
                locals += words;
                homes[first..count].fill(true);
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
                if !homes[slot]
                    && let Some(shape) = self.shapes[slot]
                {
                    let width = shape.width();
                    if locals + outgoing + width > MAX_BANK {
                        graph.join(site.value, EXTERNAL);
                        break;
                    }
                    locals += width;
                    homes[slot] = true;
                }
            }
        }
        Ok(())
    }
}

// Calls impose one-way requirements. If a callee must use managed
// transport, keep its callers on that ABI too. A caller with a storage
// constraint can never disable a sibling. Propagate each disabled node
// once, even for mutually recursive calls and long forwarding chains.
fn propagate(
    frames: &BTreeMap<usize, Frame>,
    graph: &mut Components,
    cancel: &CancellationToken,
) -> Result<(), Cancelled> {
    let mut users = HashMap::<usize, Vec<usize>>::new();
    for frame in frames.values() {
        cancel.check()?;
        for site in frame.sites.values() {
            cancel.check()?;
            for (source, dest) in site.target.into_iter().zip([site.arguments, site.value]) {
                if source != EXTERNAL && dest != EXTERNAL {
                    let source = graph.root(source);
                    let dest = graph.root(dest);
                    if source != dest && dest != EXTERNAL {
                        users.entry(source).or_default().push(dest);
                    }
                }
            }
        }
    }
    let mut pending = vec![EXTERNAL];
    while let Some(id) = pending.pop() {
        cancel.check()?;
        if let Some(edges) = users.remove(&id) {
            for user in edges {
                cancel.check()?;
                if graph.root(user) != EXTERNAL {
                    graph.join(user, EXTERNAL);
                    pending.push(user);
                }
            }
        }
    }
    Ok(())
}

pub(super) fn bind(
    program: &mut VerifiedCompactProgram,
    named: &HashSet<FunctionRef>,
    has_buffer: bool,
    cancel: &CancellationToken,
) -> Result<(), Cancelled> {
    let mut graph = Components::new();
    let mut frames = analysis::analyze(program, named, has_buffer, &mut graph, cancel)?;
    for (&id, frame) in &frames {
        let id = FunctionRef::new(id);
        cancel.check()?;
        frame.budget(program, id, &mut graph, cancel)?;
    }
    propagate(&frames, &mut graph, cancel)?;
    views::select(program, &mut frames, &mut graph, cancel)?;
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
            let extra = plan.param_words;
            let prefix = plan
                .capture_at
                .unwrap_or(program.flow[reuse.function.index()].inputs[1] as u16 - extra);
            if reuse.source >= prefix {
                reuse.source += extra;
            }
        }
    }
    Ok(())
}
