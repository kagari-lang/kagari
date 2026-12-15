//! Read live receivers from rooted outgoing windows. Misses occur before
//! clearing any staged roots and resume at the caller's original call PC.
use super::{BodyLowering, displacement};
use crate::internal_error;
use cranelift_codegen::ir::{self, InstBuilder, types};
use kagari_codegen::diagnostic::BackendCompileError;
use kagari_exec::{
    abi::representation::ValueType,
    jit::{BankArgs, FieldShape, InlineBody, InlineCall, Prefix, Transfer},
};

impl BodyLowering<'_> {
    pub(in crate::jit::compact::lower) fn bank_value(
        &mut self,
        site: &InlineCall,
        args: &BankArgs,
        miss: ir::Block,
    ) -> Result<(), BackendCompileError> {
        if let InlineBody::Fresh {
            scalars,
            ordinal,
            root,
            result,
            ..
        } = site.body
        {
            let operand = self.scalar_input(scalars, ordinal)?;
            let (ty, value) = self.argument(operand)?;
            // Elision kills one local, independent of outgoing staging.
            let null = self.builder.ins().iconst(self.pointer, 0);
            self.store_root(root, null)?;
            self.write(result, ty, value)?;
        } else if let InlineBody::Forward { src, result } = site.body {
            let (ty, value) = self.read(src)?;
            self.write(result, ty, value)?;
        } else if let InlineBody::Field {
            receiver,
            layout,
            transfer,
        } = site.body
        {
            if layout.shape != FieldShape::Struct {
                return Err(internal_error("invalid inline field shape"));
            }
            let offset = displacement(layout, transfer)?;
            let object = match args.prefix {
                Prefix::Interface {
                    receiver: local,
                    scalar: false,
                } if receiver == 0 => {
                    // Every selected method reads parameter zero as a
                    // concrete Struct with this exact field layout.
                    let boxed = self.load_root(local)?;
                    self.prefix_word(boxed, 0)
                }
                _ => {
                    let hidden = u32::from(matches!(
                        args.prefix,
                        Prefix::Interface { scalar: false, .. }
                    ));
                    let index = receiver - hidden;
                    let source = if args.sources.is_empty() {
                        u32::from(args.inputs.ref_base) + index
                    } else {
                        *args
                            .sources
                            .get(index as usize)
                            .ok_or_else(|| internal_error("invalid receiver index"))?
                    };
                    self.load_root(source)?
                }
            };
            match transfer {
                Transfer::ReadScalar(dst) => {
                    let bits = self.payload_load(types::I64, object, offset);
                    self.write_bits(dst, bits)?;
                }
                Transfer::WriteScalar(src) => {
                    let index = src
                        .try_into()
                        .map_err(|_| internal_error("invalid store source"))?;
                    let bits = self.bank_parameter(args, index, ValueType::U64)?;
                    // Last fallible guard precedes this sole visible effect.
                    self.payload_store(object, offset, bits);
                }
                _ => {
                    return Err(internal_error(
                        "unexpected reference transfer in inline call",
                    ));
                }
            }
        } else {
            let (ty, value) = self.inline_value(site, miss, |this, index| {
                let ty = *args
                    .types
                    .get(usize::from(index))
                    .ok_or_else(|| internal_error("unknown bank argument"))?;
                Ok((ty, this.bank_parameter(args, index, ty)?))
            })?;
            let result = site
                .result()
                .ok_or_else(|| internal_error("missing banked result"))?;
            self.write(result, ty, value)?;
        }
        self.retire_staged()
    }

    // Stores request a packed carrier. Inline arithmetic uses the typed
    // scalar directly, including values captured before a local changed.
    fn bank_parameter(
        &mut self,
        args: &BankArgs,
        index: u16,
        ty: ValueType,
    ) -> Result<ir::Value, BackendCompileError> {
        let prefix = match args.prefix {
            Prefix::Closure { receiver, scalars } => Some((receiver, scalars)),
            Prefix::Interface {
                receiver,
                scalar: true,
            } => Some((receiver, 1)),
            _ => None,
        };
        let index = match prefix {
            Some((receiver, count)) if index < u16::from(count) => {
                let owner = self.load_root(receiver)?;
                let bits = self.prefix_word(owner, index);
                return self.unpack_scalar(ty, bits);
            }
            Some((_, count)) => index - u16::from(count),
            None => index,
        };
        let operand = self.scalar_input(args.inputs.scalars, index)?;
        let (actual, value) = self.argument(operand)?;
        if actual == ty {
            return Ok(value);
        }
        let bits = self.pack_scalar(actual, value);
        self.unpack_scalar(ty, bits)
    }
}
