use crate::{
    engine::{
        core_engine,
        source::{SourceSession, driver::Driver, export, prepare},
    },
    error::EmbeddingError,
};
use kagari_analyzer::AnalyzerQueries;
use kagari_base::{
    cancellation::CancellationToken,
    identity::{DefinitionKind, ModuleIdentity, PackageId, definition::DefinitionId},
};
use kagari_bytecode::artifact::CompactArtifact;
use kagari_exec::declarations::{
    TypeDeclaration, TypeDef, TypeDefKind,
    executable::ExecutableModule,
    host::{HostReflectionPolicy, HostTypeOwnership, HostTypePolicy},
};
use kagari_sema::typeck::const_budget::ConstLimits;
use kagari_source::package::{PackageEnvironment, PackageScope};
#[cfg(feature = "stdlib")]
use kagari_source::source_database::SourceSnapshot;
use kagari_source::{
    diagnostic::DiagnosticKind,
    source::SourceFile,
    source_database::{CapturedSource, SourceDatabase, SourceLayer},
};
#[cfg(feature = "stdlib")]
use kagari_std_source::{LIBRARY, add_standard};
#[cfg(feature = "stdlib")]
use kagari_stdlib::{documents, selection::Selection};
use kagari_syntax::parser::ParseLimits;
use kagari_types::ty::Ty;
use std::num::NonZeroUsize;
#[cfg(feature = "stdlib")]
use std::sync::Arc;

fn core_session() -> SourceSession {
    SourceSession::core(None, &Default::default()).unwrap()
}

#[test]
fn ordinary_compilation_rejects_a_test_scope_even_for_identical_text() {
    let mut database = SourceDatabase::default();
    let file = database
        .set("rules.kgr", "fn rule() {}".into(), SourceLayer::Base)
        .unwrap();
    let source = database.snapshot();
    let owner = source
        .file(file)
        .unwrap()
        .module_identity()
        .package()
        .clone();
    let session = core_session();
    let cancel = CancellationToken::default();
    session
        .compile_snapshot(source.clone(), file, &cancel)
        .unwrap();
    let packages = PackageEnvironment::new(
        [(
            owner,
            PackageScope {
                test: true,
                ..Default::default()
            },
        )]
        .into(),
    )
    .unwrap();
    assert!(
        matches!(session.compile_snapshot(source.with_packages(packages), file, &cancel),
        Err(EmbeddingError::Source { message }) if message.contains("test suite"))
    );
}

#[cfg(feature = "stdlib")]
pub(super) fn standard_session() -> SourceSession {
    SourceSession::standard(None, &Default::default()).unwrap()
}

#[cfg(feature = "stdlib")]
#[test]
fn prelude_selection_is_source_input_without_rust_installation() {
    let cancel = CancellationToken::default();
    let engine = core_session();
    let client = Arc::new(SourceFile::new(
        "memory://explicit-prelude.kgr",
        include_str!("../../../tests/fixtures/embedding/source-modules/explicit-prelude.kgr"),
    ));
    let package = client.module_identity().package().clone();
    let raw = SourceSnapshot::single_file(client.clone());
    assert!(
        engine
            .analyze(raw.clone(), &cancel)
            .unwrap()
            .check_program(client.id(), &cancel)
            .is_err()
    );

    let mut available_assembly = raw.clone().assembly();
    // Cargo may also embed optional documents outside this session's selection.
    available_assembly.add_files(documents::selected(Selection::standard()));
    let available = available_assembly.finish(&cancel).unwrap();
    for engine in [core_session(), standard_session()] {
        let result = engine.analyze(available.clone(), &cancel).unwrap();
        assert!(result.check_program(client.id(), &cancel).is_err());
        let scope = result
            .physical_sources()
            .packages()
            .scope(&package)
            .unwrap();
        assert!(scope.prelude.is_none());
        assert!(!scope.dependency_aliases.contains_key("std"));
    }

    let custom_prelude = ModuleIdentity::new("custom", ["defaults"]).unwrap();
    let custom_doc = Arc::new(
        SourceFile::new_in_module(
            "memory://custom-defaults.kgr",
            "pub use core::option::Option;\npub use core::option::Option::Some;\n",
            custom_prelude.clone(),
        )
        .unwrap(),
    );
    let mut custom_assembly = available.assembly();
    custom_assembly
        .add_files([custom_doc])
        .add_prelude([&package], &custom_prelude);
    let custom = custom_assembly.finish(&cancel).unwrap();
    for engine in [core_session(), standard_session()] {
        let result = engine.analyze(custom.clone(), &cancel).unwrap();
        result.check_program(client.id(), &cancel).unwrap();
        let scope = result
            .physical_sources()
            .packages()
            .scope(&package)
            .unwrap();
        assert_eq!(scope.prelude.as_ref(), Some(&custom_prelude));
        assert!(!scope.dependency_aliases.contains_key("std"));
    }

    let prelude = LIBRARY.offered_preludes().next().unwrap().unwrap();
    let mut source_assembly = raw.assembly();
    add_standard(&mut source_assembly, [&package]);
    let source = source_assembly.finish(&cancel).unwrap();
    let result = engine.analyze(source.clone(), &cancel).unwrap();
    result.check_program(client.id(), &cancel).unwrap();
    let packages = result.physical_sources().packages();
    let scope = packages.scope(&package).unwrap();
    assert_eq!(scope.prelude.as_ref(), Some(&prelude));
    assert_eq!(&scope.dependency_aliases["std"], prelude.package());
    assert!(packages.scope(prelude.package()).unwrap().prelude.is_none());
}

#[test]
fn static_source_prepares_and_roundtrips_unused_initializer_descriptors() {
    let engine = core_session();
    let text = "mod nested { static val UNUSED: i32 = seed(); fn seed() -> i32 { 42 } } static var COUNT: i32 = 0; fn main() -> i32 { COUNT += 1; COUNT }";
    let checked = engine
        .compile_source(SourceFile::new("memory://statics.kgr", text))
        .unwrap();
    let cancel = CancellationToken::default();
    let direct = prepare(&checked, &Default::default()).unwrap();
    let artifact = export(&checked, Default::default()).unwrap();
    let bytes = artifact.to_bytes(&cancel).unwrap();
    let (decoded, source) = CompactArtifact::from_bytes(&bytes, &cancel)
        .unwrap()
        .into_parts();
    assert!(source.is_none());
    for product in [direct, decoded] {
        let program = product.program();
        let owned: Vec<_> = program
            .modules
            .iter()
            .flat_map(|module| {
                module
                    .statics
                    .iter()
                    .filter(|slot| slot.contract.supplier == module.identity)
            })
            .collect();
        assert_eq!(owned.len(), 2);
        assert!(owned.iter().any(|slot| slot.contract.name == "UNUSED"));
        for slot in owned {
            assert!(
                program.functions[slot.initializer.index()]
                    .signature
                    .params
                    .is_empty()
            );
        }
        let linked = core_engine(&cancel)
            .unwrap()
            .link(product, &cancel)
            .unwrap();
        assert_eq!(
            linked
                .runtime(Default::default())
                .run_entry_with_cancel(&cancel)
                .unwrap()
                .scalar::<i32>(),
            Some(1)
        );
    }
}

#[test]
fn module_rebinding_changes_analysis_and_artifacts_without_changing_text() {
    let engine = core_session();
    let first = ModuleIdentity::new("a", ["main"]).unwrap();
    let second = ModuleIdentity::new("b", ["main"]).unwrap();
    let name = "memory://identity.kgr";
    let token = CancellationToken::default();
    engine.bind_module(name, first.clone()).unwrap();
    let id = engine
        .set_source(name, "fn main() -> i32 { 42 }".into(), SourceLayer::Base)
        .unwrap();
    let old_source = engine.source_snapshot();
    let old = engine
        .compile_snapshot(old_source.clone(), id, &token)
        .unwrap();
    engine.bind_module(name, second.clone()).unwrap();
    let current_source = engine.source_snapshot();
    let new = engine
        .compile_snapshot(current_source.clone(), id, &token)
        .unwrap();
    assert_eq!(old.module_identity(), &first);
    assert_eq!(new.module_identity(), &second);
    let artifact = export(&new, Default::default()).unwrap();
    let bytes = artifact.to_bytes(&token).unwrap();
    let decoded = CompactArtifact::from_bytes(&bytes, &token).unwrap();
    let image = decoded.program().program();
    assert_eq!(image.modules[image.root.index()].identity, second);
    let old_again = engine.compile_snapshot(old_source, id, &token).unwrap();
    assert_eq!(old_again.module_identity(), &first);
    let current_again = engine.analyze(current_source, &token).unwrap();
    assert_eq!(
        current_again
            .module(id)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .facts()
            .lowered
            .source
            .module_identity(),
        &second
    );
}

#[test]
fn edited_snapshot_emits_the_same_artifact_as_fresh_analysis() {
    let engine = core_session();
    let token = CancellationToken::default();
    let unchanged = include_str!("../../../tests/fixtures/embedding/source-modules/reuse.kgr");
    let id = engine
        .set_source(
            "memory://reuse.kgr",
            format!("use core::array as _; fn a() -> i32 {{ 1 }} {unchanged}"),
            SourceLayer::Base,
        )
        .unwrap();
    engine
        .analyze(engine.prepare_session_snapshot(&token).unwrap(), &token)
        .unwrap();
    let edited = format!(
        "use core::array as _; fn a() -> i32 {{ val shifted: (i32, [i32]) = (10, [20]); shifted[0] + shifted[1][0] + 30 }} {unchanged}"
    );
    engine
        .set_source("memory://reuse.kgr", edited.clone(), SourceLayer::Overlay)
        .unwrap();
    let snapshot = engine.prepare_session_snapshot(&token).unwrap();
    let updated = engine.compile_snapshot(snapshot, id, &token).unwrap();
    let fresh_engine = core_session();
    let fresh = fresh_engine
        .compile_source(SourceFile::new("memory://reuse.kgr", edited))
        .unwrap();
    let updated = export(&updated, Default::default()).unwrap();
    let parallel = Driver::default()
        .with_jobs(NonZeroUsize::new(4).unwrap())
        .export(&fresh, Default::default())
        .unwrap();
    let fresh = export(&fresh, Default::default()).unwrap();
    let expected = fresh.to_bytes(&token).unwrap();
    assert_eq!(updated.to_bytes(&token).unwrap(), expected);
    assert_eq!(parallel.to_bytes(&token).unwrap(), expected);
}

#[test]
fn host_artifacts_are_canonical_across_schema_identity_allocation_orders() {
    let cancel = CancellationToken::default();
    let package = PackageId::new("demo");
    let provider = ModuleIdentity::root(package.clone());
    let text =
        include_str!("../../../tests/fixtures/embedding/source-modules/host-order-provider.kgr");
    let policy = HostTypePolicy {
        ownership: HostTypeOwnership::HostRoot,
        reflection: HostReflectionPolicy::Metadata,
    };
    let artifacts = [["A", "B"], ["B", "A"]].map(|order| {
        let root = DefinitionId::root(provider.clone()).unwrap();
        // Keep submitted schema order fixed while constructing the actual names in
        // opposite orders, so allocation history cannot affect encoding.
        let mut types = order.map(|name| {
            let declaration = root.child(DefinitionKind::HostType, name, 0).unwrap();
            TypeDeclaration {
                declaration,
                definition: TypeDef {
                    name: name.into(),
                    kind: TypeDefKind::Host(policy),
                    generic_params: vec![],
                    bounds: vec![],
                    fields: vec![],
                    variants: vec![],
                },
            }
        });
        types.sort_by(|left, right| left.declaration.cmp(&right.declaration));
        let client = ModuleIdentity::root("host-order-client");
        let packages = PackageEnvironment::new(
            [
                (package.clone(), PackageScope::default()),
                (
                    client.package().clone(),
                    PackageScope {
                        dependency_aliases: [("demo".into(), package.clone())].into(),
                        ..Default::default()
                    },
                ),
            ]
            .into(),
        )
        .unwrap();
        let snapshot = SourceDatabase::default()
            .replace_captured(
                vec![CapturedSource {
                    key: "host://demo".into(),
                    display_name: "demo.kgr".into(),
                    module: provider.clone(),
                    text: text.into(),
                }],
                packages.clone(),
                &cancel,
            )
            .unwrap();
        let session = core_session()
            .with_providers(
                snapshot,
                vec![ExecutableModule {
                    identity: provider.clone(),
                    native_declarations: Vec::new(),
                    native_storage: Vec::new(),
                    host_schemas: types.into(),
                    host_fields: Vec::new(),
                }],
                &cancel,
            )
            .unwrap();
        let snapshot = SourceDatabase::default()
            .replace_captured(
                vec![CapturedSource {
                    key: "host://caller".into(),
                    display_name: "host-order.kgr".into(),
                    module: client.clone(),
                    text: include_str!(
                        "../../../tests/fixtures/embedding/source-modules/host-order-caller.kgr"
                    )
                    .into(),
                }],
                packages,
                &cancel,
            )
            .unwrap();
        let root = snapshot.module(&client).unwrap().id();
        let checked = session.compile_snapshot(snapshot, root, &cancel).unwrap();
        let artifact = export(&checked, Default::default()).unwrap();
        let bytes = artifact.to_bytes(&cancel).unwrap();
        let read = CompactArtifact::from_bytes(&bytes, &cancel).unwrap();
        assert_eq!(
            read.executable_fingerprint(&cancel).unwrap(),
            artifact.executable_fingerprint(&cancel).unwrap()
        );
        bytes
    });
    assert!(
        artifacts[0] == artifacts[1],
        "Host schema allocation order must not change artifact bytes"
    );
}

#[test]
fn compilation_and_tools_share_overlay_revision_and_profile() {
    let engine = core_session();
    let token = CancellationToken::default();
    let id = engine
        .set_source(
            "memory://main.kgr",
            "fn main() -> i32 { 1 }".into(),
            SourceLayer::Base,
        )
        .unwrap();
    let original = engine.source_snapshot();
    engine
        .set_source(
            "memory://main.kgr",
            "fn main() -> i32 { 2 }".into(),
            SourceLayer::Overlay,
        )
        .unwrap();
    let edited = engine.source_snapshot();
    let current = engine.analyze(edited, &token).unwrap();
    let old = engine.analyze(original.clone(), &token).unwrap();
    assert!(old.revision() < current.revision());
    assert_eq!(
        old.module(id).unwrap().source().text(),
        "fn main() -> i32 { 1 }"
    );
    assert_eq!(
        current.module(id).unwrap().source().text(),
        "fn main() -> i32 { 2 }"
    );

    // Supplying new base text cannot silently bypass an editor's overlay.
    let checked = engine
        .compile_source(SourceFile::new(
            "memory://main.kgr",
            "fn main() -> i32 { 3 }",
        ))
        .unwrap();
    let artifact = export(&checked, Default::default()).unwrap();
    let from_snapshot = engine
        .compile_snapshot(engine.prepare_session_snapshot(&token).unwrap(), id, &token)
        .unwrap();
    let from_snapshot = export(&from_snapshot, Default::default()).unwrap();
    assert_eq!(
        artifact.to_bytes(&token).unwrap(),
        from_snapshot.to_bytes(&token).unwrap()
    );
    assert!(
        engine
            .source_snapshot()
            .file(id)
            .unwrap()
            .text()
            .contains("{ 2 }")
    );
    engine.close_overlay("memory://main.kgr").unwrap();
    assert!(
        engine
            .source_snapshot()
            .file(id)
            .unwrap()
            .text()
            .contains("{ 3 }")
    );
    assert!(original.file(id).unwrap().text().contains("{ 1 }"));

    token.cancel();
    assert!(matches!(
        engine.compile_snapshot(original, id, &token),
        Err(EmbeddingError::Cancelled)
    ));
}

#[test]
fn diagnostics_preserve_source_revisions() {
    let engine = core_session();
    let id = engine
        .set_source(
            "memory://bad.kgr",
            "fn main() { missing; }".into(),
            SourceLayer::Base,
        )
        .unwrap();
    let snapshot = engine.source_snapshot();
    let Err(EmbeddingError::Diagnostics { report }) =
        engine.compile_snapshot(snapshot.clone(), id, &CancellationToken::default())
    else {
        panic!("expected source diagnostics")
    };
    let diagnostic = report
        .records()
        .iter()
        .find(|diagnostic| diagnostic.code == "E0101")
        .expect("source name error is preserved");
    let span = diagnostic
        .span
        .expect("authored source retains its location");
    assert!(snapshot.contains(span));
    assert!(diagnostic.labels.iter().any(|label| label.span == span));
    engine.set_max_semantic_diagnostics(0);
    let Err(EmbeddingError::Diagnostics { report: limited }) =
        engine.compile_snapshot(snapshot.clone(), id, &Default::default())
    else {
        panic!("truncated errors must still block compilation");
    };
    let [notice] = limited.records() else {
        panic!("only the semantic collection notice should remain");
    };
    assert_eq!(notice.code, "E0503");
    assert!(notice.span.is_none());
    assert!(notice.truncated && limited.is_truncated());
    assert!(!report.is_truncated());
    engine
        .set_source(
            "memory://bad.kgr",
            "fn main() {}".into(),
            SourceLayer::Overlay,
        )
        .unwrap();
    assert!(!engine.source_snapshot().contains(span));
    assert_eq!(report.excerpt(span), Some("missing"));
}

#[test]
fn parser_budget_reports_revision_owned_limits_before_codegen() {
    let engine = core_session();
    engine.set_parse_limits(ParseLimits {
        max_diagnostics: 0,
        ..Default::default()
    });
    let id = engine
        .set_source(
            "memory://limited.kgr",
            "fn main() -> i32 { 42 } @ fn hidden() {}".into(),
            SourceLayer::Base,
        )
        .unwrap();
    let source = engine.source_snapshot();
    let Err(EmbeddingError::Diagnostics { report }) =
        engine.compile_snapshot(source.clone(), id, &Default::default())
    else {
        panic!("limited source must not reach code generation");
    };
    let limit = report
        .records()
        .iter()
        .find(|d| d.code == "E0503")
        .expect("structured parser limit");
    assert!(limit.truncated && report.is_truncated());
    assert!(source.contains(limit.span.expect("revision-owned position")));
    let facts = engine.analyze(source, &Default::default()).unwrap();
    assert!(
        facts
            .module(id)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .facts()
            .declarations
            .iter()
            .any(|d| d.name == "main")
    );
    engine
        .compile_source(SourceFile::new(
            "memory://valid.kgr",
            "fn main() -> i32 { 42 }",
        ))
        .unwrap();
}

#[test]
fn nesting_budget_changes_invalidate_same_revision_analysis() {
    let engine = core_session();
    let id = engine
        .set_source(
            "memory://nested.kgr",
            format!(
                "fn main() -> i32 {{ {}42{} }}",
                "(".repeat(16),
                ")".repeat(16)
            ),
            SourceLayer::Base,
        )
        .unwrap();
    let source = engine.source_snapshot();
    let before = engine.analyze(source.clone(), &Default::default()).unwrap();
    assert!(before.check_program(id, &Default::default()).is_ok());
    // Keep installed native declarations valid while rejecting the deeper user expression.
    engine.set_parse_limits(ParseLimits {
        max_nesting: 16,
        ..Default::default()
    });
    let result = engine.compile_snapshot(source.clone(), id, &Default::default());
    let Err(EmbeddingError::Diagnostics { report }) = result else {
        panic!("excessive nesting must be rejected before code generation: {result:?}");
    };
    let limit = report.records().iter().find(|d| d.code == "E0503").unwrap();
    assert!(!limit.truncated && !report.is_truncated());
    assert!(source.contains(limit.span.unwrap()));
    assert!(before.check_program(id, &Default::default()).is_ok());
    engine.set_parse_limits(Default::default());
    engine
        .compile_snapshot(source, id, &Default::default())
        .unwrap();
}

#[test]
fn deep_iterative_source_is_rejected_with_queryable_prefix() {
    for max_tree_depth in [24, ParseLimits::default().max_tree_depth] {
        let engine = core_session();
        engine.set_parse_limits(ParseLimits {
            max_tree_depth,
            ..Default::default()
        });
        let id = engine
            .set_source(
                "memory://chain.kgr",
                format!(
                    "fn good() -> i32 {{ 42 }} fn main() -> i32 {{ 1{} }}",
                    " + 1".repeat(2_000)
                ),
                SourceLayer::Base,
            )
            .unwrap();
        let source = engine.source_snapshot();
        let analysis = engine.analyze(source.clone(), &Default::default()).unwrap();
        assert!(
            analysis
                .module(id)
                .unwrap()
                .analyze(&Default::default())
                .unwrap()
                .facts()
                .declarations
                .iter()
                .any(|d| d.name == "good")
        );
        let Err(EmbeddingError::Diagnostics { report }) =
            engine.compile_snapshot(source.clone(), id, &Default::default())
        else {
            panic!("deep source reached codegen")
        };
        let limit = report.records().iter().find(|d| d.code == "E0503").unwrap();
        assert!(source.contains(limit.span.unwrap()));
    }
}

#[test]
fn default_parser_limits_retain_queryable_facts_across_recursive_syntax() {
    let depth = 2_000;
    let cases = [
        format!(
            "fn main() {{ {}1{} }}",
            "(".repeat(depth),
            ")".repeat(depth)
        ),
        format!("fn main() {{ {}true }}", "!".repeat(depth)),
        format!(
            "fn main() {{ {}1{} }}",
            "[".repeat(depth),
            "]".repeat(depth)
        ),
        format!(
            "fn main(x: {}i32{}) {{}}",
            "[".repeat(depth),
            "]".repeat(depth)
        ),
        format!(
            "fn main(x: {}i32{}) {{}}",
            "Box<".repeat(depth),
            ">".repeat(depth)
        ),
        format!(
            "{} fn inner() {{}} {}",
            "mod nested {".repeat(depth),
            "}".repeat(depth)
        ),
        format!(
            "use {}item{};",
            "nested::{".repeat(depth),
            "}".repeat(depth)
        ),
        format!(
            "fn main() {{ {}1{} }}",
            "if true {".repeat(depth),
            "}".repeat(depth)
        ),
        format!("fn main() {{ {} 1 }}", "if true {} else ".repeat(depth)),
        format!(
            "fn main() {{ match 1 {{ {}_{} => 1 }} }}",
            "(".repeat(depth),
            ",)".repeat(depth)
        ),
    ];
    for (index, suffix) in cases.into_iter().enumerate() {
        let engine = core_session();
        let text = format!("fn good(value: i32) -> i32 {{ value }} {suffix}");
        let id = engine
            .set_source("memory://deep.kgr", text, SourceLayer::Base)
            .unwrap();
        let source = engine.source_snapshot();
        let analysis = engine.analyze(source.clone(), &Default::default()).unwrap();
        let file = analysis.module(id).unwrap();
        assert_eq!(
            analysis
                .queries()
                .module(id, &Default::default())
                .unwrap()
                .unwrap()
                .type_at("fn good(value: i32) -> i32 { ".len()),
            Some(Ty::builtin(kagari_types::scalar::BuiltinType::I32)),
            "case {index}: preceding function body remains typed",
        );
        assert!(
            file.analyze(&Default::default())
                .unwrap()
                .facts()
                .declarations
                .iter()
                .any(|d| d.name == "good"),
            "case {index}"
        );
        assert!(
            file.analyze(&Default::default())
                .unwrap()
                .diagnostics()
                .iter()
                .any(|d| matches!(d.kind, DiagnosticKind::CompileLimitExceeded { .. })),
            "case {index}"
        );
        assert!(
            analysis.check_program(id, &Default::default()).is_err(),
            "case {index}"
        );
        assert!(
            matches!(
                engine.compile_snapshot(source, id, &Default::default()),
                Err(EmbeddingError::Diagnostics { .. })
            ),
            "case {index}"
        );
    }
}

#[test]
fn const_budgets_share_validation_and_evaluation_across_query_routes() {
    let engine = core_session();
    let id = engine
        .set_source(
            "memory://const-budget.kgr",
            "const ANSWER: i32 = 42; fn main() -> i32 { ANSWER }".into(),
            SourceLayer::Base,
        )
        .unwrap();
    let source = engine.source_snapshot();
    engine.set_const_limits(ConstLimits {
        max_steps: Some(2),
        max_depth: 1,
    });
    let complete = engine.analyze(source.clone(), &Default::default()).unwrap();
    assert!(complete.check_program(id, &Default::default()).is_ok());
    let declaration = complete
        .module(id)
        .unwrap()
        .analyze(&Default::default())
        .unwrap()
        .facts()
        .declarations
        .iter()
        .find(|d| d.name == "main")
        .unwrap();
    let kagari_sema::declarations::DeclarationId::Definition(owner) = &declaration.id else {
        panic!("function definition")
    };
    let old_body = complete
        .module(id)
        .unwrap()
        .body(owner, &Default::default())
        .unwrap()
        .unwrap();
    assert!(old_body.diagnostics().is_empty());
    engine.set_const_limits(ConstLimits {
        max_steps: Some(1),
        max_depth: 1,
    });
    let limited = engine.analyze(source.clone(), &Default::default()).unwrap();
    let new_body = limited
        .module(id)
        .unwrap()
        .body(owner, &Default::default())
        .unwrap()
        .unwrap();
    assert!(old_body.diagnostics().is_empty());
    assert!(
        new_body
            .diagnostics()
            .iter()
            .any(|d| matches!(d.kind, DiagnosticKind::CompileLimitExceeded { .. }))
    );
    let diagnostics = limited
        .module(id)
        .unwrap()
        .analyze(&Default::default())
        .unwrap()
        .diagnostics();
    assert_eq!(
        diagnostics
            .iter()
            .filter(|d| matches!(
                d.kind,
                DiagnosticKind::CompileLimitExceeded {
                    resource: "const steps",
                    limit: 1
                }
            ))
            .count(),
        1
    );
    assert!(
        limited
            .module(id)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .facts()
            .typed
            .const_values()
            .is_empty()
    );
    assert!(limited.check_program(id, &Default::default()).is_err());
    assert!(complete.check_program(id, &Default::default()).is_ok());
    let Err(EmbeddingError::Diagnostics { report }) =
        engine.compile_snapshot(source.clone(), id, &Default::default())
    else {
        panic!("limited const reached codegen")
    };
    assert!(!report.is_truncated());
    assert!(
        report
            .records()
            .iter()
            .any(|d| d.code == "E0503" && source.contains(d.span.unwrap()))
    );
    engine.set_const_limits(ConstLimits {
        max_steps: Some(2),
        max_depth: 1,
    });
    engine
        .compile_snapshot(source, id, &Default::default())
        .unwrap();
}

#[test]
fn const_budget_counts_short_circuit_work_and_rejects_deep_dependencies() {
    let engine = core_session();
    engine.set_const_limits(ConstLimits {
        max_steps: Some(5),
        max_depth: 2,
    });
    engine
        .compile_source(SourceFile::new(
            "memory://short.kgr",
            "const VALUE: bool = false && true; fn main() -> bool { VALUE }",
        ))
        .unwrap();
    assert!(
        engine
            .compile_source(SourceFile::new(
                "memory://full.kgr",
                "const VALUE: bool = true && true; fn main() -> bool { VALUE }"
            ))
            .is_err()
    );
    let engine = core_session();
    let mut text = String::from("fn good(value: i32) -> i32 { value } ");
    for i in 0..1_000 {
        text.push_str(&format!("const C{i}: i32 = C{}; ", i + 1));
    }
    text.push_str("const C1000: i32 = 42;");
    let id = engine
        .set_source("memory://dependencies.kgr", text, SourceLayer::Base)
        .unwrap();
    let analysis = engine
        .analyze(engine.source_snapshot(), &Default::default())
        .unwrap();
    let file = analysis.module(id).unwrap();
    assert!(
        file.analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .iter()
            .any(|d| matches!(
                d.kind,
                DiagnosticKind::CompileLimitExceeded {
                    resource: "const depth",
                    limit: 64
                }
            ))
    );
    assert_eq!(
        analysis
            .queries()
            .module(id, &Default::default())
            .unwrap()
            .unwrap()
            .type_at("fn good(value: i32) -> i32 { ".len()),
        Some(Ty::builtin(kagari_types::scalar::BuiltinType::I32))
    );
    assert!(analysis.check_program(id, &Default::default()).is_err());
}

#[test]
fn default_and_explicit_const_steps_do_not_share_snapshot_results() {
    let engine = core_session();
    let mut source = String::from("fn main() -> i32 { C0 }\n");
    for i in 0..2000 {
        source.push_str(&format!("const C{i}: i32 = 1{};\n", " + 1".repeat(15)));
    }
    let id = engine
        .set_source("memory://const-scale.kgr", source, SourceLayer::Base)
        .unwrap();
    let snapshot = engine.source_snapshot();
    for max_steps in [None, Some(100_000), None] {
        engine.set_const_limits(ConstLimits {
            max_steps,
            ..Default::default()
        });
        let analysis = engine
            .analyze(snapshot.clone(), &Default::default())
            .unwrap();
        let module = analysis
            .module(id)
            .unwrap()
            .analyze(&Default::default())
            .unwrap();
        let limited = max_steps.is_some();
        assert_eq!(
            module.diagnostics().len(),
            usize::from(limited),
            "{:?}",
            module.diagnostics()
        );
        if limited {
            assert!(matches!(
                module.diagnostics()[0].kind,
                DiagnosticKind::CompileLimitExceeded {
                    resource: "const steps",
                    limit: 100_000
                }
            ));
        } else {
            assert_eq!(module.facts().typed.const_values().len(), 2000);
        }
        assert_eq!(
            analysis.check_program(id, &Default::default()).is_ok(),
            !limited
        );
    }
}

#[test]
fn zero_const_budget_accepts_no_consts_and_cancellation_remains_distinct() {
    let engine = core_session();
    engine.set_const_limits(ConstLimits {
        max_steps: Some(0),
        max_depth: 0,
    });
    engine
        .compile_source(SourceFile::new(
            "memory://empty-const.kgr",
            "fn main() -> i32 { 42 }",
        ))
        .unwrap();
    let id = engine
        .set_source(
            "memory://one-const.kgr",
            "const VALUE: i32 = 42;".into(),
            SourceLayer::Base,
        )
        .unwrap();
    assert!(matches!(
        engine.compile_snapshot(engine.source_snapshot(), id, &Default::default()),
        Err(EmbeddingError::Diagnostics { .. })
    ));
    let cancel = CancellationToken::default();
    cancel.cancel();
    assert!(matches!(
        engine.analyze(engine.source_snapshot(), &cancel),
        Err(EmbeddingError::Cancelled)
    ));
}

#[test]
fn invalid_const_types_cannot_bypass_validation_budget() {
    use kagari_source::diagnostic::DiagnosticKind;
    for max_steps in [0, 1, 3] {
        let engine = core_session();
        engine.set_const_limits(ConstLimits {
            max_steps: Some(max_steps),
            max_depth: 64,
        });
        let mut text = String::from("fn good(value: i32) -> i32 { value } ");
        for index in 0..100 {
            text.push_str(&format!("const C{index}: [i32] = [1]; "));
        }
        let id = engine
            .set_source(
                "memory://invalid-consts.kgr",
                text.clone(),
                SourceLayer::Base,
            )
            .unwrap();
        let analysis = engine
            .analyze(engine.source_snapshot(), &Default::default())
            .unwrap();
        let file = analysis.module(id).unwrap();
        let diagnostics = file.analyze(&Default::default()).unwrap().diagnostics();
        assert_eq!(
            diagnostics
                .iter()
                .filter(|d| matches!(d.kind, DiagnosticKind::InvalidConstInitializer { .. }))
                .count(),
            max_steps
        );
        let limits: Vec<_> = diagnostics
            .iter()
            .filter(|d| {
                matches!(
                    d.kind,
                    DiagnosticKind::CompileLimitExceeded {
                        resource: "const steps",
                        ..
                    }
                )
            })
            .collect();
        assert_eq!(limits.len(), 1);
        let span = limits[0].span.unwrap();
        assert_eq!(&text[span.start..span.end], "[1]");
        assert!(span.start > text.find(&format!("const C{max_steps}:")).unwrap());
        assert_eq!(
            analysis
                .queries()
                .module(id, &Default::default())
                .unwrap()
                .unwrap()
                .type_at("fn good(value: i32) -> i32 { ".len()),
            Some(Ty::builtin(kagari_types::scalar::BuiltinType::I32))
        );
        assert!(analysis.check_program(id, &Default::default()).is_err());
    }
}
