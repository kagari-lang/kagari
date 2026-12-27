//! Select by-value carriers from verified Compact after linking.
//! A local component needs a uniform home. Each direct caller can
//! independently use the callee's physical shape, or keep its managed
//! window and convert at the transfer. Only the latter edge pays.

mod analysis;
mod assign;
mod captures;
mod windows;

use super::{
    VerifiedCompactProgram,
    lifetimes::{Components, EXTERNAL},
};
use crate::word::MAX_BANK;
use kagari_base::cancellation::{CancellationToken, Cancelled};
use kagari_exec::{
    ids::FunctionRef,
    jit::ComponentHome,
    layout::{storage::Product, transport::GroupLayout},
};
use kagari_types::{scalar::BuiltinType, ty::Ty};
use std::{
    collections::{BTreeMap, HashMap, HashSet},
    sync::Arc,
};

/// Direct array accesses need a field offset for every scalar. A transparent
/// wrapper can share its child's flat recipe, but not its declared fields.
pub(crate) fn flat_product<'a>(
    program: &'a VerifiedCompactProgram,
    element: &Ty,
) -> Option<&'a Arc<Product>> {
    let layout = program.storage_layouts().shared_product(element)?;
    (layout.words() != 0
        && u16::try_from(layout.words()).is_ok()
        && layout.scalar_fields().is_some())
    .then_some(layout)
}

/// Each group occupies adjacent scalar homes in component order. Only a staging
/// offset is relative to the outgoing bank. Call bases are absolute.
#[derive(Clone, Copy, Debug)]
pub enum Action {
    /// One inline field in a physical struct tail. Keep the receiver rooted.
    FieldGroup {
        home: u32,
        layout: GroupLayout,
        offset: u16,
    },
    /// The staging banks already match the physical tail.
    Window {
        base: u16,
        keep_refs: bool,
    },
    /// The cell stays rooted. Its payload is a complete scalar group.
    Cell {
        home: u32,
        layout: GroupLayout,
    },
    /// A complete scalar group starting at home.
    ArrayGroup {
        home: u32,
        layout: GroupLayout,
    },
    /// The sealed call stages the element after the index on writes.
    BufferGroup {
        base: Option<u16>,
        result: Option<ComponentHome>,
    },
    /// A contiguous sequence of complete elements in the scalar bank.
    ArrayLiteral {
        base: u16,
        local_words: Option<u16>,
    },
    Make {
        mixed: bool,
        dst: u32,
        tag: u16,
        payload: u16,
        width: u16,
    },
    Fields {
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
    /// A direct, interface or ordinary Native call can request a component reply.
    /// The Compact result always supplies its canonical managed home.
    Call {
        base: Option<u16>,
        result: Option<ComponentHome>,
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
    pub(crate) homes: Vec<ComponentHome>,
    params: Vec<GroupLayout>,
    capture_at: Option<u16>,
    param_words: u16,
    result: Option<GroupLayout>,
    locals: Vec<BuiltinType>,
    outgoing: u16,
    actions: BTreeMap<usize, Action>,
}

impl Groups {
    /// Original scalar capture count when this insertion precedes user parameters.
    pub fn capture_at(&self) -> Option<u16> {
        self.capture_at
    }

    pub fn incoming(&self) -> &[GroupLayout] {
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

/// Demand independent of the direct call graph. A dynamic supplier can
/// serve both managed and grouped consumers, including retained callers.
#[derive(Default, Clone, Copy, PartialEq, Eq)]
enum EntryDemand {
    #[default]
    DirectOnly,
    Interface,
}

#[derive(Default, Clone, Copy)]
struct Signature {
    // Keep ordinary roots in place. All groups form a single suffix.
    prefix: u16,
    capture_at: Option<u16>,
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
    offset: usize,
    window_start: usize,
    retained_roots: u16,
    buffer: bool,
}

#[derive(Default, Clone)]
struct Frame {
    signature: Signature,
    shapes: Vec<Option<GroupLayout>>,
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
    let frames = analysis::analyze(program, named, has_buffer, &mut graph, cancel)?;
    for (&id, frame) in &frames {
        let id = FunctionRef::new(id);
        cancel.check()?;
        frame.budget(program, id, &mut graph, cancel)?;
    }
    propagate(&frames, &mut graph, cancel)?;
    for (id, frame) in frames {
        let id = FunctionRef::new(id);
        cancel.check()?;
        if let Some(plan) = frame.assign(program, id, &mut graph, cancel)? {
            program.groups.insert(id, plan);
        }
    }
    Ok(())
}
