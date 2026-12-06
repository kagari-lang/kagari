use crate::{
    db::SemanticDb,
    tests::{authored_sources, with_foundation_sources},
    typeck::table::CallTarget,
};
use kagari_base::identity::DefinitionKind;
use kagari_hir::hir::ids::BodyOwner;
use kagari_hir::hir::{expr::ExprKind, place::PlaceKind};
use kagari_source::{diagnostic::DiagnosticKind, source_database::SourceDatabase};
use kagari_types::{
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};

const CLIENT: &str = include_str!("../../../tests/fixtures/native/nested_host_fields.kgr");
const READONLY: &str = include_str!("../../../tests/fixtures/native/host_readonly_fields.kgr");

fn capture(
    documents: &mut SourceDatabase,
    host: &str,
    client: &str,
) -> (
    kagari_source::source_database::SourceSnapshot,
    kagari_source::identity::FileId,
) {
    let sources = authored_sources(
        documents,
        [("host", "", host), ("app", "main", client)],
        &[("app", "host", "host")],
    );
    let root = sources
        .files()
        .find(|file| file.module_identity().package().as_str() == "app")
        .unwrap()
        .id();
    (sources, root)
}

#[test]
fn host_conversions_check_bodies_and_select_the_applied_method() {
    let client = include_str!("../../../tests/fixtures/native/host_conversions.kgr");
    let cancel = Default::default();
    let mut db = SemanticDb::default();
    let mut documents = SourceDatabase::default();
    let (sources, root) = capture(&mut documents, READONLY, client);
    let snapshot = db
        .snapshot(with_foundation_sources(sources), &cancel)
        .unwrap();
    let file = snapshot.module(root).unwrap();
    let diagnostics = file.analyze(&Default::default()).unwrap().diagnostics();
    assert!(diagnostics.is_empty(), "{diagnostics:?}");
    snapshot.check_program(root, &cancel).unwrap();
    let facts = file.analyze(&Default::default()).unwrap().facts();
    let hir = &facts.lowered.module;
    let types = facts.typed.type_table();
    for (caller, contract, name) in [("read", "TryFrom", "try_from"), ("resolve", "From", "from")] {
        let function = hir
            .headers
            .functions
            .iter()
            .find(|f| f.name == caller)
            .unwrap();
        let call = hir
            .block(hir.function_body(function.id).unwrap())
            .tail_expr()
            .unwrap();
        let resolution = types.call_resolution(call).unwrap();
        let CallTarget::TraitMethod { method, interface } = &resolution.target else {
            panic!("{resolution:?}")
        };
        let defs = file.declarations();
        assert_eq!(interface.declaration.name(), Some(contract));
        assert_eq!(
            Some(method),
            defs.member(&interface.declaration, DefinitionKind::Method, name, 0)
        );
        if contract == "TryFrom" {
            assert!(
                matches!(interface.arguments.as_slice(), [ty] if matches!(ty.kind(), TyKind::Host(_)))
            );
            let error = defs
                .member(
                    &interface.declaration,
                    DefinitionKind::AssociatedType,
                    "Error",
                    0,
                )
                .unwrap();
            let implementation = facts
                .aggregates
                .implementations()
                .find(|item| {
                    item.trait_type.declaration == interface.declaration
                        && item.trait_type.arguments == interface.arguments
                })
                .unwrap();
            assert_eq!(
                implementation.trait_type.associated_types.get(error),
                Some(&Ty::builtin(BuiltinType::Bool))
            );
            let result = types.expr_type(call).unwrap();
            assert!(
                matches!((result).kind(), TyKind::Enum(result) if result.arguments == [implementation.for_type.clone(), Ty::builtin(BuiltinType::Bool)])
            );
        } else {
            assert!(matches!(
                (types.expr_type(call)).as_ref().map(|ty| ty.kind()),
                Some(TyKind::Host(_))
            ));
        }
    }

    let invalid = include_str!("../../../tests/fixtures/native/host_conversion_invalid.kgr");
    let (sources, root) = capture(&mut documents, READONLY, invalid);
    let snapshot = db
        .snapshot(with_foundation_sources(sources), &cancel)
        .unwrap();
    let diagnostics = snapshot
        .module(root)
        .unwrap()
        .analyze(&Default::default())
        .unwrap()
        .diagnostics();
    assert!(
        matches!(diagnostics, [d] if matches!(&d.kind, DiagnosticKind::ReturnTypeMismatch { function_name, expected, found } if function_name == "from" && expected.ends_with("Player") && found == "i32")),
        "{diagnostics:?}"
    );
}

#[test]
fn nested_host_fields_select_the_declared_members_and_enforce_visibility() {
    for (host, hp_mutable) in [
        (
            include_str!("../../../tests/fixtures/native/host_mutable_fields.kgr"),
            true,
        ),
        (READONLY, false),
    ] {
        let (sources, root) = capture(&mut SourceDatabase::default(), host, CLIENT);
        let owner = sources
            .files()
            .find(|file| file.module_identity().package().as_str() == "host")
            .unwrap()
            .module_identity()
            .clone();
        let snapshot = SemanticDb::default()
            .snapshot(sources, &Default::default())
            .unwrap();
        let provider = snapshot
            .modules()
            .find(|f| f.source().module_identity() == &owner)
            .unwrap();
        assert!(
            provider
                .analyze(&Default::default())
                .unwrap()
                .diagnostics()
                .is_empty(),
            "{:?}",
            provider.analyze(&Default::default()).unwrap().diagnostics()
        );
        let file = snapshot.module(root).unwrap();
        let diagnostics = file.analyze(&Default::default()).unwrap().diagnostics();
        let mut denied = Vec::new();
        for diagnostic in diagnostics {
            let span = diagnostic.span.unwrap();
            let target = &CLIENT[span.start..span.end];
            match (&diagnostic.kind, target) {
                (DiagnosticKind::InvalidAssignmentTarget { reason }, "player.baseline")
                    if reason == "`val` field `baseline` cannot be assigned" => {}
                (
                    DiagnosticKind::InvalidAssignmentTarget { reason },
                    "player.baseline.hp" | "player.current.hp",
                ) if !hp_mutable && reason == "`val` field `hp` cannot be assigned" => {}
                (DiagnosticKind::UnknownName { name }, "player.current.hidden")
                    if name == "hidden" => {}
                (DiagnosticKind::InvalidAssignmentTarget { reason }, "player.baseline.hidden")
                    if reason == "unknown field `hidden`" => {}
                _ => panic!("unexpected diagnostic at {target}: {diagnostic:?}"),
            }
            denied.push(target);
        }
        let mut expected = vec![
            "player.baseline",
            "player.baseline.hidden",
            "player.current.hidden",
        ];
        if !hp_mutable {
            expected.extend(["player.baseline.hp", "player.current.hp"]);
        }
        expected.sort_unstable();
        denied.sort_unstable();
        assert_eq!(denied, expected);

        let facts = file.analyze(&Default::default()).unwrap().facts();
        let update = facts
            .lowered
            .module
            .headers
            .functions
            .iter()
            .find(|f| f.name == "update")
            .unwrap();
        assert_eq!(
            facts.typed.body_is_valid(BodyOwner::Function(update.id)),
            hp_mutable
        );
        let types = facts.typed.type_table();
        let nodes = &facts.lowered.module.nodes;
        let definitions = file.declarations();
        let module = definitions.source_root(&owner).unwrap();
        let host = |name| {
            definitions
                .member(module, DefinitionKind::HostType, name, 0)
                .unwrap()
                .clone()
        };
        let player = host("Player");
        let stats = host("Stats");
        let selected = |name: &str, field, ty| {
            if name == "hidden" {
                assert_eq!(field, None);
                return;
            }
            let (owner, expected_type) = match name {
                "hp" => (&stats, Ty::builtin(BuiltinType::I32)),
                "baseline" | "current" => (&player, Ty::host(stats.clone())),
                _ => panic!("unexpected field {name}"),
            };
            let expected = definitions
                .member(owner, DefinitionKind::Field, name, 0)
                .unwrap()
                .clone();
            assert_eq!(field, Some(expected));
            assert_eq!(ty, Some(expected_type));
        };
        for (id, expr) in nodes.expressions() {
            if let ExprKind::Field { name, .. } = &expr.kind {
                selected(name, types.expr_field(id).cloned(), types.expr_type(id));
            }
        }
        for (id, place) in nodes.places() {
            if let PlaceKind::Field { name, .. } = &place.kind {
                selected(name, types.place_field(id).cloned(), types.place_type(id));
            }
        }
    }
}
