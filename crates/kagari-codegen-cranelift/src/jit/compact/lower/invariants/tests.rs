use super::{Load, move_guards, place};
use cranelift_codegen::{
    Context,
    cursor::{Cursor, FuncCursor},
    ir::{AbiParam, InstBuilder, InstructionData, MemFlagsData, SourceLoc, types::I64},
    settings, verify_function,
};
use std::array;

#[test]
fn placement_requires_both_an_admitted_address_and_an_unchanged_field() {
    for (writes, cold_exit) in [(false, true), (true, true), (false, false)] {
        let mut context = Context::new();
        let func = &mut context.func;
        func.signature.params = vec![AbiParam::new(I64); 3];
        func.signature.returns.push(AbiParam::new(I64));
        let [entry, head, bypass, body, done] = array::from_fn(|_| func.dfg.make_block());
        let record = func.dfg.append_block_param(entry, I64);
        let choice = func.dfg.append_block_param(entry, I64);
        let alias = func.dfg.append_block_param(entry, I64);
        let count = func.dfg.append_block_param(head, I64);
        let result = func.dfg.append_block_param(done, I64);
        let mut cursor = FuncCursor::new(func);
        cursor.insert_block(entry);
        let start = cursor.ins().iconst(I64, 2);
        cursor.ins().jump(head, &[start.into()]);
        cursor.insert_block(head);
        let empty = cursor.ins().band_imm_u(choice, 1);
        cursor.ins().brif(empty, bypass, &[], body, &[]);
        cursor.insert_block(bypass);
        if cold_exit {
            cursor.func.layout.set_cold(bypass);
        }
        cursor.ins().jump(done, &[count.into()]);
        cursor.insert_block(body);
        // Only the nonempty variant has a payload address. All inputs
        // dominate entry, and the loads share exactly the same flags.
        let flags = MemFlagsData::trusted();
        let value = cursor.ins().load(I64, flags, record, 8);
        let changed = cursor.ins().load(I64, flags, record, 16);
        let payload = cursor.ins().load(I64, flags, choice, 8);
        if writes {
            // A different receiver definition can name the same record.
            cursor.ins().store(flags, count, alias, 16);
        }
        let sum = cursor.ins().iadd(value, payload);
        let sum = cursor.ins().iadd(sum, changed);
        let next = cursor.ins().iadd_imm_s(count, -1);
        cursor
            .ins()
            .brif(next, head, &[next.into()], done, &[sum.into()]);
        cursor.insert_block(done);
        cursor.ins().return_(&[result]);

        let [safe, mutable, guarded] =
            [value, changed, payload].map(|v| func.dfg.value_def(v).unwrap_inst());
        context.flowgraph();
        context.compute_loop_analysis();
        place(
            &mut context,
            &[
                Load {
                    inst: safe,
                    stable: true,
                    admitted: Some(entry),
                },
                Load {
                    inst: mutable,
                    stable: false,
                    admitted: Some(entry),
                },
                Load {
                    inst: guarded,
                    stable: true,
                    admitted: None,
                },
            ],
        );
        // A regular early exit should not pay for any of the loads.
        let placement = if cold_exit { entry } else { body };
        assert_eq!(context.func.layout.inst_block(safe), Some(placement));
        assert_eq!(
            context.func.layout.inst_block(mutable),
            Some(if writes { body } else { placement })
        );
        assert_eq!(context.func.layout.inst_block(guarded), Some(body));
        verify_function(&context.func, &settings::Flags::new(settings::builder())).unwrap();
    }
}

#[test]
fn only_an_iteration_independent_exit_can_bypass_the_header() {
    enum Exit {
        Invariant,
        CarriedCondition,
        CarriedResult,
    }

    for case in [Exit::Invariant, Exit::CarriedCondition, Exit::CarriedResult] {
        let mut context = Context::new();
        let func = &mut context.func;
        func.signature.params.push(AbiParam::new(I64));
        func.signature.returns.push(AbiParam::new(I64));
        let [entry, head, body, exit, done] = array::from_fn(|_| func.dfg.make_block());
        let empty = func.dfg.append_block_param(entry, I64);
        let count = func.dfg.append_block_param(head, I64);
        let result = func.dfg.append_block_param(done, I64);
        let mut c = FuncCursor::new(func);
        c.insert_block(entry);
        let start = c.ins().iconst(I64, 2);
        c.ins().jump(head, &[start.into()]);
        c.insert_block(head);
        let condition = if matches!(case, Exit::CarriedCondition) {
            count
        } else {
            empty
        };
        let test = c.ins().brif(condition, exit, &[], body, &[]);
        c.insert_block(body);
        let next = c.ins().iadd_imm_s(count, -1);
        c.ins()
            .brif(next, head, &[next.into()], done, &[next.into()]);
        c.insert_block(exit);
        // A use in the successor need not be an argument of the test.
        let value = if matches!(case, Exit::CarriedResult) {
            count
        } else {
            start
        };
        c.ins().jump(done, &[value.into()]);
        c.insert_block(done);
        c.ins().return_(&[result]);
        let origin = SourceLoc::new(123);
        func.set_srcloc(test, origin);

        context.flowgraph();
        move_guards(&mut context);
        let func = &context.func;
        verify_function(func, &settings::Flags::new(settings::builder())).unwrap();
        let (at, success) = match case {
            Exit::Invariant => (entry, head),
            _ => (head, body),
        };
        let branch = func.layout.last_inst(at).unwrap();
        assert_eq!(func.srcloc(branch), origin);
        let InstructionData::Brif { blocks, .. } = func.dfg.insts[branch] else {
            panic!("missing guard at {at}");
        };
        let pool = &func.dfg.value_lists;
        assert_eq!(blocks.map(|b| b.block(pool)), [exit, success]);
        if matches!(case, Exit::Invariant) {
            assert!(blocks[1].args(pool).eq([start.into()]));
        }
    }
}
