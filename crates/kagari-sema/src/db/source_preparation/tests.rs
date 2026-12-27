use super::*;
use crate::db::{
    ModuleView, ProjectView, SemanticDb, source_cache::MIN_DOCUMENT_CAPACITY,
    supplier::CheckedSupplier,
};
use kagari_base::{
    identity::{ModuleIdentity, PackageId},
    span::Span,
};
use kagari_source::{
    package::{PackageEnvironment, PackageScope},
    presentation::DiagnosticRecord,
    source::SourceExtent,
    source_database::{SourceDatabase, SourceLayer},
};

fn user_files(snapshot: &ProjectView, origin: FileId) -> impl Iterator<Item = ModuleView<'_>> {
    snapshot
        .modules()
        .filter(move |file| file.source().origin_id() == origin)
}

#[test]
fn inline_views_share_exact_parse_and_lowerings_and_outlive_eviction() {
    let text = "// 中文😀\r\nmod a { //! Child docs\r\npub fn value(x: i32) -> i32 { x } pub fn call() -> i32 { value(1) } mod b { fn inner() {} } }";
    let mut sources = SourceDatabase::default();
    let root = sources
        .set("inline.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let mut db = SemanticDb::default();
    let first_sources = sources.snapshot();
    let first = db
        .snapshot(first_sources.clone(), &Default::default())
        .unwrap();
    let repeated = db
        .snapshot(first_sources.clone(), &Default::default())
        .unwrap();
    let first_declarations = &first;
    let physical = first_declarations.module(root).unwrap();
    let child = user_files(&first, root)
        .find(|file| file.source().module_identity().last_segment() == Some("a"))
        .unwrap();
    let child_id = child.source().id();
    let nested = user_files(&first, root)
        .find(|file| file.source().module_identity().last_segment() == Some("b"))
        .unwrap();
    let nested_source = nested.source();
    let nested_body = " fn inner() {} ";
    let start = text.find(nested_body).unwrap();
    let range = Span::new(start, start + nested_body.len());
    assert_eq!(physical.source().extent(), SourceExtent::Whole);
    assert_eq!(physical.source().origin_id(), root);
    assert_eq!(
        nested_source.extent(),
        SourceExtent::Inline {
            origin: root,
            range
        }
    );
    assert_ne!(nested_source.id(), child_id);
    assert_eq!(nested_source.span(range), physical.source().span(range));

    let expected: Vec<_> = user_files(&first, root)
        .map(|module| module.source().id())
        .collect();
    assert_eq!(expected.len(), 3);
    let selected = first
        .modules_for_files([root, child_id, root, FileId::fresh()], &Default::default())
        .unwrap();
    assert_eq!(
        selected
            .iter()
            .map(|module| module.source().id())
            .collect::<Vec<_>>(),
        expected
    );
    assert_eq!(first.modules_for_file(child_id).count(), 0);
    let child_location = child.syntax().location();
    assert_ne!(physical.syntax().location(), child_location);
    for file in user_files(&first, root) {
        let parsed = &first_declarations
            .module(file.source().id())
            .unwrap()
            .entry
            .parsed;
        assert!(std::ptr::eq(
            parsed.physical(),
            physical.entry.parsed.physical()
        ));
        assert_eq!(
            file.source().text().as_ptr(),
            physical.source().text().as_ptr()
        );
        let cached = repeated.module(file.source().id()).unwrap();
        assert!(std::ptr::eq(
            parsed.physical(),
            cached.entry.parsed.physical()
        ));
        assert!(std::ptr::eq(file.lowered(), cached.lowered()));
    }
    let isolated = crate::analyze_source(child.source()).unwrap();
    assert_eq!(isolated.facts().lowered.module.headers.functions.len(), 2);
    assert!(isolated.into_codegen().is_ok());
    assert_eq!(
        kagari_hir::lower::lower_module(child.source())
            .module
            .headers
            .functions
            .len(),
        2
    );
    let invalid_id = FileId::fresh();
    let invalid =
        SourceFile::inline_module(child.source(), "invalid", invalid_id, Span::new(1, 2)).unwrap();
    assert!(matches!(
        db.snapshot(
            SourceSnapshot::single_file(Arc::new(invalid)),
            &Default::default()
        ),
        Err(AnalysisError::InvalidSourceRange(id)) if id == invalid_id
    ));
    let changed = format!("// inserted\r\n{}", text.replace("{ x }", "{ x + 2 }"));
    sources
        .set("inline.kgr", changed.clone(), SourceLayer::Overlay)
        .unwrap();
    let second = db
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    let next = second.module(child_id).unwrap();
    let old_lowered = &child.analyze(&Default::default()).unwrap().facts().lowered;
    let new_lowered = &next.analyze(&Default::default()).unwrap().facts().lowered;
    let old_parameter = old_lowered.module.headers.functions[0].params[0].id;
    let parameter = new_lowered.module.headers.functions[0].params[0].id;
    assert_eq!(parameter.index(), 0);
    assert_eq!(new_lowered.module.parameter(parameter).name, "x");
    let old_span = old_lowered
        .module
        .parameter_site(old_parameter)
        .name_or_full();
    let span = new_lowered.module.parameter_site(parameter).name_or_full();
    assert_eq!(old_span.start, text.find("x: i32").unwrap());
    assert_eq!(span.start, changed.find("x: i32").unwrap());
    assert_eq!(span.start - old_span.start, "// inserted\r\n".len());
    assert_eq!(&changed[span.start..span.end], "x");
    assert!(std::panic::catch_unwind(|| new_lowered.module.parameter(old_parameter)).is_err());

    assert_ne!(
        child
            .analyze(&Default::default())
            .unwrap()
            .facts()
            .lowered
            .module
            .nodes
            .arena(),
        next.analyze(&Default::default())
            .unwrap()
            .facts()
            .lowered
            .module
            .nodes
            .arena()
    );

    let declarations = &second;
    assert!(
        child_location
            .resolve(physical.entry.parsed.physical())
            .is_some()
    );
    let physical = declarations.module(root).unwrap().entry.parsed.physical();
    assert!(child_location.resolve(physical).is_none());
    for file in user_files(&second, root) {
        let parsed = &declarations
            .module(file.source().id())
            .unwrap()
            .entry
            .parsed;
        assert!(std::ptr::eq(parsed.physical(), physical));
    }
    assert!(declarations.module(nested_source.id()).is_some());

    for _ in 0..MIN_DOCUMENT_CAPACITY {
        let filler = Arc::new(SourceFile::new("filler.kgr", ""));
        db.snapshot(SourceSnapshot::single_file(filler), &Default::default())
            .unwrap();
    }
    let rebuilt = db.snapshot(first_sources, &Default::default()).unwrap();
    let rebuilt_child = rebuilt.module(child_id).unwrap();
    assert_ne!(rebuilt_child.syntax().location(), child_location);
    assert!(!std::ptr::eq(rebuilt_child.lowered(), child.lowered()));
    assert_eq!(child.syntax().location(), child_location);
    drop(db);

    assert_eq!(child.source().text(), text);
    assert_eq!(next.source().text(), changed);
    for snapshot in [&first, &repeated, &second] {
        snapshot
            .check_program(child_id, &Default::default())
            .expect("each retained inline closure remains valid");
    }
}

#[test]
fn inline_recovery_diagnostics_have_one_owner_and_block_child_codegen() {
    for text in [
        "mod a { pub fn f() -> i32 { 1 + } }",
        "mod a { pub fn f() {}",
        "mod a { mod b { pub fn f() {}",
    ] {
        let mut sources = SourceDatabase::default();
        let root = sources
            .set("broken.kgr", text.into(), SourceLayer::Base)
            .unwrap();
        let mut db = SemanticDb::default();
        let snapshot = db
            .snapshot(sources.snapshot(), &Default::default())
            .unwrap();
        let declarations = &snapshot;
        let mut expected = declarations
            .module(root)
            .unwrap()
            .entry
            .parsed
            .physical()
            .diagnostics()
            .to_vec();
        assert!(!expected.is_empty());
        let diagnostics = snapshot.diagnostics(root, &Default::default()).unwrap();
        for (index, diagnostic) in expected.iter().enumerate() {
            if expected[..index].contains(diagnostic) {
                continue;
            }
            assert_eq!(
                diagnostics
                    .iter()
                    .filter(|item| *item == diagnostic)
                    .count(),
                expected.iter().filter(|item| *item == diagnostic).count()
            );
        }
        assert!(
            user_files(&snapshot, root).any(|file| file
                .analyze(&Default::default())
                .unwrap()
                .facts()
                .lowered
                .module
                .headers
                .functions
                .iter()
                .any(|f| f.name == "f")),
            "{text}"
        );
        for file in user_files(&snapshot, root) {
            for diagnostic in declarations
                .module(file.source().id())
                .unwrap()
                .entry
                .parsed
                .diagnostics()
            {
                if matches!(diagnostic.kind, DiagnosticKind::ExpectedBlockEnd) {
                    assert_eq!(file.source().id(), root);
                } else {
                    let range = file.source().inline_range().expect("child recovery owner");
                    let span = diagnostic.span.expect("physical recovery coordinates");
                    assert!(range.start <= span.start && span.end <= range.end);
                    let location = file.source().span(span).unwrap();
                    assert_eq!(location.file, root);
                    assert_eq!(location.revision, file.source().revision());
                }
                let index = expected
                    .iter()
                    .position(|original| original == diagnostic)
                    .expect("unique physical diagnostic occurrence");
                expected.remove(index);
            }
            assert!(
                file.analyze(&Default::default())
                    .unwrap()
                    .clone()
                    .into_codegen()
                    .is_err(),
                "{text}"
            );
            assert!(
                snapshot
                    .check_program(file.source().id(), &Default::default())
                    .is_err(),
                "{text}"
            );
        }
        assert!(expected.is_empty(), "{text}");
    }
}

#[test]
fn inline_recovery_does_not_restart_a_physical_parser_budget() {
    let mut sources = SourceDatabase::default();
    let root = sources
        .set(
            "budget.kgr",
            "mod a { @ fn hidden() {} }".into(),
            SourceLayer::Base,
        )
        .unwrap();
    let mut db = SemanticDb::default();
    let unrestricted = db
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    let has_hidden = |snapshot: &ProjectView| {
        snapshot.modules().any(|file| {
            file.lowered()
                .module
                .headers
                .functions
                .iter()
                .any(|function| function.name == "hidden")
        })
    };
    assert!(has_hidden(&unrestricted));
    db.set_parse_limits(ParseLimits {
        max_diagnostics: 0,
        ..Default::default()
    });
    let snapshot = db
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    let declarations = &snapshot;
    assert!(!has_hidden(declarations));
    assert!(
        declarations
            .module(root)
            .unwrap()
            .entry
            .parsed
            .physical_diagnostics()
            .iter()
            .any(|diagnostic| {
                matches!(
                    diagnostic.kind,
                    DiagnosticKind::CompileLimitExceeded {
                        resource: "parser diagnostics",
                        limit: 0
                    }
                )
            })
    );
    assert!(snapshot.check_program(root, &Default::default()).is_err());
    for file in user_files(&snapshot, root) {
        assert!(
            !file
                .analyze(&Default::default())
                .unwrap()
                .facts()
                .lowered
                .module
                .headers
                .functions
                .iter()
                .any(|f| f.name == "hidden")
        );
        assert!(
            file.analyze(&Default::default())
                .unwrap()
                .clone()
                .into_codegen()
                .is_err()
        );
    }
    db.set_parse_limits(Default::default());
    let restored = db
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    assert!(has_hidden(&restored));
    assert!(has_hidden(&unrestricted));
    assert!(!has_hidden(declarations));
}

#[test]
fn cancelled_source_preparation_returns_no_result_even_with_warm_cache() {
    let source = Arc::new(SourceFile::new("cancel.kgr", "mod child {}"));
    let id = source.id();
    let sources = SourceSnapshot::single_file(source);
    let mut db = SemanticDb::default();
    let cancel = CancellationToken::default();
    cancel.cancel();
    assert!(matches!(
        db.snapshot(sources.clone(), &cancel),
        Err(AnalysisError::Cancelled)
    ));
    let completed = db.snapshot(sources.clone(), &Default::default()).unwrap();
    assert_eq!(user_files(&completed, id).count(), 2);
    assert!(matches!(
        db.snapshot(sources.clone(), &cancel),
        Err(AnalysisError::Cancelled)
    ));
    assert!(matches!(
        db.recover_diagnostics(sources, &cancel),
        Err(AnalysisError::Cancelled)
    ));
}

#[test]
fn syntax_diagnostics_use_the_supplied_copy_mapping_even_for_the_same_revision() {
    let original = Arc::new(SourceFile::new("generated.kgr", "@"));
    let mut db = SemanticDb::default();
    let first = db
        .snapshot(
            SourceSnapshot::single_file(original.clone()),
            &Default::default(),
        )
        .unwrap();
    let mut mapped = original.as_ref().clone();
    let authored = Arc::new(SourceFile::new("authored.kgr", "@"));
    let range = Span::new(0, 1);
    mapped.add_copy(range, authored.clone(), range).unwrap();
    assert_eq!(mapped.id(), original.id());
    assert_eq!(mapped.revision(), original.revision());
    let second = db
        .snapshot(
            SourceSnapshot::single_file(Arc::new(mapped)),
            &Default::default(),
        )
        .unwrap();
    for (view, origin) in [(&first, &original), (&second, &authored)] {
        let module = view.module(original.id()).unwrap();
        let parsed = module.entry.parsed.physical();
        let diagnostic = parsed.diagnostics()[0].clone();
        let expected = origin.span(range).unwrap();
        assert_eq!(
            DiagnosticRecord::from_diagnostic(&diagnostic, parsed.source()).span,
            Some(expected)
        );
        let diagnostic = view
            .diagnostics(original.id(), &Default::default())
            .unwrap()
            .remove(0);
        let record = DiagnosticRecord::from_diagnostic(&diagnostic, module.source());
        assert_eq!(record.span, Some(expected));
        assert_eq!(view.source(expected.file).unwrap().name(), origin.name());
    }
}

#[test]
fn reprojecting_one_revision_rebinds_parse_lowering_and_imports() {
    let cancel = CancellationToken::default();
    let owner = |package| ModuleIdentity::new(PackageId::new(package), ["m"]).unwrap();
    let a = owner("pkg_a");
    let b = owner("pkg_b");
    let source = Arc::new(
        SourceFile::new_in_module(
            "module.kgr",
            "mod child { pub fn value() {} } use self::child::value;",
            a.clone(),
        )
        .unwrap(),
    );
    let original = SourceSnapshot::single_file(source.clone());
    let rebound = original
        .project_modules(|_| Some(b.clone()), Default::default(), &cancel)
        .unwrap();
    let mut db = SemanticDb::default();
    let first = db.snapshot(original, &cancel).unwrap();
    let second = db.snapshot(rebound, &cancel).unwrap();
    let mut child_ids = Vec::new();
    for (project, owner) in [(&first, &a), (&second, &b)] {
        let root = project.module(source.id()).unwrap();
        let parsed = root.entry.parsed.physical().source();
        assert_eq!(parsed.id(), source.id());
        assert_eq!(parsed.revision(), source.revision());
        assert_eq!(parsed.module_identity(), owner);
        assert_eq!(root.lowered().source.module_identity(), owner);
        let child = owner.child("child").unwrap();
        let graph = project.module_graph();
        let node = graph.node(owner).unwrap();
        assert_eq!(node.dependencies(), &[owner.clone(), child.clone()]);
        assert!(root.declaration_diagnostics().is_empty());
        let child = project.module_by_identity(&child).unwrap();
        child_ids.push(child.source().id());
    }
    assert_eq!(child_ids[0], child_ids[1]);
    assert!(second.module_by_identity(&a).is_none());
}

#[test]
fn changing_only_a_supplied_inline_extent_selects_new_syntax_and_lowering() {
    let text = "mod a { fn first() {} } mod b { fn second() {} }";
    let physical = SourceFile::new("extent.kgr", text);
    let id = FileId::fresh();
    let mut db = SemanticDb::default();
    let mut retained = Vec::new();
    for (body, function) in [(" fn first() {} ", "first"), (" fn second() {} ", "second")] {
        let start = text.find(body).unwrap();
        let range = Span::new(start, start + body.len());
        let source = SourceFile::inline_module(&physical, "selected", id, range).unwrap();
        let owner = source.module_identity().clone();
        let snapshot = db
            .snapshot(
                SourceSnapshot::single_file(Arc::new(source)),
                &Default::default(),
            )
            .unwrap();
        let module = snapshot.module(id).unwrap();
        let parsed = module.entry.parsed.physical().source();
        assert_eq!(parsed.id(), id);
        assert_eq!(parsed.origin_id(), physical.id());
        assert_eq!(parsed.revision(), physical.revision());
        assert_eq!(parsed.module_identity(), &owner);
        assert_eq!(parsed.inline_range(), Some(range));
        assert_eq!(module.lowered().source.inline_range(), Some(range));
        assert_eq!(module.syntax().content_range(), Some(range));
        let [lowered] = module.items().functions.as_slice() else {
            panic!("expected exactly one function in the selected body");
        };
        assert_eq!(lowered.name, function);
        // A supplied inline extent has no standalone physical document to ship.
        let cancel = CancellationToken::default();
        let program = snapshot.check_program(id, &cancel).unwrap();
        assert!(
            CheckedSupplier::capture(
                &program,
                [owner.package()],
                &snapshot.source_reuse(),
                &cancel,
            )
            .unwrap()
            .is_empty()
        );
        retained.push(snapshot);
    }
    assert_eq!(
        retained[0].module(id).unwrap().items().functions[0].name,
        "first"
    );
}

#[test]
fn separately_supplied_extent_keeps_its_own_revision_and_root_error() {
    let cancel = CancellationToken::default();
    let mut sources = SourceDatabase::default();
    let mut db = SemanticDb::default();
    let body = " fn bad() -> i32 { true } ";
    let root = sources
        .set(
            "extent.kgr",
            format!("mod a {{{body}}} fn edit() -> i32 {{ 1 }}"),
            SourceLayer::Base,
        )
        .unwrap();
    let first = sources.snapshot();
    let parent = first.file(root).unwrap();
    let start = parent.text().find(body).unwrap();
    let id = FileId::fresh();
    let supplied = Arc::new(
        SourceFile::inline_module(parent, "selected", id, Span::new(start, start + body.len()))
            .unwrap(),
    );
    let joined = first
        .clone()
        .include_files([supplied.clone()], &cancel)
        .unwrap();
    let view = db.snapshot(joined, &cancel).unwrap();
    let child = view
        .modules()
        .find(|module| {
            let file = module.source().id();
            file != root && file != id
        })
        .unwrap();
    let separately_supplied = first
        .clone()
        .include_files([Arc::new(child.source().clone())], &cancel)
        .unwrap();
    let duplicate = view
        .source_reuse()
        .snapshot(&mut db, separately_supplied, &cancel)
        .unwrap();
    assert_eq!(duplicate.modules().count(), 3);
    // An unqueried view can contain two logical owners for one name.
    // An unrelated body edit must preserve that error and both source handles.
    sources
        .set(
            "extent.kgr",
            parent.text().replace("{ 1 }", "{ 2 }"),
            SourceLayer::Overlay,
        )
        .unwrap();
    let changed = sources.snapshot();
    let inputs = duplicate
        .physical_sources()
        .with_projected_edits(changed.revision(), [changed.file(root).unwrap()])
        .unwrap();
    let next = db
        .snapshot_edit(&duplicate, inputs.clone(), root, &cancel)
        .unwrap();
    let fresh = SemanticDb::default().snapshot(inputs, &cancel).unwrap();
    assert_eq!(next.modules().count(), fresh.modules().count());
    for candidate in [&next, &fresh] {
        assert!(
            !candidate
                .module(root)
                .unwrap()
                .declarations_eligible(&cancel)
                .unwrap()
        );
    }
    assert!(
        duplicate.check_root(root, &cancel).is_err()
            || duplicate.check_root(root, &cancel).unwrap().errors > 0
    );

    let without = view
        .source_reuse()
        .snapshot(&mut db, first, &cancel)
        .unwrap();
    assert!(without.module(id).is_none());

    let mut previous = None;
    for value in [1, 3] {
        sources
            .set(
                "extent.kgr",
                format!("fn f() -> i32 {{ {value} }} mod a {{ fn bad() -> i32 {{ 2 }} }}"),
                SourceLayer::Overlay,
            )
            .unwrap();
        let inputs = sources
            .snapshot()
            .include_files([supplied.clone()], &cancel)
            .unwrap();
        let fresh = SemanticDb::default()
            .snapshot(inputs.clone(), &cancel)
            .unwrap();
        let view = match previous.as_ref() {
            Some(old) => db.snapshot_edit(old, inputs, root, &cancel).unwrap(),
            None => db.snapshot(inputs, &cancel).unwrap(),
        };
        assert_eq!(fresh.check_root(root, &cancel).unwrap().errors, 1);
        assert_eq!(view.check_root(root, &cancel).unwrap().errors, 1);
        previous = Some(view);
    }
}

#[test]
fn test_selection_reuses_syntax_but_rebuilds_logical_owners() {
    let cancel = CancellationToken::default();
    let owner = PackageId::new("rules");
    let root = Arc::new(
        SourceFile::new_in_module(
            "rules.kgr",
            include_str!("../../../tests/fixtures/selection/root.kgr"),
            ModuleIdentity::root(owner.clone()),
        )
        .unwrap(),
    );
    let inputs = |test| {
        SourceSnapshot::single_file(root.clone()).with_packages(
            PackageEnvironment::new(
                [(
                    owner.clone(),
                    PackageScope {
                        test,
                        ..Default::default()
                    },
                )]
                .into(),
            )
            .unwrap(),
        )
    };
    let mut db = SemanticDb::default();
    let normal = db.snapshot(inputs(false), &cancel).unwrap();
    let selected = normal
        .source_reuse()
        .snapshot(&mut db, inputs(true), &cancel)
        .unwrap();
    let again = selected
        .source_reuse()
        .snapshot(&mut db, inputs(false), &cancel)
        .unwrap();
    for view in [&normal, &again] {
        assert_eq!(user_files(view, root.id()).count(), 1);
        let module = view.module(root.id()).unwrap();
        assert_eq!(module.items().functions.len(), 1);
        assert_eq!(module.items().functions[0].name, "rule");
        assert!(module.items().type_aliases.is_empty());
        assert_eq!(view.check_root(root.id(), &cancel).unwrap().errors, 0);
    }
    let module = selected.module(root.id()).unwrap();
    assert!(std::ptr::eq(
        module.entry.parsed.physical(),
        normal.module(root.id()).unwrap().entry.parsed.physical()
    ));
    assert_eq!(user_files(&selected, root.id()).count(), 2);
    assert_eq!(module.items().functions.len(), 2);
    assert_eq!(module.items().type_aliases[0].name, "Count");
    assert_eq!(selected.check_root(root.id(), &cancel).unwrap().errors, 0);
}

#[test]
fn changing_only_package_environment_reuses_source_products_not_imports() {
    let cancel = CancellationToken::default();
    let app = PackageId::new("app");
    let lib = PackageId::new("lib");
    let main = ModuleIdentity::new(app.clone(), ["main"]).unwrap();
    let api = ModuleIdentity::new(lib.clone(), ["api"]).unwrap();
    let caller = Arc::new(
        SourceFile::new_in_module("main.kgr", "use dep::api::value;", main.clone()).unwrap(),
    );
    let provider =
        Arc::new(SourceFile::new_in_module("api.kgr", "pub fn value() {}", api.clone()).unwrap());
    let packages = |alias| {
        PackageEnvironment::new(
            [
                (
                    app.clone(),
                    PackageScope {
                        dependency_aliases: if alias {
                            [("dep".to_owned(), lib.clone())].into()
                        } else {
                            Default::default()
                        },
                        ..Default::default()
                    },
                ),
                (lib.clone(), PackageScope::default()),
            ]
            .into(),
        )
        .unwrap()
    };
    let sources = SourceSnapshot::single_file(caller.clone())
        .include_files([provider], &cancel)
        .unwrap();
    let mut db = SemanticDb::default();
    let first = db
        .snapshot(sources.clone().with_packages(packages(true)), &cancel)
        .unwrap();
    let second = db
        .snapshot(sources.with_packages(packages(false)), &cancel)
        .unwrap();
    let old = first.module(caller.id()).unwrap();
    let new = second.module(caller.id()).unwrap();
    assert!(std::ptr::eq(
        old.entry.parsed.physical(),
        new.entry.parsed.physical()
    ));
    assert!(std::ptr::eq(old.lowered(), new.lowered()));
    let before = first.module_graph().node(&main).unwrap();
    let after = second.module_graph().node(&main).unwrap();
    assert_eq!(before.dependencies(), &[api]);
    assert!(after.dependencies().is_empty());
    assert!(old.declaration_diagnostics().is_empty());
    assert!(!new.declaration_diagnostics().is_empty());
    let previous_unit = before.imports.scope.source_unit().unwrap();
    let current_unit = after.imports.scope.source_unit().unwrap();
    assert_ne!(previous_unit, current_unit);
    assert!(second.module_graph().imports_for(previous_unit).is_none());
    assert!(current_unit.matches(new.lowered(), &second.module_graph().catalog));
}

#[test]
fn warming_recovery_does_not_make_an_unrepresentable_child_admissible() {
    let owner =
        ModuleIdentity::new(PackageId::new("pkg"), ["a".repeat(MAX_IDENTITY_PATH_BYTES)]).unwrap();
    let source = Arc::new(SourceFile::new_in_module("wide.kgr", "mod child { @ }", owner).unwrap());
    let sources = SourceSnapshot::single_file(source.clone());
    let mut db = SemanticDb::default();
    let cancel = CancellationToken::default();
    let first = db
        .recover_diagnostics(sources.clone(), &cancel)
        .unwrap()
        .into_diagnostics();
    let diagnostics = &first[&source.id()];
    assert!(diagnostics.iter().any(|diagnostic| {
        matches!(
            diagnostic.kind,
            DiagnosticKind::CompileLimitExceeded {
                resource: "module identity path bytes",
                limit: MAX_IDENTITY_PATH_BYTES,
            }
        ) && diagnostic.span == Some(Span::new(4, 9))
    }));
    assert!(
        diagnostics
            .iter()
            .any(|diagnostic| diagnostic.span == Some(Span::new(12, 13)))
    );
    assert!(matches!(
        db.snapshot(sources.clone(), &cancel),
        Err(AnalysisError::ModuleIdentity(
            ModuleIdentityError::PathByteLimit
        ))
    ));
    let repeated = db
        .recover_diagnostics(sources, &cancel)
        .unwrap()
        .into_diagnostics();
    assert_eq!(repeated, first);
}
