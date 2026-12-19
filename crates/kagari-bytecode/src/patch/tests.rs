use super::*;
use crate::{
    artifact::CompactArtifact,
    program::{DebugLocal, FuncDebugInfo, Origin, PcOrigin, sections::Document},
    verify::{Record, Site},
    wire::chapter_14::standalone,
    word::{CompactOp, Opcode, Operands as Fields, ResultSlot, encode},
};
use kagari_base::identity::{DefinitionKind, definition::DefinitionId};
use kagari_exec::abi::representation::SlotBank;
use std::assert_matches;

struct Script(bool);

impl Authority for Script {
    fn writable(&self, _: &ModuleIdentity) -> bool {
        self.0
    }

    fn relationship(&self, _: &Patch, _: Row) -> bool {
        false
    }

    fn lexical(&self, _: &Patch, _: Row, _: &[FunctionRef]) -> bool {
        false
    }
}

fn installation(cancel: &CancellationToken) -> (Directory, CompactFunction) {
    let mut file = standalone();
    file.splice(0x58..=0x58, [1, 3, 2, 0, 0]);
    for (offset, value) in [(4, 154u32), (0x19, 64), (0x23, 50), (0x27, 0x8000_0032)] {
        file[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }
    let artifact = CompactArtifact::from_bytes(&file, cancel).unwrap();
    let body = artifact.program().program().functions[0].clone();
    (
        Directory::new(artifact.program(), cancel).unwrap().unwrap(),
        body,
    )
}

fn change(body: CompactFunction) -> Patch {
    Patch {
        modules: vec![Part::new(body.identity.module().clone())],
        functions: vec![Function::Replace(body)],
        ..Patch::default()
    }
}

#[test]
fn only_admitted_evidence_enables_changes_and_competing_drafts_cannot_both_commit() {
    let cancel = CancellationToken::default();
    let mut file = standalone();
    let assert_execution_only = |file: &[u8]| {
        let artifact = CompactArtifact::from_bytes(file, &cancel).unwrap();
        assert_eq!(
            artifact.program().program().functions[0].words[0]
                .0
                .to_le_bytes(),
            [1, 0, 42, 0]
        );
        assert!(
            Directory::new(artifact.program(), &cancel)
                .unwrap()
                .is_none()
        );
    };
    assert_execution_only(&file);
    file.splice(0x58..=0x58, [1, 3, 2, 0, 1]);
    for (offset, value) in [(4, 154u32), (0x19, 64), (0x23, 50), (0x27, 0x8000_0032)] {
        file[offset..offset + 4].copy_from_slice(&value.to_le_bytes());
    }
    assert_execution_only(&file);
    let (mut directory, mut body) = installation(&cancel);
    let old = directory.predecessor();
    let mut prepare = |value| {
        body.words[0] = CompactOp(u32::from_le_bytes([1, 0, value, 0]));
        change(body.clone()).encode(old, &cancel).unwrap()
    };
    let left = prepare(43);
    let right = prepare(44);
    assert_matches!(
        directory.verify_bytes(&left, &Script(false), false, &cancel),
        Err(Error::Verify(VerifyError::InvalidProduct {
            rule: Rule::Link,
            reason: "unauthorized function owner",
            ..
        }))
    );
    let left = directory
        .verify_bytes(&left, &Script(true), false, &cancel)
        .unwrap();
    let right = directory
        .verify_bytes(&right, &Script(true), false, &cancel)
        .unwrap();
    assert_eq!(left.parts.decoded.len(), 1);
    assert_eq!(left.parts.program.functions[0].access, body.access);
    assert_eq!(left.slots, [Some(FunctionRef::new(0))]);
    directory.commit(left.extension, &cancel).unwrap();
    assert_matches!(
        directory.commit(right.extension, &cancel),
        Err(Error::Verify(VerifyError::InvalidProduct {
            rule: Rule::Update,
            ..
        }))
    );
    assert_eq!(
        blake3::Hash::from_bytes(directory.predecessor())
            .to_hex()
            .as_str(),
        "f521b35c2197d36980d8efa113ba65058ca6f946d6097c9a59457a11706402ef"
    );
}

#[test]
fn references_resolve_without_body_rows_and_errors_use_input_ordinals() {
    let cancel = CancellationToken::default();
    let (mut directory, mut main) = installation(&cancel);
    let mut leaf = main.clone();
    leaf.identity.declaration = DefinitionId::root(main.identity.module().clone())
        .unwrap()
        .child(DefinitionKind::Function, "leaf", 0)
        .unwrap();
    leaf.access = Visibility::Private;
    let mut patch = change(main.clone());
    patch.functions = vec![Function::Add(leaf.clone())];
    let added = directory
        .verify(patch.clone(), &Script(true), false, &cancel)
        .unwrap();
    let leaf_slot = FunctionRef::new(1);
    assert_eq!(added.slots, [Some(leaf_slot)]);
    assert!(directory.slot(&leaf.identity).is_none());
    directory.commit(added.extension, &cancel).unwrap();
    assert_matches!(
        directory.verify(patch, &Script(true), false, &cancel),
        Err(Error::Verify(VerifyError::InvalidProduct {
            rule: Rule::Update,
            reason: "installed function collision",
            ..
        }))
    );
    main.words.clear();
    let mut emit = |op, fields| {
        main.words
            .extend_from_slice(encode(op, fields).unwrap().as_words())
    };
    emit(
        Opcode::CallDirect,
        Fields::CallDirect {
            ref_base: 0,
            scalar_base: 0,
            target: 0,
            result: ResultSlot::Scalar(0),
        },
    );
    emit(Opcode::ReturnScalar, Fields::A { a: 0 });
    main.debug = FuncDebugInfo::default();
    // The watch names a real local before its first write. Rejection of
    // the watch must preserve origins and the required V-WORD check below.
    main.debug.origins.push(PcOrigin {
        pc: 2,
        origin: Origin::Source {
            file: 0,
            span: 1..4,
        },
    });
    main.debug.locals.push(DebugLocal {
        name: "result".into(),
        bank: SlotBank::Scalar,
        slot: 0,
        pcs: 0..3,
    });
    let mut patch = change(main);
    patch.source_manifest = Some(Diagnostics {
        documents: vec![Document {
            uri: "p.kgr".into(),
            byte_length: 4,
            fingerprint: [0; 32],
        }],
    });
    patch
        .functions
        .insert(0, Function::Reference(leaf.identity.clone()));
    let bytes = patch.encode(directory.predecessor(), &cancel).unwrap();
    let linked = directory
        .verify_bytes(&bytes, &Script(true), false, &cancel)
        .unwrap();
    assert_eq!(linked.slots, [Some(FunctionRef::new(0)), Some(leaf_slot)]);
    assert_eq!(linked.parts.program.functions.len(), 1);
    let debug = &linked.parts.program.functions[0].debug;
    assert!(debug.locals.is_empty());
    assert_eq!(
        debug.origins,
        [PcOrigin {
            pc: 2,
            origin: Origin::Source {
                file: 0,
                span: 1..4
            }
        }]
    );
    assert_matches!(
        linked.parts.decoded[0][0].operands,
        Fields::CallDirect { target: 1, .. }
    );
    let Function::Replace(caller) = &mut patch.functions[1] else {
        unreachable!()
    };
    caller.words[2] = encode(Opcode::ReturnScalar, Fields::A { a: 1 })
        .unwrap()
        .as_words()[0];
    assert_matches!(
        directory.verify(patch, &Script(true), false, &cancel),
        Err(Error::Verify(VerifyError::InvalidProduct {
            rule: Rule::Word,
            site: Site {
                record: Record::Function(1),
                pc: Some(2)
            },
            ..
        }))
    );
    directory.commit(linked.extension, &cancel).unwrap();
    assert_eq!(directory.slot(&leaf.identity), Some(leaf_slot));
}
