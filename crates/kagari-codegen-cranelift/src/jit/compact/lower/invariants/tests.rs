use super::{Load, place};
use cranelift_codegen::{
    Context,
    cursor::{Cursor, FuncCursor},
    ir::{AbiParam, InstBuilder, MemFlagsData, types::I64},
    settings, verify_function,
};
use std::array;

#[test]
fn an_invariant_tagged_word_is_not_an_admitted_address() {
    let mut context = Context::new();
    let func = &mut context.func;
    func.signature.params = vec![AbiParam::new(I64); 2];
    func.signature.returns.push(AbiParam::new(I64));
    let [entry, head, body, done] = array::from_fn(|_| func.dfg.make_block());
    let record = func.dfg.append_block_param(entry, I64);
    let choice = func.dfg.append_block_param(entry, I64);
    let count = func.dfg.append_block_param(head, I64);
    let result = func.dfg.append_block_param(done, I64);
    let mut cursor = FuncCursor::new(func);
    cursor.insert_block(entry);
    let start = cursor.ins().iconst(I64, 2);
    cursor.ins().jump(head, &[start.into()]);
    cursor.insert_block(head);
    let empty = cursor.ins().band_imm_u(choice, 1);
    cursor.ins().brif(empty, done, &[count.into()], body, &[]);
    cursor.insert_block(body);
    // Only the nonempty variant has a payload address. Both inputs
    // dominate entry, and the two loads share exactly the same flags.
    let flags = MemFlagsData::trusted();
    let value = cursor.ins().load(I64, flags, record, 8);
    let payload = cursor.ins().load(I64, flags, choice, 8);
    let sum = cursor.ins().iadd(value, payload);
    let next = cursor.ins().iadd_imm_s(count, -1);
    cursor
        .ins()
        .brif(next, head, &[next.into()], done, &[sum.into()]);
    cursor.insert_block(done);
    cursor.ins().return_(&[result]);

    let [safe, guarded] = [value, payload].map(|v| func.dfg.value_def(v).unwrap_inst());
    context.flowgraph();
    context.compute_loop_analysis();
    place(
        &mut context,
        &[
            Load {
                inst: safe,
                admitted: Some(entry),
            },
            Load {
                inst: guarded,
                admitted: None,
            },
        ],
    );
    assert_eq!(context.func.layout.inst_block(safe), Some(entry));
    assert_eq!(context.func.layout.inst_block(guarded), Some(body));
    verify_function(&context.func, &settings::Flags::new(settings::builder())).unwrap();
}
