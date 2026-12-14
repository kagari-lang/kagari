use super::*;
use crate::source::{lower::instances::MirLoweringOptions, program::lower_program_with_demands};
use crate::tests::common::{compilation, source_free_compact};
use kagari_base::{
    identity::{ModuleIdentity, definition::DefinitionId, references::DefinitionReferenceError},
    span::Span,
};
use kagari_bytecode::{
    artifact::{CompactArtifact, CompactArtifactError},
    source_package::SourcePackageError,
};
use kagari_core_source::include_foundation;
use kagari_exec::{
    source::{ExecutableOrigin, SourcePackage},
    updates::BodyClassification,
};
use kagari_mir::program::verify_program;
use kagari_runtime::compact::CompactProviders;
use kagari_sema::{db::SemanticDb, program::CheckedProgram};
use kagari_source::{
    package::{PackageEnvironment, PackageScope},
    source_database::{CapturedSource, SourceDatabase, SourceLayer},
};

fn checked(text: &str) -> CheckedProgram {
    let mut sources = SourceDatabase::default();
    let root = sources
        .set("exact.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let cancel = CancellationToken::default();
    let source = include_foundation(sources.snapshot(), &cancel).unwrap();
    SemanticDb::default()
        .snapshot(source, &cancel)
        .unwrap()
        .check_program(root, &cancel)
        .unwrap()
}

#[test]
fn executable_source_anchors_reject_same_document_definition_swaps() {
    let cancel = CancellationToken::default();
    let checked = checked(include_str!(
        "../../../tests/fixtures/source_package/declaration-swaps.kgr"
    ));
    let artifact = compile(&checked, &cancel);
    let package = package(&compilation(&checked), &artifact, &cancel);
    let bytes = attach(&artifact, package.clone(), &cancel)
        .unwrap()
        .to_bytes(&cancel)
        .unwrap();
    let decoded = CompactArtifact::from_bytes(&bytes, &cancel).unwrap();
    let package = decoded.source_package().unwrap();
    for (left, right) in [("a", "b"), ("A", "B"), ("unused", "other")] {
        let a = named(package, left);
        let b = named(package, right);
        assert_eq!(a.document, b.document);
        let mut records = package.clone();
        for record in &mut records.declarations {
            if record.declaration == a.declaration {
                record.range = b.range;
                record.fingerprint = b.fingerprint;
            } else if record.declaration == b.declaration {
                record.range = a.range;
                record.fingerprint = a.fingerprint;
            }
        }
        assert!(
            matches!(
                attach(&artifact, records, &cancel),
                Err(CompactArtifactError::Source(
                    SourcePackageError::DeclarationMismatch
                ))
            ),
            "accepted swapped {left}/{right} source"
        );
    }
}

#[test]
fn equal_display_and_text_keep_distinct_module_origins_and_inline_coordinates() {
    let cancel = CancellationToken::default();
    let module = |name: &str| ModuleIdentity::root(name);
    let a = module("a");
    let b = module("b");
    let root = module("app");
    let shared =
        "// π😀\r\nmod inner { fn hidden() -> i32 { 7 } }\r\npub fn value() -> i32 { 42 }\r\n";
    let packages = PackageEnvironment::new(
        [
            (
                root.package().clone(),
                PackageScope {
                    dependency_aliases: [
                        ("a".into(), a.package().clone()),
                        ("b".into(), b.package().clone()),
                    ]
                    .into(),
                    ..Default::default()
                },
            ),
            (a.package().clone(), PackageScope::default()),
            (b.package().clone(), PackageScope::default()),
        ]
        .into(),
    )
    .unwrap();
    let mut sources = SourceDatabase::default();
    let snapshot = sources
        .replace_captured(
            vec![
                CapturedSource {
                    key: "host://a".into(),
                    display_name: "src/lib.kgr".into(),
                    module: a.clone(),
                    text: shared.into(),
                },
                CapturedSource {
                    key: "host://b".into(),
                    display_name: "src/lib.kgr".into(),
                    module: b.clone(),
                    text: shared.into(),
                },
                CapturedSource {
                    key: "host://root".into(),
                    display_name: "main.kgr".into(),
                    module: root.clone(),
                    text: "fn main() -> i32 { a::value() + b::value() }".into(),
                },
            ],
            packages,
            &cancel,
        )
        .unwrap();
    let file = snapshot.module(&root).unwrap().id();
    let mut analysis = SemanticDb::default();
    let checked = analysis
        .snapshot(snapshot, &cancel)
        .unwrap()
        .check_program(file, &cancel)
        .unwrap();
    let artifact = compile(&checked, &cancel);
    let package = package(&compilation(&checked), &artifact, &cancel);
    let a_doc = package
        .documents
        .iter()
        .position(|doc| doc.modules.contains(&a))
        .unwrap();
    let b_doc = package
        .documents
        .iter()
        .position(|doc| doc.modules.contains(&b))
        .unwrap();
    assert_ne!(a_doc, b_doc);
    for index in [a_doc, b_doc] {
        let document = &package.documents[index];
        assert_eq!(document.uri, "src/lib.kgr");
        assert_eq!(document.text, shared);
        assert_eq!(document.modules.len(), 2);
        let hidden = package
            .declarations
            .iter()
            .find(|record| {
                record.document as usize == index && record.declaration.name().unwrap() == "hidden"
            })
            .unwrap();
        assert_eq!(hidden.range.start, shared.find("fn hidden").unwrap());
        assert_eq!(text(&package, hidden), "fn hidden() -> i32 { 7 }");
    }
    assert_eq!(
        package.documents[a_doc].fingerprint,
        package.documents[b_doc].fingerprint
    );
    let validate = |records| attach(&artifact, records, &cancel);
    // Identical bytes and valid offsets cannot transfer a declaration to another module's document.
    let mut swapped = package.clone();
    swapped
        .declarations
        .iter_mut()
        .find(|record| record.document as usize == a_doc)
        .unwrap()
        .document = b_doc as u32;
    assert!(matches!(
        validate(swapped),
        Err(CompactArtifactError::Source(
            SourcePackageError::InvalidDocument
        ))
    ));
    // The same module-scoped origin cannot acquire a second physical document,
    // even with distinct, internally consistent bytes and fingerprints.
    let mut duplicate = package.clone();
    let mut extra = duplicate.documents[a_doc].clone();
    extra.text.push_str("// different bytes");
    extra.fingerprint = checked_text_fingerprint(&extra.text, &cancel).unwrap();
    duplicate.documents.push(extra);
    assert!(matches!(
        validate(duplicate),
        Err(CompactArtifactError::Source(
            SourcePackageError::InvalidDocument
        ))
    ));
    let mut duplicate = package.clone();
    duplicate.documents[a_doc].modules.push(a.clone());
    assert!(matches!(
        validate(duplicate),
        Err(CompactArtifactError::Source(
            SourcePackageError::InvalidDocument
        ))
    ));
    let retained = attach(&artifact, package.clone(), &cancel).unwrap();
    let bytes = retained.to_bytes(&cancel).unwrap();
    let loaded = CompactArtifact::from_bytes(&bytes, &cancel).unwrap();
    assert_eq!(
        loaded.source_package().unwrap().documents,
        package.documents
    );
}

#[test]
fn intrinsic_helpers_have_no_fabricated_authored_owner_and_round_trip() {
    let source = include_str!("../../../tests/fixtures/source_package/intrinsic.kgr");
    let checked = checked(source);
    let cancel = CancellationToken::default();
    let admitted = compilation(&checked);
    let artifact = compile_admitted(&admitted, &cancel);
    let stripped = artifact.to_bytes(&cancel).unwrap();
    let reopen = || CompactArtifact::from_bytes(&stripped, &cancel).unwrap();
    let package = package(&admitted, &artifact, &cancel);
    let intrinsic = package
        .executables
        .iter()
        .filter(|record| record.origin == ExecutableOrigin::Intrinsic)
        .collect::<Vec<_>>();
    assert!(!intrinsic.is_empty());
    for record in &intrinsic {
        assert!(record.authored.is_none() && record.native_binding.is_none());
        assert!(artifact.program().program().update_evidence.bodies.iter().any(|body| matches!(&body.classification, BodyClassification::IntrinsicAdapter(target) if target == &record.target)));
    }
    let native = package
        .executables
        .iter()
        .find(|record| {
            record.origin == ExecutableOrigin::Native
                && record.native_binding.as_ref().and_then(DefinitionId::name) == Some("trim")
        })
        .expect("actual Native String trim");
    assert!(
        artifact
            .program()
            .program()
            .modules
            .iter()
            .flat_map(|module| &module.native_imports)
            .any(|import| import.instance == native.target
                && native.native_binding.as_ref() == Some(&import.binding))
    );

    let first = package
        .declarations
        .iter()
        .find(|record| record.declaration.name() == Some("first"))
        .unwrap()
        .declaration
        .clone();
    let mut wrong_binding = package.clone();
    wrong_binding
        .executables
        .iter_mut()
        .find(|record| record.target == native.target)
        .unwrap()
        .native_binding = Some(first.clone());
    assert!(matches!(
        reopen().with_source_package(wrong_binding, &cancel),
        Err(CompactArtifactError::Source(
            SourcePackageError::OriginMismatch
        ))
    ));

    let mut forged = package.clone();
    forged
        .executables
        .iter_mut()
        .find(|record| record.origin == ExecutableOrigin::Intrinsic)
        .unwrap()
        .authored = Some(first);
    assert!(matches!(
        reopen().with_source_package(forged, &cancel),
        Err(CompactArtifactError::Source(
            SourcePackageError::OriginMismatch
        ))
    ));

    let retained = artifact
        .with_source_package(package.clone(), &cancel)
        .unwrap();
    let bytes = retained.to_bytes(&cancel).unwrap();
    let loaded = CompactArtifact::from_bytes(&bytes, &cancel).unwrap();
    assert_eq!(loaded.source_package(), Some(&package));
    assert_eq!(
        loaded.without_source_package().to_bytes(&cancel).unwrap(),
        stripped
    );
    let main = package
        .declarations
        .iter()
        .find(|record| record.declaration.name() == Some("main"))
        .unwrap();
    assert_eq!(
        &package.documents[main.document as usize].text[main.range.start..main.range.end],
        source[source.find("fn main").unwrap()..].trim_end()
    );
    let engine = CompactProviders::core(&cancel).unwrap().into_engine();
    let program = engine.link(reopen().into_parts().0, &cancel).unwrap();
    let mut actor = program.runtime(Default::default());
    let result = actor.run_entry(&cancel).unwrap().string_root().unwrap();
    assert_eq!(actor.string(&result).unwrap(), "witness");
}

#[test]
fn source_local_adapters_keep_authored_owner_and_cannot_claim_intrinsic_origin() {
    let checked = checked(include_str!(
        "../../../tests/fixtures/source_package/local-adapter.kgr"
    ));
    let cancel = CancellationToken::default();
    let admitted = compilation(&checked);
    let mir = lower_program_with_demands(&admitted, &Default::default(), None).unwrap();
    let evidence = mir.update_evidence();
    let adapter = evidence
        .bodies
        .iter()
        .find_map(|body| {
            matches!(body.classification, BodyClassification::Adapter(_))
                .then_some(&body.requirement.origin)
        })
        .expect("actual source-local adapter");
    let manifest = build_source_manifest(&admitted, |_| true, &cancel).unwrap();
    let authored = manifest
        .declarations
        .iter()
        .find(|record| record.declaration.name() == Some("convert"))
        .unwrap();
    assert!(evidence.sources.iter().any(
        |source| source.declaration == authored.declaration && source.bodies.contains(adapter)
    ));

    let adapter = adapter.clone();
    let mut forged = mir.into_unverified();
    forged
        .update_evidence
        .bodies
        .iter_mut()
        .find(|body| body.requirement.origin == adapter)
        .unwrap()
        .classification = BodyClassification::IntrinsicAdapter(adapter.clone());
    assert!(verify_program(forged, &cancel).is_err());
}

#[test]
fn source_free_callable_closure_uses_the_shared_receiver_after_attachment() {
    let checked = checked(include_str!(
        "../../../tests/fixtures/source_package/explicit-callable-closure.kgr"
    ));
    let cancel = CancellationToken::default();
    let artifact = compile(&checked, &cancel);
    let stripped = artifact.to_bytes(&cancel).unwrap();
    let records = package(&compilation(&checked), &artifact, &cancel);
    let owner = named(&records, "convert").declaration.clone();
    assert!(records.executables.iter().any(|record| {
        record.origin == ExecutableOrigin::Closure && record.authored.as_ref() == Some(&owner)
    }));
    let retained = attach(&artifact, records, &cancel)
        .unwrap()
        .to_bytes(&cancel)
        .unwrap();
    let decoded = CompactArtifact::from_bytes(&retained, &cancel).unwrap();
    assert!(decoded.source_package().is_some());
    assert_eq!(
        decoded.without_source_package().to_bytes(&cancel).unwrap(),
        stripped
    );
    let (program, source) = CompactArtifact::from_bytes(&stripped, &cancel)
        .unwrap()
        .into_parts();
    assert!(source.is_none());
    let linked = CompactProviders::core(&cancel)
        .unwrap()
        .into_engine()
        .link(program, &cancel)
        .unwrap();
    assert_eq!(
        linked
            .runtime(Default::default())
            .run_entry(&cancel)
            .unwrap()
            .scalar::<i32>(),
        Some(42)
    );
}

#[test]
fn foreign_defaults_and_materialized_generic_applications_keep_authored_owner() {
    let mut sources = SourceDatabase::default();
    let mut insert = |name: &str, text: &str| {
        sources
            .bind_module(name, ModuleIdentity::new("pkg", [name]).unwrap())
            .unwrap();
        sources.set(name, text.into(), SourceLayer::Base).unwrap()
    };
    insert(
        "model",
        "pub trait Read { fn read(self) -> i32; fn again(self) -> i32 { self.read() } } pub fn identity<T>(x: T) -> T { x }",
    );
    let root = insert(
        "root",
        "use pkg::model::{Read, identity}; struct Holder { val value: i32 } impl Read for Holder { fn read(self) -> i32 { self.value } } fn main() -> i32 { val x: Read = Holder { value: 7 }; identity(x.again()) }",
    );
    let mut analysis = SemanticDb::default();
    let checked = analysis
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap()
        .check_program(root, &Default::default())
        .unwrap();
    let cancel = CancellationToken::default();
    let artifact = compile(&checked, &cancel);
    let package = package(&compilation(&checked), &artifact, &cancel);
    attach(&artifact, package.clone(), &cancel).unwrap();
    let again = named(&package, "again");
    assert_eq!(
        text(&package, again),
        "fn again(self) -> i32 { self.read() }"
    );
    assert!(package.executables.iter().any(|record| {
        record.authored == Some(again.declaration.clone())
            && record.target.declaration.module().path_eq(&["root"])
    }));
    assert!(package.executables.iter().any(|record| record.authored
        == Some(named(&package, "identity").declaration.clone())
        && !record.target.arguments.is_empty()));
}

fn compile(checked: &CheckedProgram, cancel: &CancellationToken) -> CompactArtifact {
    compile_admitted(&compilation(checked), cancel)
}

fn compile_admitted(
    admitted: &CheckedCompilation<'_>,
    cancel: &CancellationToken,
) -> CompactArtifact {
    let options = MirLoweringOptions {
        cancel: cancel.clone(),
        ..Default::default()
    };
    let mir = lower_program_with_demands(admitted, &options, None).unwrap();
    CompactArtifact::from_verified(source_free_compact(&mir, cancel), cancel).unwrap()
}

fn package(
    admitted: &CheckedCompilation<'_>,
    artifact: &CompactArtifact,
    cancel: &CancellationToken,
) -> SourcePackage {
    let (manifest, documents) = capture(admitted, |_| true, true, cancel).unwrap();
    SourcePackage {
        executable_fingerprint: artifact.executable_fingerprint(),
        documents,
        declarations: manifest.declarations,
        executables: artifact.executable_sources(cancel).unwrap(),
    }
}

fn attach(
    artifact: &CompactArtifact,
    package: SourcePackage,
    cancel: &CancellationToken,
) -> Result<CompactArtifact, CompactArtifactError> {
    let bytes = artifact.to_bytes(cancel)?;
    CompactArtifact::from_bytes(&bytes, cancel)?.with_source_package(package, cancel)
}

fn named<'a>(package: &'a SourcePackage, name: &str) -> &'a AuthoredDeclaration {
    package
        .declarations
        .iter()
        .find(|record| record.declaration.name() == Some(name))
        .unwrap_or_else(|| panic!("missing {name}"))
}

fn text<'a>(package: &'a SourcePackage, record: &AuthoredDeclaration) -> &'a str {
    &package.documents[record.document as usize].text[record.range.start..record.range.end]
}

#[test]
fn exact_definitions_keep_private_unused_generic_local_inline_unicode_and_crlf() {
    let source = "// π😀\r\nfn unused<T>(x: T) -> T { x }\r\nmod inner { fn hidden() -> i32 { 7 } }\r\nfn main() -> i32 { fn local() -> i32 { 3 } local() }\r\n";
    let checked = checked(source);
    let cancel = CancellationToken::default();
    let artifact = compile(&checked, &cancel);
    let package = package(&compilation(&checked), &artifact, &cancel);
    attach(&artifact, package.clone(), &cancel).unwrap();
    assert_eq!(
        text(&package, named(&package, "unused")),
        "fn unused<T>(x: T) -> T { x }"
    );
    assert_eq!(
        text(&package, named(&package, "hidden")),
        "fn hidden() -> i32 { 7 }"
    );
    assert_eq!(
        text(&package, named(&package, "local")),
        "fn local() -> i32 { 3 }"
    );
    assert!(text(&package, named(&package, "main")).contains("fn local()"));
    let document = &package.documents[named(&package, "hidden").document as usize];
    assert_eq!(document.text, source);
    assert_eq!(
        named(&package, "hidden").range.start,
        source.find("fn hidden").unwrap()
    );
    assert!(
        named(&package, "hidden")
            .declaration
            .module()
            .path_eq(&["inner"])
    );
}

#[test]
fn generated_origins_and_source_only_artifact_round_trip() {
    let checked = checked(
        "fn closure() -> fn(i32) -> i32 { |x: i32| x } async fn work(x: i32) -> i32 { x } fn main() { val f = async { 1 }; } static val VALUE: i32 = 7;",
    );
    let cancel = CancellationToken::default();
    let artifact = compile(&checked, &cancel);
    let package = package(&compilation(&checked), &artifact, &cancel);
    for (origin, owner) in [
        (ExecutableOrigin::Closure, "closure"),
        (ExecutableOrigin::Resume, "work"),
        (ExecutableOrigin::StaticInitializer, "VALUE"),
    ] {
        assert!(
            package
                .executables
                .iter()
                .any(|record| record.origin == origin
                    && record.authored == Some(named(&package, owner).declaration.clone())),
            "missing {origin:?}"
        );
    }
    assert!(artifact.source_package().is_none());
    let retained = attach(&artifact, package, &cancel).unwrap();
    let bytes = retained.to_bytes(&cancel).unwrap();
    let decoded = CompactArtifact::from_bytes(&bytes, &cancel).unwrap();
    let retained = decoded.source_package().unwrap();
    assert_eq!(
        text(retained, named(retained, "work")),
        "async fn work(x: i32) -> i32 { x }"
    );
}

#[test]
fn rejects_mismatched_products_ranges_documents_and_origin_forgery() {
    let checked = checked("// π\r\nfn main() -> i32 { 1 }");
    let cancel = CancellationToken::default();
    let artifact = compile(&checked, &cancel);
    let records = package(&compilation(&checked), &artifact, &cancel);
    let validate = |records| attach(&artifact, records, &cancel);
    let main = records
        .declarations
        .iter()
        .position(|record| record.declaration == named(&records, "main").declaration)
        .unwrap();
    let mut bad = records.clone();
    bad.executable_fingerprint ^= 1;
    assert!(matches!(
        validate(bad),
        Err(CompactArtifactError::Source(
            SourcePackageError::ExecutableMismatch
        ))
    ));
    for range in [Span::new(4, 5), Span::new(0, 2)] {
        let mut bad = records.clone();
        bad.declarations[main].range = range;
        assert!(matches!(
            validate(bad),
            Err(CompactArtifactError::Source(
                SourcePackageError::InvalidDocument
            ))
        ));
    }
    let mut bad = records.clone();
    bad.declarations[main].range = Span::new(0, usize::MAX);
    assert!(matches!(
        validate(bad),
        Err(CompactArtifactError::Source(SourcePackageError::Identity(
            DefinitionReferenceError::LimitExceeded
        )))
    ));
    let mut bad = records.clone();
    bad.documents[bad.declarations[main].document as usize]
        .text
        .push(' ');
    assert!(matches!(
        validate(bad),
        Err(CompactArtifactError::Source(
            SourcePackageError::InvalidDocument
        ))
    ));
    let mut bad = records.clone();
    bad.declarations.remove(main);
    assert!(matches!(
        validate(bad),
        Err(CompactArtifactError::Source(
            SourcePackageError::InvalidDocument
        ))
    ));
    let mut bad = records.clone();
    bad.executables[0].origin = ExecutableOrigin::Closure;
    assert!(matches!(
        validate(bad),
        Err(CompactArtifactError::Source(
            SourcePackageError::OriginMismatch
        ))
    ));
    let other = self::checked("fn main() -> i32 { 2 }");
    let other = compile(&other, &cancel);
    assert!(matches!(
        attach(&other, records, &cancel),
        Err(CompactArtifactError::Source(
            SourcePackageError::ExecutableMismatch
        ))
    ));

    // Identical function tokens cannot supply the wrong private declaration anchors.
    let original = self::checked("struct Hidden { val value: i32 } fn main() {}");
    let changed = self::checked("struct Hidden { val value: i64 } fn main() {}");
    let artifact = compile(&original, &cancel);
    let forged = package(&compilation(&changed), &artifact, &cancel);
    assert!(matches!(
        attach(&artifact, forged, &cancel),
        Err(CompactArtifactError::Source(
            SourcePackageError::InvalidDocument
        ))
    ));
}
