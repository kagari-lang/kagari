use crate::db::ProjectView;
use crate::db::SemanticDb;
use kagari_base::identity::ModuleIdentity;
use kagari_hir::hir::path::PathNames;
use kagari_source::diagnostic::DiagnosticKind;
use kagari_source::identity::FileId;
use kagari_source::source_database::{SourceDatabase, SourceLayer};
use kagari_types::{scalar::BuiltinType, ty::Ty};

fn setup(text: &str) -> (SourceDatabase, SemanticDb, FileId) {
    let mut sources = SourceDatabase::default();
    sources
        .bind_module(
            "library.kgr",
            ModuleIdentity::new("pkg", ["library"]).unwrap(),
        )
        .unwrap();
    sources
        .set(
            "library.kgr",
            "pub struct Point {} pub fn number() -> i32 { 8 }".into(),
            SourceLayer::Base,
        )
        .unwrap();
    sources
        .bind_module("root.kgr", ModuleIdentity::new("pkg", ["root"]).unwrap())
        .unwrap();
    let file = sources
        .set("root.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    (sources, SemanticDb::default(), file)
}

fn snapshot(db: &mut SemanticDb, sources: &SourceDatabase) -> ProjectView {
    db.snapshot(sources.snapshot(), &Default::default())
        .unwrap()
}

#[test]
fn imported_constants_preserve_visibility_immutability_and_invalid_owner_rejection() {
    for (provider, body) in [
        ("const CODE: i32 = 7;", "fn main() -> i32 { code }"),
        ("pub const CODE: i32 = 7;", "fn main() { code = 8; }"),
        ("pub const CODE: i32 = 1 / 0;", "fn main() -> i32 { code }"),
        ("pub const CODE: i32 = true;", "fn main() -> i32 { code }"),
    ] {
        let text = format!("use pkg::library::CODE as code; {body}");
        let (mut sources, mut db, file) = setup(&text);
        sources
            .set("library.kgr", provider.into(), SourceLayer::Overlay)
            .unwrap();
        let result = snapshot(&mut db, &sources);
        let analysis = result.module(file).unwrap();
        assert!(
            analysis
                .analyze(&Default::default())
                .unwrap()
                .clone()
                .into_codegen()
                .is_err(),
            "{provider}: {body}"
        );
    }
}

#[test]
fn inherent_constant_access_uses_the_imported_type_and_member_visibility() {
    let (mut sources, mut db, file) =
        setup("use pkg::library::Limits as L; static val CURRENT: i32 = L::MAX;");
    for (visibility, initializer, error) in [
        ("pub", "3", None),
        ("", "3", Some("not visible")),
        ("pub", "false", Some("initializer")),
    ] {
        let provider = sources
            .set(
                "library.kgr",
                format!(
                    "pub struct Limits {{}} impl Limits {{ {visibility} const MAX: i32 = {initializer}; }}"
                ),
                SourceLayer::Overlay,
            )
            .unwrap();
        let snapshot = snapshot(&mut db, &sources);
        let result = snapshot
            .module(file)
            .unwrap()
            .analyze(&Default::default())
            .unwrap();
        if let Some(expected) = error {
            if initializer == "false" {
                let diagnostics = snapshot
                    .module(provider)
                    .unwrap()
                    .analyze(&Default::default())
                    .unwrap()
                    .diagnostics();
                assert!(diagnostics.iter().any(|d| matches!(&d.kind, DiagnosticKind::InvalidConstInitializer { const_name, reason } if const_name == "MAX" && reason.contains("i32") && reason.contains("bool"))), "{diagnostics:?}");
            }
            assert!(result.diagnostics().iter().any(|d| matches!(&d.kind, DiagnosticKind::InvalidAssociatedConst { name, reason } if name == "MAX" && reason.contains(expected))), "{:?}", result.diagnostics());
        } else {
            assert!(
                result.diagnostics().is_empty(),
                "{:?}",
                result.diagnostics()
            );
            let facts = result.facts();
            let (expr, target) = facts
                .lowered
                .module
                .nodes
                .expressions()
                .find_map(|(id, _)| Some((id, facts.typed.type_table.associated_const(id)?)))
                .unwrap();
            assert_eq!(
                facts.typed.type_table.expr_type(expr),
                Some(Ty::builtin(BuiltinType::I32))
            );
            assert!(target.interface.is_none());
            assert_eq!(
                facts
                    .aggregates
                    .inherent_const_site(target.member.clone())
                    .unwrap()
                    .name,
                "MAX"
            );
        }
    }
}

#[test]
fn duplicate_type_imports_invalidate_all_alias_targets() {
    for imports in [
        "use pkg::library as api; use pkg::library as api;",
        "use pkg::library::Point as api; use pkg::library::Point as api;",
    ] {
        let ty = if imports.contains("::Point") {
            "api"
        } else {
            "api::Point"
        };
        let text = format!("{imports} fn bad(x: {ty}) {{ val y = {ty} {{}}; }}");
        let (sources, mut db, file) = setup(&text);
        let snapshot = snapshot(&mut db, &sources);
        let analysis = snapshot.module(file).unwrap();
        let facts = analysis.analyze(&Default::default()).unwrap().facts();
        assert!(
            facts
                .names
                .imports
                .directives
                .iter()
                .take(facts.lowered.module.headers.imports.len())
                .all(|import| import.resolution.target().is_none())
        );
        assert!(
            facts
                .declarations
                .resolve_type_path(PathNames::single(ty))
                .is_none()
        );

        assert!(
            analysis
                .analyze(&Default::default())
                .unwrap()
                .clone()
                .into_codegen()
                .is_err()
        );
    }
}
