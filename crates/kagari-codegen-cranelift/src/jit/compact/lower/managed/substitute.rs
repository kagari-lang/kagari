//! Read live receivers from rooted outgoing windows. Misses occur before
//! clearing any staged roots and resume at the caller's original call PC.
use super::{BodyLowering, displacement};
use crate::internal_error;
use cranelift_codegen::ir::{self, InstBuilder, MemFlagsData, condcodes::IntCC, types};
use kagari_codegen::diagnostic::BackendCompileError;
use kagari_exec::{
    abi::representation::ValueType,
    heap,
    jit::{BankArgs, FieldShape, InlineBody, InlineCall, Prefix, Transfer},
};

impl BodyLowering<'_> {
    pub(in crate::jit::compact::lower) fn bank_value(
        &mut self,
        site: &InlineCall,
        args: &BankArgs,
        miss: ir::Block,
    ) -> Result<(), BackendCompileError> {
        if let InlineBody::Forward { src, result } | InlineBody::Fresh { src, result, .. } =
            site.body
        {
            if let InlineBody::Fresh { root, .. } = site.body {
                // Elision kills one local, independent of outgoing staging.
                let null = self.builder.ins().iconst(self.pointer, 0);
                self.store_root(root, null)?;
            }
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
                    let ptr = self.interface_receiver(local, false, miss)?;
                    self.require_object(ptr, miss);
                    ptr
                }
                _ => {
                    let hidden = u32::from(matches!(
                        args.prefix,
                        Prefix::Interface { scalar: false, .. }
                    ));
                    let index = receiver - hidden;
                    let source = if args.sources.is_empty() {
                        args.ref_base + index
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
                    let bits = self.field_word(object, offset);
                    self.write_bits(dst, bits)?;
                }
                Transfer::WriteScalar(src) => {
                    let index = src
                        .try_into()
                        .map_err(|_| internal_error("invalid store source"))?;
                    let bits = self.bank_parameter(args, index, miss, ValueType::U64)?;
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
                Ok((ty, this.bank_parameter(args, index, miss, ty)?))
            })?;
            let result = site
                .result()
                .ok_or_else(|| internal_error("missing banked result"))?;
            self.write(result, ty, value)?;
        }
        self.retire_inline()
    }

    // Stores request the packed U64 carrier. Inline arithmetic requests
    // the parameter type, so deferred locals can stay in their SSA form.
    fn bank_parameter(
        &mut self,
        args: &BankArgs,
        index: u16,
        miss: ir::Block,
        ty: ValueType,
    ) -> Result<ir::Value, BackendCompileError> {
        let hidden = match args.prefix {
            Prefix::Closure { receiver, scalars } => {
                if index < u16::from(scalars) {
                    // The exact constructor has only scalar captures.
                    let ptr = self.load_root(receiver)?;
                    let bits = self.builder.ins().load(
                        types::I64,
                        MemFlagsData::trusted(),
                        ptr,
                        heap::HEADER + 8 * i32::from(index),
                    );
                    return self.unpack_scalar(ty, bits);
                }
                u32::from(scalars)
            }
            Prefix::Interface {
                receiver,
                scalar: true,
            } => {
                if index == 0 {
                    let bits = self.interface_receiver(receiver, true, miss)?;
                    return self.unpack_scalar(ty, bits);
                }
                1
            }
            _ => 0,
        };
        let index = u32::from(index) - hidden;
        let bits = if args.sources.is_empty() {
            self.load_staged(&mut None, args.scalar_base + index)?
        } else {
            let slot = args
                .sources
                .get(usize::from(args.root_sources) + index as usize)
                .ok_or_else(|| internal_error("invalid scalar argument"))?;
            let (actual, value) = self.read(*slot)?;
            if actual == ty {
                return Ok(value);
            }
            self.pack_scalar(actual, value)
        };
        self.unpack_scalar(ty, bits)
    }

    fn interface_receiver(
        &mut self,
        receiver: u32,
        scalar: bool,
        miss: ir::Block,
    ) -> Result<ir::Value, BackendCompileError> {
        let ptr = self.object(receiver, miss)?;
        // The verified constructor fixes the application or all applications
        // give the same plan. The aux word is a lineage-local ID.
        let header = self
            .builder
            .ins()
            .load(types::I32, MemFlagsData::trusted(), ptr, 0);
        let shape = self.builder.ins().ushr_imm_u(header, 8);
        let expected = i64::from(heap::INTERFACE)
            | if scalar {
                i64::from(heap::INTERFACE_SCALAR) << 8
            } else {
                0
            };
        let valid = self.builder.ins().icmp_imm_u(IntCC::Equal, shape, expected);
        self.require(valid, miss);
        Ok(self
            .builder
            .ins()
            .load(types::I64, MemFlagsData::trusted(), ptr, heap::HEADER))
    }
}
