use crate::{
    source::program::lower_program_with_demands,
    tests::common::{self, lower_root},
};
use kagari_base::span::Span;
use kagari_bytecode::program::Origin;
use kagari_mir::{
    debug::SourcePosition, program::verify_program, verify::MirVerificationErrorKind,
};
use std::sync::Arc;

#[test]
fn kbc_origins_preserve_utf8_positions_after_dropping_source() {
    for text in [
        "fn main() -> i32 {\n    val text = \"雪😀\"; 7\n}\n",
        "fn main() -> i32 {\r\n    val text = \"雪😀\"; 7\r\n}\r\n",
    ] {
        let checked = common::bare_program(text);
        let weak_source = Arc::downgrade(&checked.root().lowered.source);
        let expected_uri = checked.root().lowered.source.name().to_owned();
        let cancel = Default::default();
        let verified = lower_program_with_demands(
            &common::bare_compilation(&checked),
            &Default::default(),
            None,
        )
        .unwrap();
        let source_span = text.find('7').unwrap() as u32;
        drop(checked);
        assert!(
            weak_source.upgrade().is_none(),
            "MIR must not retain source text"
        );
        let decoded = common::source_free_compact(&verified, &cancel);
        let product = decoded.program();
        let documents = &product.source_manifest.as_ref().unwrap().documents;
        let body = product
            .functions
            .iter()
            .find(|body| body.identity.declaration.name() == Some("main"))
            .unwrap();
        assert!(body.debug.origins.iter().any(|point| matches!(
            &point.origin,
            Origin::Source { file, span }
                if span.contains(&source_span)
                    && documents[*file as usize].uri == expected_uri
                    && documents[*file as usize].byte_length == text.len() as u64
        )));
    }
}

#[test]
fn malformed_origins_and_unmapped_ranges_are_rejected_before_lowering() {
    let checked = common::program_ok("fn main() -> i32 { val x = 1; x + 2 }");
    let original = lower_root(&checked, &Default::default())
        .unwrap()
        .into_unverified();
    for mutation in 0..9 {
        let mut raw = original.clone();
        let function = &mut raw.functions[0];
        let origin = function.debug.source.as_mut().unwrap();
        match mutation {
            0 => {
                origin.positions.remove(0);
            }
            1 => {
                origin.positions.insert(1, origin.positions[0]);
            }
            2 => {
                origin.positions.reverse();
            }
            3 => {
                origin.positions[0].line = Some(0);
            }
            4 => {
                origin.positions[0].column = Some(0);
            }
            5 => {
                function.blocks[0].instruction_spans[0] =
                    Span::new(origin.byte_len + 1, origin.byte_len + 1);
            }
            6 => {
                function.debug.source_span = Span::new(3, 2);
            }
            7 => {
                origin
                    .positions
                    .retain(|position| position.offset != function.debug.source_span.end);
            }
            8 => {
                origin.byte_len = usize::MAX;
                origin.positions.truncate(1);
                origin.positions.push(SourcePosition {
                    offset: usize::MAX,
                    line: Some(1),
                    column: Some(2),
                });
            }
            _ => unreachable!(),
        }
        assert_eq!(
            common::verify_edited(raw).unwrap_err().kind,
            MirVerificationErrorKind::InvalidDebugMetadata,
            "mutation {mutation}"
        );
    }
}

#[test]
fn origin_free_mir_keeps_spans_but_does_not_invent_source_coordinates() {
    let checked = common::program_ok("fn main() -> i32 { 7 }");
    let mut raw = lower_root(&checked, &Default::default())
        .unwrap()
        .into_unverified();
    for function in &mut raw.functions {
        function.debug.source = None;
    }
    let verified = common::verify_edited(raw).unwrap();
    let function = &verified.functions[0];
    assert!(function.debug.source.is_none());
    assert!(function.debug.source_span != Span::default());
    let cancel = Default::default();
    let mut mir = common::mir_with_edited_root(&checked, &verified).into_unverified();
    mir.update_evidence.source_manifest = None;
    let mir = verify_program(mir, &cancel).unwrap();
    let bytecode = common::source_free_compact(&mir, &cancel);
    let body = bytecode
        .program()
        .functions
        .iter()
        .find(|body| body.identity.declaration.name() == Some("main"))
        .unwrap();
    assert!(!body.debug.origins.is_empty());
    assert!(
        body.debug
            .origins
            .iter()
            .all(|origin| origin.origin == Origin::Synthetic)
    );
}
