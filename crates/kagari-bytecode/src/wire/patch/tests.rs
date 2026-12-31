use super::*;
use crate::{
    program::{
        DebugLocal, LocalKind, PcOrigin,
        sections::{Diagnostics, Document, Item, Reload, Subject},
    },
    verify::{Rule, Site},
    wire::{self, chapter_14::standalone},
    word::Operands,
};
use kagari_exec::{abi::representation::SlotBank, source::text_fingerprint};
use kagari_types::visibility::Visibility;

fn vector() -> Vec<u8> {
    let doc = include_str!("../../../../../docs/spec/bytecode/patches.md");
    let hex = doc
        .split("## Independent vectors")
        .nth(1)
        .unwrap()
        .split("```text")
        .nth(1)
        .unwrap()
        .split("```")
        .next()
        .unwrap();
    let bytes: Vec<_> = hex
        .split_ascii_whitespace()
        .map(|s| u8::from_str_radix(s, 16).unwrap())
        .collect();
    assert_eq!(bytes.len(), 96);
    bytes
}

#[test]
fn chapter_14_publication_chain_and_branch() {
    let cancel = CancellationToken::default();
    let mut program = wire::decode(&standalone(), &cancel).unwrap();
    program.reload = Some(Reload::default());
    let verified = VerifiedCompactProgram::new(program, &cancel).unwrap();
    let predecessor = base(&verified, &cancel).unwrap();
    let mut bytes = vector();
    assert_eq!(bytes[..32], predecessor);
    let (mut patch, next, _) = decode(&bytes, predecessor, &cancel).unwrap();
    assert_eq!(
        blake3::Hash::from_bytes(next).to_hex().as_str(),
        "f521b35c2197d36980d8efa113ba65058ca6f946d6097c9a59457a11706402ef"
    );
    let [Function::Replace(body)] = patch.functions.as_mut_slice() else {
        panic!("expected replacement")
    };
    assert_eq!(body.identity.declaration.name(), Some("main"));
    assert_eq!(body.words[0].0.to_le_bytes(), [1, 0, 43, 0]);
    body.access = Visibility::Public;
    assert_eq!(step(&patch, predecessor, &cancel).unwrap().0, next);
    let encoded = encode(&patch, predecessor, &cancel).unwrap();
    assert_eq!(decode(&encoded, predecessor, &cancel).unwrap().1, next);
    assert!(matches!(
        decode(&bytes, next, &cancel),
        Err(PatchError::Codec(Error::Predecessor))
    ));
    bytes[0x50] = 44;
    let (_, fork, _) = decode(&bytes, predecessor, &cancel).unwrap();
    assert_ne!(next, fork);
    let follow_up = encode(&patch, next, &cancel).unwrap();
    assert!(matches!(
        decode(&follow_up, fork, &cancel),
        Err(PatchError::Codec(Error::Predecessor))
    ));
    bytes[0x52] = 0xff;
    assert!(matches!(
        decode(&bytes, predecessor, &cancel),
        Err(PatchError::Verify(VerifyError::InvalidProduct {
            rule: Rule::Word,
            site: Site {
                record: Record::Function(0),
                pc: Some(1)
            },
            ..
        }))
    ));
    bytes.push(0);
    assert!(matches!(
        decode(&bytes, predecessor, &cancel),
        Err(PatchError::Codec(Error::TrailingBytes))
    ));
    cancel.cancel();
    assert!(matches!(
        decode(&bytes, predecessor, &cancel),
        Err(PatchError::Codec(Error::Cancelled))
    ));
}

#[test]
fn edit_map_first_use_resolves_a_forward_reference_and_preserves_flags() {
    let cancel = CancellationToken::default();
    let bytes = vector();
    let mut core = bytes[0x2e..0x5c].to_vec();
    // F0 calls F1 twice, then returns scalar zero. F1 references p::p.
    core[0x10] = 2;
    core.splice(0x2a..0x2a, [0, 0, 0, 0]);
    core.splice(
        0x1f..0x24,
        [5, 0x18, 0, 0, 0, 0, 0, 0, 1, 0x18, 0, 0, 0, 0, 0, 0, 1],
    );
    core.splice(0x16..=0x16, [1, 1]);
    let (patch, decoded) = Reader::patch(&core, &[], &cancel).unwrap();
    assert!(matches!(patch.functions[1], Function::Reference(_)));
    assert!(decoded[1].is_empty());
    let body = patch.functions[0].body().unwrap();
    for (index, pc) in [1, 3].into_iter().enumerate() {
        assert_eq!(body.words[pc].0, 0x0100_0000);
        assert!(matches!(
            decoded[0][index].operands,
            Operands::CallDirect { target: 1, .. }
        ));
    }
    let mut pool = Pool::new(patch.modules.iter().map(|p| &p.module), &cancel).unwrap();
    assert_eq!(
        Writer::core(&patch, &mut pool, Some(&decoded), &cancel).unwrap(),
        core
    );

    // Duplicate, unused, out of bounds, and missing entries are all distinct.
    for (map, reason) in [
        (vec![2, 1, 1], "duplicate relocation target"),
        (vec![2, 1, 0], "unused relocation index"),
        (vec![1, 2], "relocation target index"),
        (vec![0], "missing relocation index"),
    ] {
        let mut bad = core.clone();
        bad.splice(0x16..0x18, map);
        assert!(
            matches!(Reader::patch(&bad, &[], &cancel), Err(PatchError::Codec(Error::Invalid(s))) if s == reason)
        );
    }
    core[0x25] = 1;
    assert!(matches!(
        Reader::patch(&core, &[], &cancel),
        Err(PatchError::Codec(Error::Invalid(
            "noncanonical relocation order"
        )))
    ));
}

#[test]
fn part_prefixes_and_untagged_definition_keep_core_ordinals() {
    let cancel = CancellationToken::default();
    let mut core = vector()[0x2e..0x58].to_vec();
    core[0x0b] = 3;
    core.splice(0x10..0x10, [0x15, 0, 0, 0, 0]); // T2, interface p::p.
    core.extend([
        1, 0, // One Part for M0.
        0, 1, 1, 0, 0, // Public constant S1, no literals or aggregates.
        1, 0, 1, 0, 0, // One installed cell, no definitions.
        1, 0, 2, // Row reference (T0, T2).
        1, 0, 0, 2, 1, 0, 0, 1, 0, 0, // Private definition targeting F0 and parent Row(0,0).
        1, 0, 0, 0, 0, // One installed import, no additions.
        0, 0, 0, 0, // Fields, exports, layouts and views.
        1, 0, 0, 1, 0, // Grant F0 for the referenced cell.
        0, 1, 2, // No new recipe, extra layout T2.
    ]);
    let (patch, decoded) = Reader::patch(&core, &[], &cancel).unwrap();
    let part = &patch.modules[0];
    assert_eq!(part.public_constants, ["main"]);
    assert_eq!(part.cell_refs[0].symbol, "main");
    assert_eq!(part.row_refs[0].1, patch.extra_layouts[0]);
    assert_eq!(part.import_refs[0].declaration.name(), Some("p"));
    let table = part.module.vtables[0].definition().unwrap();
    assert_eq!(table.parents[0], patch.grants[0].cell);
    assert_eq!(patch.grants[0].permitted[0].index(), 0);
    let mut pool = Pool::new([&part.module], &cancel).unwrap();
    assert_eq!(
        Writer::core(&patch, &mut pool, Some(&decoded), &cancel).unwrap(),
        core
    );
}

#[test]
fn independent_patch_watch_is_optional_and_outside_publication_identity() {
    let cancel = CancellationToken::default();
    let mut bytes = vector();
    let predecessor = bytes[..32].try_into().unwrap();
    let (_, next, _) = decode(&bytes, predecessor, &cancel).unwrap();
    // Replace the empty Tools block, leaving chapter 14 Core untouched.
    let tools = [
        1, 1, b'x', 2, // S0 is local to Tools, two sections
        1, 13, 0, 1, 0, 0, 1, // Debug: F0, one Watch
        0, 1, 0, 1, 2, 2, 1, 0, // mutable capture at scalar[0]
        2, 5, 1, 1, 0, 0, 0, // Reflection: F0 named x
    ];
    let len = tools.len() as u32;
    bytes.truncate(0x5c);
    bytes.extend(len.to_le_bytes());
    bytes.extend((len | 0x8000_0000).to_le_bytes());
    let start = bytes.len();
    bytes.extend(tools);
    let (patch, id, _) = decode(&bytes, predecessor, &cancel).unwrap();
    assert_eq!(id, next);
    assert_eq!(patch.reflection.as_ref().unwrap()[0].name, "x");
    let debug = &patch.functions[0].body().unwrap().debug;
    assert_eq!(
        debug.locals,
        [DebugLocal {
            name: "x".into(),
            bank: SlotBank::Scalar,
            slot: 0,
            pcs: 1..2,
            kind: LocalKind::Capture,
            mutable: true,
            depth: 0,
        }]
    );
    assert_eq!(
        Writer::attachments(&patch, &Pool::default(), &cancel).unwrap(),
        tools
    );

    for (field, invalid) in [(16, 3), (17, 2)] {
        let mut malformed = bytes.clone();
        malformed[start + field] = invalid;
        let (damaged, id, _) = decode(&malformed, predecessor, &cancel).unwrap();
        assert_eq!(id, next);
        assert!(damaged.source_manifest.is_none());
        assert_eq!(
            damaged.functions[0].body().unwrap().debug,
            Default::default()
        );
        assert_eq!(damaged.reflection, patch.reflection);
    }
}

#[test]
fn tools_use_separate_strings_and_never_change_core() {
    let cancel = CancellationToken::default();
    let mut bytes = vector();
    let predecessor = bytes[..32].try_into().unwrap();
    let (mut patch, next, _) = decode(&bytes, predecessor, &cancel).unwrap();
    let text = "物";
    let Function::Replace(body) = &mut patch.functions[0] else {
        panic!()
    };
    body.debug.origins.push(PcOrigin {
        pc: 0,
        origin: Origin::Source {
            file: 0,
            span: 0..3,
        },
    });
    body.debug.locals.push(DebugLocal {
        name: "value".into(),
        bank: SlotBank::Scalar,
        slot: 0,
        pcs: 1..2,
        kind: LocalKind::Local,
        mutable: true,
        depth: 300,
    });
    patch.source_manifest = Some(Diagnostics {
        documents: vec![Document {
            uri: "offset.kgr".into(),
            byte_length: 3,
            fingerprint: text_fingerprint(text),
        }],
    });
    patch.reflection = Some(vec![Item {
        name: "integer".into(),
        attributes: vec![],
        subject: Subject::Type(body.signature.result.clone()),
    }]);
    patch.source_text = Some(vec![text.to_owned()]);
    let encoded = encode(&patch, predecessor, &cancel).unwrap();
    let (mut actual, id, _) = decode(&encoded, predecessor, &cancel).unwrap();
    check_source(&mut actual, &cancel).unwrap();
    assert_eq!(id, next);
    assert_eq!(actual.source_manifest, patch.source_manifest);
    assert_eq!(
        actual.functions[0].body().unwrap().debug,
        patch.functions[0].body().unwrap().debug
    );
    assert_eq!(actual.source_text, patch.source_text);
    assert_eq!(actual.reflection, patch.reflection);
    actual.source_text = Some(vec!["bad".to_owned()]);
    check_source(&mut actual, &cancel).unwrap();
    assert!(actual.source_text.is_none());
    assert_eq!(actual.source_manifest, patch.source_manifest);

    // Even a well-framed empty Reload is not legal inside Tools.
    bytes.splice(0x5c.., [6, 0, 0, 0, 6, 0, 0, 128, 0, 1, 3, 2, 0, 0]);
    assert!(matches!(
        decode(&bytes, predecessor, &cancel),
        Err(PatchError::Codec(Error::Invalid("reload section in patch")))
    ));
}
