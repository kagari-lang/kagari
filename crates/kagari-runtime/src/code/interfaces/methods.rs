//! The application in a box survives adoption. The method addresses do
//! not. Link the verified rows to this image's private leaf exports.
use super::{InterfaceTables, InterfaceTarget};
use crate::code::{
    ActiveSlot, BodyIndex, ClosureTarget, LinkError, PreparedFunc, compiled::CompiledCode, poll,
};
use kagari_base::cancellation::CancellationToken;
use kagari_exec::{
    abi::{native_call::EXECUTION_CANCELLATION, representation::SlotBank},
    jit::{JitBody, JitEntry, JitLeafBinding},
};

#[derive(Default)]
pub(in crate::code) struct MethodPlan {
    rows: Vec<usize>,
    bodies: Vec<Option<BodyIndex>>,
}

#[derive(Debug, Default)]
pub(crate) struct MethodTable {
    pub(crate) rows: Box<[usize]>,
    pub(crate) targets: Box<[JitLeafBinding]>,
    pub(crate) peak: usize,
}

impl MethodPlan {
    pub(in crate::code) fn link(
        tables: &InterfaceTables,
        slots: &[ActiveSlot],
        bodies: &[PreparedFunc],
        projected: &mut [Option<JitBody>],
        cancel: &CancellationToken,
    ) -> Result<Self, LinkError> {
        let mut plan = Self::default();
        if projected.is_empty() || EXECUTION_CANCELLATION {
            return Ok(plan);
        }
        for app in &tables.applications {
            poll(cancel)?;
            plan.rows.push(plan.bodies.len());
            for &target in &app.targets {
                poll(cancel)?;
                let body = match target {
                    InterfaceTarget::Script(ClosureTarget::Named(slot)) => {
                        Some(slots[slot.index()].body)
                    }
                    InterfaceTarget::Script(ClosureTarget::Exact(body)) => Some(body),
                    InterfaceTarget::Native(_) => None,
                };
                plan.bodies.push(body.filter(|index| {
                    let wire = index.index() as usize;
                    // A concrete reference receiver is already the first
                    // carrier of the private ABI. Scalars need adaptation.
                    if SlotBank::for_value(&bodies[wire].signature.params[0]) != SlotBank::Ref {
                        return false;
                    }
                    if let Some(body) = &mut projected[wire] {
                        body.export_leaf = true;
                        return true;
                    }
                    false
                }));
            }
        }
        Ok(plan)
    }

    pub(in crate::code) fn bind(
        self,
        code: &CompiledCode,
        cancel: &CancellationToken,
    ) -> Result<MethodTable, LinkError> {
        let CompiledCode::Jit(image) = code else {
            return Ok(MethodTable::default());
        };
        let mut targets = Vec::with_capacity(self.bodies.len());
        let mut peak = None;
        for index in self.bodies {
            poll(cancel)?;
            let entry = index.and_then(|id| {
                let body = id.index();
                let (function, stack) = image.entry(body as usize).and_then(JitEntry::leaf)?;
                peak = peak.max(Some(stack));
                Some(JitLeafBinding {
                    function: Some(function),
                    body,
                })
            });
            targets.push(entry.unwrap_or_default());
        }
        let Some(peak) = peak else {
            return Ok(MethodTable::default());
        };
        Ok(MethodTable {
            rows: self.rows.into_boxed_slice(),
            targets: targets.into_boxed_slice(),
            peak,
        })
    }
}
