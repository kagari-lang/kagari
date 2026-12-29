//! Physical call placement shared by local and installed targets.
use super::{CallSite, ClosureInputs, DirectCall, JitSlot};

impl CallSite {
    /// Check physical ingress and outgoing placement for a verified local
    /// or linked target. An incompatible window keeps the ordinary call.
    pub fn direct(
        self,
        [ref_locals, scalar_locals]: [usize; 2],
        target: u32,
        captures: Option<ClosureInputs>,
        scalar_receiver: bool,
        [refs, scalars]: [u32; 2],
        group: Option<(usize, bool)>,
    ) -> Option<DirectCall> {
        // A semantic signature can also identify a closure with a different
        // physical ingress. Its captures precede the entire explicit window.
        if refs != u32::from(self.args.roots) + captures.map_or(0, |c| u32::from(c.refs))
            || scalars
                != u32::from(self.args.scalars.count) + captures.map_or(0, |c| u32::from(c.scalars))
            || group
                != match self.result {
                    JitSlot::Group(ids, root) => Some((ids.width(), root.is_some())),
                    _ => None,
                }
        {
            return None;
        }
        let mut args = self.args;
        args.ref_base = placement(args.roots, args.ref_base, ref_locals)?;
        args.scalars.base = placement(args.scalars.count, args.scalars.base, scalar_locals)?;
        if captures.is_some() && args.roots != 0 && !args.deferred {
            return None;
        }
        Some(DirectCall {
            scalar_receiver,
            slot: None,
            captures,
            args,
            pc: self.pc as usize,
            target: target as usize,
            result: self.result,
        })
    }
}

/// An empty user window starts after all projected locals, even when
/// the callee has a hidden prefix. Preserve nonempty bases for replay.
fn placement(users: u16, wire: u16, locals: usize) -> Option<u16> {
    let locals = u16::try_from(locals).ok()?;
    let base = if users == 0 { locals } else { wire };
    (base >= locals).then_some(base)
}
