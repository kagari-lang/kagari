use crate::{
    db::SemanticDb,
    declarations::DeclarationId,
    program::ProgramCheckError,
    resolver::resolved::ResolvedName,
    tests::{analyze_with_foundation, common::definition, edit_source, with_foundation_sources},
    typeck::table::ResolvedTypeTarget,
};
use kagari_base::identity::{DefinitionKind, ModuleIdentity};
use kagari_core_source::packaged_modules;
use kagari_hir::imports::{ResolvedTarget, SourceItem};
use kagari_source::{
    diagnostic::DiagnosticKind, source::SourceFile, source_database::SourceSnapshot,
};
use kagari_syntax::ast::{borrow::AstNode, views::ItemView};
use kagari_types::{
    language::{binding, role::LangRole},
    scalar::BuiltinType,
    ty::{Ty, TyKind},
};
use std::{collections::BTreeMap, sync::Arc};

fn identity(name: &str) -> ModuleIdentity {
    let package = if name == "string" {
        "kagari-alloc"
    } else {
        "kagari-core"
    };
    ModuleIdentity::new(package, [name]).unwrap()
}

#[test]
fn core_only_client_imports_the_authored_traits_selected_by_language_roles() {
    let client = Arc::new(SourceFile::new(
        "/client/imports.kgr",
        include_str!("../../../tests/fixtures/analysis/external/core_traits.kgr"),
    ));
    let cancel = Default::default();
    let snapshot = SemanticDb::default()
        .snapshot(
            with_foundation_sources(SourceSnapshot::single_file(client.clone())),
            &cancel,
        )
        .unwrap();
    snapshot.check_program(client.id(), &cancel).unwrap();
    let root = snapshot
        .module(client.id())
        .unwrap()
        .analyze(&Default::default())
        .unwrap()
        .facts();
    let mut imported = BTreeMap::new();
    for import in &root.names.imports.directives {
        let path = import.path.segments();
        let &[_, module, name] = path.as_slice() else {
            panic!("unexpected import: {path:?}");
        };
        let Some(ResolvedTarget::Source(target)) = import.resolution.target() else {
            panic!("{name} must resolve to source");
        };
        let SourceItem::Trait(id) = target.item else {
            panic!("{name} must be a trait");
        };
        let owner = snapshot
            .module(target.unit.file)
            .unwrap()
            .analyze(&Default::default())
            .unwrap()
            .facts();
        assert_eq!(
            owner.lowered.source.name(),
            format!("kagari-core:///core/{module}.kgr")
        );
        assert!(target.unit.matches(&owner.lowered, &owner.names.catalog));
        assert_eq!(owner.lowered.source.module_identity(), &identity(module));
        assert_eq!(&owner.lowered.module.headers.traits[id.index()].name, name);
        let definition = owner
            .declarations
            .definition(ResolvedName::Trait(id))
            .unwrap();
        assert!(imported.insert(name, definition.clone()).is_none());
    }
    assert_eq!(imported.len(), 35);
    let catalog = root.aggregates.scope(&Default::default()).unwrap();
    for role in LangRole::ALL {
        let protocol = role.protocol();
        let selected = catalog.language_trait(protocol).unwrap();
        assert_eq!(selected.declaration, imported[protocol.name()], "{role:?}");
    }
}

#[test]
fn core_only_async_and_explicit_future_share_the_authored_declaration() {
    let client = Arc::new(SourceFile::new(
        "/client/async_client.kgr",
        include_str!("../../../tests/fixtures/analysis/external/core_future.kgr"),
    ));
    let root = client.id();
    let cancel = Default::default();
    let snapshot = SemanticDb::default()
        .snapshot(
            with_foundation_sources(SourceSnapshot::single_file(client)),
            &cancel,
        )
        .unwrap();
    snapshot.check_program(root, &cancel).unwrap();
    let file = snapshot.module(root).unwrap();
    let facts = file.analyze(&Default::default()).unwrap().facts();
    let future = file
        .declarations()
        .canonical_source_name(&binding::future_declaration())
        .unwrap();
    let signatures = file.signatures(&Default::default()).unwrap();
    let signature = |name| {
        signatures
            .functions()
            .iter()
            .find(|function| function.name == name)
            .unwrap()
    };
    let TyKind::NativeObject(output) = signature("drive").return_type.kind() else {
        panic!("async must produce the canonical Native Future");
    };
    assert_eq!(&output.declaration, future);
    assert_eq!(output.arguments, [Ty::builtin(BuiltinType::I32)]);
    assert!(output.associated_types.is_empty());
    let pending = signature("pending");
    assert_eq!(pending.return_type, signature("drive").return_type);
    let TyKind::NativeObject(local) = signature("keep_local").return_type.kind() else {
        panic!("the unqualified reference must select the local Native type");
    };
    assert_eq!(
        local.declaration,
        definition(
            file.declarations(),
            &facts.lowered,
            DefinitionKind::NativeType,
            "Future",
        )
    );

    let reference = facts.lowered.module.headers.functions[pending.id.index()]
        .return_type
        .unwrap();
    let resolved = signatures.signature_facts().type_ref(reference).unwrap();
    let Some(ResolvedTypeTarget::Source(ref target)) = resolved.target else {
        panic!("the qualified reference must retain a source navigation target");
    };
    assert_eq!(target, future);
    let native = facts.aggregates.native_type(target).unwrap();
    assert_eq!(native.generic_params.len(), 1);
    assert!(!native.is_host);
    let declaration = snapshot
        .declaration(&DeclarationId::Definition(target.clone()))
        .unwrap();
    let location = declaration.source_location().unwrap();
    let authored = snapshot.source(location.file).unwrap();
    assert_eq!(authored.name(), "kagari-core:///core/future.kgr");
    assert_eq!(
        &authored.text()[location.range.start..location.range.end],
        "Future"
    );
    assert!(authored.text()[..location.range.start].ends_with("pub native struct "));
}

#[test]
fn core_only_propagation_selects_the_custom_carrier_and_residual() {
    // The runtime fixture normally gets these names from the stdlib prelude.
    let client = SourceFile::new(
        "/client/custom.kgr",
        concat!(
            "use core::option::{Option, Some, None}; use alloc::string::String;\n",
            include_str!(
                "../../../../kagari/tests/fixtures/language/try_protocols/ordinary/source_struct_carriers_use_selected_methods_once.kgr"
            )
        ),
    );
    let checked = analyze_with_foundation(&client)
        .unwrap()
        .into_checked()
        .unwrap();
    let propagation = checked
        .lowered
        .module
        .nodes
        .expressions()
        .find_map(|(id, _)| checked.typed.type_table().propagation(id))
        .expect("operand(state)? must record both selected calls");
    let [branch, from_residual] = propagation.calls() else {
        panic!("custom propagation must call both selected methods");
    };
    for (call, expected) in [(branch, "Carrier"), (from_residual, "Residual")] {
        let [actual] = call.signature.as_ref().unwrap().params.as_slice() else {
            panic!("expected one parameter");
        };
        let TyKind::Struct(actual) = actual.kind() else {
            panic!("expected the local {expected} struct");
        };
        assert_eq!(
            actual.declaration,
            definition(
                &checked.declarations,
                &checked.lowered,
                DefinitionKind::Struct,
                expected
            )
        );
    }
}

#[test]
fn packaged_core_checks_point_and_navigates_to_authored_trait() {
    let mut db = SemanticDb::new("/client").unwrap();
    let cancel = Default::default();
    let core = db
        .snapshot(with_foundation_sources(SourceSnapshot::default()), &cancel)
        .unwrap();
    let cmp = core.physical_sources().module(&identity("cmp")).unwrap();
    let checked = core.check_program(cmp.id(), &cancel).unwrap();

    assert_eq!(core.modules().count(), packaged_modules().len());
    let graph = core.module_graph();
    let future = graph.node(&identity("future")).unwrap();
    assert!(!future.dependencies().contains(&identity("string")));
    let fmt = graph.node(&identity("fmt")).unwrap();
    assert!(fmt.dependencies().contains(&identity("string")));

    let point = Arc::new(SourceFile::new(
        "/client/cmp.kgr",
        include_str!("../../../tests/fixtures/analysis/external/core_point.kgr"),
    ));
    let mut replay = core.inputs().database().unwrap();
    let sources = with_foundation_sources(SourceSnapshot::single_file(point.clone()));
    let snapshot = replay.snapshot(sources, &cancel).unwrap();
    snapshot.check_program(point.id(), &cancel).unwrap();
    assert!(Arc::ptr_eq(
        cmp,
        snapshot.physical_sources().file(cmp.id()).unwrap()
    ));
    assert_eq!(
        snapshot.physical_sources().files().count(),
        packaged_modules().len() + 1
    );
    for name in [
        "cmp", "option", "convert", "default", "ops", "result", "future", "fmt", "hash", "iter",
        "str", "string",
    ] {
        let owner = identity(name);
        let member = checked
            .modules()
            .iter()
            .find(|m| m.lowered.source.module_identity() == &owner)
            .unwrap();
        let id = member.lowered.source.id();
        let replayed = snapshot.module(id).unwrap();
        assert_eq!(replayed.source().module_identity(), &owner);
        let dir = owner.package().as_str().strip_prefix("kagari-").unwrap();
        assert_eq!(
            replayed.source().name(),
            format!("kagari-core:///{dir}/{name}.kgr")
        );
        let packaged = packaged_modules()
            .iter()
            .find(|module| module.module_identity() == &owner)
            .unwrap();
        assert_eq!(id, packaged.id());
        assert_eq!(replayed.source().text(), packaged.text());
    }

    let file = snapshot.module(point.id()).unwrap();
    let facts = file.analyze(&Default::default()).unwrap().facts();
    let module = &facts.lowered.module;
    let same = module
        .headers
        .functions
        .iter()
        .find(|f| f.name == "same")
        .unwrap();
    let bound = &module
        .headers
        .generic_parameter(same.generic_params[0])
        .bounds[0];
    let target = facts.typed.type_table().constraint(bound.ty).unwrap();
    let declaration = snapshot
        .declaration(&DeclarationId::Definition(target.declaration))
        .unwrap();
    let location = declaration.source_location().unwrap();
    let source = snapshot.source(location.file).unwrap();
    assert_eq!(source.name(), "kagari-core:///core/cmp.kgr");
    assert_eq!(location.file, cmp.id());
    assert_eq!(
        &source.text()[location.range.start..location.range.end],
        "PartialEq"
    );
    assert!(source.text()[..location.range.start].ends_with("pub trait "));
    let syntax = snapshot.module(location.file).unwrap().syntax();
    assert_eq!(
        syntax.module_documentation(),
        "Equality and ordering for values of the same type."
    );
    let interface = syntax
        .items()
        .find_map(|item| match item {
            ItemView::TraitDef(t) if t.name_text().as_deref() == Some("PartialEq") => Some(t),
            _ => None,
        })
        .unwrap();
    assert_eq!(
        interface.methods().next().unwrap().documentation(),
        "Returns true if `self` and `other` are equal according to this implementation."
    );
}

#[test]
fn packaged_core_edit_invalidates_the_client_but_not_its_retained_snapshot() {
    let client = Arc::new(SourceFile::new(
        "/client/size.kgr",
        include_str!("../../../tests/fixtures/analysis/external/core_count.kgr"),
    ));
    let root = client.id();
    let sources = with_foundation_sources(SourceSnapshot::single_file(client));
    let cancel = Default::default();
    let mut db = SemanticDb::default();
    let key = db.environment_fingerprint(&cancel).unwrap();
    let old = db.snapshot(sources.clone(), &cancel).unwrap();
    let facts = old
        .module(root)
        .unwrap()
        .analyze(&Default::default())
        .unwrap()
        .facts();
    let size = definition(
        &facts.declarations,
        &facts.lowered,
        DefinitionKind::Function,
        "size",
    );
    let warm_project = db.snapshot(sources.clone(), &cancel).unwrap();
    let warm = warm_project
        .module_by_identity((size).module())
        .expect("selected module")
        .body(&size, &cancel)
        .unwrap()
        .unwrap();
    assert!(warm.diagnostics().is_empty());

    let iter = sources.module(&identity("iter")).unwrap();
    let (edited, replacement) = edit_source(&sources, iter, |text| {
        text.replace("fn count(self)", "fn remaining(self)")
    });
    let body_project = db.snapshot(edited.clone(), &cancel).unwrap();
    let body = body_project
        .module_by_identity((size).module())
        .expect("selected module")
        .body(&size, &cancel)
        .unwrap()
        .unwrap();
    let missing_count = |kind: &DiagnosticKind| matches!(kind, DiagnosticKind::UnknownName { name } if name == "count");
    assert!(body.diagnostics().iter().any(|d| missing_count(&d.kind)));
    let current = db.snapshot(edited, &cancel).unwrap();
    assert_eq!(db.environment_fingerprint(&cancel).unwrap(), key);
    assert!(current.module(iter.id()).is_none());
    assert_eq!(
        current.module(replacement.id()).unwrap().source().text(),
        replacement.text()
    );
    let Err(ProgramCheckError::Diagnostics(errors)) = current.check_program(root, &cancel) else {
        panic!("expected the unchanged client to fail checking against the edited core");
    };
    assert!(
        errors
            .iter()
            .any(|d| d.file == root && missing_count(&d.diagnostic.kind)),
        "{errors:?}"
    );

    old.check_program(root, &cancel).unwrap();
    let mut replay = old.inputs().database().unwrap();
    replay
        .snapshot(old.physical_sources().clone(), &cancel)
        .unwrap()
        .check_program(root, &cancel)
        .unwrap();
    assert_eq!(
        old.inputs()
            .database()
            .unwrap()
            .environment_fingerprint(&cancel)
            .unwrap(),
        key
    );
}
