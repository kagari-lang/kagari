use super::{CompactArtifact, CompactArtifactError, encode_unverified, framing};
use crate::{
    disassembly::{DisassemblyError, PreparedDisassembly},
    evidence::project_evidence,
    program::ConstantOperand,
    program::ModuleRef,
    program::{CompactFunction, CompactModule, CompactProgram, Origin, PcOrigin, TypedConstant},
    source_package::SourcePackageError,
    verify::{VerifiedCompactProgram, VerifyError},
    wire::{
        CompactCodecError,
        archive::{self, Catalog, Delivery},
    },
    word::{Opcode, Operands, decode_at, encode},
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
    span::Span,
};
use kagari_exec::{
    abi::representation::SlotType,
    declarations::{FnDecl, NativeDeclaration, callable::CallableImplementation},
    exec_types::{
        ClosureKind, ConcreteFunctionIdentity, GeneratedEntry,
        named::{NamedContract, NamedDeclaration},
    },
    native_import::NativeImport,
    source::{
        AuthoredDeclaration, AuthoredKind, ExecutableOrigin, ExecutableSource, SourceDocument,
        SourcePackage,
        manifest::{SourceDocumentAnchor, SourceManifest},
        text_fingerprint,
    },
    updates::{BodyClassification, BodyRecord, BodyRequirement, SourceRecord, UpdateEvidence},
};
use kagari_types::{
    callable::Signature,
    declaration::FnSignatureCore,
    scalar::BuiltinType,
    ty::{Ty, TyKind},
    visibility::Visibility,
};
use lz4_flex::block::decompress_into;
use std::iter::repeat_n;

// The exact non-ASCII byte offsets and CRLF are part of the source contract.
const TEXT: &str = "// π\r\nfn run() -> i32 { let f = || {}; 7 }\r\n";

fn fixture(cancel: &CancellationToken) -> (CompactProgram, SourcePackage) {
    fixture_in(ModuleIdentity::single_file("exact-source"), cancel)
}

fn fixture_in(
    module: ModuleIdentity,
    cancel: &CancellationToken,
) -> (CompactProgram, SourcePackage) {
    let root = DefinitionId::root(module.clone()).unwrap();
    let named = |name| ConcreteFunctionIdentity {
        declaration: root.child(DefinitionKind::Function, name, 0).unwrap(),
        arguments: vec![],
        generated: None,
    };
    let run = named("run");
    let native = named("native");
    let binding = named("host_native").declaration;
    let closure = ConcreteFunctionIdentity {
        declaration: root.clone(),
        arguments: vec![],
        generated: Some(
            GeneratedEntry::Closure {
                owner: run.clone().into(),
                site: 1,
                kind: ClosureKind::Sync,
            }
            .into(),
        ),
    };
    let i32_ty = Ty::builtin(BuiltinType::I32);
    let unit = Ty::builtin(BuiltinType::Unit);
    let closure_ty = Ty::new(TyKind::Function {
        params: vec![],
        result: Box::new(unit.clone()),
    });
    let signature = |result| Signature {
        params: vec![],
        result,
    };
    let declaration = |name: &str, return_type, implementation| FnDecl {
        host_policy: None,
        method_policy: Default::default(),
        implementation,
        signature: FnSignatureCore {
            name: name.into(),
            params: vec![],
            generic_params: vec![],
            bounds: vec![],
            return_type,
        },
    };
    let syntax = TEXT.trim_end().find("fn").unwrap()..TEXT.trim_end().len();
    let document = SourceDocument::new(
        vec![module.clone()],
        "archive://exact-source.kgr".into(),
        TEXT.into(),
    );
    let authored = AuthoredDeclaration {
        declaration: run.declaration.clone(),
        kind: AuthoredKind::Function,
        document: 0,
        fingerprint: text_fingerprint(&TEXT[syntax.clone()]),
        range: Span::new(syntax.start, syntax.end),
    };
    let manifest = SourceManifest {
        documents: vec![SourceDocumentAnchor::from_document(&document)],
        declarations: vec![authored.clone()],
    };
    let mut module = CompactModule {
        identity: module,
        dependencies: vec![],
        contract: Default::default(),
        external_types: vec![],
        structures: vec![],
        enumerations: vec![],
        constants: vec![TypedConstant {
            ty: BuiltinType::I32,
            value: ConstantOperand::I32(7),
        }],
        statics: vec![],
        vtables: vec![],
        native_imports: vec![NativeImport {
            instance: native.clone(),
            binding: binding.clone(),
            signature: signature(unit.clone()),
            receiver_access: None,
            result_adapter: None,
            requirements: vec![],
            callables: vec![],
        }],
        host_fields: vec![],
    };
    module.contract.named_declarations.push(NamedDeclaration {
        declaration: run.declaration.clone(),
        visibility: Visibility::Private,
        ambiguous_local_body: None,
        contract: NamedContract::Function(declaration(
            "run",
            i32_ty.clone(),
            CallableImplementation::Script,
        )),
    });
    module.contract.native_declarations.push(NativeDeclaration {
        declaration: native.declaration.clone(),
        function: declaration(
            "native",
            unit.clone(),
            CallableImplementation::Native(binding.clone()),
        ),
        concrete_result: None,
        callable_requirements: vec![],
    });
    let mut program = CompactProgram {
        overflow: Default::default(),
        root: ModuleRef::new(0),
        modules: vec![module],
        functions: vec![],
        exports: Default::default(),
        source_manifest: Some(manifest.clone()),
        update_evidence: UpdateEvidence {
            source_manifest: Some(manifest),
            sources: vec![SourceRecord {
                declaration: run.declaration.clone(),
                bodies: vec![run.clone(), closure.clone()],
                tokens: vec![],
                inputs: vec![],
                calls: vec![],
            }],
            bodies: vec![],
            initializers: vec![],
            targets: vec![],
            selections: vec![],
        },
    };
    for (identity, signature, classification, code) in [
        (
            run.clone(),
            signature(i32_ty.clone()),
            BodyClassification::Named(run.declaration.clone()),
            vec![
                (
                    Opcode::MakeClosure,
                    Operands::MakeClosure {
                        ref_base: 0,
                        scalar_base: 0,
                        dst: 0,
                        target: 1,
                    },
                ),
                (Opcode::LoadConst, Operands::Index { reg: 0, index: 0 }),
                (Opcode::ReturnScalar, Operands::A { a: 0 }),
            ],
        ),
        (
            closure.clone(),
            signature(unit),
            BodyClassification::Closure(run.clone()),
            vec![(Opcode::ReturnUnit, Operands::None)],
        ),
    ] {
        let named = identity == run;
        let mut body = CompactFunction {
            identity: identity.clone(),
            signature: signature.clone(),
            refs: if named {
                vec![SlotType::Value(closure_ty.clone())]
            } else {
                vec![]
            },
            scalars: if named {
                vec![SlotType::Value(i32_ty.clone())]
            } else {
                vec![]
            },
            max_out_refs: 0,
            max_out_scalars: 0,
            is_async: false,
            words: vec![],
            switches: vec![],
            interface_calls: vec![],
            debug: Default::default(),
        };
        for (opcode, operands) in code {
            body.debug.origins.push(PcOrigin {
                pc: body.words.len() as u32,
                origin: Origin::Source {
                    file: 0,
                    span: syntax.start as u32..syntax.end as u32,
                },
            });
            body.words
                .extend_from_slice(encode(opcode, operands).unwrap().as_words());
        }
        program.functions.push(body);
        program.update_evidence.bodies.push(BodyRecord {
            requirement: BodyRequirement {
                origin: identity,
                calls: vec![],
            },
            classification,
            signature,
            captures: vec![],
            initializer_code: None,
            actual_format: 0,
            actual_instructions: vec![],
        });
    }
    project_evidence(&mut program, cancel).unwrap();
    let package = SourcePackage {
        executable_fingerprint: 0,
        documents: vec![document],
        declarations: vec![authored],
        executables: vec![
            ExecutableSource {
                target: run.clone(),
                authored: Some(run.declaration.clone()),
                native_binding: None,
                origin: ExecutableOrigin::Named,
            },
            ExecutableSource {
                target: closure,
                authored: Some(run.declaration),
                native_binding: None,
                origin: ExecutableOrigin::Closure,
            },
            ExecutableSource {
                target: native,
                authored: None,
                native_binding: Some(binding),
                origin: ExecutableOrigin::Native,
            },
        ],
    };
    (program, package)
}

fn export(program: CompactProgram, cancel: &CancellationToken) -> CompactArtifact {
    CompactArtifact::from_verified(
        VerifiedCompactProgram::new(program, cancel).unwrap(),
        cancel,
    )
    .unwrap()
}

#[test]
fn closure_relocation_follows_the_target_after_reordering() {
    let cancel = CancellationToken::default();
    let (mut program, _) = fixture(&cancel);
    let before = export(program.clone(), &cancel).to_bytes(&cancel).unwrap();
    program.functions.swap(0, 1);
    // The extension word of MakeClosure names the original target.
    program.functions[1].words[1].0 = 0;
    project_evidence(&mut program, &cancel).unwrap();
    let after = export(program, &cancel).to_bytes(&cancel).unwrap();
    for (bytes, caller, target) in [(&before, 0, 1), (&after, 1, 0)] {
        let loaded = CompactArtifact::from_bytes(bytes, &cancel).unwrap();
        let words = &loaded.program().program().functions[caller].words;
        assert!(matches!(decode_at(words,0).unwrap().operands,
            Operands::MakeClosure{target: actual,..} if actual == target));
        assert_eq!(loaded.to_bytes(&cancel).unwrap(), *bytes);
    }
}

#[test]
fn platform_checks_never_cover_a_changed_realization_under_the_same_contract() {
    let cancel = CancellationToken::default();
    let (mut program, _) = fixture_in(
        ModuleIdentity::root("kagari-core").child("sample").unwrap(),
        &cancel,
    );
    let (image, _) = export(program.clone(), &cancel)
        .build_provider("core", &[], &cancel)
        .unwrap();
    let supplier = || Catalog::new(&[("core", &image)]);
    let warm = supplier();
    let encode = |graph: &CompactProgram| {
        let files = archive::encode(graph, Delivery::Package, &warm, &cancel).unwrap();
        framing::encode(&files[0].bytes, None, &cancel).unwrap()
    };
    let original = encode(&program);
    CompactArtifact::load(&original, &[], &warm, &cancel).unwrap();
    let linked =
        archive::decode(framing::decode(&original).unwrap().0, &[], &warm, &cancel).unwrap();
    assert!(linked.checks.reusable(0));

    // The same body still loads slot zero. Its changed type violates the
    // scalar load contract even though the declarations have a warm seal.
    program.modules[0].constants[0] = TypedConstant {
        ty: BuiltinType::F64,
        value: ConstantOperand::F64(1.0),
    };
    let changed = encode(&program);
    let expected = VerifiedCompactProgram::new(program, &cancel).unwrap_err();
    let fresh = supplier();
    for catalog in [&fresh, &warm] {
        let error = CompactArtifact::load(&changed, &[], catalog, &cancel).unwrap_err();
        assert!(
            matches!(error,CompactArtifactError::Verification(ref actual) if *actual==expected),
            "{error:?}"
        );
    }
    let linked =
        archive::decode(framing::decode(&original).unwrap().0, &[], &fresh, &cancel).unwrap();
    assert!(!linked.checks.reusable(0));
}

#[test]
fn canonicality_does_not_depend_on_the_compressors_match_choices() {
    let cancel = CancellationToken::default();
    let (program, _) = fixture(&cancel);
    let artifact = export(program, &cancel);
    let original = artifact.to_bytes(&cancel).unwrap();
    let mut payload = framing::decode(&original).unwrap().0.to_vec();
    let manifest_length = 12 + u64::from_le_bytes(payload[4..12].try_into().unwrap()) as usize;
    let start = manifest_length + 4;
    let size = u32::from_le_bytes(payload[manifest_length..start].try_into().unwrap()) as usize;
    let expanded = u32::from_le_bytes(payload[start + 6..start + 10].try_into().unwrap()) as usize;
    assert!((15..65536).contains(&expanded));
    let mut block = vec![0; expanded];
    let actual = decompress_into(&payload[start + 14..start + size], &mut block).unwrap();
    assert_eq!(actual, expanded);
    // LZ4 permits one all-literal sequence. This intentionally differs from
    // the producer so loading works across 32- and 64-bit match finders.
    let mut literal = vec![0xf0];
    let extra = expanded - 15;
    literal.extend(repeat_n(255, extra / 255));
    literal.push((extra % 255) as u8);
    literal.extend(block);
    assert!(literal.len() > size - 14);
    payload[manifest_length..start].copy_from_slice(&((literal.len() + 14) as u32).to_le_bytes());
    payload[start + 10..start + 14].copy_from_slice(&(literal.len() as u32).to_le_bytes());
    payload.splice(start + 14..start + size, literal);
    let bytes = framing::encode(&payload, None, &cancel).unwrap();
    let loaded = CompactArtifact::from_bytes(&bytes, &cancel).unwrap();
    assert_eq!(
        loaded.executable_fingerprint(),
        artifact.executable_fingerprint()
    );
    assert_eq!(loaded.to_bytes(&cancel).unwrap(), original);
}

#[test]
fn source_is_explicit_and_keeps_the_exact_executable_payload() {
    let cancel = CancellationToken::default();
    let (program, mut package) = fixture(&cancel);
    let raw = encode_unverified(&program, &cancel).unwrap();
    let executable = framing::decode(&raw).unwrap().0;
    let artifact = export(program, &cancel);
    package.executable_fingerprint = artifact.executable_fingerprint();
    assert_eq!(
        artifact.executable_sources(&cancel).unwrap(),
        package.executables
    );
    let stripped = artifact.to_bytes(&cancel).unwrap();
    assert_eq!(framing::decode(&stripped).unwrap(), (executable, None));
    let stripped_artifact = CompactArtifact::from_bytes(&stripped, &cancel).unwrap();
    assert!(stripped_artifact.source_package().is_none());
    assert_eq!(
        stripped_artifact.executable_fingerprint(),
        package.executable_fingerprint
    );

    let attached = artifact
        .with_source_package(package.clone(), &cancel)
        .unwrap()
        .to_bytes(&cancel)
        .unwrap();
    assert_eq!(framing::decode(&attached).unwrap().0, executable);
    let loaded = CompactArtifact::from_bytes(&attached, &cancel).unwrap();
    assert_eq!(
        loaded.executable_fingerprint(),
        package.executable_fingerprint
    );
    assert_eq!(loaded.source_package(), Some(&package));
    assert_eq!(
        loaded.without_source_package().to_bytes(&cancel).unwrap(),
        stripped
    );
}

#[test]
fn transplant_between_valid_executables_with_identical_anchors_is_rejected() {
    let cancel = CancellationToken::default();
    let (mut program, mut package) = fixture(&cancel);
    let original = export(program.clone(), &cancel);
    package.executable_fingerprint = original.executable_fingerprint();
    program.modules[0].constants[0].value = ConstantOperand::I32(8);
    project_evidence(&mut program, &cancel).unwrap();
    let replacement = export(program, &cancel);
    assert_ne!(
        replacement.executable_fingerprint(),
        original.executable_fingerprint()
    );
    assert_eq!(
        replacement.program().program().source_manifest,
        original.program().program().source_manifest
    );
    assert_eq!(
        replacement.executable_sources(&cancel).unwrap(),
        package.executables
    );
    let clean = replacement.to_bytes(&cancel).unwrap();
    let attached = original
        .with_source_package(package.clone(), &cancel)
        .unwrap()
        .to_bytes(&cancel)
        .unwrap();
    let (_, source) = framing::decode(&attached).unwrap();
    let source = source.unwrap();
    let mut transplanted = clean;
    transplanted[8..12].copy_from_slice(&(source.len() as u32).to_le_bytes());
    transplanted.extend_from_slice(source);
    let mismatch = |error| {
        matches!(
            error,
            CompactArtifactError::Source(SourcePackageError::ExecutableMismatch)
        )
    };
    assert!(mismatch(
        replacement
            .with_source_package(package, &cancel)
            .unwrap_err()
    ));
    assert!(mismatch(
        CompactArtifact::from_bytes(&transplanted, &cancel).unwrap_err()
    ));
}

#[test]
fn attachment_must_match_anchors_and_generated_and_native_associations() {
    let cancel = CancellationToken::default();
    let (program, mut package) = fixture(&cancel);
    let artifact = export(program.clone(), &cancel);
    package.executable_fingerprint = artifact.executable_fingerprint();
    let raw = encode_unverified(&program, &cancel).unwrap();
    let executable = framing::decode(&raw).unwrap().0;
    let mut rewritten = package.clone();
    rewritten.documents[0].text.replace_range(3..5, "μ");
    rewritten.documents[0].fingerprint = text_fingerprint(&rewritten.documents[0].text);
    let mut truncated = package.clone();
    truncated.declarations[0].range.end -= 1;
    let extent = truncated.declarations[0].range;
    truncated.declarations[0].fingerprint = text_fingerprint(&TEXT[extent.start..extent.end]);
    let mut misclassified = package.clone();
    misclassified.executables[1].origin = ExecutableOrigin::Named;
    let mut forged_binding = package;
    forged_binding.executables[2].native_binding = forged_binding.executables[0].authored.clone();
    for (candidate, expected) in [
        (rewritten, SourcePackageError::InvalidDocument),
        (truncated, SourcePackageError::DeclarationMismatch),
        (misclassified, SourcePackageError::OriginMismatch),
    ] {
        let bytes = framing::encode(executable, Some(&candidate), &cancel).unwrap();
        assert!(
            matches!(CompactArtifact::from_bytes(&bytes, &cancel), Err(CompactArtifactError::Source(error)) if error == expected)
        );
    }
    assert!(matches!(
        artifact.with_source_package(forged_binding, &cancel),
        Err(CompactArtifactError::Source(
            SourcePackageError::OriginMismatch
        ))
    ));
}

#[test]
fn compact_inspection_selects_by_global_body_and_prints_word_pcs() {
    let cancel = CancellationToken::default();
    let (program, _) = fixture(&cancel);
    let package = program.modules[0].identity.package().as_str();
    let name = format!("{package}::run");
    let displayed_name = format!("\"{package}\"::run");
    let bytes = export(program, &cancel).to_bytes(&cancel).unwrap();
    let inspection = PreparedDisassembly::from_bytes(&bytes, &cancel).unwrap();

    let mut directory = Vec::new();
    inspection.write_directory(&mut directory).unwrap();
    let directory = String::from_utf8(directory).unwrap();
    assert!(
        directory.contains(&format!("fn @0 {displayed_name}() -> i32")),
        "{directory}"
    );
    assert!(
        directory.contains(&format!("fn @1 {displayed_name}::Sync@1")),
        "{directory}"
    );
    assert!(!directory.contains("origin @"));

    let mut by_name = Vec::new();
    inspection
        .write_disassembly(&mut by_name, Some(&name))
        .unwrap();
    let mut by_slot = Vec::new();
    inspection
        .write_disassembly(&mut by_slot, Some("@0"))
        .unwrap();
    assert_eq!(by_name, by_slot);
    let body = String::from_utf8(by_name).unwrap();
    assert!(body.contains("0000: MakeClosure"));
    assert!(
        body.contains("0002: LoadConst"),
        "the first instruction has an extension word"
    );
    assert!(body.contains("origin @2: \"archive://exact-source.kgr\""));
    assert!(!body.contains("fn @1"));
    let mut output = Vec::new();
    assert!(matches!(
        inspection.write_disassembly(&mut output, Some("@0:0")),
        Err(DisassemblyError::InvalidSelector(_))
    ));
    assert!(output.is_empty());
}

#[test]
fn load_keeps_wire_bounds_and_independent_verification() {
    let cancel = CancellationToken::default();
    let (mut program, mut package) = fixture(&cancel);
    let artifact = export(program.clone(), &cancel);
    package.executable_fingerprint = artifact.executable_fingerprint();
    let bytes = artifact
        .with_source_package(package.clone(), &cancel)
        .unwrap()
        .to_bytes(&cancel)
        .unwrap();
    assert!(matches!(
        CompactArtifact::from_bytes(&bytes[..bytes.len() - 1], &cancel),
        Err(CompactArtifactError::Codec(CompactCodecError::Invalid(
            "truncated source section"
        )))
    ));
    let mut outside = bytes.clone();
    outside[8..12].copy_from_slice(&u32::MAX.to_le_bytes());
    assert!(matches!(
        CompactArtifact::from_bytes(&outside, &cancel),
        Err(CompactArtifactError::Codec(CompactCodecError::Limit(
            "artifact bytes"
        )))
    ));
    let mut trailing = bytes;
    let source_length = u32::from_le_bytes(trailing[8..12].try_into().unwrap());
    trailing[8..12].copy_from_slice(&(source_length + 1).to_le_bytes());
    trailing.push(0);
    assert!(matches!(
        CompactArtifact::from_bytes(&trailing, &cancel),
        Err(CompactArtifactError::Codec(
            CompactCodecError::TrailingBytes
        ))
    ));

    // An executable with wire-valid words but no required return origin is not verified.
    program.functions[1].debug.origins.clear();
    let raw = encode_unverified(&program, &cancel).unwrap();
    let executable = framing::decode(&raw).unwrap().0;
    let invalid = framing::encode(executable, Some(&package), &cancel).unwrap();
    assert!(matches!(
        CompactArtifact::from_bytes(&invalid, &cancel),
        Err(CompactArtifactError::Verification(
            VerifyError::InvalidProduct("missing required instruction origin")
        ))
    ));
    // The directory and selection of the intact body are both unavailable.
    // Preparation rejects the invalid second body before taking a selector.
    assert!(matches!(
        PreparedDisassembly::from_bytes(&invalid, &cancel),
        Err(DisassemblyError::Artifact(
            CompactArtifactError::Verification(VerifyError::InvalidProduct(
                "missing required instruction origin"
            ))
        ))
    ));
    cancel.cancel();
    assert!(matches!(
        CompactArtifact::from_bytes(&invalid, &cancel),
        Err(CompactArtifactError::Codec(CompactCodecError::Cancelled))
    ));
}
