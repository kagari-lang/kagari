use super::{
    ArtifactKind, CompactArtifact, CompactArtifactError, delivery, encode_unverified, framing,
};
use crate::{
    disassembly::{DisassemblyError, PreparedDisassembly},
    patch::{Directory, Function, Part, Patch},
    program::ConstantOperand,
    program::ModuleRef,
    program::{CompactFunction, CompactModule, CompactProgram, Origin, PcOrigin, TypedConstant},
    program::{
        contract::BodyRole,
        sections::{Diagnostics, Document, Item, Subject},
    },
    source_package::{SourceDocument, SourcePackage, SourcePackageError},
    verify::{VerifiedCompactProgram, VerifyError},
    wire::{
        CompactCodecError,
        archive::{self, Catalog, Delivery, Input},
    },
    word::{Opcode, Operands, decode_at, encode},
};
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, definition::DefinitionId},
};
use kagari_exec::{
    abi::representation::SlotType, exec_types::ConcreteFunctionIdentity, ids::FunctionRef,
    source::text_fingerprint,
};
use kagari_types::{
    callable::Signature,
    scalar::BuiltinType,
    ty::{Ty, TyKind},
    visibility::Visibility,
};
use lz4_flex::block::decompress_into;
use std::{collections::BTreeMap, iter::repeat_n, mem, num::NonZeroUsize};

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
    let closure = named("closure");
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
    let syntax = TEXT.trim_end().find("fn").unwrap()..TEXT.trim_end().len();
    let document = SourceDocument {
        uri: "archive://exact-source.kgr".into(),
        text: TEXT.into(),
    };
    let manifest = Diagnostics {
        documents: vec![Document {
            uri: document.uri.clone(),
            byte_length: TEXT.len() as u32,
            fingerprint: text_fingerprint(TEXT),
        }],
    };
    let module = CompactModule {
        realization_of: None,
        identity: module,
        dependencies: vec![],
        layouts: vec![],
        interfaces: vec![],
        exports: vec![],
        structures: vec![],
        enumerations: vec![],
        constants: vec![TypedConstant {
            ty: BuiltinType::I32,
            value: ConstantOperand::I32(7),
        }],
        statics: vec![],
        vtables: vec![],
        native_imports: vec![],
        host_fields: vec![],
    };
    let mut program = CompactProgram {
        overflow: Default::default(),
        root: ModuleRef::new(0),
        entry: None,
        modules: vec![module],
        functions: vec![],
        source_manifest: Some(manifest),
        reflection: None,
        reload: Some(Default::default()),
    };
    for (identity, signature, role, code) in [
        (
            run.clone(),
            signature(i32_ty.clone()),
            BodyRole::Ordinary,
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
            BodyRole::Captured,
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
            access: Visibility::Private,
            role,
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
    }
    cancel.check().unwrap();
    (
        program,
        SourcePackage {
            executable_fingerprint: 0,
            documents: vec![document],
        },
    )
}

fn export(program: CompactProgram, cancel: &CancellationToken) -> CompactArtifact {
    CompactArtifact::from_verified(
        VerifiedCompactProgram::new(program, cancel).unwrap(),
        cancel,
    )
    .unwrap()
}

#[test]
fn offline_replacement_refreshes_instructions_and_rejects_uninitialized_returns() {
    let cancel = CancellationToken::default();
    let (program, _) = fixture(&cancel);
    let id = FunctionRef::new(0);
    let prior = || VerifiedCompactProgram::new(program.clone(), &cancel).unwrap();
    let rewrite = |body| {
        let mut part = Part::new(program.modules[0].identity.clone());
        part.module.constants = program.modules[0].constants.clone();
        let patch = Patch {
            modules: vec![part],
            functions: vec![Function::Replace(body)],
            ..Patch::default()
        };
        prior().rebuild(patch, &BTreeMap::new(), NonZeroUsize::MIN, &cancel)
    };
    // Drop MakeClosure and keep the reference bank. The old instruction
    // boundaries and relocation candidates no longer describe this body.
    let mut body = program.functions[0].clone();
    body.debug = Default::default();
    // The old target 1 is valid in the image, but not in this one-body patch.
    assert!(rewrite(body.clone()).is_none());
    body.words
        .drain(..decode_at(&body.words, 0).unwrap().next_pc);
    let updated = rewrite(body.clone()).unwrap();
    let fresh = VerifiedCompactProgram::new(updated.program().clone(), &cancel).unwrap();
    assert_eq!(updated.instructions(id), fresh.instructions(id));
    assert!(updated.relocation_candidates(id).is_empty());
    assert!(!prior().relocation_candidates(id).is_empty());

    body.words
        .drain(..decode_at(&body.words, 0).unwrap().next_pc);
    let mut invalid = program.clone();
    invalid.functions[0] = body.clone();
    assert!(matches!(
        VerifiedCompactProgram::new(invalid, &cancel),
        Err(VerifyError::InvalidProduct { .. })
    ));
    assert!(rewrite(body).is_none());
}

#[test]
fn closure_relocation_follows_the_target_after_reordering() {
    let cancel = CancellationToken::default();
    let (mut program, _) = fixture(&cancel);
    let before = export(program.clone(), &cancel).to_bytes(&cancel).unwrap();
    program.functions.swap(0, 1);
    // The extension word of MakeClosure names the original target.
    program.functions[1].words[1].0 = 0;
    let after = export(program, &cancel).to_bytes(&cancel).unwrap();
    for (bytes, caller, target) in [(&before, 0, 1), (&after, 1, 0)] {
        let loaded = CompactArtifact::from_bytes(bytes, &cancel).unwrap();
        let words = &loaded.program().program().functions[caller].words;
        assert!(matches!(decode_at(words,0).unwrap().operands,
            Operands::MakeClosure{target: actual,..} if actual == target));
        assert_eq!(loaded.to_bytes(&cancel).unwrap(), *bytes);
    }
}

fn predecessor(artifact: &CompactArtifact, cancel: &CancellationToken) -> [u8; 32] {
    Directory::new(artifact.program(), cancel)
        .unwrap()
        .unwrap()
        .predecessor()
}

#[test]
fn package_and_application_preserve_opaque_owners_and_quoted_symbols() {
    let cancel = CancellationToken::default();
    let (mut program, _) = fixture_in(ModuleIdentity::root("p"), &cancel);
    let foreign = ModuleIdentity::new("vendor", ["private::data"]).unwrap();
    let (mut dep, _) = fixture_in(foreign.clone(), &cancel);
    program.modules[0].dependencies.push(ModuleRef::new(1));
    program.modules.push(dep.modules.remove(0));
    program.entry = Some(FunctionRef::new(0));
    // "run" with occurrence one and a literal spelling of its qualified
    // key are independent symbols. Neither may silently shadow the other.
    let root = DefinitionId::root(program.modules[0].identity.clone()).unwrap();
    program.functions[0].identity.declaration =
        root.child(DefinitionKind::Function, "run", 1).unwrap();
    program.functions[1].identity.declaration = root
        .child(DefinitionKind::Function, "@0:1:3:run", 0)
        .unwrap();
    let artifact = export(program, &cancel);
    let parts = artifact.to_packages(&cancel).unwrap();
    let [root, library] = parts.as_slice() else {
        panic!("missing companion")
    };
    assert_eq!(library.id, "vendor");
    assert!(matches!(CompactArtifact::from_bytes(&root.bytes, &cancel),
        Err(CompactArtifactError::Codec(CompactCodecError::Dependency(message))) if message.contains("vendor")));
    let linked =
        CompactArtifact::from_bytes_with_dependencies(&root.bytes, &[&library.bytes], &cancel)
            .unwrap();
    let application = artifact.to_application_bytes(&cancel).unwrap();
    let packed = CompactArtifact::from_bytes(&application, &cancel).unwrap();
    let expected = predecessor(&artifact, &cancel);
    for image in [&linked, &packed] {
        assert_eq!(predecessor(image, &cancel), expected);
        let decoded = image.program().program();
        assert_eq!(decoded.modules[1].identity, foreign);
        assert_eq!(
            decoded.functions[0].identity.declaration.occurrence(),
            Some(1)
        );
        assert_eq!(
            decoded.functions[1].identity.declaration.name(),
            Some("@0:1:3:run")
        );
        assert_eq!(
            image.executable_fingerprint(&cancel).unwrap(),
            artifact.executable_fingerprint(&cancel).unwrap()
        );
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
        let mut files =
            archive::encode(Input::Raw(graph), Delivery::Package, &warm, &cancel).unwrap();
        framing::encode(files.remove(0).bytes, None, &cancel).unwrap()
    };
    let original = encode(&program);
    CompactArtifact::load(&original, &[], &warm, &cancel).unwrap();
    // A matching body record in a trusted image cannot prove the type of
    // slot zero after the consumer replaces the local constant table.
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
    let bytes = framing::encode(payload, None, &cancel).unwrap();
    let loaded = CompactArtifact::from_bytes(&bytes, &cancel).unwrap();
    assert_eq!(
        loaded.executable_fingerprint(&cancel).unwrap(),
        artifact.executable_fingerprint(&cancel).unwrap()
    );
    assert_eq!(
        predecessor(&loaded, &cancel),
        predecessor(&artifact, &cancel)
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
    let stopped = CancellationToken::default();
    stopped.cancel();
    assert!(matches!(
        artifact.executable_fingerprint(&stopped),
        Err(CompactArtifactError::Codec(CompactCodecError::Cancelled))
    ));
    package.executable_fingerprint = artifact.executable_fingerprint(&cancel).unwrap();
    let stripped = artifact.to_bytes(&cancel).unwrap();
    assert_eq!(framing::decode(&stripped).unwrap(), (executable, None));
    let stripped_artifact = CompactArtifact::from_bytes(&stripped, &cancel).unwrap();
    assert!(stripped_artifact.source_package().is_none());
    assert_eq!(
        stripped_artifact.executable_fingerprint(&cancel).unwrap(),
        package.executable_fingerprint
    );

    let attached = artifact
        .with_source_package(package.clone(), &cancel)
        .unwrap()
        .to_bytes(&cancel)
        .unwrap();
    assert_eq!(framing::decode(&attached).unwrap().0, executable);
    let mut standalone = stripped_artifact.program().program().clone();
    standalone.reload = None;
    let standalone = export(standalone, &cancel)
        .with_source_package(package.clone(), &cancel)
        .unwrap();
    let read =
        CompactArtifact::from_bytes(&standalone.to_bytes(&cancel).unwrap(), &cancel).unwrap();
    assert_eq!(read.source_package(), Some(&package));
    assert!(read.program().program().reload.is_none());
    let loaded = CompactArtifact::from_bytes(&attached, &cancel).unwrap();
    assert_eq!(
        loaded.executable_fingerprint(&cancel).unwrap(),
        package.executable_fingerprint
    );
    assert_eq!(loaded.source_package(), Some(&package));
    assert_eq!(
        loaded.without_source_package().to_bytes(&cancel).unwrap(),
        stripped
    );
}

#[test]
fn attaching_text_checks_the_product_but_wire_text_binds_only_document_digests() {
    let cancel = CancellationToken::default();
    let (mut program, mut package) = fixture(&cancel);
    let original = export(program.clone(), &cancel);
    package.executable_fingerprint = original.executable_fingerprint(&cancel).unwrap();
    program.modules[0].constants[0].value = ConstantOperand::I32(8);
    let replacement = export(program, &cancel);
    assert_ne!(
        replacement.executable_fingerprint(&cancel).unwrap(),
        original.executable_fingerprint(&cancel).unwrap()
    );
    assert_eq!(
        replacement.program().program().source_manifest,
        original.program().program().source_manifest
    );
    let replacement_id = replacement.executable_fingerprint(&cancel).unwrap();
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
    let loaded = CompactArtifact::from_bytes(&transplanted, &cancel).unwrap();
    assert_eq!(loaded.source_package().unwrap().documents[0].text, TEXT);
    assert_eq!(
        loaded.executable_fingerprint(&cancel).unwrap(),
        replacement_id
    );
}

#[test]
fn wrong_source_digest_or_extent_discards_only_the_attachment() {
    let cancel = CancellationToken::default();
    let (program, mut package) = fixture(&cancel);
    let artifact = export(program.clone(), &cancel);
    package.executable_fingerprint = artifact.executable_fingerprint(&cancel).unwrap();
    let raw = encode_unverified(&program, &cancel).unwrap();
    let executable = framing::decode(&raw).unwrap().0;
    let mut rewritten = package.clone();
    rewritten.documents[0].text.replace_range(3..5, "μ");
    let mut truncated = package.clone();
    truncated.documents[0].text.pop();
    for candidate in [rewritten, truncated] {
        let expected = SourcePackageError::InvalidDocument;
        let bytes = framing::encode(executable.to_vec(), Some(&candidate), &cancel).unwrap();
        assert!(
            matches!(export(program.clone(), &cancel).with_source_package(candidate, &cancel),
            Err(CompactArtifactError::Source(error)) if error == expected)
        );
        let loaded = CompactArtifact::from_bytes(&bytes, &cancel).unwrap();
        assert!(loaded.source_package().is_none());
        assert_eq!(
            loaded.executable_fingerprint(&cancel).unwrap(),
            artifact.executable_fingerprint(&cancel).unwrap()
        );
    }
}

#[test]
fn compact_inspection_selects_by_global_body_and_prints_word_pcs() {
    let cancel = CancellationToken::default();
    let (program, _) = fixture(&cancel);
    let package = program.modules[0].identity.package().as_str().to_owned();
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
        directory.contains(&format!("fn @1 \"{package}\"::closure")),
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
fn controlled_delivery_accounts_for_required_and_optional_dictionary_expansion() {
    let cancel = CancellationToken::default();
    let many_modules = |package: &str| {
        let owner = ModuleIdentity::root(package);
        let (mut program, _) = fixture_in(owner.clone(), &cancel);
        for i in 1..=512 {
            let mut module = program.modules[0].clone();
            module.identity = owner.child(&format!("m{i}")).unwrap();
            program.modules.push(module);
        }
        program.modules[0].dependencies = (1..program.modules.len()).map(ModuleRef::new).collect();
        program
    };
    let repeated = "a".repeat(32768);
    let required = many_modules(&repeated);
    let raw = encode_unverified(&required, &cancel).unwrap();
    for error in [
        CompactArtifact::from_bytes(&raw, &cancel).unwrap_err(),
        export(required, &cancel)
            .encode_delivery(ArtifactKind::Package, false, &cancel)
            .unwrap_err(),
    ] {
        assert!(matches!(
            error,
            CompactArtifactError::Codec(CompactCodecError::Limit("dictionary reference expansion"))
        ));
    }

    let mut optional = many_modules("root");
    optional.reflection = Some(
        (0..optional.modules.len())
            .map(|i| Item {
                subject: Subject::Module(ModuleRef::new(i)),
                name: repeated.clone(),
                attributes: vec![],
            })
            .collect(),
    );
    let artifact = export(optional, &cancel);
    assert!(artifact.program().program().reflection.is_some());
    let (files, exact) = artifact
        .encode_files(Delivery::Package, archive::installed(), &cancel)
        .unwrap();
    assert!(!exact);
    let loaded = CompactArtifact::from_bytes(&files[0].bytes, &cancel).unwrap();
    assert!(loaded.program().program().reflection.is_none());
    assert_eq!(
        loaded.program().program().functions,
        artifact.program().program().functions
    );
}

#[test]
fn controlled_delivery_checks_companions_even_when_the_reader_can_reorder_them() {
    let cancel = CancellationToken::default();
    let (mut program, _) = fixture(&cancel);
    for name in ["z", "a"] {
        let mut module = program.modules[0].clone();
        module.identity = ModuleIdentity::root(name);
        program.modules.push(module);
    }
    program.modules[0].dependencies = vec![ModuleRef::new(1), ModuleRef::new(2)];
    let artifact = export(program, &cancel);
    let kind = ArtifactKind::Package;
    let (mut files, exact) = artifact.encode_delivery(kind, false, &cancel).unwrap();
    assert!(exact);
    assert_eq!((files[1].id.as_str(), files[2].id.as_str()), ("a", "z"));
    files.swap(1, 2);
    let program = artifact.program().program();
    assert!(matches!(
        delivery::validate(program, kind, &files, &cancel),
        Err(CompactCodecError::Invalid(
            "unexpected build delivery owner or order"
        ))
    ));
    let (first, second) = files[1..].split_at_mut(1);
    mem::swap(&mut first[0].id, &mut second[0].id);
    assert!(matches!(
        delivery::validate(program, kind, &files, &cancel),
        Err(CompactCodecError::Invalid(
            "unexpected build delivery identity"
        ))
    ));
    assert!(matches!(
        delivery::validate(program, kind, &files[..2], &cancel),
        Err(CompactCodecError::Invalid(
            "unexpected build delivery shape"
        ))
    ));
    let deps = [files[1].bytes.as_slice(), files[2].bytes.as_slice()];
    assert_eq!(
        artifact
            .verify_export(&files[0].bytes, &deps, &cancel)
            .unwrap(),
        (kind, true)
    );
}

#[test]
fn controlled_delivery_checks_kind_and_tracks_normalization_before_reopening() {
    let cancel = CancellationToken::default();
    let (mut program, _) = fixture(&cancel);
    let artifact = export(program.clone(), &cancel);
    let (mut files, exact) = artifact
        .encode_delivery(ArtifactKind::Package, false, &cancel)
        .unwrap();
    assert!(exact);
    assert!(matches!(
        delivery::validate(&program, ArtifactKind::Application, &files, &cancel),
        Err(CompactCodecError::Invalid("unexpected build delivery kind"))
    ));
    files[0].root = false;
    assert!(matches!(
        delivery::validate(&program, ArtifactKind::Package, &files, &cancel),
        Err(CompactCodecError::Invalid(
            "unexpected build delivery owner or order"
        ))
    ));
    assert!(matches!(
        artifact.encode_delivery(ArtifactKind::Application, false, &cancel),
        Err(CompactArtifactError::Codec(CompactCodecError::Invalid(
            "application requires a root main entry"
        )))
    ));

    // F6 drops explicit synthetic rows even when the verifier preserved them.
    for index in [0, 1] {
        let mut changed = program.clone();
        changed.functions[index].debug.origins[0].origin = Origin::Synthetic;
        let artifact = export(changed, &cancel);
        assert!(artifact.program().diagnostics_preserved());
        let (files, exact) = artifact
            .encode_files(Delivery::Package, archive::installed(), &cancel)
            .unwrap();
        assert!(!exact);
        assert_eq!(
            artifact
                .verify_export(&files[0].bytes, &[], &cancel)
                .unwrap(),
            (ArtifactKind::Package, false)
        );
    }
    program.functions[0].debug.origins[0].pc = u32::MAX;
    let stripped = export(program, &cancel);
    assert!(!stripped.program().diagnostics_preserved());
    let (files, exact) = stripped
        .encode_delivery(ArtifactKind::Package, true, &cancel)
        .unwrap();
    assert!(!exact);
    assert!(
        stripped
            .verify_export(&files[0].bytes, &[], &cancel)
            .unwrap()
            .1
    );
}

#[test]
fn load_keeps_wire_bounds_and_independent_verification() {
    let cancel = CancellationToken::default();
    let (mut program, mut package) = fixture(&cancel);
    let artifact = export(program.clone(), &cancel);
    package.executable_fingerprint = artifact.executable_fingerprint(&cancel).unwrap();
    let (mut files, exact) = artifact
        .with_source_package(package.clone(), &cancel)
        .unwrap()
        .encode_delivery(ArtifactKind::Package, false, &cancel)
        .unwrap();
    assert!(exact);
    let bytes = files.remove(0).bytes;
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
        Err(CompactArtifactError::Codec(CompactCodecError::Invalid(
            "truncated source section"
        )))
    ));
    let mut trailing = bytes;
    let source_length = u32::from_le_bytes(trailing[8..12].try_into().unwrap());
    trailing[8..12].copy_from_slice(&(source_length + 1).to_le_bytes());
    trailing.push(0);
    assert!(
        CompactArtifact::from_bytes(&trailing, &cancel)
            .unwrap()
            .source_package()
            .is_none()
    );

    // Omission is per body, even if another function retains source spans.
    program.functions[1].debug.origins.clear();
    let raw = encode_unverified(&program, &cancel).unwrap();
    let loaded = CompactArtifact::from_bytes(&raw, &cancel).unwrap();
    assert!(
        loaded.program().program().functions[1]
            .debug
            .origins
            .is_empty()
    );
    // A malformed instruction still prevents all entry and disassembly.
    program.functions[1].words[0] = encode(Opcode::ReturnScalar, Operands::A { a: 7 })
        .unwrap()
        .as_words()[0];
    let raw = encode_unverified(&program, &cancel).unwrap();
    let executable = framing::decode(&raw).unwrap().0;
    let invalid = framing::encode(executable.to_vec(), Some(&package), &cancel).unwrap();
    // The same suppliers, signatures and metadata do not cover changed words.
    assert!(matches!(
        loaded.verify_export(&invalid, &[], &cancel),
        Err(CompactArtifactError::Verification(
            VerifyError::InvalidProduct {
                reason: "return does not match signature",
                ..
            }
        ))
    ));
    assert!(matches!(
        CompactArtifact::from_bytes(&invalid, &cancel),
        Err(CompactArtifactError::Verification(
            VerifyError::InvalidProduct {
                reason: "return does not match signature",
                ..
            }
        ))
    ));
    // The directory and selection of the intact body are both unavailable.
    // Preparation rejects the invalid second body before taking a selector.
    assert!(matches!(
        PreparedDisassembly::from_bytes(&invalid, &cancel),
        Err(DisassemblyError::Artifact(
            CompactArtifactError::Verification(VerifyError::InvalidProduct {
                reason: "return does not match signature",
                ..
            })
        ))
    ));
    cancel.cancel();
    assert!(matches!(
        CompactArtifact::from_bytes(&invalid, &cancel),
        Err(CompactArtifactError::Codec(CompactCodecError::Cancelled))
    ));
}
