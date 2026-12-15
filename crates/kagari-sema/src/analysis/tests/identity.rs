use crate::AnalysisError;
use crate::db::ProjectView;
use crate::db::SemanticDb;
use crate::{declarations::DeclarationId, tests::analyze_with_foundation};
use kagari_base::{
    identity::{
        DefinitionKind, MAX_IDENTITY_PATH_BYTES, MAX_IDENTITY_PATH_SEGMENTS, ModuleIdentity,
        ModuleIdentityError,
    },
    span::Span,
};
use kagari_core_source::packaged_modules;
use kagari_hir::{collections::HashSet, hir::path::PathNames};
use kagari_source::source::SourceFile;
use kagari_source::{
    diagnostic::DiagnosticKind,
    source_database::{SourceDatabase, SourceLayer},
};
use kagari_types::language::binding;

fn snapshot(db: &mut SemanticDb, sources: &SourceDatabase) -> ProjectView {
    db.snapshot(sources.snapshot(), &Default::default())
        .unwrap()
}

#[test]
fn oversized_source_module_identities_are_rejected_without_panicking() {
    let text = "fn run(value: i32) -> i32 { val saved = value; saved }";
    let mut source = SourceFile::new("deep.kgr", text);
    for _ in 0..MAX_IDENTITY_PATH_SEGMENTS {
        source = SourceFile::inline_module(
            &source,
            "nested",
            SourceFile::new("child.kgr", "").id(),
            Span::new(0, text.len()),
        )
        .unwrap();
    }
    assert!(
        crate::analyze_source(&source)
            .expect("installed declaration analysis")
            .into_codegen()
            .is_ok()
    );
    source = SourceFile::inline_module(
        &source,
        "overflow",
        SourceFile::new("child.kgr", "").id(),
        Span::new(0, text.len()),
    )
    .unwrap();
    let analyzed = crate::analyze_source(&source).expect("installed declaration analysis");
    assert!(analyzed.diagnostics().iter().any(|diagnostic| matches!(
        diagnostic.kind,
        DiagnosticKind::CompileLimitExceeded {
            resource: "module identity path segments",
            limit: 64
        }
    )));
    assert!(analyzed.into_codegen().is_err());
    let mut database = SourceDatabase::default();
    assert!(
        database
            .bind_module("deep.kgr", source.module_identity().clone())
            .is_err()
    );
}

#[test]
fn inline_discovery_reports_path_byte_overflow() {
    let owner = ModuleIdentity::new("pkg", ["x".repeat(MAX_IDENTITY_PATH_BYTES)]).unwrap();
    let source = SourceFile::new_in_module("wide.kgr", "mod child {}", owner).unwrap();
    assert!(matches!(
        crate::analyze_source(&source),
        Err(AnalysisError::ModuleIdentity(
            ModuleIdentityError::PathByteLimit
        ))
    ));
}

#[test]
fn supplied_foundation_resolves_without_replacing_client_source_identity() {
    let mut sources = SourceDatabase::default();
    let module = ModuleIdentity::new("application", ["logic"]).unwrap();
    let id = sources.bind_module("source.kgr", module.clone()).unwrap();
    sources
        .set("source.kgr", "fn previous() {}".into(), SourceLayer::Base)
        .unwrap();
    sources.set("source.kgr", "use core::option::Option as Maybe; fn identity(value: Maybe<i32>) -> Maybe<i32> { value }".into(), SourceLayer::Overlay).unwrap();
    let files = sources.snapshot();
    let source = files.file(id).unwrap();
    let result = analyze_with_foundation(source).unwrap();
    assert!(
        result.diagnostics().is_empty(),
        "{:?}",
        result.diagnostics()
    );
    let facts = result.facts();
    assert_eq!(facts.lowered.source.id(), id);
    assert_eq!(facts.lowered.source.revision(), source.revision());
    assert_eq!(facts.lowered.source.module_identity(), &module);
    let option = facts
        .declarations
        .imported_types()
        .resolved(
            &facts
                .declarations
                .resolve_type_path(PathNames::single("Maybe"))
                .unwrap(),
        )
        .unwrap();
    assert_eq!(option.declaration.name, "Option");
    let canonical = binding::option_declaration();
    let authored = packaged_modules()
        .iter()
        .find(|input| input.module_identity() == canonical.module())
        .unwrap();
    let start = authored.text().find("enum Option<T>").unwrap() + "enum ".len();
    let site = authored
        .span(Span::new(start, start + "Option".len()))
        .unwrap();
    assert_eq!(option.declaration.source_location(), Some(site));
    assert!(option.native_type.is_none());
    let enumeration = facts
        .aggregates
        .enumerations()
        .find(|item| item.declaration.id == option.declaration.id)
        .unwrap();
    assert_eq!(enumeration.declaration, option.declaration);
    assert_eq!(
        Some(enumeration.id.clone()),
        facts
            .declarations
            .canonical_source_name(&canonical)
            .cloned()
    );
}

#[test]
fn semantic_diagnostic_budget_invalidates_cached_results_without_changing_old_snapshots() {
    let mut sources = SourceDatabase::default();
    let text = "fn bad() { missing_one; missing_two; } fn good() -> i32 { 7 }";
    let id = sources
        .set("diagnostic-budget.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let mut db = SemanticDb::default();
    let original = snapshot(&mut db, &sources);
    assert!(
        original
            .module(id)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .len()
            >= 2
    );

    db.set_max_semantic_diagnostics(1);
    let limited = snapshot(&mut db, &sources);
    let diagnostics = limited
        .module(id)
        .unwrap()
        .analyze(&Default::default())
        .unwrap()
        .diagnostics();
    assert_eq!(diagnostics.len(), 2);
    assert!(!diagnostics[0].is_truncation());
    assert!(diagnostics[1].is_truncation());
    assert!(matches!(
        diagnostics[1].kind,
        DiagnosticKind::CompileLimitExceeded {
            resource: "semantic diagnostics",
            limit: 1
        }
    ));
    assert!(limited.check_program(id, &Default::default()).is_err());
    assert!(
        limited
            .module(id)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .facts()
            .declarations
            .iter()
            .any(|declaration| declaration.name == "good")
    );
    assert!(
        original
            .module(id)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .len()
            >= 2
    );

    db.set_max_semantic_diagnostics(0);
    let zero = snapshot(&mut db, &sources);
    assert!(matches!(
        zero.module(id)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .diagnostics()[0]
            .kind,
        DiagnosticKind::CompileLimitExceeded {
            resource: "semantic diagnostics",
            limit: 0
        }
    ));
}

#[test]
fn declaration_paths_distinguish_kinds_duplicates_and_method_owners() {
    let text = "struct Same { val n: i32 } fn Same() -> i32 { 1 } fn Same() -> i32 { 2 } trait A { fn get(self) -> i32; } trait B { fn get(self) -> i32; } impl A for Same { fn get(self) -> i32 { self.n } }";
    let source = SourceFile::new("definitions.kgr", text);
    let result = crate::analyze_source(&source).expect("installed declaration analysis");
    assert!(!result.diagnostics().is_empty());
    let facts = result.facts();
    let declarations = facts
        .declarations
        .iter()
        .filter(|decl| matches!(decl.id, DeclarationId::Definition(_)))
        .collect::<Vec<_>>();
    let ids = declarations
        .iter()
        .map(|decl| &decl.id)
        .collect::<HashSet<_>>();
    assert_eq!(declarations.len(), ids.len());
    assert_eq!(
        declarations
            .iter()
            .filter(|decl| decl.name == "get")
            .count(),
        3
    );
    let same = declarations
        .iter()
        .filter(|decl| decl.name == "Same")
        .map(|decl| {
            let DeclarationId::Definition(id) = &decl.id else {
                unreachable!()
            };
            (id.kind().unwrap(), id.occurrence().unwrap())
        })
        .collect::<HashSet<_>>();
    assert_eq!(
        same,
        [
            (DefinitionKind::Struct, 0),
            (DefinitionKind::Function, 0),
            (DefinitionKind::Function, 1)
        ]
        .into_iter()
        .collect()
    );
}
