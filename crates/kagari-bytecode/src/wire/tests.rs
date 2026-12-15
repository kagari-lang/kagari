use super::*;
use crate::{
    program::ConstantOperand,
    program::{
        CompactFunction, CompactModule, CompactTarget, CompactVTable, DebugLocal, FuncDebugInfo,
        Origin, PcOrigin, SwitchCase, SwitchTable, TypedConstant,
    },
    word::{CompactOp, Opcode},
};
use kagari_base::{
    identity::{DefinitionKind, ModuleIdentity},
    span::Span,
};
use kagari_exec::{
    abi::representation::{SlotBank, SlotType},
    declarations::{
        TypeDeclaration, TypeDef, TypeDefKind, callable::CallableImplementation, host::HostFieldRef,
    },
    decode_limits::{MAX_INSTRUCTIONS, MAX_MODULES, MAX_NESTED_RECORDS},
    effects::EffectSet,
    exec_types::{ConcreteFunctionIdentity, InterfaceTableApplication, ModuleContract},
    exports::ProgramExports,
    ids::FunctionRef,
    layout::{EnumLayout, EnumVariantLayout, StructLayout},
    native_import::{
        NativeImport,
        callables::{NativeCallableApplication, NativeCallableOrigin},
    },
    source::{
        AuthoredDeclaration, AuthoredKind,
        manifest::{SourceDocumentAnchor, SourceManifest},
    },
    statics::{StaticContract, StaticDescriptor},
    updates::{CurrentTarget, StaticInitializer, UpdateEvidence},
};
use kagari_types::{
    callable::Signature,
    language::operation::NativeCallableRequirement,
    scalar::BuiltinType,
    ty::{NominalTy, Ty},
    variant::{MAX_VARIANT_LABELS, VariantShape},
    visibility::Visibility,
};

const URI: &str = "archive://only-one-origin-anchor.kgr";

fn module(identity: ModuleIdentity) -> CompactModule {
    CompactModule {
        identity,
        dependencies: vec![],
        contract: ModuleContract::default(),
        external_types: vec![],
        structures: vec![],
        enumerations: vec![],
        constants: vec![],
        statics: vec![],
        vtables: vec![],
        native_imports: vec![],
        host_fields: vec![],
    }
}

fn instance(declaration: DefinitionId) -> ConcreteFunctionIdentity {
    ConcreteFunctionIdentity {
        declaration,
        arguments: vec![],
        generated: None,
    }
}

pub(super) fn product() -> CompactProgram {
    let owner = DefinitionId::root(ModuleIdentity::root("fixture")).unwrap();
    let imported = DefinitionId::root(owner.module().child("providers").unwrap()).unwrap();
    let declare = |owner: &DefinitionId, kind, name| owner.child(kind, name, 0).unwrap();
    let entry = declare(&owner, DefinitionKind::Function, "entry");
    let other = declare(&imported, DefinitionKind::Function, "helper");
    let aggregate = declare(&imported, DefinitionKind::Struct, "Pair");
    let host = declare(&imported, DefinitionKind::HostType, "Host");
    let state = declare(&owner, DefinitionKind::Static, "state");
    let interface = declare(&imported, DefinitionKind::Trait, "Reader");
    let implementation = declare(&imported, DefinitionKind::Impl, "reader");
    let declaration = TypeDeclaration {
        declaration: aggregate.clone(),
        definition: TypeDef {
            name: "Pair".into(),
            kind: TypeDefKind::Struct,
            generic_params: vec![],
            bounds: vec![],
            fields: vec![],
            variants: vec![],
        },
    };
    let i8_ty = Ty::builtin(BuiltinType::I8);
    let string = Ty::builtin(BuiltinType::String);
    let unit = Ty::builtin(BuiltinType::Unit);
    let structure = Ty::structure(NominalTy {
        declaration: aggregate.clone(),
        arguments: vec![],
        associated_types: Default::default(),
    });
    let mut module = module(owner.module().clone());
    let mut provider = self::module(imported.module().clone());
    module.dependencies.push(ModuleRef::new(1));
    provider.contract.private_types.push(declaration.clone());
    module.external_types.push(declaration);
    module.structures.push(StructLayout {
        declaration: aggregate,
        arguments: vec![],
        fields: vec![],
    });
    module.enumerations.push(EnumLayout {
        declaration: declare(&owner, DefinitionKind::Enum, "Flag"),
        arguments: vec![],
        variants: vec![],
    });
    module.constants = vec![
        TypedConstant {
            ty: BuiltinType::F32,
            value: ConstantOperand::F32(f32::from_bits(0x7fc0_1234)),
        },
        TypedConstant {
            ty: BuiltinType::F64,
            value: ConstantOperand::F64(-0.0),
        },
        TypedConstant {
            ty: BuiltinType::U8,
            value: ConstantOperand::I64(255),
        },
    ];
    module.statics.push(StaticDescriptor {
        contract: StaticContract {
            declaration: state.clone(),
            supplier: owner.module().clone(),
            name: "state".into(),
            ty: i8_ty.clone(),
            mutable: true,
            visibility: Visibility::Private,
        },
        initializer: FunctionRef::new(1),
    });
    module.vtables.push(CompactVTable {
        application: InterfaceTableApplication {
            key: implementation.into(),
            arguments: vec![i8_ty.clone()],
        },
        targets: vec![
            CompactTarget::Function(FunctionRef::new(1)),
            CompactTarget::Native(0),
        ],
    });
    module.native_imports.push(NativeImport {
        receiver_access: None,
        result_adapter: None,
        instance: instance(declare(&imported, DefinitionKind::Function, "native")),
        binding: declare(&imported, DefinitionKind::Function, "binding"),
        signature: Signature {
            params: vec![],
            result: unit.clone(),
        },
        requirements: vec![],
        callables: vec![NativeCallableApplication {
            origin: NativeCallableOrigin::Implementation,
            requirement: NativeCallableRequirement {
                receiver: structure.clone(),
                member: declare(&interface, DefinitionKind::Method, "read"),
                interface: NominalTy {
                    declaration: interface,
                    arguments: vec![],
                    associated_types: Default::default(),
                },
                arguments: vec![],
            },
            instance: instance(other.clone()),
            implementation: CallableImplementation::Script,
            signature: Signature {
                params: vec![structure.clone()],
                result: i8_ty.clone(),
            },
            effects: EffectSet::native_call(),
        }],
    });
    module
        .host_fields
        .push(HostFieldRef::new(declare(&host, DefinitionKind::Field, "field")).unwrap());
    let first = CompactFunction {
        identity: instance(entry.clone()),
        signature: Signature {
            params: vec![
                string.clone(),
                i8_ty.clone(),
                structure.clone(),
                unit.clone(),
            ],
            result: unit.clone(),
        },
        refs: vec![
            SlotType::Value(string),
            SlotType::Value(structure),
            SlotType::Cell(i8_ty.clone()),
        ],
        scalars: vec![SlotType::Value(i8_ty), SlotType::Value(unit.clone())],
        max_out_refs: 7,
        max_out_scalars: 3,
        is_async: true,
        // Deliberately unverified: decoding preserves arbitrary words.
        words: vec![CompactOp(0xa1b2_c3ff), CompactOp(Opcode::ReturnUnit as u32)],
        switches: vec![SwitchTable {
            cases: vec![SwitchCase {
                choice: TypedConstant {
                    ty: BuiltinType::I8,
                    value: ConstantOperand::I32(-7),
                },
                offset: -1,
            }],
            default: 1,
        }],
        interface_calls: vec![],
        debug: FuncDebugInfo {
            origins: vec![
                PcOrigin {
                    pc: 0,
                    origin: Origin::Source {
                        file: 0,
                        span: 2..5,
                    },
                },
                PcOrigin {
                    pc: 1,
                    origin: Origin::Synthetic,
                },
            ],
            locals: vec![DebugLocal {
                name: "watched".into(),
                bank: SlotBank::Ref,
                slot: 2,
                pcs: 0..2,
            }],
        },
    };
    let second = CompactFunction {
        identity: instance(other.clone()),
        signature: Signature {
            params: vec![],
            result: unit,
        },
        refs: vec![],
        scalars: vec![],
        max_out_refs: 0,
        max_out_scalars: 0,
        is_async: false,
        words: vec![CompactOp(Opcode::ReturnUnit as u32)],
        switches: vec![],
        interface_calls: vec![],
        debug: FuncDebugInfo {
            origins: vec![PcOrigin {
                pc: 0,
                origin: Origin::Source {
                    file: 0,
                    span: 10..12,
                },
            }],
            locals: vec![],
        },
    };
    let update_evidence = UpdateEvidence {
        source_manifest: Some(SourceManifest {
            documents: vec![SourceDocumentAnchor {
                modules: vec![owner.module().clone(), imported.module().clone()],
                uri: URI.into(),
                byte_length: 20,
                fingerprint: 33,
            }],
            declarations: vec![
                AuthoredDeclaration {
                    declaration: entry.clone(),
                    kind: AuthoredKind::Function,
                    document: 0,
                    range: Span::new(0, 9),
                    fingerprint: 34,
                },
                AuthoredDeclaration {
                    declaration: other,
                    kind: AuthoredKind::Function,
                    document: 0,
                    range: Span::new(9, 15),
                    fingerprint: 35,
                },
            ],
        }),
        initializers: vec![StaticInitializer { declaration: state }],
        targets: vec![CurrentTarget {
            application: second.identity.clone(),
            body: second.identity.clone(),
            module: 1,
            function: FunctionRef::new(1),
        }],
        sources: vec![],
        bodies: vec![],
        selections: vec![],
    };
    CompactProgram {
        overflow: Default::default(),
        root: ModuleRef::new(0),
        modules: vec![module, provider],
        functions: vec![first, second],
        exports: ProgramExports {
            entry: Some(entry),
            ..Default::default()
        },
        source_manifest: update_evidence.source_manifest.clone(),
        update_evidence,
    }
}

#[test]
fn roundtrip_preserves_compact_tables_and_executable_source_manifest() {
    let original = product();
    let cancel = CancellationToken::default();
    let bytes = encode(&original, &cancel).unwrap();
    let expected = b"kagari-compact-executable-v2\0"
        .iter()
        .chain(&bytes)
        .fold(0xcbf29ce484222325u64, |h, &byte| {
            (h ^ u64::from(byte)).wrapping_mul(0x100000001b3)
        });
    assert_eq!(
        fingerprint(&original, &cancel).unwrap(),
        (expected, bytes.len())
    );
    assert_eq!(&bytes[..6], b"KBC2\x02\x00");
    assert_eq!(
        bytes
            .windows(URI.len())
            .filter(|bytes| *bytes == URI.as_bytes())
            .count(),
        2
    );
    assert!(
        bytes
            .windows(4)
            .any(|bytes| bytes == [0xff, 0xc3, 0xb2, 0xa1])
    );
    let restored = decode(&bytes, &cancel).unwrap();
    assert_eq!(restored.root, original.root);
    assert_eq!(restored.overflow, OverflowPolicy::Checked);
    // Identical words and anchors still require distinct native cache keys.
    let mut wrapping = original.clone();
    wrapping.overflow = OverflowPolicy::Wrapping;
    assert_ne!(fingerprint(&wrapping, &cancel).unwrap().0, expected);
    let wrapped = decode(&encode(&wrapping, &cancel).unwrap(), &cancel).unwrap();
    assert_eq!(wrapped.overflow, OverflowPolicy::Wrapping);
    assert_eq!(wrapped.root, original.root);
    assert_eq!(restored.exports, original.exports);
    assert_eq!(restored.source_manifest, original.source_manifest);
    assert_eq!(restored.update_evidence, original.update_evidence);
    for (actual, expected) in restored.modules.iter().zip(&original.modules) {
        assert_eq!(actual.identity, expected.identity);
        assert_eq!(actual.dependencies, expected.dependencies);
        assert_eq!(actual.contract, expected.contract);
        assert_eq!(actual.external_types, expected.external_types);
        assert_eq!(actual.structures, expected.structures);
        assert_eq!(actual.enumerations, expected.enumerations);
        assert_eq!(actual.statics, expected.statics);
        assert_eq!(actual.constants, expected.constants);
        assert_eq!(actual.vtables, expected.vtables);
        assert_eq!(actual.native_imports, expected.native_imports);
        assert_eq!(actual.host_fields, expected.host_fields);
    }
    for (actual, expected) in restored.functions.iter().zip(&original.functions) {
        assert_eq!(actual.identity, expected.identity);
        assert_eq!(actual.signature, expected.signature);
        assert_eq!(actual.refs, expected.refs);
        assert_eq!(actual.scalars, expected.scalars);
        assert_eq!(actual.max_out_refs, expected.max_out_refs);
        assert_eq!(actual.max_out_scalars, expected.max_out_scalars);
        assert_eq!(actual.is_async, expected.is_async);
        assert_eq!(actual.words, expected.words);
        assert_eq!(actual.switches, expected.switches);
        assert_eq!(actual.interface_calls, expected.interface_calls);
        assert_eq!(actual.debug, expected.debug);
    }
    assert_eq!(restored.modules.len(), 2);
    assert_eq!(restored.functions.len(), 2);
    let function = &restored.functions[0];
    assert_eq!(function.param_counts(), (2, 2));
    assert_eq!(function.refs[2].bank(), SlotBank::Ref);
    assert_eq!(
        function.refs[2].semantic_type(),
        function.scalars[0].semantic_type()
    );
    assert_eq!(function.scalars[0].bank(), SlotBank::Scalar);
    assert_eq!(encode(&restored, &cancel).unwrap(), bytes);
}

#[test]
fn rejects_incompatible_incomplete_and_noncanonical_files() {
    let program = product();
    let cancel = CancellationToken::default();
    let mut bytes = encode(&program, &cancel).unwrap();
    let mut invalid = bytes.clone();
    invalid[6..10].copy_from_slice(&(WRAPPING | program.modules.len() as u32).to_le_bytes());
    assert!(matches!(
        decode(&invalid, &cancel),
        Err(Error::Invalid("root module index"))
    ));
    assert!(matches!(decode(b"KBC\0", &cancel), Err(Error::BadMagic)));
    bytes[4] = 3;
    assert!(matches!(
        decode(&bytes, &cancel),
        Err(Error::UnsupportedIsa(3))
    ));
    bytes[4] = 2;
    assert!(matches!(
        decode(&bytes[..bytes.len() - 1], &cancel),
        Err(Error::Bin(_))
    ));
    bytes.push(0);
    assert!(matches!(decode(&bytes, &cancel), Err(Error::TrailingBytes)));

    let mut empty = product();
    empty.modules.truncate(1);
    empty.modules[0] = module(empty.modules[0].identity.clone());
    empty.functions.clear();
    empty.exports = ProgramExports::default();
    empty.source_manifest = None;
    empty.update_evidence = UpdateEvidence {
        source_manifest: None,
        sources: vec![],
        bodies: vec![],
        initializers: vec![],
        targets: vec![],
        selections: vec![],
    };
    let unused = DefinitionId::root(ModuleIdentity::root("unused")).unwrap();
    let mapped = PortableDefinitionTable::encode([&unused]).unwrap();
    let altered = encode_records(&empty, &mapped, &cancel).unwrap();
    assert!(matches!(
        decode(&altered, &cancel),
        Err(Error::NoncanonicalDefinitions)
    ));
}

#[test]
fn rejects_invalid_metadata_on_both_paths() {
    let cancel = CancellationToken::default();
    let reject = |program: &CompactProgram, problem| {
        assert!(matches!(encode(program, &cancel), Err(Error::Invalid(label)) if label == problem));
        let mapped = encoding(program, &cancel).unwrap();
        let bytes = encode_records(program, &mapped, &cancel).unwrap();
        assert!(matches!(decode(&bytes, &cancel), Err(Error::Invalid(label)) if label == problem));
    };

    let mut program = product();
    program.functions[1].debug.origins[0].origin = Origin::Source {
        file: 1,
        span: 0..1,
    };
    reject(&program, "origin file index");
    program.functions[1].debug.origins[0].origin = Origin::Source {
        file: 0,
        span: 20..21,
    };
    reject(&program, "origin span");
    program.functions[1].debug.origins[0].origin = Origin::Synthetic;
    let mut floats = program.clone();
    floats.functions[0].switches[0].cases[0].choice = TypedConstant {
        ty: BuiltinType::F32,
        value: ConstantOperand::F32(2.0),
    };
    reject(&floats, "non-discrete switch choice");
    program.modules[0].vtables[0].targets[1] = CompactTarget::Native(1);
    reject(&program, "vtable native index");
    program.modules[0].vtables[0].targets[1] = CompactTarget::Function(FunctionRef::new(2));
    reject(&program, "vtable function index");
    program.modules[0].vtables[0].targets.truncate(1);
    program.modules[0].constants[2].value = ConstantOperand::I64(256);
    reject(&program, "typed constant payload");
}

#[test]
fn limits_and_cancellation_precede_record_adoption() {
    let cancel = CancellationToken::default();
    let mut program = product();
    let bytes = encode(&program, &cancel).unwrap();
    cancel.cancel();
    assert!(matches!(encode(&program, &cancel), Err(Error::Cancelled)));
    assert!(matches!(decode(&bytes, &cancel), Err(Error::Cancelled)));

    let cancel = CancellationToken::default();
    let mut prefix = bytes[..18].to_vec();
    prefix[10..14].copy_from_slice(&(MAX_MODULES as u32 + 1).to_le_bytes());
    assert!(matches!(
        decode(&prefix, &cancel),
        Err(Error::Limit("modules"))
    ));

    program.functions[0]
        .words
        .resize(MAX_INSTRUCTIONS, CompactOp(0));
    assert!(matches!(
        encode(&program, &cancel),
        Err(Error::Limit("total function words"))
    ));
    let raw = encode_records(&program, &encoding(&program, &cancel).unwrap(), &cancel).unwrap();
    assert!(matches!(
        decode(&raw, &cancel),
        Err(Error::Limit("total function words"))
    ));
}

#[test]
fn write_side_nested_bounds_match_layout_and_signature_readers() {
    let cancel = CancellationToken::default();
    let mut program = product();
    let scalar = Ty::builtin(BuiltinType::I32);
    let signature = &mut program.functions[0].signature;
    signature.params = vec![scalar.clone(); MAX_NESTED_RECORDS];
    let layout = &mut program.modules[0].enumerations[0];
    layout.variants.push(EnumVariantLayout {
        declaration: layout
            .declaration
            .child(DefinitionKind::Variant, "Set", 0)
            .unwrap(),
        shape: VariantShape::Named((0..MAX_VARIANT_LABELS).map(|i| format!("v{i}")).collect()),
        payload: vec![scalar.clone(); MAX_NESTED_RECORDS],
    });
    let decoded = decode(&encode(&program, &cancel).unwrap(), &cancel).unwrap();
    assert_eq!(
        decoded.functions[0].signature,
        program.functions[0].signature
    );
    assert_eq!(
        decoded.modules[0].enumerations,
        program.modules[0].enumerations
    );

    program.functions[0].signature.params.push(scalar.clone());
    assert!(matches!(
        encode(&program, &cancel),
        Err(Error::Limit("signature parameters"))
    ));
    program.functions[0].signature.params.pop();

    program.modules[0].enumerations[0].variants[0]
        .payload
        .push(scalar);
    assert!(matches!(
        encode(&program, &cancel),
        Err(Error::Limit("enum variant payload"))
    ));
    let variant = &mut program.modules[0].enumerations[0].variants[0];
    variant.payload.pop();
    let VariantShape::Named(labels) = &mut variant.shape else {
        panic!("expected named variant");
    };
    labels.push("extra".into());
    assert!(matches!(
        encode(&program, &cancel),
        Err(Error::Limit("enum variant labels"))
    ));
}

#[test]
fn rejects_compact_dictionary_that_would_expand_repeated_names() {
    const SYMBOL: &str = "repeated-symbol";
    let cancel = CancellationToken::default();
    let owner = DefinitionId::root(ModuleIdentity::root("fixture")).unwrap();
    let ids: Vec<_> = (0..512)
        .map(|occurrence| {
            owner
                .child(DefinitionKind::Function, SYMBOL, occurrence)
                .unwrap()
        })
        .collect();
    let definitions = PortableDefinitionTable::encode(&ids).unwrap();
    let mut out = Output::new(&cancel);
    out.bytes(&MAGIC).unwrap();
    out.record(&(ISA_VERSION, ModuleRef::new(0), 1_u32, 0_u32))
        .unwrap();
    let table_start = out.bytes.len();
    out.definitions(&definitions.table).unwrap();
    let at = out
        .bytes
        .windows(SYMBOL.len())
        .position(|chunk| chunk == SYMBOL.as_bytes())
        .unwrap();
    let symbol_bytes = 140 * 1024;
    out.bytes.splice(
        at - 8..at + SYMBOL.len(),
        (symbol_bytes as u64)
            .to_le_bytes()
            .into_iter()
            .chain(std::iter::repeat_n(b'x', symbol_bytes)),
    );
    assert!(matches!(
        decode(&out.bytes, &cancel),
        Err(Error::Limit("expanded definition names"))
    ));
    // Parse the raw dictionary without materializing any copied definition
    // names, and exercise the writer's independent admission of these records.
    let oversized = Input::new(&out.bytes[table_start..], &cancel)
        .record()
        .unwrap();
    let mut writer = Output::new(&cancel);
    assert!(matches!(
        writer.definitions(&oversized),
        Err(Error::Limit("expanded definition names"))
    ));
}
