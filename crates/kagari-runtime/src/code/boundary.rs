//! Synchronous native entry and callback metadata. Only a transfer can
//! need a different scalar position. The VM dispatch stream never does.
use super::{ExecPc, LinkError, PreparedFunc, control::Projection, frame::FrameLayout, poll};
use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{
    program::CompactFunction,
    verify::groups::{Action, Groups},
    word::{DecodedInstruction, Operands, read::PreparedInstruction},
};
use kagari_exec::{jit::ComponentHome, layout::transport::GroupLayout, roots::LocalRoots};
use std::sync::Arc;

#[derive(Debug)]
struct Site {
    ordinal: u32,
    relocated: Option<PreparedInstruction>,
    transfer: Option<Action>,
}

/// An entry owns only its native bank bounds and sparse C transfer sites.
/// Ordinary script selection always resolves the original body.
#[derive(Debug)]
pub(crate) struct Boundary {
    pub(crate) inputs: Arc<[GroupLayout]>,
    pub(crate) capture: Option<u16>,
    pub(crate) words: usize,
    pub(crate) result: Option<GroupLayout>,
    pub(crate) locals: usize,
    pub(crate) extent: usize,
    pub(crate) roots: Option<Arc<LocalRoots>>,
    sites: Box<[Site]>,
    // A grouped caller can outlive its original callee. Keep only the
    // immutable argument shapes it staged, shared by sites using that ABI.
    call_inputs: Box<[(u32, Arc<[GroupLayout]>)]>,
}

impl Boundary {
    pub(super) fn prepare(
        groups: &Groups,
        body: &CompactFunction,
        decoded: &[DecodedInstruction],
        frame: &FrameLayout,
        projection: &Projection,
        roots: Option<Arc<LocalRoots>>,
        cancel: &CancellationToken,
    ) -> Result<Box<Self>, LinkError> {
        let words = usize::from(groups.param_words());
        let locals = frame.locals() + words + groups.locals().len();
        let mut sites = Vec::new();
        for (ordinal, &op) in decoded.iter().enumerate() {
            poll(cancel)?;
            let transfer = groups.action(ordinal).filter(|action| {
                matches!(
                    action,
                    Action::Call { .. }
                        | Action::ArrayGroup { .. }
                        | Action::BufferGroup { .. }
                        | Action::FieldGroup { .. }
                        | Action::ArrayLiteral { .. }
                        | Action::Window { .. }
                        | Action::Payload { .. }
                        | Action::RootPayload { .. }
                        | Action::Cell { .. }
                )
            });
            let original = projection.record(ExecPc(ordinal as u32));
            let mut relocated = original;
            if words != 0 && original.opcode() == op.opcode {
                let insertion = groups.capture_at().map_or(frame.scalar_params, usize::from);
                relocated.shift_native_inputs(op, insertion, body.scalars.len(), words);
            }
            // shift_native_inputs restores decoded coordinates, including
            // a pre-iteration outgoing base. Relocate that window once.
            let prefix = if words != 0 && original.opcode() == op.opcode {
                body.scalars.len()
            } else {
                frame.locals()
            };
            let start = prefix + words;
            relocated.relocate_scalar_window(
                start..start + usize::from(body.max_out_scalars),
                locals - start,
            );
            if transfer.is_some() || original != relocated {
                sites.push(Site {
                    ordinal: ordinal as u32,
                    relocated: (original != relocated).then_some(relocated),
                    transfer,
                });
            }
        }
        Ok(Box::new(Self {
            inputs: groups.incoming().into(),
            capture: groups.capture_at(),
            words,
            result: groups.result(),
            locals,
            extent: locals + usize::from(groups.outgoing()),
            roots,
            sites: sites.into(),
            call_inputs: Box::default(),
        }))
    }

    /// Bind the sparse grouped calls while decoded targets still name the
    /// original batch. A prepared direct operand already names a stable slot.
    pub(super) fn bind_calls(
        bodies: &mut [PreparedFunc],
        caller: usize,
        decoded: &[DecodedInstruction],
        cancel: &CancellationToken,
    ) -> Result<(), LinkError> {
        let boundary = bodies[caller].boundary.as_ref().expect("grouped caller");
        let mut inputs = Vec::new();
        for site in &boundary.sites {
            poll(cancel)?;
            if !matches!(site.transfer, Some(Action::Call { base: Some(_), .. })) {
                continue;
            }
            let Operands::CallDirect { target, .. } = decoded[site.ordinal as usize].operands
            else {
                unreachable!("only local direct targets supply grouped arguments");
            };
            let target = bodies[target as usize]
                .boundary
                .as_ref()
                .expect("grouped target");
            inputs
                .try_reserve(1)
                .map_err(|_| LinkError::Allocation("grouped call inputs"))?;
            inputs.push((site.ordinal, Arc::clone(&target.inputs)));
        }
        bodies[caller]
            .boundary
            .as_mut()
            .expect("grouped caller")
            .call_inputs = inputs.into();
        Ok(())
    }

    pub(crate) fn parameters(&self) -> &[GroupLayout] {
        if self.capture.is_some() {
            &[]
        } else {
            &self.inputs
        }
    }

    fn site(&self, pc: ExecPc) -> Option<&Site> {
        self.sites
            .binary_search_by_key(&pc.0, |s| s.ordinal)
            .ok()
            .map(|i| &self.sites[i])
    }
}

impl PreparedFunc {
    pub(super) fn transport(&self) -> (&[GroupLayout], Option<GroupLayout>) {
        self.boundary
            .as_ref()
            .map_or((&[][..], None), |b| (b.parameters(), b.result))
    }

    /// Logical prefix lengths followed by the stored component suffix.
    /// A mixed capture retains its root at the original reference index.
    pub(crate) fn stored_captures(&self) -> Option<(usize, usize, &[GroupLayout])> {
        let boundary = self.boundary.as_deref()?;
        let at = usize::from(boundary.capture?);
        let kept = if boundary.inputs.first()?.has_root() {
            boundary.inputs.len()
        } else {
            0
        };
        let refs = self.closure_captures?[0].checked_sub(kept)?;
        Some((refs, at, &boundary.inputs))
    }

    pub(crate) fn cell_storage(&self, pc: ExecPc) -> Option<GroupLayout> {
        match self.boundary.as_deref()?.site(pc)?.transfer? {
            Action::Cell { layout, .. } => Some(layout),
            _ => None,
        }
    }

    pub(crate) fn native_site(&self, pc: ExecPc) -> (PreparedInstruction, Option<Action>) {
        let site = self.boundary.as_deref().and_then(|b| b.site(pc));
        (
            site.and_then(|s| s.relocated)
                .unwrap_or_else(|| self.record(pc).without_components()),
            site.and_then(|s| s.transfer),
        )
    }

    pub(crate) fn native_inputs(&self, pc: ExecPc) -> Option<&[GroupLayout]> {
        let inputs = &self.boundary.as_ref()?.call_inputs;
        let index = inputs
            .binary_search_by_key(&pc.0, |(ordinal, _)| *ordinal)
            .ok()?;
        Some(&inputs[index].1)
    }

    /// Complete native destination, including the old root retained
    /// across a collecting call until every new component is checked.
    pub(crate) fn native_output(&self, pc: ExecPc) -> Option<ComponentHome> {
        match self.boundary.as_deref()?.site(pc)?.transfer? {
            Action::Call { result, .. } => result,
            _ => None,
        }
    }

    pub(crate) fn native_locals(&self) -> usize {
        self.boundary
            .as_ref()
            .map_or(self.local_scalars, |b| b.locals)
    }

    pub(crate) fn native_extent(&self) -> usize {
        self.boundary
            .as_ref()
            .map_or(self.bank_extents[1], |b| b.extent)
    }

    pub(crate) fn native_result(&self) -> Option<GroupLayout> {
        self.boundary.as_ref()?.result
    }
}
