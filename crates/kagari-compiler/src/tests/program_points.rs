use crate::tests::common;
use crate::tests::common::lower_root;
use kagari_bytecode::program::Origin;
use kagari_mir::{function::BasicBlock, ids::BlockId, instruction::Terminator};
use kagari_runtime::compact::Engine;
use std::mem;

#[test]
fn semantic_origins_survive_selection_and_nonzero_entry_order() {
    let source = "fn main() -> i32 { var x = 0; while x < 3 { x += 1; } x }";
    let checked = common::program_ok(source);
    let mut raw = lower_root(&checked, &Default::default())
        .unwrap()
        .into_unverified();
    let function = &mut raw.functions[0];
    let old_entry = function.entry;
    let new_entry = BlockId::new(function.blocks.len());
    let original = mem::replace(
        &mut function.blocks[old_entry.index()],
        BasicBlock {
            parameters: Vec::new(),
            edge_arguments: Default::default(),
            instructions: Vec::new(),
            instruction_spans: Vec::new(),
            instruction_scopes: Vec::new(),
            terminator: Some(Terminator::Unreachable),
            terminator_span: None,
            terminator_scope: Some(0),
        },
    );
    function.blocks.push(original);
    function.entry = new_entry;
    let verified = common::verify_edited(raw).unwrap();
    let function = &verified.functions[0];
    let analysis = verified.analysis(function.id).unwrap();
    assert_eq!(analysis.block(new_entry).unwrap().start_offset(), 0);
    assert!(analysis.block(old_entry).unwrap().start_offset() > 0);
    let cancel = Default::default();
    let emitted =
        common::source_free_compact(&common::mir_with_edited_root(&checked, &verified), &cancel);
    let main = emitted
        .program()
        .functions
        .iter()
        .find(|body| body.identity.declaration.name() == Some("main"))
        .unwrap();
    for text in ["x < 3", "x += 1"] {
        let start = source.find(text).unwrap() as u32;
        assert!(
            main.debug
                .origins
                .iter()
                .any(|point| matches!(&point.origin,
                    Origin::Source { span, .. } if span.contains(&start)
                )),
            "missing origin for {text}"
        );
    }
    let linked = Engine::default().link(emitted, &cancel).unwrap();
    let result = linked
        .runtime(Default::default())
        .run_entry(&cancel)
        .unwrap();
    assert_eq!(result.scalar::<i32>(), Some(3));
}
