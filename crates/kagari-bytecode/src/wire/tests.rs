use super::{
    CompactCodecError as Error,
    archive::{self, Catalog, DebugPolicy, Delivery},
    chapter_14::standalone,
    decode,
    decode::{DebugSection, Reader, Tables},
    encode,
    io::{Budget, Input, Output, reserve},
    relocation::{Maps, Relocation},
    types::{Pool, RawTypes},
};
use crate::{
    artifact::{AdmissionMode, CompactArtifact, CompactArtifactError, admit, framing},
    disassembly::PreparedDisassembly,
    program::{
        CompactProgram, ConstantOperand, LocalKind, ModuleRef, TypedConstant,
        contract::{BodyRole, Shape, nominal},
        sections::{Item, Reload, Subject},
    },
    verify::{Record, Rule, Site, VerifiedCompactProgram, VerifyError},
    word::{CompactOp, Opcode, Operands, decode_at},
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_exec::{
    abi::representation::{SlotBank, SlotType},
    ids::FunctionRef,
};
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
        (0x3b, 0x12, "type tag"),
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
    for tag in [0x1c, 0x5f, 0x60] {
        let mut bytes = original.clone();
        bytes[0x98] = tag;
        repair_digest(&mut bytes);
        assert!(matches!(
            read(&bytes),
            CompactArtifactError::Verification(VerifyError::InvalidProduct {
                rule: Rule::Word,
                site: Site {
                    record: Record::Function(0),
                    pc: Some(0)
                },
                reason: "invalid instruction word encoding",
            })
        ));
    }
    for (offset, change, rule, pc, why) in [
        (0x9d, &[1][..], Rule::Word, 1, "local register index"),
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
fn instruction_boundaries_distinguish_tags_from_extension_data() {
    let cancel = CancellationToken::default();
    let mut program = decode(&standalone(), &cancel).unwrap();
    program.entry = None;
    let load = |program: &CompactProgram| {
        let bytes = encode(program, &cancel).unwrap();
        admit(&bytes, &[], AdmissionMode::Tooling, &cancel).unwrap()
    };
    for divisor in [0x5f, 0x60] {
        program.functions[0].words = [0x00bf_0001, 0x69, divisor, 0x1b].map(CompactOp).into();
        let verified = load(&program);
        let ops = verified.instructions(FunctionRef::new(0)).unwrap();
        assert_eq!(ops.len(), 3);
        assert_eq!(
            ops[1].operands,
            Operands::AluImm {
                dst: 0,
                lhs: 0,
                imm: divisor as i32
            }
        );
        assert_eq!(ops[2].start_pc, 3);
    }
    let body = &mut program.functions[0];
    let boolean = Ty::builtin(BuiltinType::Bool);
    body.signature.params = vec![boolean.clone()];
    body.signature.result = Ty::builtin(BuiltinType::Unit);
    body.scalars = vec![SlotType::Value(boolean)];
    body.words = [0x0002_0012, 0x19, 0x19].map(CompactOp).into();
    let verified = load(&program);
    assert_eq!(
        verified.instructions(FunctionRef::new(0)).unwrap()[0].opcode,
        Opcode::JumpIfFalse
    );
}

/// Chapter 14: hand-authored T1 and M0 bytes, including the local F5 maps.
/// Only the empty caller module and ordinary body shell come from the standalone file.
fn range_product(cancel: &CancellationToken) -> CompactProgram {
    let types = [
        6, 3, 13, 0x18, 0, 0, 1, 0, 0x18, 0, 1, 1, 0, 0x18, 0, 2, 0, 0x18, 0, 3, 1, 1,
    ];
    let module = [
        0, 0, 0, 0, 0, 0, 0, 0, 0, 4, // Module, eight empty lists, four layouts
        0, 2, 2, 0, 2, 0, 1, 1, 2, 0, 1, // Range<I32>
        2, 2, 2, 0, 2, 0, 1, 1, 2, 0, 1, // RangeInclusive<I32>
        3, 2, 0, // RangeFull
        4, 2, 1, 1, 2, 0, 5, // RangeTo<String>
        0, // no views
    ];
    let budget = Budget::new(types.len() + module.len());
    let owner = ModuleIdentity::root("intervals");
    let modules = vec![owner.clone()];
    let strings = [
        "Range",
        "RangeInclusive",
        "RangeFull",
        "RangeTo",
        "start",
        "end",
    ]
    .map(Into::into);
    let mut input = Input::new(&types, cancel, &budget);
    let types = RawTypes::read(&mut input)
        .unwrap()
        .resolve(&modules, &strings, &budget, cancel)
        .unwrap();
    input.finish().unwrap();
    let tables = Tables {
        modules,
        strings: strings.into(),
        types,
        functions: 0,
    };
    let maps = Maps {
        strings: vec![4, 5],
        types: vec![2, 0, 3, 4, 5, 1],
        ..Maps::default()
    };
    let supplier = Reader::new(
        Input::new(&module, cancel, &budget),
        &tables,
        Relocation::resolve(&maps),
    )
    .module(owner, vec![])
    .unwrap();
    let mut program = decode(&standalone(), cancel).unwrap();
    program.entry = None;
    program.root = ModuleRef::new(1);
    program.modules.insert(0, supplier);
    let caller = &mut program.modules[1];
    caller.dependencies.push(ModuleRef::new(0));
    caller.structures = tables.types[2..].to_vec();
    let body = &mut program.functions[0];
    let int = Ty::builtin(BuiltinType::I32);
    body.signature.params = vec![int.clone(); 2];
    body.scalars = vec![SlotType::Value(int); 2];
    body.refs = vec![SlotType::Value(caller.structures[0].clone())];
    body.max_out_scalars = 2;
    body.words = [0x0001_0307, 0x0207, 0x0002_002d, 0, 0x2f, 0x0001_0000, 0x1b]
        .map(CompactOp)
        .into();
    program
}

fn split_product(program: &CompactProgram, cancel: &CancellationToken) -> [Vec<u8>; 2] {
    // Raw emission repairs lengths, relocations and digests, not executable validity.
    let files = archive::encode(
        archive::Input::Raw(program),
        Delivery::Package,
        &Catalog::new(&[]),
        cancel,
    )
    .unwrap();
    let [root, library]: [_; 2] = files
        .try_into()
        .unwrap_or_else(|_| panic!("expected a root and one companion"));
    assert_eq!(library.id, "intervals");
    [root, library].map(|file| framing::encode(file.bytes, None, cancel).unwrap())
}

#[test]
fn stripped_range_operands_preserve_nominal_identity_and_final_slots() {
    let cancel = CancellationToken::default();
    let mut program = range_product(&cancel);
    let [root, library] = split_product(&program, &cancel);
    let listing =
        PreparedDisassembly::from_bytes_with_dependencies(&root, &[&library], &cancel).unwrap();
    let mut text = vec![];
    listing.write_disassembly(&mut text, None).unwrap();
    let text = String::from_utf8(text).unwrap();
    assert!(text.contains("ref[0]: value struct intervals::Range<i32>"));
    assert!(text.contains("0000: MoveToOutScalar a=3, b=1"));
    assert!(
        text.contains("0002: MakeStruct refs=0, scalars=2, dst=ref[0], layout=0 ; @1:struct#0")
    );
    assert!(text.contains("0004: GetStructFieldScalar"));

    let load = |program: &CompactProgram| {
        let [root, library] = split_product(program, &cancel);
        let verified = admit(&root, &[&library], AdmissionMode::Tooling, &cancel).unwrap();
        let linked = verified.program();
        assert!(
            linked.reload.is_none()
                && linked.reflection.is_none()
                && linked.source_manifest.is_none()
        );
        assert_eq!(linked.functions, program.functions);
        assert_eq!(linked.modules, program.modules);
        verified
    };
    // Reverse staging, exchange only the sources, or reuse the same local.
    for moves in [
        [0x0207, 0x0001_0307],
        [0x0307, 0x0001_0207],
        [0x0307, 0x0207],
    ] {
        program.functions[0].words[..2].copy_from_slice(&moves.map(CompactOp));
        let verified = load(&program);
        let layout = verified.struct_layout(FunctionRef::new(0), 0).unwrap();
        assert!(layout.is_value);
        assert_eq!(layout.fields[0].name, "start");
        assert_eq!(layout.fields[1].name, "end");
    }
    let types = &program.modules[1].structures;
    let body = &mut program.functions[0];
    body.signature.params.clear();
    body.signature.result = types[2].clone();
    body.scalars.clear();
    body.refs = vec![SlotType::Value(types[2].clone())];
    body.max_out_scalars = 0;
    body.words = [0x2d, 2, 0x1a].map(CompactOp).into();
    let verified = load(&program);
    let full = verified.struct_layout(FunctionRef::new(0), 2).unwrap();
    assert!(full.is_value && full.arguments.is_empty() && full.fields.is_empty());

    let body = &mut program.functions[0];
    let string = Ty::builtin(BuiltinType::String);
    body.signature.params = vec![string.clone()];
    body.signature.result = types[3].clone();
    body.refs = vec![
        SlotType::Value(string.clone()),
        SlotType::Value(types[3].clone()),
    ];
    body.max_out_refs = 1;
    body.words = [0x0206, 0x0100_022d, 3, 0x011a].map(CompactOp).into();
    let verified = load(&program);
    let to = verified.struct_layout(FunctionRef::new(0), 3).unwrap();
    assert_eq!(to.arguments, slice::from_ref(&string));
    assert_eq!(to.fields[0].ty, string);

    // The consumer still lists RangeInclusive<I32> even though no instruction uses it.
    let unused = program.modules[0].layouts.remove(1).ty();
    program.reload = Some(Reload {
        recipes: vec![],
        extra_layouts: vec![unused],
    });
    let [root, library] = split_product(&program, &cancel);
    assert!(matches!(
        admit(&root, &[&library], AdmissionMode::Tooling, &cancel),
        Err(CompactArtifactError::Verification(
            VerifyError::InvalidProduct {
                rule: Rule::Type,
                reason: "missing closed layout",
                ..
            }
        ))
    ));
}

#[test]
fn stripped_range_rejects_invalid_fields_at_the_consuming_instruction() {
    let cancel = CancellationToken::default();
    let original = range_product(&cancel);
    let reject = |program: &CompactProgram, rule, pc, reason| {
        let [root, library] = split_product(program, &cancel);
        let error = admit(&root, &[&library], AdmissionMode::Tooling, &cancel).unwrap_err();
        let CompactArtifactError::Verification(error) = error else {
            panic!("expected verifier rejection, got {error}");
        };
        assert_eq!(
            error,
            VerifyError::InvalidProduct {
                rule,
                site: Site {
                    record: Record::Function(0),
                    pc: Some(pc)
                },
                reason,
            }
        );
    };
    let mut missing = original.clone();
    missing.functions[0].words[0] = CompactOp(0x0001_0207);
    reject(
        &missing,
        Rule::Flow,
        2,
        "uninitialized or mistyped aggregate input",
    );
    let mut wrong = original.clone();
    let body = &mut wrong.functions[0];
    let unsigned = Ty::builtin(BuiltinType::U32);
    body.signature.params[1] = unsigned.clone();
    body.scalars[1] = SlotType::Value(unsigned);
    reject(
        &wrong,
        Rule::Flow,
        2,
        "uninitialized or mistyped aggregate input",
    );
    let mut nominal = original.clone();
    nominal.functions[0].words[3] = CompactOp(1);
    reject(&nominal, Rule::Word, 2, "local operand exact type");
    let mut private = original.clone();
    let Shape::Structure(layout) = &mut private.modules[0].layouts[0].shape else {
        unreachable!()
    };
    layout.fields[0].visibility = Visibility::Private;
    reject(&private, Rule::Link, 2, "struct field construction access");
    let mut store = original.clone();
    store.functions[0].words[4] = CompactOp(0x53);
    reject(&store, Rule::Link, 4, "write to immutable struct field");
    let mut identity = original;
    let body = &mut identity.functions[0];
    body.scalars
        .push(SlotType::Value(Ty::builtin(BuiltinType::Bool)));
    // The Bool destination shifts the outgoing scalar base from 2 to 3.
    body.words = [0x0001_0407, 0x0307, 0x0003_002d, 0, 0x0263, 0x1b]
        .map(CompactOp)
        .into();
    reject(
        &identity,
        Rule::Word,
        4,
        "identity comparison requires object references",
    );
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

fn standalone_with_sections(sections: &[u8]) -> Vec<u8> {
    // Replace chapter 14's zero section count. Only the four enclosing
    // lengths grow (delivery, graph, expanded manifest and raw block).
    let mut bytes = standalone();
    bytes.splice(0x58..0x59, sections.iter().copied());
    for offset in [4, 0x19, 0x23, 0x27] {
        bytes[offset] += u8::try_from(sections.len() - 1).unwrap();
    }
    bytes
}

fn with_sections(sections: &[u8], policy: DebugPolicy) -> Result<archive::Linked, Error> {
    let bytes = standalone_with_sections(sections);
    archive::decode_with_debug(
        framing::decode(&bytes)?.0,
        &[],
        archive::installed(),
        policy,
        &CancellationToken::default(),
    )
}

#[test]
fn all_debug_policies_require_complete_outer_framing() {
    for policy in [DebugPolicy::Eager, DebugPolicy::Defer, DebugPolicy::Discard] {
        for (sections, expected) in [
            (
                &[2, 1, 0, 1, 0][..],
                Error::Invalid("optional section order or kind"),
            ),
            (
                &[2, 1, 0, 4, 0],
                Error::Invalid("optional section order or kind"),
            ),
            (
                &[2, 2, 0, 1, 0],
                Error::Invalid("optional section order or kind"),
            ),
            (&[1, 1, 2, 0], Error::Invalid("truncated field")),
            (
                &[1, 1, 128, 0],
                Error::Invalid("nonminimal unsigned LEB128"),
            ),
            (&[1, 1, 0, 0], Error::TrailingBytes),
        ] {
            assert_eq!(with_sections(sections, policy).err(), Some(expected));
        }
        assert!(matches!(
            with_sections(&[0], policy).unwrap().debug,
            DebugSection::Complete
        ));
    }
}

#[test]
fn independent_source_free_watches_roundtrip_without_changing_execution() {
    let cancel = CancellationToken::default();
    let plain = CompactArtifact::from_bytes(&standalone(), &cancel).unwrap();
    // F6 describes the initialized scalar at ReturnScalar. Even a parameter
    // or capture label here is just a claim; the entry still takes no inputs.
    let bytes = standalone_with_sections(&[
        1, 1, 33, 0, 1, 0, 0, 3, // Debug, no documents, F0, no origins, three watches
        1, 1, 0, 1, 2, 0, 1, 255, 255, 255, 255, 15, // Local, mutable, max depth
        1, 1, 0, 1, 2, 1, 0, 0, // Parameter
        1, 1, 0, 1, 2, 2, 1, 0, // Capture
    ]);
    let first = CompactArtifact::from_bytes(&bytes, &cancel).unwrap();
    let encoded = first.to_bytes(&cancel).unwrap();
    let second = CompactArtifact::from_bytes(&encoded, &cancel).unwrap();
    for artifact in [&first, &second] {
        assert_eq!(
            artifact.executable_fingerprint(&cancel).unwrap(),
            plain.executable_fingerprint(&cancel).unwrap()
        );
        let locals = &artifact.program().program().functions[0].debug.locals;
        assert_eq!(locals.len(), 3);
        for (local, expected) in locals.iter().zip([
            (LocalKind::Local, true, u32::MAX),
            (LocalKind::Parameter, false, 0),
            (LocalKind::Capture, true, 0),
        ]) {
            assert_eq!((local.kind, local.mutable, local.depth), expected);
            assert_eq!(local.name, "main");
            assert_eq!(local.bank, SlotBank::Scalar);
            assert_eq!(local.slot, 0);
            assert_eq!(local.pcs, 1..2);
        }
    }
    let listing = PreparedDisassembly::from_bytes(&encoded, &cancel).unwrap();
    let mut text = vec![];
    listing.write_disassembly(&mut text, None).unwrap();
    let text = String::from_utf8(text).unwrap();
    assert!(text.contains("scalar[0] words 1..2 kind=Local mutable=true depth=4294967295"));
    assert!(text.contains("kind=Parameter mutable=false depth=0"));
    assert!(text.contains("kind=Capture mutable=true depth=0"));
}

#[test]
fn deferred_debug_outlives_delivery_and_retries_without_watch_names() {
    let cancel = CancellationToken::default();
    // Document "p", one location and a scalar Watch named "main". Follow
    // Debug with an independent reflection item and an empty reload record.
    let mut sections = vec![3, 1, 51, 1, 0, 4];
    sections.extend([42; 32]);
    sections.extend([1, 0, 1, 1, 0, 2, 4, 1, 1, 1, 0, 1, 2, 0, 1, 2]);
    sections.extend([2, 5, 1, 1, 0, 1, 0, 3, 2, 0, 0]);
    let eager = with_sections(&sections, DebugPolicy::Eager).unwrap();
    assert!(matches!(eager.debug, DebugSection::Complete));
    let mut expected = eager.program.functions[0].debug.clone();
    assert_eq!(expected.origins[0].pc, 1);
    assert_eq!(expected.locals[0].name, "main");
    assert_eq!(expected.locals[0].bank, SlotBank::Scalar);
    assert_eq!(expected.locals[0].pcs, 1..2);
    assert_eq!(expected.locals[0].kind, LocalKind::Local);
    assert!(expected.locals[0].mutable);
    assert_eq!(expected.locals[0].depth, 2);
    expected.locals[0].name.clear();
    let lazy = with_sections(&sections, DebugPolicy::Defer).unwrap();
    let discarded = with_sections(&sections, DebugPolicy::Discard).unwrap();
    assert!(matches!(discarded.debug, DebugSection::Discarded));
    for program in [&lazy.program, &discarded.program] {
        assert!(program.source_manifest.is_none());
        assert_eq!(program.functions[0].debug, Default::default());
        assert_eq!(program.reflection, eager.program.reflection);
        assert_eq!(program.reload, Some(Reload::default()));
    }
    let DebugSection::Deferred(debug) = lazy.debug else {
        panic!("missing deferred map")
    };
    let cancelled = CancellationToken::default();
    cancelled.cancel();
    assert_eq!(debug.decode(&cancelled), Err(Error::Cancelled));
    let (manifest, maps) = debug.decode(&cancel).unwrap();
    assert_eq!(manifest.documents[0].uri, "p");
    assert_eq!(Some(manifest), eager.program.source_manifest);
    assert_eq!(maps, [(FunctionRef::new(0), expected)]);
}

#[test]
fn malformed_debug_is_local_and_only_decoded_on_demand() {
    let cancel = CancellationToken::default();
    for (bytes, expected) in [
        (&[0, 1, 1, 0, 0][..], Error::Invalid("function index")),
        (
            &[0, 1, 0, 0, 1, 2, 1, 0, 0, 2, 0, 0, 0],
            Error::Invalid("string index"),
        ),
        (
            &[0, 1, 0, 0, 1, 1, 2, 0, 0, 2, 0, 0, 0],
            Error::Invalid("invalid flag"),
        ),
        (
            &[0, 1, 0, 0, 1, 1, 1, 0, 1, 2, 3, 0, 0],
            Error::Invalid("watch kind"),
        ),
        (
            &[0, 1, 0, 0, 1, 1, 1, 0, 1, 2, 0, 2, 0],
            Error::Invalid("invalid flag"),
        ),
        (
            &[0, 1, 0, 0, 1, 1, 1, 0, 1, 2],
            Error::Invalid("truncated fixed field"),
        ),
        (
            &[0, 1, 0, 0, 1, 1, 1, 0, 1, 2, 0, 1, 128, 0],
            Error::Invalid("nonminimal unsigned LEB128"),
        ),
        (
            &[0, 1, 0, 0, 1, 1, 1, 0, 1, 2, 0, 1, 255, 255, 255, 255, 16],
            Error::Invalid("overflowing unsigned LEB128"),
        ),
        (&[0, 0, 0], Error::TrailingBytes),
    ] {
        let mut sections = vec![2, 1, bytes.len() as u8];
        sections.extend(bytes);
        sections.extend([3, 2, 0, 0]);
        for policy in [DebugPolicy::Eager, DebugPolicy::Defer, DebugPolicy::Discard] {
            let linked = with_sections(&sections, policy).unwrap();
            assert_eq!(linked.program.reload, Some(Reload::default()));
            assert!(linked.program.source_manifest.is_none());
            if matches!(policy, DebugPolicy::Defer) {
                let DebugSection::Deferred(debug) = linked.debug else {
                    panic!("missing deferred map")
                };
                assert_eq!(debug.decode(&cancel).unwrap_err(), expected);
            } else {
                assert!(matches!(linked.debug, DebugSection::Discarded));
            }
        }
    }
}

#[test]
fn deferred_watch_names_charge_the_original_independent_allowance_per_attempt() {
    let cancel = CancellationToken::default();
    let mut program = decode(&standalone(), &cancel).unwrap();
    let sections = [
        1, 1, 21, 0, 1, 0, 0, 2, // F0, two watches sharing one dictionary entry
        0, 1, 0, 0, 1, 0, 0, 1, 0, 1, 0, 1, 2, 0, 0, 1,
    ];
    for size in [128, 129] {
        let budget = Budget::new(0);
        budget.credit(1);
        budget.owned(256).unwrap();
        let tables = Tables {
            strings: vec!["x".repeat(size).into()],
            functions: 1,
            modules: vec![],
            types: vec![],
        };
        let DebugSection::Deferred(debug) = tables
            .sections(
                Input::new(&sections, &cancel, &budget),
                &mut program,
                DebugPolicy::Defer,
            )
            .unwrap()
        else {
            panic!("missing deferred map")
        };
        for _ in 0..2 {
            let result = debug.decode(&cancel);
            if size == 128 {
                assert_eq!(result.unwrap().1[0].1.locals.len(), 2);
            } else {
                assert_eq!(result, Err(Error::Limit("dictionary reference expansion")));
            }
        }
    }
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
    let name = tables.strings[0].clone();
    let deferred = tables
        .sections(
            Input::new(&sections, &cancel, &budget),
            &mut program,
            DebugPolicy::Eager,
        )
        .unwrap();
    assert!(matches!(deferred, DebugSection::Discarded));
    assert!(program.source_manifest.is_none());
    let rows = program.reflection.unwrap();
    assert_eq!(rows[0].name.as_str(), name.as_ref());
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
