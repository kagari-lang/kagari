//! Retire dead locals in a published caller after transferring its arguments.
use super::{CallFrame, Scratch};
use crate::{
    code::{BodyIndex, PreparedFunc},
    heap::GcSlot,
};
use kagari_exec::{
    jit::JitImage,
    roots::{LocalRoots, Point},
};

pub(super) fn local_roots(image: Option<&JitImage>, body: BodyIndex) -> Option<&LocalRoots> {
    image?
        .entry(body.index() as usize)?
        .local_roots()
        .map(AsRef::as_ref)
}

pub(super) fn clear_dead(locals: &mut [GcSlot], roots: &LocalRoots, point: Point) {
    for (slots, live) in locals.chunks_mut(64).zip(roots.masks(point)) {
        for (bit, slot) in slots.iter_mut().enumerate() {
            if live & (1 << bit) == 0 {
                *slot = GcSlot::NULL;
            }
        }
    }
}

/// A map for an already published frame. It carries no bank pointer
/// because admitting a child can move either bank.
#[derive(Clone, Copy)]
pub(super) struct ShadowRoots<'a> {
    roots: Option<&'a LocalRoots>,
    start: u32,
    point: Point,
}

impl<'a> ShadowRoots<'a> {
    pub(super) fn native(image: Option<&'a JitImage>, frame: CallFrame, point: Point) -> Self {
        Self {
            roots: local_roots(image, frame.body),
            start: frame.ref_base,
            point,
        }
    }

    pub(super) fn suspend(caller: CallFrame, body: &'a PreparedFunc, scratch: &mut Scratch) {
        if let Some(roots) = &body.call_roots {
            let pc = body.word_pc(caller.pc) as u32;
            Self {
                roots: Some(roots),
                start: caller.ref_base,
                point: Point::suspended(pc),
            }
            .apply(scratch);
        }
    }

    pub(super) fn apply(self, scratch: &mut Scratch) {
        if let Some(roots) = self.roots {
            let start = self.start as usize;
            clear_dead(
                &mut scratch.refs[start..start + roots.locals],
                roots,
                self.point,
            );
        }
    }
}
