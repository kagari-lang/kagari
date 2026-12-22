//! Automatic Debug traverses only type-checked value payloads. The frame
//! retains every edge until the walk finishes. No script runs or GC occurs
//! while a tail is borrowed. Publication uses the normal string boundary.

use super::{FormatBuffer, write_debug_string, write_scalar};
use crate::{
    code::aggregate::AggregateContracts,
    vm::{
        CallFrame, Execution, Fault, Returned,
        aggregate::{enum_tag, read_tail_element},
    },
};
use kagari_bytecode::verify::layout::field_position;
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

impl Execution<'_> {
    pub(super) fn write_aggregate(
        &self,
        output: &mut FormatBuffer<'_>,
        frame: CallFrame,
        source: u32,
    ) -> Result<(), Fault> {
        let ty = self.body(frame).debug_operand(source);
        let root = self.scratch.refs[frame.ref_base as usize + source as usize];
        let contracts = &self.frame_lease(frame).descriptors.aggregates;
        self.write_debug_value(output, contracts, ty, Returned::Ref(root), 0)
    }

    fn write_debug_value(
        &self,
        output: &mut FormatBuffer<'_>,
        contracts: &AggregateContracts,
        ty: &Ty,
        value: Returned,
        depth: usize,
    ) -> Result<(), Fault> {
        if depth > 64 {
            return Err(Fault::StringFormatLimit);
        }
        self.check_cancel()?;
        let root = match (ty.kind(), value) {
            (TyKind::Builtin(BuiltinType::String), Returned::Ref(root)) => {
                return write_debug_string(output, self.string_input(root)?).map_err(|_| {
                    output
                        .failed
                        .take()
                        .unwrap_or(Fault::InvalidAggregateLayout)
                });
            }
            (TyKind::Builtin(kind), Returned::Scalar(bits)) => {
                return write_scalar(output, *kind, bits, true).map_err(|_| {
                    output
                        .failed
                        .take()
                        .unwrap_or(Fault::InvalidAggregateLayout)
                });
            }
            (_, Returned::Ref(root)) => root,
            _ => return Err(Fault::InvalidAggregateLayout),
        };
        let mut single = None;
        let fields = match ty.kind() {
            TyKind::Tuple(fields) => fields.as_slice(),
            TyKind::Enum(instance) => {
                let layout = contracts
                    .enumeration(ty)
                    .map_err(|_| Fault::InvalidAggregateLayout)?;
                let direct = layout.storage.direct_tag();
                // SAFETY: the active frame roots the verified enum, including
                // all recursively selected children. This walk cannot collect.
                let tag = unsafe { enum_tag(self.heap, root, direct) }?;
                let variant = layout
                    .variants
                    .get(usize::from(tag))
                    .ok_or(Fault::InvalidAggregateLayout)?;
                output.append(
                    instance
                        .declaration
                        .name()
                        .ok_or(Fault::InvalidAggregateLayout)?,
                )?;
                output.append("::")?;
                output.append(
                    variant
                        .declaration
                        .name()
                        .ok_or(Fault::InvalidAggregateLayout)?,
                )?;
                if variant.payload.is_empty() {
                    return Ok(());
                }
                single = if direct == Some(tag) {
                    Some(root)
                } else if let Some(child) = layout.storage.nested_child(tag) {
                    Some(
                        root.nested_payload(tag, child)
                            .ok_or(Fault::InvalidAggregateLayout)?,
                    )
                } else {
                    None
                };
                variant.payload.as_slice()
            }
            // Object internals and host addresses are not public fields.
            TyKind::Struct(name) | TyKind::ValueStruct(name) | TyKind::NativeObject(name) => {
                output.append(
                    name.declaration
                        .name()
                        .ok_or(Fault::InvalidAggregateLayout)?,
                )?;
                return output.append(" { .. }");
            }
            TyKind::Function { .. } => return output.append("<function>"),
            TyKind::Trait(_) => return output.append("<interface>"),
            TyKind::Host(_) => return output.append("<host>"),
            TyKind::Array(_) => return output.append("[..]"),
            TyKind::Range(..) => return output.append("<range>"),
            _ => return Err(Fault::InvalidAggregateLayout),
        };
        output.append("(")?;
        let mut counts = [0; 2];
        for (index, field) in fields.iter().enumerate() {
            if index != 0 {
                output.append(", ")?;
            }
            let value = if let Some(child) = single {
                Returned::Ref(child)
            } else {
                let (bank, offset) = field_position(&mut counts, field);
                // SAFETY: the tag and declaration above select the exact
                // tuple or active enum tail in this retained code lease.
                unsafe { read_tail_element(self.heap, root, bank, offset) }?
                    .ok_or(Fault::InvalidAggregateLayout)?
            };
            self.write_debug_value(output, contracts, field, value, depth + 1)?;
        }
        if fields.len() == 1 && matches!(ty.kind(), TyKind::Tuple(_)) {
            output.append(",")?;
        }
        output.append(")")
    }
}
