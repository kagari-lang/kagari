use super::*;
use crate::tests::common::{compilation, source_free_compact};
use crate::{
    bytecode::compact_emit::emit_patch,
    source::{
        lower::instances::MirLoweringOptions,
        program::{lower_changes, lower_program},
    },
};
use kagari_bytecode::{
    artifact::CompactArtifact,
    patch::{Directory, Function},
    program::{Origin, contract::BodyRole},
    source_package::{SourceDocument, SourcePackage},
};
use kagari_core_source::include_foundation;
use kagari_exec::updates::BodyClassification;
use kagari_mir::program::verify_program;
use kagari_runtime::compact::CompactProviders;
use kagari_sema::{db::SemanticDb, program::CheckedProgram};
use kagari_source::{
    package::{PackageEnvironment, PackageScope},
    source_database::{CapturedSource, SourceDatabase, SourceLayer},
};
use kagari_types::visibility::Visibility;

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
fn equal_display_and_text_keep_distinct_module_origins_and_inline_coordinates() {
    let cancel = CancellationToken::default();
    let module = |name: &str| ModuleIdentity::root(name);
    let a = module("a");
    let b = module("b");
    let root = module("app");
    let shared =
        "// 蟺馃榾\r\nmod inner { fn hidden() -> i32 { 7 } }\r\npub fn value() -> i32 { 42 }\r\n";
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
    let manifest = build_source_manifest(&compilation(&checked), |_| true, &cancel).unwrap();
    let [left, right] = [&a, &b].map(|id| {
        manifest
            .documents
            .iter()
            .position(|doc| doc.modules.contains(id))
            .unwrap()
    });
    assert_ne!(left, right);
    assert_eq!(package.documents[left], package.documents[right]);
    for index in [left, right] {
        let document = &package.documents[index];
        assert_eq!(document.uri, "src/lib.kgr");
        assert_eq!(document.text, shared);
        let hidden = manifest
            .declarations
            .iter()
            .find(|record| {
                record.document as usize == index && record.declaration.name() == Some("hidden")
            })
            .unwrap();
        assert_eq!(hidden.range.start, shared.find("fn hidden").unwrap());
        assert_eq!(
            &document.text[hidden.range.start..hidden.range.end],
            "fn hidden() -> i32 { 7 }"
        );
    }
    artifact.with_source_package(package, &cancel).unwrap();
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
    let program = artifact.program().program();
    assert!(program.functions.iter().any(|body| {
        body.role == BodyRole::Helper
            || body
                .debug
                .origins
                .iter()
                .all(|site| site.origin == Origin::Synthetic)
    }));
    assert!(
        program
            .modules
            .iter()
            .flat_map(|module| &module.native_imports)
            .any(|import| import.instance.declaration.name() == Some("trim"))
    );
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
    assert!(package.documents.iter().any(|d| d.text == source));
    let engine = CompactProviders::core(&cancel).unwrap().into_engine();
    let program = engine.link(reopen().into_parts().0, &cancel).unwrap();
    let mut actor = program.runtime(Default::default());
    let result = actor
        .run_entry_with_cancel(&cancel)
        .unwrap()
        .string_root()
        .unwrap();
    assert_eq!(actor.borrow(&result).unwrap(), "witness");
}

#[test]
fn source_local_adapters_keep_authored_owner_and_cannot_claim_intrinsic_origin() {
    let checked = checked(include_str!(
        "../../../tests/fixtures/source_package/local-adapter.kgr"
    ));
    let cancel = CancellationToken::default();
    let admitted = compilation(&checked);
    let mir = lower_program(&admitted, &Default::default()).unwrap();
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
    let mut forged = mir.into_unverified(&Default::default()).unwrap();
    forged
        .update_evidence
        .publication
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
    assert!(
        artifact
            .program()
            .program()
            .functions
            .iter()
            .any(|f| f.role == BodyRole::Captured)
    );
    let retained = artifact
        .with_source_package(records, &cancel)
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
            .run_entry_with_cancel(&cancel)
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
    let model = "pub trait Read { fn read(self) -> i32; fn again(self) -> i32 { self.read() } } pub fn identity<T>(x: T) -> T { x }";
    insert("model", model);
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
    let admitted = compilation(&checked);
    let artifact = compile_admitted(&admitted, &cancel);
    let package = package(&admitted, &artifact, &cancel);
    let with_text = artifact.with_source_package(package, &cancel).unwrap();
    let program = with_text.program().program();
    let docs = &with_text.source_package().unwrap().documents;
    for name in ["again", "identity"] {
        let body = program
            .functions
            .iter()
            .find(|f| f.identity.declaration.name() == Some(name))
            .unwrap();
        if name == "again" {
            assert!(body.identity.module().path_eq(&["root"]))
        } else {
            assert!(!body.identity.arguments.is_empty())
        }
        let site = body
            .debug
            .origins
            .iter()
            .find_map(|point| match &point.origin {
                Origin::Source { file, span } => Some((&docs[*file as usize], span)),
                _ => None,
            })
            .unwrap();
        assert!(site.0.uri.ends_with("/model"), "{}", site.0.uri);
        assert!(!site.0.text[site.1.start as usize..site.1.end as usize].is_empty());
    }

    let baseline = admitted.baseline(&cancel).unwrap();
    let directory = Directory::new(with_text.program(), &cancel)
        .unwrap()
        .unwrap();
    let edited = model.replace("self.read()", "add(41)") + " fn add(x:i32)->i32 { x }";
    sources
        .set("model", edited.clone(), SourceLayer::Base)
        .unwrap();
    let (next, changes) = analysis
        .snapshot(sources.snapshot(), &cancel)
        .unwrap()
        .check_update(root, &checked, &cancel)
        .unwrap();
    let input = CheckedCompilation::for_changes(&next, &baseline, &changes, &cancel).unwrap();
    let options = MirLoweringOptions::default();
    let sparse = lower_changes(&input, &options, &directory, &changes).unwrap();
    let patch = emit_patch(&sparse, &directory, options.optimization.level, &cancel)
        .unwrap()
        .patch;
    assert_eq!(patch.functions.len(), 2);
    let body = patch
        .functions
        .iter()
        .find_map(|function| match function {
            Function::Replace(body) => Some(body),
            _ => None,
        })
        .expect("edited inherited implementation");
    let helper = patch
        .functions
        .iter()
        .find_map(|function| match function {
            Function::Add(body) => Some(body),
            _ => None,
        })
        .expect("new private helper at the authored placement");
    assert!(helper.identity.module().path_eq(&["model"]));
    assert_eq!(helper.identity.declaration.name(), Some("add"));
    assert_eq!(helper.access, Visibility::PublicCrate);
    assert!(body.identity.module().path_eq(&["root"]));
    assert_eq!(body.identity.declaration.name(), Some("again"));
    let docs = &patch.source_manifest.unwrap().documents;
    assert_eq!(docs.len(), 1);
    assert!(docs[0].uri.ends_with("/model"));
    assert!(body.debug.origins.iter().any(|point| matches!(&point.origin, Origin::Source { file:0,span } if &edited[span.start as usize..span.end as usize]=="41")));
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
    let mir = lower_program(admitted, &options).unwrap();
    CompactArtifact::from_verified(source_free_compact(&mir, cancel), cancel).unwrap()
}

fn package(
    admitted: &CheckedCompilation<'_>,
    artifact: &CompactArtifact,
    cancel: &CancellationToken,
) -> SourcePackage {
    let sources = collect_authored_sources(admitted, |_| true, cancel).unwrap();
    SourcePackage {
        executable_fingerprint: artifact.executable_fingerprint(cancel).unwrap(),
        documents: sources
            .documents
            .iter()
            .map(|file| SourceDocument {
                uri: file.name().to_owned(),
                text: file.text().to_owned(),
            })
            .collect(),
    }
}

#[test]
fn exact_definitions_keep_private_unused_generic_local_inline_unicode_and_crlf() {
    let source = "// 蟺馃榾\r\nfn unused<T>(x: T) -> T { x }\r\nmod inner { fn hidden() -> i32 { 7 } }\r\nfn main() -> i32 { fn local() -> i32 { 3 } local() }\r\n";
    let checked = checked(source);
    let cancel = CancellationToken::default();
    let artifact = compile(&checked, &cancel);
    let package = package(&compilation(&checked), &artifact, &cancel);
    let manifest = build_source_manifest(&compilation(&checked), |_| true, &cancel).unwrap();
    let with_text = artifact.with_source_package(package, &cancel).unwrap();
    let docs = &with_text.source_package().unwrap().documents;
    for (name, body) in [
        ("unused", "fn unused<T>(x: T) -> T { x }"),
        ("hidden", "fn hidden() -> i32 { 7 }"),
        ("local", "fn local() -> i32 { 3 }"),
    ] {
        let item = manifest
            .declarations
            .iter()
            .find(|d| d.declaration.name() == Some(name))
            .unwrap();
        let document = &docs[item.document as usize];
        assert_eq!(document.text, source);
        assert_eq!(&document.text[item.range.start..item.range.end], body);
        assert_eq!(
            item.fingerprint,
            checked_text_fingerprint(body, &cancel).unwrap()
        );
        if name == "hidden" {
            assert!(item.declaration.module().path_eq(&["inner"]))
        }
    }
}
