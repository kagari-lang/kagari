use super::*;
use crate::{Unsupported, emit_ir};
use kagari_codegen::compact::physical::{
    Bin, Emit, Math,
    memory::{Area, Load, Memory},
};
use kagari_exec::jit::Selection;
use std::{
    env,
    io::Write as _,
    path::PathBuf,
    process::{Command, Stdio},
};

#[test]
#[ignore = "requires LLVM 23.x"]
fn selection_conditional_tag_and_two_addresses_at_one_pc() {
    let body = JitBody {
        group_result: None,
        export_leaf: None,
        scalar_receiver: false,
        overflow: Default::default(),
        slots: vec![],
        param_count: 0,
        refs: Box::default(),
        ref_count: 0,
        outgoing_refs: 0,
        outgoing_scalars: 0,
        ssa: Default::default(),
        blocks: vec![],
    };
    let mut ir = emit_ir(&[], Unsupported::Reject, &CancellationToken::default())
        .unwrap()
        .ir;
    ir.push_str("define i32 @test(i32 %v0) {\nentry:\n");
    let mut f = Function {
        ir: &mut ir,
        body: &body,
        bodies: &[],
        has_polls: false,
        floats: false,
        data: String::new(),
        placement: Offline {
            physical: false,
            core: None,
            callees: &[],
        },
        guards: &Guards::default(),
        scalar_result: false,
        frame: Frame::default(),
        bank_uses: 0,
        lengths: BTreeMap::new(),
        recovering: false,
        entry: Entry::Public,
        requires_core: false,
        fresh: 0,
    };
    let condition = f.int(1, 1);
    let base = f.int(64, 4096);
    let index = f.int(64, 2);
    let tag = f.load_or(
        condition,
        base,
        Load {
            area: Area::Header,
            bits: 16,
            offset: 0,
        },
        index,
    );
    let bitmap = f.address(7, base, 8, tag, 4);
    f.bin(Bin::Arithmetic(Math::Add), bitmap, index);
    f.address(7, base, 8, index, 4);
    f.selection(
        0,
        &Selection {
            slot: 0,
            low: 0,
            dst: [1, 2],
            target: 1,
            default: 2,
            site: (0, 7),
            values: Box::new([3, 1, 2, 4]),
        },
        &CancellationToken::default(),
    )
    .unwrap();
    f.ir.push_str("e0_1:\n ret i32 %v1\ne0_2:\n ret i32 -1\n}\n");
    let mut opt = Command::new(PathBuf::from(env::var_os("KAGARI_LLVM_BIN").unwrap()).join("opt"))
        .args([
            "-verify-each",
            "-passes=default<O2>",
            "-disable-output",
            "-",
        ])
        .stdin(Stdio::piped())
        .spawn()
        .unwrap();
    opt.stdin.take().unwrap().write_all(ir.as_bytes()).unwrap();
    assert!(opt.wait().unwrap().success(), "{ir}");
}
