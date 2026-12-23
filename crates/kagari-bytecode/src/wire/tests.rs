use super::{
    CompactCodecError as Error,
    chapter_14::standalone,
    decode,
    decode::{Reader, Tables},
    encode,
    io::{Budget, Input, Output, reserve},
    relocation::Relocation,
    types::{Pool, RawTypes},
};
use crate::{
    artifact::{CompactArtifact, CompactArtifactError},
    program::{
        ConstantOperand, TypedConstant,
        contract::{BodyRole, nominal},
        sections::{Item, Reload, Subject},
    },
    verify::{Record, Rule, Site, VerifiedCompactProgram, VerifyError},
    word::{Opcode, decode_at},
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_exec::ids::FunctionRef;
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
    visibility::Visibility,
};
use proptest::{
    collection::vec,
    prelude::{ProptestConfig, any},
    prop_assert_eq, proptest,
};
use std::slice;

proptest! {
    #![proptest_config(ProptestConfig::with_cases(32))]

    #[test]
    fn property_wire_constants_preserve_payloads_and_canonical_bytes(
        values in vec((any::<u64>(), any::<char>()), 1..12),
    ) {
        let cancel = CancellationToken::default();
        let mut program = decode(&standalone(), &cancel).unwrap();
        let root = program.root.index();
        let constants = &mut program.modules[root].constants;
        for (bits, codepoint) in values {
            constants.extend([
                TypedConstant { ty: BuiltinType::U64, value: ConstantOperand::U64(bits) },
                TypedConstant { ty: BuiltinType::F64, value: ConstantOperand::F64(f64::from_bits(bits)) },
                TypedConstant { ty: BuiltinType::Char, value: ConstantOperand::Char(codepoint) },
                TypedConstant { ty: BuiltinType::String, value: ConstantOperand::Str(codepoint.to_string().into()) },
            ]);
        }
        let image = encode(&program, &cancel).unwrap();
        let readback = decode(&image, &cancel).unwrap();
        let actual = &readback.modules[readback.root.index()].constants;
        prop_assert_eq!(actual, &program.modules[root].constants);
        prop_assert_eq!(encode(&readback, &cancel).unwrap(), image);
    }
}

fn repair_digest(bytes: &mut [u8]) {
    let hash = blake3::derive_key("kagari compact local record", &bytes[0x81..]);
    bytes[0x59..0x79].copy_from_slice(&hash);
}

#[test]
fn independent_package_and_edited_pool_preserve_relocated_code() {
    let cancel = CancellationToken::default();
    let mut bytes = standalone();
    for value in [42, 43] {
        if value == 43 {
            bytes[0x9a] = 43;
            repair_digest(&mut bytes);
            assert_eq!(
                blake3::Hash::from_bytes(bytes[0x59..0x79].try_into().unwrap())
                    .to_hex()
                    .as_str(),
                "cbb1b7bf42452de70c2b227795a6eab834c2bee95ee68b341691193fb8c7ccad"
            );
        }
        let first = CompactArtifact::from_bytes(&bytes, &cancel).unwrap();
        let encoded = first.to_bytes(&cancel).unwrap();
        let second = CompactArtifact::from_bytes(&encoded, &cancel).unwrap();
        assert_eq!(
            first.executable_fingerprint(&cancel).unwrap(),
            second.executable_fingerprint(&cancel).unwrap()
        );
        for package in [&first, &second] {
            let program = package.program().program();
            assert_eq!(
                program.modules[program.root.index()]
                    .identity
                    .package()
                    .as_str(),
                "p"
            );
            assert_eq!(program.entry, Some(FunctionRef::new(0)));
            assert!(
                program.reload.is_none()
                    && program.reflection.is_none()
                    && program.source_manifest.is_none()
            );
            let [body] = program.functions.as_slice() else {
                panic!("expected one body")
            };
            assert_eq!(body.access, Visibility::Private);
            assert_eq!(body.role, BodyRole::Ordinary);
            assert_eq!(body.identity.declaration.name(), Some("main"));
            assert!(body.signature.params.is_empty());
            assert_eq!(body.signature.result, Ty::builtin(BuiltinType::I32));
            assert_eq!(body.words[0].0.to_le_bytes(), [1, 0, value, 0]);
            assert_eq!(
                decode_at(&body.words, 1).unwrap().opcode,
                Opcode::ReturnScalar
            );
        }
    }
}

#[test]
fn independent_mutations_reach_their_own_admission_layer() {
    let cancel = CancellationToken::default();
    let read = |b: &[u8]| CompactArtifact::from_bytes(b, &cancel).unwrap_err();
    let original = standalone();
    assert!(matches!(
        read(&original[..161]),
        CompactArtifactError::Codec(Error::Invalid("truncated executable section"))
    ));
    // The second directory entry starts inside the original entry point.
    // Its module and symbol are readable, but its arguments are truncated.
    let mut truncated = original.clone();
    truncated[0x49] = 2;
    truncated[0x56..0x59].copy_from_slice(&[0, 1, 0x80]);
    assert!(matches!(
        read(&truncated),
        CompactArtifactError::Codec(Error::Invalid("truncated fixed field"))
    ));
    for (offset, value, why) in [
        (0x9a, 43, "archive section digest"),
        (0x53, 2, "relocation outside graph"),
        (0x33, 0xff, "invalid UTF-8"),
    ] {
        let mut bytes = original.clone();
        bytes[offset] = value;
        assert!(
            matches!(read(&bytes),CompactArtifactError::Codec(Error::Invalid(label)) if label==why),
            "{why}"
        );
    }
    for (offset, change, rule, pc, why) in [
        (
            0x98,
            &[0x1c][..],
            Rule::Word,
            0,
            "invalid instruction word encoding",
        ),
        (0x9d, &[1], Rule::Word, 1, "local register index"),
        (
            0x98,
            &[5, 0, 0, 0],
            Rule::Flow,
            0,
            "read of uninitialized local",
        ),
        (
            0x98,
            &[15, 0, 2, 0],
            Rule::Edge,
            0,
            "branch target is not an instruction start",
        ),
    ] {
        let mut bytes = original.clone();
        bytes[offset..offset + change.len()].copy_from_slice(change);
        repair_digest(&mut bytes);
        let CompactArtifactError::Verification(actual) = read(&bytes) else {
            panic!("expected executable rejection for {why}");
        };
        assert_eq!(
            actual,
            VerifyError::InvalidProduct {
                rule,
                site: Site {
                    record: Record::Function(0),
                    pc: Some(pc)
                },
                reason: why
            }
        );
    }
}

#[test]
fn optional_records_cannot_change_execution_or_authenticate_each_other() {
    let cancel = CancellationToken::default();
    let original = CompactArtifact::from_bytes(&standalone(), &cancel).unwrap();
    let mut program = original.program().program().clone();
    let id = FunctionRef::new(0);
    program.reflection = Some(vec![Item {
        subject: Subject::Function(id),
        name: "misleading".into(),
        attributes: vec![("public".into(), "true".into())],
    }]);
    program.reload = Some(Reload {
        recipes: vec![],
        extra_layouts: vec![Ty::array(Box::new(Ty::builtin(BuiltinType::I32)))],
    });
    let roundtrip = |program| {
        let encoded = encode(&program, &cancel).unwrap();
        CompactArtifact::from_bytes(&encoded, &cancel).unwrap()
    };
    let intact = roundtrip(program.clone());
    let result = intact.program().program();
    assert_eq!(
        intact.executable_fingerprint(&cancel).unwrap(),
        original.executable_fingerprint(&cancel).unwrap()
    );
    assert_eq!(result.reflection, program.reflection);
    assert_eq!(result.reload, program.reload);
    assert_eq!(result.functions[0].access, Visibility::Private);
    // The optional type is structurally closed but its element has no
    // definition. Both consumers must resolve that edge independently.
    let root = DefinitionId::root(program.modules[0].identity.clone()).unwrap();
    let phantom = root.child(DefinitionKind::Struct, "Absent", 0).unwrap();
    let array = Ty::array(Box::new(Ty::structure(nominal(&phantom, &[]))));
    program.reload = Some(Reload {
        recipes: vec![],
        extra_layouts: vec![array.clone()],
    });
    let damaged = roundtrip(program.clone());
    assert_eq!(
        damaged.executable_fingerprint(&cancel).unwrap(),
        original.executable_fingerprint(&cancel).unwrap()
    );
    assert!(damaged.program().program().reload.is_none());
    assert_eq!(damaged.program().program().reflection, program.reflection);
    program.reflection.as_mut().unwrap()[0].subject = Subject::Type(array);
    let missing = roundtrip(program.clone());
    assert_eq!(
        missing.executable_fingerprint(&cancel).unwrap(),
        original.executable_fingerprint(&cancel).unwrap()
    );
    assert!(missing.program().program().reflection.is_none());
    assert!(missing.program().program().reload.is_none());
    program.reload = Some(Reload::default());
    program.reflection.as_mut().unwrap()[0].subject = Subject::Parameter(id, 0);
    let admitted = VerifiedCompactProgram::new(program, &cancel).unwrap();
    assert!(admitted.program().reflection.is_none());
    assert_eq!(admitted.program().reload, Some(Reload::default()));
}

#[test]
fn invalid_debug_cannot_spend_reflections_dictionary_allowance() {
    let cancel = CancellationToken::default();
    let mut program = decode(&standalone(), &cancel).unwrap();
    let tables = Tables {
        strings: vec!["a".repeat(200).into()],
        functions: program.functions.len(),
        modules: vec![],
        types: vec![],
    };
    // Debug decodes one valid document, exhausting most of its allowance,
    // then references an absent string for the second document.
    let mut sections = vec![2, 1, 36, 2, 0, 0];
    sections.extend([0; 32]);
    sections.extend([1, 2, 5, 1, 1, 0, 0, 0]);
    let budget = Budget::new(1);
    Reader::new(
        Input::new(&sections, &cancel, &budget),
        &tables,
        Relocation::global(),
    )
    .sections(&mut program)
    .unwrap();
    assert!(program.source_manifest.is_none());
    let rows = program.reflection.unwrap();
    assert_eq!(rows[0].name.as_str(), tables.strings[0].as_ref());
}

#[test]
fn value_product_type_rows_follow_chapter_14() {
    let bytes = [
        6, 8, 3, 0x0f, 1, 0x18, 0, 0, 0, 0x18, 0, 1, 0, 0x18, 0, 2, 0,
    ];
    let cancel = CancellationToken::default();
    let budget = Budget::new(bytes.len());
    let owner = ModuleIdentity::root("game");
    let root = DefinitionId::root(owner.clone()).unwrap();
    let names = ["PlayerId", "Point", "View"];
    let mut input = Input::new(&bytes, &cancel, &budget);
    let types = RawTypes::read(&mut input)
        .unwrap()
        .resolve(
            slice::from_ref(&owner),
            &names.map(Into::into),
            &budget,
            &cancel,
        )
        .unwrap();
    input.finish().unwrap();
    let i32_ty = Ty::builtin(BuiltinType::I32);
    let mut expected = vec![
        Ty::builtin(BuiltinType::U64),
        i32_ty.clone(),
        Ty::array(Box::new(i32_ty)),
    ];
    for name in names {
        let id = root.child(DefinitionKind::Struct, name, 0).unwrap();
        expected.push(Ty::value_struct(nominal(&id, &[])));
    }
    assert_eq!(types, expected);
    let mut pool = Pool::default();
    pool.modules.insert(owner, 0);
    for ty in &expected {
        pool.ty(ty, &cancel).unwrap();
    }
    let mut out = Output::new(&cancel);
    pool.write_types(&mut out).unwrap();
    assert_eq!(out.bytes, bytes);
    let mut cycle = Input::new(&[1, 0x18, 0, 0, 1, 0], &cancel, &budget);
    assert!(matches!(
        RawTypes::read(&mut cycle),
        Err(Error::Invalid("non-backward type edge"))
    ));
}

#[test]
fn closed_host_keys_keep_their_arguments_before_installation() {
    let cancel = CancellationToken::default();
    let budget = Budget::new(32);
    // T1. I32 and String followed by two applications of the same Host key.
    let bytes = [4, 3, 13, 0x17, 0, 0, 1, 0, 0x17, 0, 0, 1, 1];
    let mut input = Input::new(&bytes, &cancel, &budget);
    let types = RawTypes::read(&mut input)
        .unwrap()
        .resolve(
            &[ModuleIdentity::root("game")],
            &["Player".into()],
            &budget,
            &cancel,
        )
        .unwrap();
    input.finish().unwrap();
    let [i32_type, string_type, first, second] = types.as_slice() else {
        panic!("expected four type entries");
    };
    assert_eq!(i32_type, &Ty::builtin(BuiltinType::I32));
    assert_eq!(string_type, &Ty::builtin(BuiltinType::String));
    for (ty, argument) in [(first, i32_type), (second, string_type)] {
        let TyKind::Host(host) = ty.kind() else {
            panic!("expected Host");
        };
        assert_eq!(host.declaration.name(), Some("Player"));
        assert_eq!(host.single_argument(), Some(argument));
    }
    assert_ne!(first, second);
}

#[test]
fn type_expansion_counts_repeated_edges_before_resolution() {
    let cancel = CancellationToken::default();
    let budget = Budget::new(32);
    // One I32 and eleven pairs (T, T) expand to 4095 nodes.
    let mut bytes = vec![13, 3];
    for t in 0..11 {
        bytes.extend([0x10, 2, t, t]);
    }
    bytes.extend([0x0f, 11]);
    let mut input = Input::new(&bytes, &cancel, &budget);
    let types = RawTypes::read(&mut input)
        .unwrap()
        .resolve(&[], &[], &budget, &cancel)
        .unwrap();
    input.finish().unwrap();
    assert_eq!(types.len(), 13);
    assert!(matches!(types[12].kind(), TyKind::Array(inner) if **inner == types[11]));
    bytes[0] += 1;
    bytes.extend([0x0f, 12]);
    let mut input = Input::new(&bytes, &cancel, &budget);
    assert!(matches!(
        RawTypes::read(&mut input),
        Err(Error::Limit("expanded type"))
    ));
    let mut input = Input::new(&[1, 0x0f, 0], &cancel, &budget);
    assert!(matches!(
        RawTypes::read(&mut input),
        Err(Error::Invalid("non-backward type edge"))
    ));
}

#[test]
fn bounded_fields_and_cancellation_precede_adoption() {
    // Deterministic capacity refusal without depending on physical memory.
    assert!(matches!(
        reserve(&mut Vec::<u32>::new(), usize::MAX),
        Err(Error::Limit("allocation"))
    ));
    let cancel = CancellationToken::default();
    let budget = Budget::new(32);
    let mut count = Input::new(&[0xff; 5], &cancel, &budget);
    assert!(matches!(
        count.u(),
        Err(Error::Invalid("overflowing unsigned LEB128"))
    ));
    let mut count = Input::new(&[0x80, 0], &cancel, &budget);
    assert!(matches!(
        count.u(),
        Err(Error::Invalid("nonminimal unsigned LEB128"))
    ));
    let bytes = standalone();
    let product = decode(&bytes, &cancel).unwrap();
    cancel.cancel();
    assert!(matches!(encode(&product, &cancel), Err(Error::Cancelled)));
    assert!(matches!(decode(&bytes, &cancel), Err(Error::Cancelled)));
}
