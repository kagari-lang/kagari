//! Physical encodings for an already verified, dense I32 selection.
use super::check_cancel;
use crate::internal_error;
use cranelift_codegen::ir::{
    self, GlobalValueData, InstBuilder, MemFlagsData, condcodes::IntCC, types,
};
use cranelift_frontend::{FunctionBuilder, Switch};
use cranelift_module::{DataDescription, DataId, Module};
use kagari_base::cancellation::CancellationToken;
use kagari_codegen::{
    compact::column::{Encoding, Packed},
    diagnostic::BackendCompileError,
};
use kagari_exec::jit::{Selection, working::WorkingSet};
use std::collections::BTreeMap;

#[derive(Default)]
pub(super) struct Tables(BTreeMap<(usize, usize), Form>);

#[derive(Clone, Copy)]
enum Form {
    Packed(Packed),
    Data { id: DataId, byte: bool },
}

impl Tables {
    pub(super) fn define(
        &mut self,
        module: &mut impl Module,
        select: &Selection,
        cancel: &CancellationToken,
    ) -> Result<(), BackendCompileError> {
        // The graph checks each expansion against the original switch.
        // Repeated inline copies share a table. A duplicate defining site
        // still indicates an inconsistent input.
        let site = (select.site.0, WorkingSet::word(select.site.1));
        if site != select.site && self.0.contains_key(&site) {
            return Ok(());
        }
        let values = &select.values;
        let form = match Encoding::choose(values, cancel)? {
            Encoding::Packed(word) => Form::Packed(word),
            Encoding::Data { byte } => {
                let mut bytes = Vec::with_capacity(values.len() * if byte { 1 } else { 4 });
                for &value in values.iter() {
                    check_cancel(cancel)?;
                    if byte {
                        bytes.push(value as u8);
                    } else {
                        bytes.extend(value.to_ne_bytes());
                    }
                }
                let mut data = DataDescription::new();
                data.set_align(4);
                data.define(bytes.into_boxed_slice());
                let id = module
                    .declare_anonymous_data(false, false)
                    .map_err(|e| internal_error(format!("declare column: {e}")))?;
                module
                    .define_data(id, &data)
                    .map_err(|e| internal_error(format!("define column: {e}")))?;
                Form::Data { id, byte }
            }
        };
        if self.0.insert(site, form).is_some() {
            return Err(internal_error("duplicate Compact JIT column site"));
        }
        Ok(())
    }

    pub(super) fn read(
        &self,
        module: &dyn Module,
        b: &mut FunctionBuilder<'_>,
        select: &Selection,
        key: ir::Value,
        default: ir::Block,
        cancel: &CancellationToken,
    ) -> Result<ir::Value, BackendCompileError> {
        // Modular subtraction rebases even intervals that cross zero.
        let index = if select.low == 0 {
            key
        } else {
            b.ins()
                .iadd_imm_s(key, i64::from(select.low.wrapping_neg()))
        };
        let values = &select.values;
        // Strip the caller's scope only for the immutable column lookup.
        let (owner, pc) = select.site;
        let Some(form) = self
            .0
            .get(&(owner, WorkingSet::word(pc)))
            .copied()
            .or_else(|| Packed::encode(values).map(Form::Packed))
        else {
            // Unlinked AOT bodies cannot refer to module data. Reuse
            // the ordinary switch builder with one block per value.
            let mut arms = BTreeMap::new();
            let mut switch = Switch::new();
            for (i, &word) in values.iter().enumerate() {
                check_cancel(cancel)?;
                let target = *arms.entry(word).or_insert_with(|| b.create_block());
                switch.set_entry(i as u128, target);
            }
            switch.emit(b, index, default);
            let join = b.create_block();
            let result = b.append_block_param(join, types::I32);
            for (word, target) in arms {
                check_cancel(cancel)?;
                b.switch_to_block(target);
                let v = b.ins().iconst(types::I32, i64::from(word));
                b.ins().jump(join, &[v.into()]);
            }
            b.switch_to_block(join);
            return Ok(result);
        };
        let valid = b
            .ins()
            .icmp_imm_u(IntCC::UnsignedLessThan, index, values.len() as i64);
        let hit = b.create_block();
        b.ins().brif(valid, hit, &[], default, &[]);
        // Only this guard enters the hit. Let the continuation inherit
        // unchanged loop variables without a second set of block parameters.
        b.seal_block(hit);
        b.switch_to_block(hit);
        Ok(match form {
            Form::Packed(Packed {
                width,
                bits,
                signed,
            }) => {
                let table = b.ins().iconst(types::I64, bits as i64);
                let shift = b.ins().ishl_imm_u(index, i64::from(width.ilog2()));
                let lane = b.ins().ushr(table, shift);
                let word = b.ins().ireduce(types::I32, lane);
                if width == 32 {
                    word
                } else if signed {
                    let shift = i64::from(32 - width);
                    let upper = b.ins().ishl_imm_u(word, shift);
                    b.ins().sshr_imm_u(upper, shift)
                } else {
                    b.ins().band_imm_s(word, (1_i64 << width) - 1)
                }
            }
            Form::Data { id, byte } => {
                let symbol = module.declare_data_in_func(id, b.func);
                // The code and data allocations may be far apart.
                if let GlobalValueData::Symbol { colocated, .. } = &mut b.func.global_values[symbol]
                {
                    *colocated = false;
                }
                let base = b.ins().symbol_value(types::I64, symbol);
                let mut offset = b.ins().uextend(types::I64, index);
                if !byte {
                    offset = b.ins().ishl_imm_u(offset, 2);
                }
                let pointer = b.ins().iadd(base, offset);
                // Validity depends on the in-range edge. Leave can_move off.
                let flags = MemFlagsData::trusted().with_readonly(true);
                if byte {
                    let lane = b.ins().load(types::I8, flags, pointer, 0);
                    b.ins().uextend(types::I32, lane)
                } else {
                    b.ins().load(types::I32, flags, pointer, 0)
                }
            }
        })
    }
}
