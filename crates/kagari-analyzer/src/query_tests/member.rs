use crate::AnalyzerQueries;
use crate::file::FileQueries;
use kagari_base::{identity::DefinitionKind, span::Span};
use kagari_sema::db::ProjectView;
use kagari_sema::db::SemanticDb;
use kagari_sema::declarations::DeclarationId;
use kagari_source::{
    diagnostic::DiagnosticKind,
    line_index::PositionEncoding,
    source_database::{SourceDatabase, SourceLayer},
};
use kagari_types::ty::{Ty, TyKind};

fn analyze(db: &mut SemanticDb, sources: &SourceDatabase) -> ProjectView {
    db.snapshot(sources.snapshot(), &Default::default())
        .unwrap()
}

#[test]
fn member_queries_use_cst_name_ranges_with_trailing_trivia() {
    let text = "struct P { var x: i32 } fn read(p: P) -> i32 { p.x // 中文 😀\n } fn write(p: P) { p.x // comment\n = 7; }";
    let mut sources = SourceDatabase::default();
    let id = sources
        .set("member-trivia.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let mut db = SemanticDb::default();
    let snapshot = analyze(&mut db, &sources);
    let file = snapshot.module(id).unwrap();
    assert!(
        file.analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .is_empty(),
        "{:?}",
        file.analyze(&Default::default()).unwrap().diagnostics()
    );
    let field = file
        .analyze(&Default::default())
        .unwrap()
        .facts()
        .declarations
        .field(
            file.analyze(&Default::default())
                .unwrap()
                .facts()
                .lowered
                .module
                .headers
                .structs[0]
                .fields[0]
                .id,
        );
    for (start, _) in text.match_indices("p.x") {
        assert_eq!(
            FileQueries::new(file, &Default::default())
                .unwrap()
                .definition_at(start + 2),
            field
        );
        assert_ne!(
            FileQueries::new(file, &Default::default())
                .unwrap()
                .definition_at(start),
            field
        );
        assert_ne!(
            FileQueries::new(file, &Default::default())
                .unwrap()
                .definition_at(start + 1),
            field
        );
    }
}

#[test]
fn missing_member_names_do_not_claim_their_recovery_spans() {
    let text = "struct Packet { val : i32, val count: i32 } enum Event { (i32), Ready }";
    let mut sources = SourceDatabase::default();
    let id = sources
        .set("missing-member-names.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let snapshot = analyze(&mut SemanticDb::default(), &sources);
    let header = snapshot.module(id).unwrap();
    let facts = snapshot
        .module(id)
        .unwrap()
        .analyze(&Default::default())
        .unwrap()
        .facts();
    assert_eq!(facts.lowered.module.headers.structs[0].fields.len(), 2);
    assert_eq!(facts.lowered.module.headers.enums[0].variants.len(), 2);
    assert!(
        facts.lowered.module.headers.structs[0].fields[0]
            .name
            .is_empty()
    );
    assert!(
        facts.lowered.module.headers.enums[0].variants[0]
            .name
            .is_empty()
    );
    assert!(
        snapshot
            .queries()
            .declared_member_at(header, text.find(": i32").unwrap())
            .is_none()
    );
    assert!(
        snapshot
            .queries()
            .declared_member_at(header, text.find("(i32)").unwrap())
            .is_none()
    );
    let file = snapshot.module(id).unwrap();
    assert!(
        FileQueries::new(file, &Default::default())
            .unwrap()
            .definition_at(text.find(": i32").unwrap())
            .is_none()
    );
    assert!(
        FileQueries::new(file, &Default::default())
            .unwrap()
            .definition_at(text.find("(i32)").unwrap())
            .is_none()
    );
    assert_eq!(
        snapshot
            .queries()
            .declared_member_at(header, text.find("count").unwrap())
            .unwrap()
            .name,
        "count"
    );
    assert_eq!(
        snapshot
            .queries()
            .declared_member_at(header, text.find("Ready").unwrap())
            .unwrap()
            .name,
        "Ready"
    );
}

#[test]
fn struct_initializer_labels_follow_checked_field_targets_after_errors() {
    let text = "// 中文 😀\r\nstruct Packet { val count: i32, val label: String } fn good() -> Packet { Packet { count: 1, label: \"ok\" } } fn bad() { Packet { count: true, missing: 3 }; }";
    let mut sources = SourceDatabase::default();
    let id = sources
        .set("initializer-labels.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let snapshot = analyze(&mut SemanticDb::default(), &sources);
    let file = snapshot.module(id).unwrap();
    let fields = &file
        .analyze(&Default::default())
        .unwrap()
        .facts()
        .lowered
        .module
        .headers
        .structs[0]
        .fields;

    for (start, _) in text.match_indices("count:") {
        if start < text.find("fn good").unwrap() {
            continue;
        }
        assert_eq!(
            FileQueries::new(file, &Default::default())
                .unwrap()
                .definition_at(start),
            file.analyze(&Default::default())
                .unwrap()
                .facts()
                .declarations
                .field(fields[0].id)
        );
        assert!(
            FileQueries::new(file, &Default::default())
                .unwrap()
                .definition_at(start + "count".len())
                .is_none()
        );
    }
    let label_start = text.find("label: \"ok\"").unwrap();
    assert_eq!(
        FileQueries::new(file, &Default::default())
            .unwrap()
            .definition_at(label_start),
        file.analyze(&Default::default())
            .unwrap()
            .facts()
            .declarations
            .field(fields[1].id)
    );
    let constructor = text.find("Packet { count: 1").unwrap();
    assert_eq!(
        FileQueries::new(file, &Default::default())
            .unwrap()
            .definition_at(constructor)
            .unwrap()
            .name,
        "Packet"
    );
    assert!(
        FileQueries::new(file, &Default::default())
            .unwrap()
            .definition_at(constructor + "Packet".len())
            .is_none()
    );
    let missing_start = text.find("missing: 3").unwrap();
    assert!(
        FileQueries::new(file, &Default::default())
            .unwrap()
            .definition_at(missing_start)
            .is_none()
    );
    assert!(
        file.analyze(&Default::default())
            .unwrap()
            .clone()
            .into_codegen()
            .is_err()
    );
}

#[test]
fn struct_update_navigation_keeps_explicit_labels_and_base_references_separate() {
    let text = "// 中文 😀\r\nstruct Item { val first: i32, val second: i32 } fn good(base: Item) -> Item { Item { first: 1, ..base } } fn bad(base: Item) { Item { first: false, absent: 0, ..base }; }";
    let mut sources = SourceDatabase::default();
    let file = sources
        .set("update-navigation.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let snapshot = analyze(&mut SemanticDb::default(), &sources);
    let analysis = snapshot.module(file).unwrap();
    for label in ["first: 1", "first: false"] {
        assert_eq!(
            FileQueries::new(analysis, &Default::default())
                .unwrap()
                .definition_at(text.find(label).unwrap())
                .unwrap()
                .name,
            "first"
        );
    }
    assert!(
        FileQueries::new(analysis, &Default::default())
            .unwrap()
            .definition_at(text.find("absent: 0").unwrap())
            .is_none()
    );
    for (marker, _) in text.match_indices("..base") {
        assert!(
            FileQueries::new(analysis, &Default::default())
                .unwrap()
                .definition_at(marker)
                .is_none()
        );
        let base = FileQueries::new(analysis, &Default::default())
            .unwrap()
            .definition_at(marker + 2)
            .unwrap();
        assert_eq!(base.name, "base");
        assert!(base.source_location().unwrap().range.start < marker);
    }
    let facts = analysis.analyze(&Default::default()).unwrap().facts();
    let sites =
        crate::sites::SourceSites::build(&facts.lowered, &analysis.syntax(), &Default::default())
            .unwrap();
    for (id, _) in facts.lowered.module.nodes.expressions() {
        if let Some(init) = facts.typed.type_table().struct_init(id) {
            assert_eq!(
                sites.struct_field_spans(id).unwrap().len(),
                init.fields.len()
            );
            assert_eq!(init.base_fields.len(), 1);
        }
    }
}

#[test]
fn members_keep_module_ownership_and_exact_declaration_locations() {
    let text = "// 中文 😀\r\nenum State { Ready, Running }\r\nstruct Point { var x: i32 }";
    let mut sources = SourceDatabase::default();
    let left = sources
        .set("left.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let right = sources
        .set("right.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let mut db = SemanticDb::default();
    let headers = db
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    let snapshot = analyze(&mut db, &sources);
    let a = snapshot.module(left).unwrap();
    let b = snapshot
        .module(right)
        .unwrap()
        .analyze(&Default::default())
        .unwrap()
        .facts();
    assert!(
        a.analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .is_empty(),
        "{:?}",
        a.analyze(&Default::default()).unwrap().diagnostics()
    );
    let facts = a.analyze(&Default::default()).unwrap().facts();
    let variant = facts.lowered.module.headers.enums[0].variants[0].id;
    let other_variant = b.lowered.module.headers.enums[0].variants[0].id;
    assert_eq!(variant.slot(), other_variant.slot());
    assert_eq!(variant.owner(), other_variant.owner());
    assert_ne!(variant.arena(), other_variant.arena());
    let declaration = facts.declarations.variant(variant).unwrap();
    assert_ne!(
        declaration.id,
        b.declarations.variant(other_variant).unwrap().id
    );
    assert!(b.declarations.variant(variant).is_none());
    assert!(std::panic::catch_unwind(|| b.lowered.module.variant(variant)).is_err());
    assert!(
        std::panic::catch_unwind(|| b.lowered.module.variant_site(variant).name_or_full()).is_err()
    );
    assert_eq!(facts.lowered.module.variant(variant).name, "Ready");
    let offset = text.find("Ready").unwrap();
    assert_eq!(declaration.source_location().unwrap().file, left);
    assert_eq!(
        declaration.source_location().unwrap().revision,
        a.source().revision()
    );
    assert_eq!(
        declaration.source_location().unwrap().range,
        Span::new(offset, offset + 5)
    );
    assert_eq!(
        FileQueries::new(a, &Default::default())
            .unwrap()
            .definition_at(offset),
        a.analyze(&Default::default())
            .unwrap()
            .facts()
            .declarations
            .variant(variant)
    );
    assert_eq!(
        headers
            .queries()
            .declared_member_at(headers.module(left).unwrap(), offset),
        a.analyze(&Default::default())
            .unwrap()
            .facts()
            .declarations
            .variant(variant)
    );
    let position = a
        .source()
        .position(offset, PositionEncoding::Utf16)
        .unwrap();
    assert_eq!((position.line, position.character), (1, 13));
    let DeclarationId::Definition(id) = &declaration.id else {
        panic!("nominal variant")
    };
    let segments = id.segments();
    assert_eq!(segments.len(), 2);
    assert_eq!(segments[0].kind, DefinitionKind::Enum);
    assert_eq!(segments[0].name, "State");
    assert_eq!(segments[1].kind, DefinitionKind::Variant);
    assert_eq!(segments[1].name, "Ready");

    let field = facts.lowered.module.headers.structs[0].fields[0].id;
    assert!(b.declarations.field(field).is_none());
    assert!(
        b.typed
            .type_table()
            .signature_facts()
            .field_type(field)
            .is_none()
    );
    assert!(std::panic::catch_unwind(|| b.lowered.module.field(field)).is_err());
    assert!(
        std::panic::catch_unwind(|| b.lowered.module.field_site(field).name_or_full()).is_err()
    );
    assert_eq!(
        FileQueries::new(a, &Default::default())
            .unwrap()
            .definition_at(text.find("x:").unwrap()),
        a.analyze(&Default::default())
            .unwrap()
            .facts()
            .declarations
            .field(field)
    );
}

#[test]
fn variant_reordering_preserves_nominal_identity_and_retires_raw_ids() {
    let text = "enum State { Ready, Running }";
    let mut sources = SourceDatabase::default();
    let file = sources
        .set("state.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let mut db = SemanticDb::default();
    let old = analyze(&mut db, &sources);
    let old_file = old.module(file).unwrap();
    let old_facts = old_file.analyze(&Default::default()).unwrap().facts();
    let old_id = old_facts.lowered.module.headers.enums[0].variants[0].id;
    let old_declaration = old_facts.declarations.variant(old_id).unwrap();
    let edited = "enum State { Running, Ready }";
    sources
        .set("state.kgr", edited.into(), SourceLayer::Overlay)
        .unwrap();
    let new = analyze(&mut db, &sources);
    let new_file = new.module(file).unwrap();
    let new_facts = new_file.analyze(&Default::default()).unwrap().facts();
    let new_id = new_facts.lowered.module.headers.enums[0].variants[1].id;
    let new_declaration = new_facts.declarations.variant(new_id).unwrap();
    assert_ne!(old_id.slot(), new_id.slot());
    assert_ne!(old_id.arena(), new_id.arena());
    assert_eq!(old_declaration.id, new_declaration.id);
    assert_ne!(
        old_declaration.source_location().unwrap().revision,
        new_declaration.source_location().unwrap().revision
    );
    assert!(new_facts.declarations.variant(old_id).is_none());
    assert!(old_facts.declarations.variant(new_id).is_none());
    assert_eq!(
        FileQueries::new(old_file, &Default::default())
            .unwrap()
            .definition_at(text.find("Ready").unwrap()),
        old_file
            .analyze(&Default::default())
            .unwrap()
            .facts()
            .declarations
            .variant(old_id)
    );
    assert_eq!(
        FileQueries::new(new_file, &Default::default())
            .unwrap()
            .definition_at(edited.find("Ready").unwrap()),
        new_file
            .analyze(&Default::default())
            .unwrap()
            .facts()
            .declarations
            .variant(new_id)
    );
}

#[test]
fn duplicate_variants_remain_queryable_but_cannot_reach_codegen() {
    let text = "enum State { Ready, Ready } fn good(value: i32) -> i32 { value }";
    let mut sources = SourceDatabase::default();
    let file = sources
        .set("duplicate.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let mut db = SemanticDb::default();
    let headers = db
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    let header = headers.module(file).unwrap();
    let diagnostic = header
        .signature_diagnostics(&Default::default())
        .unwrap()
        .iter()
        .find(|d| d.kind.code() == "E0110")
        .unwrap();
    let offset = text.rfind("Ready").unwrap();
    assert_eq!(diagnostic.span, Some(Span::new(offset, offset + 5)));
    let first = headers
        .queries()
        .declared_member_at(header, text.find("Ready").unwrap())
        .unwrap();
    let second = headers
        .queries()
        .declared_member_at(header, offset)
        .unwrap();
    assert_ne!(first.id, second.id);
    for (declaration, occurrence) in [(first, 0), (second, 1)] {
        let DeclarationId::Definition(id) = &declaration.id else {
            panic!("nominal variant")
        };
        assert_eq!(id.occurrence(), Some(occurrence));
    }
    let snapshot = analyze(&mut db, &sources);
    let analysis = snapshot.module(file).unwrap();
    assert!(
        FileQueries::new(analysis, &Default::default())
            .unwrap()
            .definition_at(text.rfind("value }").unwrap())
            .is_some()
    );
    assert_eq!(
        FileQueries::new(analysis, &Default::default())
            .unwrap()
            .definition_at(offset),
        Some(second)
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

#[test]
fn typed_field_navigation_retains_owners_through_errors_and_source_edits() {
    let text = "struct Left { val value: i32 } struct Right { var value: bool } fn read(a: Left, b: Right) { a.value; b.value = true; } fn bad(a: Left) { a.value = false; }";
    let mut sources = SourceDatabase::default();
    let id = sources
        .set("typed-members.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let mut db = SemanticDb::default();

    let first = db
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    let file = first.module(id).unwrap();
    let uses: Vec<_> = text
        .match_indices(".value")
        .map(|(offset, _)| offset + 1)
        .collect();
    let left = FileQueries::new(file, &Default::default())
        .unwrap()
        .definition_at(uses[0])
        .expect("read field");
    let right = FileQueries::new(file, &Default::default())
        .unwrap()
        .definition_at(uses[1])
        .expect("write field");
    assert_ne!(left.id, right.id);
    assert_eq!(
        left.source_location().unwrap().range.start,
        text.find("value").unwrap()
    );
    assert_eq!(
        right.source_location().unwrap().range.start,
        text.find("var value").unwrap() + 4
    );
    assert_eq!(
        FileQueries::new(file, &Default::default())
            .unwrap()
            .definition_at(uses[2]),
        Some(left),
        "a readonly write retains the field target"
    );
    assert_eq!(
        FileQueries::new(file, &Default::default())
            .unwrap()
            .type_at(uses[0]),
        Some(Ty::builtin(kagari_types::scalar::BuiltinType::I32))
    );
    let diagnostics = file.analyze(&Default::default()).unwrap().diagnostics();
    assert_eq!(diagnostics.len(), 1, "{diagnostics:?}");
    assert!(
        matches!(&diagnostics[0].kind, DiagnosticKind::InvalidAssignmentTarget { reason } if reason == "`val` field `value` cannot be assigned")
    );
    let edit = format!("// shifted 😀\r\n{text}");
    sources
        .set("typed-members.kgr", edit.clone(), SourceLayer::Overlay)
        .unwrap();
    let second = db
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    let updated = second.module(id).unwrap();
    for (offset, old) in uses.iter().zip([left, right, left]) {
        let current = FileQueries::new(updated, &Default::default())
            .unwrap()
            .definition_at(offset + edit.len() - text.len())
            .unwrap();
        assert_eq!(current.id, old.id);
        assert_ne!(
            current.source_location().unwrap().revision,
            old.source_location().unwrap().revision
        );
        assert_eq!(
            current.source_location().unwrap().range.start,
            old.source_location().unwrap().range.start + edit.len() - text.len()
        );
    }
    assert_eq!(
        FileQueries::new(file, &Default::default())
            .unwrap()
            .definition_at(uses[0]),
        Some(left),
        "old snapshot remains valid"
    );
    let body_edit = edit.replace("false", "true");
    sources
        .set("typed-members.kgr", body_edit, SourceLayer::Overlay)
        .unwrap();
    let third = db
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    let updated = third.module(id).unwrap();
    for (offset, old) in uses[..2].iter().zip([left, right]) {
        let current = FileQueries::new(updated, &Default::default())
            .unwrap()
            .definition_at(offset + edit.len() - text.len())
            .unwrap();
        assert_eq!(current.id, old.id);
        assert_eq!(
            current.source_location().unwrap().revision,
            updated.source().revision()
        );
    }
}

#[test]
fn partial_receiver_arguments_do_not_hide_independent_missing_fields() {
    for (receiver, missing_fields) in [("Box<Missing>", 1), ("Missing", 0)] {
        let text = format!(
            "struct Box<T> {{ val known: i32, val unknown: T }} fn bad(value: {receiver}) {{ value.absent; value.known; value.unknown; }} fn good() -> i32 {{ 42 }}"
        );
        let mut sources = SourceDatabase::default();
        let id = sources
            .set("partial-member.kgr", text.clone(), SourceLayer::Base)
            .unwrap();
        let snapshot = SemanticDb::default()
            .snapshot(sources.snapshot(), &Default::default())
            .unwrap();
        let file = snapshot.module(id).unwrap();
        assert_eq!(
            file.analyze(&Default::default())
                .unwrap()
                .diagnostics()
                .iter()
                .filter(|diagnostic| matches!(
                    &diagnostic.kind, DiagnosticKind::UnknownName { name } if name == "absent"
                ))
                .count(),
            missing_fields,
            "{receiver}: {:?}",
            file.analyze(&Default::default()).unwrap().diagnostics()
        );
        if missing_fields != 0 {
            let known = text.rfind("value.known").unwrap() + "value.".len();
            let unknown = text.rfind("value.unknown").unwrap() + "value.".len();
            assert_eq!(
                FileQueries::new(file, &Default::default())
                    .unwrap()
                    .type_at(known),
                Some(Ty::builtin(kagari_types::scalar::BuiltinType::I32))
            );
            assert_eq!(
                FileQueries::new(file, &Default::default())
                    .unwrap()
                    .type_at(unknown),
                Some(Ty::error())
            );
            assert!(
                FileQueries::new(file, &Default::default())
                    .unwrap()
                    .definition_at(known)
                    .is_some()
            );
            assert!(
                FileQueries::new(file, &Default::default())
                    .unwrap()
                    .definition_at(unknown)
                    .is_some()
            );
        }
        assert_eq!(
            FileQueries::new(file, &Default::default())
                .unwrap()
                .type_at(text.rfind("42").unwrap()),
            Some(Ty::builtin(kagari_types::scalar::BuiltinType::I32))
        );
        assert!(snapshot.check_program(id, &Default::default()).is_err());
    }
}

#[test]
fn unresolved_assignment_receivers_preserve_independent_index_facts() {
    for target in [
        "missing[make().value]",
        "missing[make(true).value]",
        "missing.absent[make().value]",
        "missing[make().value].absent[make().value]",
    ] {
        let text = format!(
            "struct Item {{ val value: i32 }} fn make() -> Item {{ Item {{ value: 0 }} }} fn bad() {{ {target} = 1; }} fn good() -> i32 {{ 42 }}"
        );
        let mut sources = SourceDatabase::default();
        let id = sources
            .set("index-recovery.kgr", text.clone(), SourceLayer::Base)
            .unwrap();
        let snapshot = analyze(&mut SemanticDb::default(), &sources);
        let file = snapshot.module(id).unwrap();
        assert!(
            file.analyze(&Default::default())
                .unwrap()
                .clone()
                .into_codegen()
                .is_err()
        );
        assert_eq!(
            file.analyze(&Default::default())
                .unwrap()
                .diagnostics()
                .iter()
                .filter(|d| matches!(d.kind, DiagnosticKind::CallArityMismatch { .. }))
                .count(),
            usize::from(target.contains("true"))
        );
        for (offset, _) in text.match_indices(".value") {
            let member = offset + 1;
            assert_eq!(
                FileQueries::new(file, &Default::default())
                    .unwrap()
                    .type_at(member),
                Some(Ty::builtin(kagari_types::scalar::BuiltinType::I32)),
                "{target}"
            );
            assert_eq!(
                FileQueries::new(file, &Default::default())
                    .unwrap()
                    .definition_at(member)
                    .unwrap()
                    .name,
                "value"
            );
        }
        assert_eq!(
            FileQueries::new(file, &Default::default())
                .unwrap()
                .type_at(text.rfind("42").unwrap()),
            Some(Ty::builtin(kagari_types::scalar::BuiltinType::I32))
        );
    }
}

#[test]
fn readonly_assignments_retain_target_and_contextual_initializer_types() {
    for (setup, target, annotation) in [
        ("", "parameter", "Cell<i32>"),
        (
            "val local: Cell<i32> = Cell { value: 1 };",
            "local",
            "Cell<i32>",
        ),
        (
            "val holder = Holder { cell: Cell { value: 1 } };",
            "holder.cell",
            "Cell<i32>",
        ),
        (
            "val pair: (Cell<i32>, bool) = (Cell { value: 1 }, true);",
            "pair[0]",
            "Cell<i32>",
        ),
    ] {
        let text = format!(
            "struct Cell<T> {{ val value: i32 }} struct Holder {{ val cell: Cell<i32> }} fn bad(parameter: {annotation}) {{ {setup} {target} = Cell {{ value: 2 }}; }} fn good() -> i32 {{ 42 }}"
        );
        let mut sources = SourceDatabase::default();
        let id = sources
            .set("readonly-recovery.kgr", text.clone(), SourceLayer::Base)
            .unwrap();
        let snapshot = analyze(&mut SemanticDb::default(), &sources);
        let file = snapshot.module(id).unwrap();
        assert!(
            file.analyze(&Default::default())
                .unwrap()
                .clone()
                .into_codegen()
                .is_err()
        );
        assert_eq!(
            file.analyze(&Default::default())
                .unwrap()
                .diagnostics()
                .iter()
                .filter(|d| matches!(d.kind, DiagnosticKind::InvalidAssignmentTarget { .. }))
                .count(),
            1,
            "{target}: {:?}",
            file.analyze(&Default::default()).unwrap().diagnostics()
        );
        let offset = text.find("= Cell { value: 2 }").unwrap();
        assert_eq!(
            file.analyze(&Default::default())
                .unwrap()
                .diagnostics()
                .len(),
            1,
            "{target}: {:?}",
            file.analyze(&Default::default()).unwrap().diagnostics()
        );
        assert!(
            matches!((FileQueries::new(file, &Default::default()).unwrap().type_at(offset - 2)).as_ref().map(|ty| ty.kind()), Some(TyKind::Struct(nominal)) if nominal.arguments == vec![Ty::builtin(kagari_types::scalar::BuiltinType::I32)]),
            "target query: {target}"
        );
        assert!(
            matches!((FileQueries::new(file, &Default::default()).unwrap().type_at(offset + 2)).as_ref().map(|ty| ty.kind()), Some(TyKind::Struct(nominal)) if nominal.arguments == vec![Ty::builtin(kagari_types::scalar::BuiltinType::I32)]),
            "{target}: {:?}",
            file.analyze(&Default::default()).unwrap().diagnostics()
        );
        assert_eq!(
            FileQueries::new(file, &Default::default())
                .unwrap()
                .type_at(text.rfind("42").unwrap()),
            Some(Ty::builtin(kagari_types::scalar::BuiltinType::I32))
        );
    }
}

#[test]
fn erroneous_array_indexes_retain_element_members_without_accepting_codegen() {
    for index in ["true", "missing", ""] {
        let text = format!(
            "struct Item {{ val value: i32 }} fn bad(items: [Item]) {{ items[{index}].value; }} fn good() -> i32 {{ 42 }}"
        );
        let mut sources = SourceDatabase::default();
        let id = sources
            .set("index-members.kgr", text.clone(), SourceLayer::Base)
            .unwrap();
        let snapshot = analyze(&mut SemanticDb::default(), &sources);
        let file = snapshot.module(id).unwrap();
        assert!(
            !file
                .analyze(&Default::default())
                .unwrap()
                .diagnostics()
                .is_empty(),
            "{index}"
        );
        assert!(snapshot.check_program(id, &Default::default()).is_err());
        let member = text.find(".value").unwrap() + 1;
        assert_eq!(
            FileQueries::new(file, &Default::default())
                .unwrap()
                .type_at(member),
            Some(Ty::builtin(kagari_types::scalar::BuiltinType::I32)),
            "{index}"
        );
        let field = FileQueries::new(file, &Default::default())
            .unwrap()
            .definition_at(member)
            .expect("known element field");
        assert_eq!(
            field.source_location().unwrap().range.start,
            text.find("value").unwrap()
        );
        assert!(
            matches!((FileQueries::new(file, &Default::default()).unwrap().member_receiver_type(member)).as_ref().map(|ty| ty.kind()), Some(TyKind::Struct(ty)) if ty.declaration.name() == Some("Item"))
        );
        assert_eq!(
            FileQueries::new(file, &Default::default())
                .unwrap()
                .type_at(text.rfind("42").unwrap()),
            Some(Ty::builtin(kagari_types::scalar::BuiltinType::I32))
        );
        if index == "true" {
            assert_eq!(
                file.analyze(&Default::default())
                    .unwrap()
                    .diagnostics()
                    .len(),
                1
            );
            assert!(matches!(
                file.analyze(&Default::default()).unwrap().diagnostics()[0].kind,
                DiagnosticKind::InvalidIndexTarget { .. }
            ));
        }
    }
}

#[test]
fn invalid_write_indexes_preserve_target_context_and_projected_members() {
    for index in ["true", "missing", ""] {
        for suffix in ["", ".nested"] {
            let target = format!("items[{index}]{suffix}");
            let text = format!(
                "struct Cell<T> {{ val value: i32 }} struct Item {{ var nested: Cell<i32> }} fn bad(items: [{}]) {{ {target} = Cell {{ value: 1 }}; }} fn good() -> i32 {{ 42 }}",
                if suffix.is_empty() {
                    "Cell<i32>"
                } else {
                    "Item"
                }
            );
            let mut sources = SourceDatabase::default();
            let id = sources
                .set("write-index.kgr", text.clone(), SourceLayer::Base)
                .unwrap();
            let snapshot = analyze(&mut SemanticDb::default(), &sources);
            let file = snapshot.module(id).unwrap();
            let diagnostics = file.analyze(&Default::default()).unwrap().diagnostics();
            assert!(!diagnostics.is_empty(), "{target}");
            assert!(
                !diagnostics
                    .iter()
                    .any(|d| matches!(d.kind, DiagnosticKind::CannotInferGenericArgument { .. })),
                "{target}: {diagnostics:?}"
            );
            if index == "true" {
                assert_eq!(diagnostics.len(), 1, "{target}: {diagnostics:?}");
                assert!(matches!(
                    (suffix, &diagnostics[0].kind),
                    ("", DiagnosticKind::InvalidAssignmentTarget { .. })
                        | (".nested", DiagnosticKind::InvalidIndexTarget { .. })
                ));
            }
            assert!(snapshot.check_program(id, &Default::default()).is_err());
            let initializer = text.find("Cell { value").unwrap();
            assert!(
                matches!((FileQueries::new(file, &Default::default()).unwrap().type_at(initializer)).as_ref().map(|ty| ty.kind()), Some(TyKind::Struct(ty)) if ty.arguments == vec![Ty::builtin(kagari_types::scalar::BuiltinType::I32)]),
                "{target}: {diagnostics:?}"
            );
            if !suffix.is_empty() {
                let member = text.find(".nested").unwrap() + 1;
                assert_eq!(
                    FileQueries::new(file, &Default::default())
                        .unwrap()
                        .definition_at(member)
                        .expect("projected field")
                        .name,
                    "nested"
                );
                assert!(
                    FileQueries::new(file, &Default::default())
                        .unwrap()
                        .member_receiver_type(member)
                        .is_some()
                );
            }
            assert_eq!(
                FileQueries::new(file, &Default::default())
                    .unwrap()
                    .type_at(text.rfind("42").unwrap()),
                Some(Ty::builtin(kagari_types::scalar::BuiltinType::I32))
            );
        }
    }
}

#[test]
fn field_navigation_targets_only_member_names() {
    let text = "struct Point { var x: i32 } trait Show { fn show(self) -> i32; } impl Show for Point { fn show(self) -> i32 { self.x } } fn read(p: Point) -> i32 { p.x } fn write(p: Point) { p.x = 1; } fn call<T: Show>(p: T) -> i32 { p.show() }";
    let mut sources = SourceDatabase::default();
    let id = sources
        .set("member-names.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let snapshot = analyze(&mut SemanticDb::default(), &sources);
    let file = snapshot.module(id).unwrap();
    assert!(
        file.analyze(&Default::default())
            .unwrap()
            .diagnostics()
            .is_empty(),
        "{:?}",
        file.analyze(&Default::default()).unwrap().diagnostics()
    );
    for occurrence in [text.find("p.x }").unwrap(), text.find("p.x =").unwrap()] {
        assert_eq!(
            FileQueries::new(file, &Default::default())
                .unwrap()
                .definition_at(occurrence)
                .unwrap()
                .name,
            "p"
        );
        assert_eq!(
            FileQueries::new(file, &Default::default())
                .unwrap()
                .definition_at(occurrence + 1),
            None,
            "dot"
        );
        assert_eq!(
            FileQueries::new(file, &Default::default())
                .unwrap()
                .definition_at(occurrence + 2)
                .unwrap()
                .name,
            "x"
        );
    }
    let call = text.find("p.show()").unwrap();
    assert_eq!(
        FileQueries::new(file, &Default::default())
            .unwrap()
            .definition_at(call)
            .unwrap()
            .name,
        "p"
    );
    assert_eq!(
        FileQueries::new(file, &Default::default())
            .unwrap()
            .definition_at(call + 1),
        None
    );
    assert_eq!(
        FileQueries::new(file, &Default::default())
            .unwrap()
            .definition_at(call + 2)
            .unwrap()
            .name,
        "show"
    );
}
