//! Read live receivers from rooted outgoing windows. Misses occur before
//! clearing any staged roots and resume at the caller's original call PC.
use super::{BodyLowering, offset};
use crate::internal_error;
use cranelift_codegen::ir::{self, InstBuilder, MemFlagsData, condcodes::IntCC, types};
use kagari_codegen::diagnostic::BackendCompileError;
use kagari_exec::{
    abi::native_call::EXECUTION_CANCELLATION,
    heap,
    jit::{BankArgs, FieldLayout, FieldShape, InlineBody, InlineCall, Prefix, Transfer},
};

impl BodyLowering<'_> {
    pub(in crate::jit::compact::lower) fn bank_value(
        &mut self,
        site: &InlineCall,
        args: &BankArgs,
        miss: ir::Block,
    ) -> Result<(), BackendCompileError> {
        let mut roots = self.roots();
        if let InlineBody::Forward { src, result } | InlineBody::Fresh { src, result, .. } =
            site.body
        {
            if let InlineBody::Fresh { root, .. } = site.body {
                self.clear_outgoing(roots, root, 1)?;
            }
            let (ty, value) = self.read(src)?;
            self.write(result, ty, value)?;
        } else if let InlineBody::Field {
            receiver,
            layout,
            transfer,
        } = site.body
        {
            let object = match args.prefix {
                Prefix::Interface {
                    receiver: local,
                    scalar: false,
                } if receiver == 0 => {
                    let ptr = self.interface_receiver(roots, local, false, miss)?;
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
                    self.object(roots, source, miss)?
                }
            };
            let offset = self.field_offset(object, layout, transfer, miss)?;
            match transfer {
                Transfer::ReadScalar(dst) => {
                    let bits = self.builder.ins().load(
                        types::I64,
                        MemFlagsData::trusted(),
                        object,
                        offset,
                    );
                    self.write_bits(dst, bits)?;
                }
                Transfer::WriteScalar(src) => {
                    let index = src
                        .try_into()
                        .map_err(|_| internal_error("invalid store source"))?;
                    let bits = self.bank_parameter(roots, args, index, miss)?;
                    // Last fallible guard precedes this sole visible effect.
                    self.builder
                        .ins()
                        .store(MemFlagsData::trusted(), bits, object, offset);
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
                let bits = this.bank_parameter(roots, args, index, miss)?;
                Ok((ty, this.unpack_scalar(ty, bits)?))
            })?;
            let result = site
                .result()
                .ok_or_else(|| internal_error("missing banked result"))?;
            self.write(result, ty, value)?;
            if EXECUTION_CANCELLATION && args.clear != 0 {
                // Do not retain a bank base across the call poll.
                roots = self.roots();
            }
        }
        self.clear_outgoing(roots, args.first_out, args.clear)
    }

    fn bank_parameter(
        &mut self,
        roots: ir::Value,
        args: &BankArgs,
        index: u16,
        miss: ir::Block,
    ) -> Result<ir::Value, BackendCompileError> {
        let hidden = match args.prefix {
            Prefix::Closure { receiver, scalars } => {
                if index < u16::from(scalars) {
                    let ptr = self.object(roots, receiver, miss)?;
                    let layout = FieldLayout {
                        refs: 0,
                        scalars: u16::from(scalars),
                        ordinal: index,
                        shape: FieldShape::Tagged(0),
                    };
                    let offset = self.field_offset(ptr, layout, Transfer::ReadScalar(0), miss)?;
                    return Ok(self.builder.ins().load(
                        types::I64,
                        MemFlagsData::trusted(),
                        ptr,
                        offset,
                    ));
                }
                u32::from(scalars)
            }
            Prefix::Interface {
                receiver,
                scalar: true,
            } => {
                if index == 0 {
                    return self.interface_receiver(roots, receiver, true, miss);
                }
                1
            }
            _ => 0,
        };
        let index = u32::from(index) - hidden;
        if !args.sources.is_empty() {
            let slot = args
                .sources
                .get(usize::from(args.root_sources) + index as usize)
                .ok_or_else(|| internal_error("invalid scalar argument"))?;
            return self.read_bits(*slot);
        }
        let bank = self.scalar_bank();
        let slot = args.scalar_base + index;
        Ok(self
            .builder
            .ins()
            .load(types::I64, MemFlagsData::trusted(), bank, offset(slot, 8)?))
    }

    fn interface_receiver(
        &mut self,
        roots: ir::Value,
        receiver: u32,
        scalar: bool,
        miss: ir::Block,
    ) -> Result<ir::Value, BackendCompileError> {
        let ptr = self.object(roots, receiver, miss)?;
        // The verified constructor fixes the application. The dynamic aux
        // word is a lineage-local ID, never the product's vtable index.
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
