//! Validate the whole storage path before a single commit. Only String input
//! may collect; its receiver remains rooted in the published banks.

use std::slice;

use kagari_exec::abi::representation::valid_scalar_bits;
use kagari_types::{scalar::BuiltinType, ty::TyKind};

use super::{
    Inspection, Result, frame_at,
    value::{Data, Node, Place, View},
};
use crate::{
    debugger::{DebugError, EditValue, InspectHandle, InspectReply},
    vm::{Execution, Fault, Returned},
};

// The actor cannot resume, reenter or collect between preparation and commit.
pub(in crate::vm) struct Edit {
    place: Place,
    value: Returned,
    next_base: Option<usize>,
}

impl Inspection<'_> {
    fn resolve_edit(&self, exec: &Execution<'_>, handle: InspectHandle) -> Result<Node> {
        let path = self.path(handle)?;
        if path.parked.is_some() {
            return Err(DebugError::ReadOnly);
        }
        let frame = frame_at(exec, path.depth)?;
        View::new(exec, frame, self.policy, self.interrupt).resolve(path, false)
    }

    pub(super) fn prepare_edit(
        &self,
        exec: &mut Execution<'_>,
        target: InspectHandle,
        input: EditValue,
    ) -> Result<Edit> {
        let node = self.resolve_edit(exec, target)?;
        let place = node.place.ok_or(DebugError::ReadOnly)?;
        let value = match (input, node.ty.kind()) {
            (EditValue::Scalar(text), TyKind::Builtin(kind)) => {
                Returned::Scalar(scalar(*kind, &text).ok_or(DebugError::TypeMismatch)?)
            }
            (EditValue::String(text), TyKind::Builtin(BuiltinType::String)) => {
                // The selected receiver stays reachable from the published frame.
                // GC is nonmoving and no callback or Script code runs during copy.
                Returned::Ref(
                    exec.snapshot_string(&text)
                        .map_err(|_| DebugError::Storage)?,
                )
            }
            (EditValue::Reference(source), _) => {
                let other = self.resolve_edit(exec, source)?;
                let Data::Ref(slot) = other.data else {
                    return Err(DebugError::TypeMismatch);
                };
                if other.ty != node.ty {
                    return Err(DebugError::TypeMismatch);
                }
                // Only immutable Strings can cross from an unauthorized home.
                // Even a root coordinate may belong to another frame or artifact.
                if other.place.is_none()
                    && !matches!(node.ty.kind(), TyKind::Builtin(BuiltinType::String))
                {
                    return Err(DebugError::ReadOnly);
                }
                Returned::Ref(slot)
            }
            _ => return Err(DebugError::TypeMismatch),
        };
        let next_base = if let Returned::Ref(slot) = value {
            // Retention follows opaque edges (including captures); ordinary
            // storage separately rejects direct and tuple-carried Host values.
            exec.check_reflected_store(value)
                .map_err(|error| match error {
                    Fault::Cancelled => DebugError::StaleStop,
                    _ => DebugError::Storage,
                })?;
            if matches!(place, Place::Field(..) | Place::Element(..)) {
                exec.reject_host_storage(slice::from_ref(&slot))
                    .map_err(|_| DebugError::Storage)?;
            }
            Some(
                self.base
                    .checked_add(self.paths.len())
                    .ok_or(DebugError::Budget)?,
            )
        } else {
            None
        };
        Ok(Edit {
            place,
            value,
            next_base,
        })
    }
}

impl Edit {
    pub(super) fn commit(
        self,
        exec: &mut Execution<'_>,
        inspection: &mut Inspection<'_>,
    ) -> Result<InspectReply> {
        let Self {
            place,
            value,
            next_base,
        } = self;
        // SAFETY: preparation proved the exact bank, receiver, type and Host
        // storage policy. No actor code or safepoint intervenes; keep the
        // ordinary bounds checks and barriers without repeating the graph walk.
        unsafe {
            match (place, value) {
                (Place::Scalar(at), Returned::Scalar(bits)) => exec.scratch.scalars[at] = bits,
                (Place::Ref(at), Returned::Ref(slot)) => exec.scratch.refs[at] = slot,
                (Place::Cell(cell), Returned::Scalar(bits)) => exec
                    .heap
                    .set_scalar(cell, 0, bits)
                    .map_err(|_| DebugError::Storage)?,
                (Place::Cell(cell), Returned::Ref(slot)) => exec
                    .heap
                    .set_ref(cell, 0, slot)
                    .map_err(|_| DebugError::Storage)?,
                (Place::Field(object, offset), value) => exec
                    .store_struct_field(object, offset, value, true)
                    .map_err(|_| DebugError::Storage)?,
                (Place::Element(array, index, storage), value) => exec
                    .store_array_element(array, index, value, storage, true)
                    .map_err(|_| DebugError::Storage)?,
                _ => return Err(DebugError::TypeMismatch),
            }
        }
        // A replaced edge can be reachable under many aliases. Invalidate the
        // entire coordinate generation rather than trying to enumerate aliases.
        if let Some(base) = next_base {
            inspection.base = base;
            inspection.paths.clear();
        }
        Ok(InspectReply::Updated)
    }
}

fn scalar(kind: BuiltinType, text: &str) -> Option<u64> {
    let bits = match kind {
        BuiltinType::Bool => u64::from(text.parse::<bool>().ok()?),
        BuiltinType::Char => u64::from(text.parse::<char>().ok()?),
        BuiltinType::F32 => {
            let value = text.parse::<f32>().ok()?;
            if !value.is_finite() {
                return None;
            }
            u64::from(value.to_bits())
        }
        BuiltinType::F64 => {
            let value = text.parse::<f64>().ok()?;
            if !value.is_finite() {
                return None;
            }
            value.to_bits()
        }
        _ => {
            let (min, max) = kind.integer_bounds()?;
            let value = text.parse::<i128>().ok()?;
            if !(min..=max).contains(&value) {
                return None;
            }
            value as u64
        }
    };
    valid_scalar_bits(kind, bits).then_some(bits)
}
