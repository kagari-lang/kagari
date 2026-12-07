use super::*;
use crate::{
    artifact::{
        ArtifactBuildOptions, ArtifactCompatibility, ArtifactSectionId, DebugMetadata, KbcArtifact,
    },
    instruction::BytecodeInstruction,
    module::{BytecodeFunction, BytecodeModule, FunctionRecord, InstructionOrigin},
    program::{ModuleRef, updates},
};
use kagari_base::{identity::ModuleIdentity, span::Span};
use kagari_exec::{
    ids::FunctionRef,
    source::{
        AuthoredDeclaration, AuthoredKind, ExecutableOrigin, SourceDocument,
        manifest::{SourceDocumentAnchor, SourceManifest},
        text_fingerprint,
    },
};

fn fixture() -> (VerifiedBytecodeProgram, SourcePackage) {
    let mut function = BytecodeFunction {
        id: FunctionRef::new(0),
        name: "run".into(),
        instructions: vec![BytecodeInstruction::Return(None)],
        ..Default::default()
    };
    function.metadata.origins.push(InstructionOrigin {
        instruction: 0,
        span: Span::default(),
        line: None,
        column: None,
    });
    let module = BytecodeModule {
        identity: ModuleIdentity::single_file("source-free"),
        types: vec![function.metadata.return_type],
        function_table: vec![FunctionRecord {
            id: function.id,
            identity: None,
            name: function.name.clone(),
            params: vec![],
            return_type: function.metadata.return_type,
            effects: Default::default(),
        }],
        functions: vec![function],
        ..Default::default()
    };
    let mut program = updates::fixtures::certify(BytecodeProgram {
        root: ModuleRef::new(0),
        modules: vec![module],
        exports: Default::default(),
        update_evidence: updates::empty(),
    });
    let text = "// π\r\nfn run() {}";
    let declaration = program.update_evidence.sources[0].declaration.clone();
    let package = SourcePackage {
        executable_fingerprint: 0,
        documents: vec![SourceDocument::new(
            vec![ModuleIdentity::single_file("source-free")],
            "source-free.kgr".into(),
            text.into(),
        )],
        declarations: vec![AuthoredDeclaration {
            declaration,
            kind: AuthoredKind::Function,
            document: 0,
            range: Span::new(text.find("fn").unwrap(), text.len()),
            fingerprint: text_fingerprint("fn run() {}"),
        }],
        executables: vec![],
    };
    program.update_evidence.source_manifest = Some(SourceManifest {
        documents: package
            .documents
            .iter()
            .map(SourceDocumentAnchor::from_document)
            .collect(),
        declarations: package.declarations.clone(),
    });
    let program = VerifiedBytecodeProgram::new(program, &Default::default()).unwrap();
    let mut package = package;
    package.executable_fingerprint = program.product_identity().fingerprint().0;
    package.executables = executable_sources(&program, &Default::default()).unwrap();
    (program, package)
}

#[test]
fn source_free_optional_transport_preserves_text_and_executable_identity() {
    fn send_sync<T: Send + Sync>() {}
    send_sync::<VerifiedSourcePackage>();
    let cancel = CancellationToken::default();
    let (program, package) = fixture();
    let source = VerifiedSourcePackage::validate(package, &program, &cancel).unwrap();
    let artifact = KbcArtifact::from_verified(program, Default::default(), &cancel).unwrap();
    assert!(artifact.source.is_none());
    let stripped = artifact.to_bytes().unwrap();

    let stripped = KbcArtifact::from_bytes(&stripped)
        .unwrap()
        .into_verified(&ArtifactCompatibility::default(), &cancel)
        .unwrap();
    assert!(stripped.source_package().is_none());
    let debug = DebugMetadata {
        stripped: false,
        source_files: vec!["source-free.kgr".into()],
        debug_names: vec!["run".into()],
        functions: vec![],
    };
    let with_debug = KbcArtifact::from_verified(
        stripped.into_bytecode(),
        ArtifactBuildOptions {
            debug: Some(debug.clone()),
            ..Default::default()
        },
        &cancel,
    )
    .unwrap();
    for (artifact, expected_debug) in [(artifact, None), (with_debug, Some(debug))] {
        let artifact = artifact.with_source_package(&source, &cancel).unwrap();
        let loaded = KbcArtifact::from_bytes(&artifact.to_bytes().unwrap()).unwrap();
        assert_eq!(loaded.debug, expected_debug);
        let sections = &loaded.tables.sections;
        assert_eq!(
            sections
                .iter()
                .any(|section| section.id == ArtifactSectionId::Debug),
            expected_debug.is_some()
        );
        assert!(
            sections
                .iter()
                .any(|section| section.id == ArtifactSectionId::ExactSource)
        );
        let loaded = loaded
            .into_verified(&ArtifactCompatibility::default(), &cancel)
            .unwrap();
        let (program, source) = loaded.into_parts();
        let source = source.unwrap();
        assert_eq!(source.records().documents[0].text, "// π\r\nfn run() {}");
        assert_eq!(
            source.records().executable_fingerprint,
            ArtifactFingerprint::of_program(program.program())
                .unwrap()
                .0
        );
        assert_eq!(
            source.records().executables[0].target,
            program.program().update_evidence.bodies[0]
                .requirement
                .origin
        );
        assert_eq!(
            source.records().executables[0].origin,
            ExecutableOrigin::Named
        );
    }
}

#[test]
fn manifest_is_executable_identity_and_missing_anchors_forbid_attachment() {
    let cancel = CancellationToken::default();
    let (program, package) = fixture();
    let source = VerifiedSourcePackage::validate(package.clone(), &program, &cancel).unwrap();
    let mut changed = program.program().clone();
    changed
        .update_evidence
        .source_manifest
        .as_mut()
        .unwrap()
        .declarations[0]
        .fingerprint ^= 1;

    let changed = VerifiedBytecodeProgram::new(changed, &cancel).unwrap();
    assert_ne!(program.product_identity(), changed.product_identity());
    assert!(matches!(
        source.for_product(changed.product_identity(), &cancel),
        Err(SourcePackageError::ExecutableMismatch)
    ));

    let mut unsupported = program.program().clone();
    unsupported.update_evidence.source_manifest = None;

    let unsupported = VerifiedBytecodeProgram::new(unsupported, &cancel).unwrap();
    assert_ne!(program.product_identity(), unsupported.product_identity());
    let mut records = package.clone();
    records.executable_fingerprint = unsupported.product_identity().fingerprint().0;
    let package = records;
    assert!(matches!(
        VerifiedSourcePackage::validate(package, &unsupported, &cancel),
        Err(SourcePackageError::MissingManifest)
    ));
}

#[test]
fn source_free_admission_rejects_duplicate_missing_and_forged_associations() {
    let (program, package) = fixture();
    let cancel = CancellationToken::default();
    let validate = |records| VerifiedSourcePackage::validate(records, &program, &cancel);
    let mut bad = package.clone();
    bad.executables.push(bad.executables[0].clone());
    assert!(matches!(
        validate(bad),
        Err(SourcePackageError::OriginMismatch)
    ));
    let mut bad = package.clone();
    bad.executables.clear();
    assert!(matches!(
        validate(bad),
        Err(SourcePackageError::OriginMismatch)
    ));
    let mut bad = package.clone();
    bad.executables[0].authored = None;
    assert!(matches!(
        validate(bad),
        Err(SourcePackageError::OriginMismatch)
    ));
    let mut bad = package.clone();
    bad.declarations[0].range = Span::new(4, 5);
    assert!(matches!(
        validate(bad),
        Err(SourcePackageError::InvalidDocument)
    ));
    let mut bad = package.clone();
    bad.declarations[0].document = u32::MAX;
    assert!(matches!(
        validate(bad),
        Err(SourcePackageError::InvalidDocument)
    ));
    let mut bad = package.clone();
    bad.declarations.push(bad.declarations[0].clone());
    assert!(matches!(
        validate(bad),
        Err(SourcePackageError::DeclarationMismatch)
    ));
}
