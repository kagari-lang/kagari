use crate::AnalyzerQueries;
use kagari_common::{identity::DefinitionKind, span::Span};
use kagari_hir::declarations::DeclarationId;
use kagari_hir::{analysis::*, types::*};
use kagari_source::{
    diagnostic::DiagnosticKind,
    line_index::PositionEncoding,
    source_database::{SourceDatabase, SourceLayer},
};

fn analyze(db: &mut AnalysisDatabase, sources: &SourceDatabase) -> AnalysisSnapshot {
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
    let mut db = AnalysisDatabase::default();
    let snapshot = analyze(&mut db, &sources);
    let file = snapshot.file(id).unwrap();
    assert!(
        file.result().diagnostics().is_empty(),
        "{:?}",
        file.result().diagnostics()
    );
    let field = file
        .result()
        .facts()
        .declarations
        .field(file.result().facts().lowered.module.structs[0].fields[0].id);
    for (start, _) in text.match_indices("p.x") {
        assert_eq!(file.queries().definition_at(start + 2), field);
        assert_ne!(file.queries().definition_at(start), field);
        assert_ne!(file.queries().definition_at(start + 1), field);
    }
}

#[test]
fn missing_member_names_do_not_claim_their_recovery_spans() {
    let text = "struct Packet { val : i32, val count: i32 } enum Event { (i32), Ready }";
    let mut sources = SourceDatabase::default();
    let id = sources
        .set("missing-member-names.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let snapshot = analyze(&mut AnalysisDatabase::default(), &sources);
    let header = snapshot.declaration_snapshot().file(id).unwrap();
    let authoring_facts = snapshot
        .file(id)
        .unwrap()
        .to_unverified(&Default::default())
        .unwrap();
    let facts = authoring_facts.records().facts();
    assert_eq!(facts.lowered.module.structs[0].fields.len(), 2);
    assert_eq!(facts.lowered.module.enums[0].variants.len(), 2);
    assert!(facts.lowered.module.structs[0].fields[0].name.is_empty());
    assert!(facts.lowered.module.enums[0].variants[0].name.is_empty());
    assert!(
        header
            .queries()
            .member_at(text.find(": i32").unwrap())
            .is_none()
    );
    assert!(
        header
            .queries()
            .member_at(text.find("(i32)").unwrap())
            .is_none()
    );
    let file = snapshot.file(id).unwrap();
    assert!(
        file.queries()
            .definition_at(text.find(": i32").unwrap())
            .is_none()
    );
    assert!(
        file.queries()
            .definition_at(text.find("(i32)").unwrap())
            .is_none()
    );
    assert_eq!(
        header
            .queries()
            .member_at(text.find("count").unwrap())
            .unwrap()
            .name,
        "count"
    );
    assert_eq!(
        header
            .queries()
            .member_at(text.find("Ready").unwrap())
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
    let snapshot = analyze(&mut AnalysisDatabase::default(), &sources);
    let file = snapshot.file(id).unwrap();
    let authoring_fields = file.to_unverified(&Default::default()).unwrap();
    let fields = &authoring_fields.records().facts().lowered.module.structs[0].fields;

    for (start, _) in text.match_indices("count:") {
        if start < text.find("fn good").unwrap() {
            continue;
        }
        assert_eq!(
            file.queries().definition_at(start),
            file.result().facts().declarations.field(fields[0].id)
        );
        assert!(
            file.queries()
                .definition_at(start + "count".len())
                .is_none()
        );
    }
    let label_start = text.find("label: \"ok\"").unwrap();
    assert_eq!(
        file.queries().definition_at(label_start),
        file.result().facts().declarations.field(fields[1].id)
    );
    let constructor = text.find("Packet { count: 1").unwrap();
    assert_eq!(
        file.queries().definition_at(constructor).unwrap().name,
        "Packet"
    );
    assert!(
        file.queries()
            .definition_at(constructor + "Packet".len())
            .is_none()
    );
    let missing_start = text.find("missing: 3").unwrap();
    assert!(file.queries().definition_at(missing_start).is_none());
    assert!(file.result().clone().into_codegen().is_err());
}

#[test]
fn struct_update_navigation_keeps_explicit_labels_and_base_references_separate() {
    let text = "// 中文 😀\r\nstruct Item { val first: i32, val second: i32 } fn good(base: Item) -> Item { Item { first: 1, ..base } } fn bad(base: Item) { Item { first: false, absent: 0, ..base }; }";
    let mut sources = SourceDatabase::default();
    let file = sources
        .set("update-navigation.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let snapshot = analyze(&mut AnalysisDatabase::default(), &sources);
    let analysis = snapshot.file(file).unwrap();
    for label in ["first: 1", "first: false"] {
        assert_eq!(
            analysis
                .queries()
                .definition_at(text.find(label).unwrap())
                .unwrap()
                .name,
            "first"
        );
    }
    assert!(
        analysis
            .queries()
            .definition_at(text.find("absent: 0").unwrap())
            .is_none()
    );
    for (marker, _) in text.match_indices("..base") {
        assert!(analysis.queries().definition_at(marker).is_none());
        let base = analysis.queries().definition_at(marker + 2).unwrap();
        assert_eq!(base.name, "base");
        assert!(base.source_location().unwrap().range.start < marker);
    }
    let facts = analysis.result().facts();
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
    let mut db = AnalysisDatabase::default();
    let headers = db
        .declarations(sources.snapshot(), &Default::default())
        .unwrap();
    let snapshot = analyze(&mut db, &sources);
    let a = snapshot.file(left).unwrap();
    let authoring_b = snapshot
        .file(right)
        .unwrap()
        .to_unverified(&Default::default())
        .unwrap();
    let b = authoring_b.records().facts();
    assert!(
        a.result().diagnostics().is_empty(),
        "{:?}",
        a.result().diagnostics()
    );
    let authoring_facts = a.to_unverified(&Default::default()).unwrap();
    let facts = authoring_facts.records().facts();
    let variant = facts.lowered.module.enums[0].variants[0].id;
    let other_variant = b.lowered.module.enums[0].variants[0].id;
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
        std::panic::catch_unwind(|| b.lowered.module.variant(variant).diagnostic_name_span())
            .is_err()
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
        a.queries().definition_at(offset),
        a.result().facts().declarations.variant(variant)
    );
    assert_eq!(
        headers.file(left).unwrap().queries().member_at(offset),
        a.result().facts().declarations.variant(variant)
    );
    let position = a
        .source()
        .position(offset, PositionEncoding::Utf16)
        .unwrap();
    assert_eq!((position.line, position.character), (1, 13));
    let DeclarationId::Definition(id) = &declaration.id else {
        panic!("nominal variant")
    };
    let segments = a
        .definitions()
        .resolve(*id)
        .unwrap()
        .segments()
        .collect::<Vec<_>>();
    assert_eq!(segments.len(), 2);
    assert_eq!(segments[0].kind, DefinitionKind::Enum);
    assert_eq!(segments[0].name, "State");
    assert_eq!(segments[1].kind, DefinitionKind::Variant);
    assert_eq!(segments[1].name, "Ready");

    let field = facts.lowered.module.structs[0].fields[0].id;
    assert!(b.declarations.field(field).is_none());
    assert!(b.typed.type_table().field_type(field).is_none());
    assert!(std::panic::catch_unwind(|| b.lowered.module.field(field)).is_err());
    assert!(
        std::panic::catch_unwind(|| b.lowered.module.field(field).diagnostic_name_span()).is_err()
    );
    assert_eq!(
        a.queries().definition_at(text.find("x:").unwrap()),
        a.result().facts().declarations.field(field)
    );
}

#[test]
fn variant_reordering_preserves_nominal_identity_and_retires_raw_ids() {
    let text = "enum State { Ready, Running }";
    let mut sources = SourceDatabase::default();
    let file = sources
        .set("state.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let mut db = AnalysisDatabase::default();
    let old = analyze(&mut db, &sources);
    let old_file = old.file(file).unwrap();
    let authoring_old_facts = old_file.to_unverified(&Default::default()).unwrap();
    let old_facts = authoring_old_facts.records().facts();
    let old_id = old_facts.lowered.module.enums[0].variants[0].id;
    let old_declaration = old_facts.declarations.variant(old_id).unwrap();
    let edited = "enum State { Running, Ready }";
    sources
        .set("state.kgr", edited.into(), SourceLayer::Overlay)
        .unwrap();
    let new = analyze(&mut db, &sources);
    let new_file = new.file(file).unwrap();
    let authoring_new_facts = new_file.to_unverified(&Default::default()).unwrap();
    let new_facts = authoring_new_facts.records().facts();
    let new_id = new_facts.lowered.module.enums[0].variants[1].id;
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
        old_file
            .queries()
            .definition_at(text.find("Ready").unwrap()),
        old_file.result().facts().declarations.variant(old_id)
    );
    assert_eq!(
        new_file
            .queries()
            .definition_at(edited.find("Ready").unwrap()),
        new_file.result().facts().declarations.variant(new_id)
    );
}

#[test]
fn duplicate_variants_remain_queryable_but_cannot_reach_codegen() {
    let text = "enum State { Ready, Ready } fn good(value: i32) -> i32 { value }";
    let mut sources = SourceDatabase::default();
    let file = sources
        .set("duplicate.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let mut db = AnalysisDatabase::default();
    let headers = db
        .declarations(sources.snapshot(), &Default::default())
        .unwrap();
    let header = headers.file(file).unwrap();
    let diagnostic = header
        .diagnostics()
        .iter()
        .find(|d| d.kind.code() == "KG_RESOLVE_DUPLICATE_VARIANT")
        .unwrap();
    let offset = text.rfind("Ready").unwrap();
    assert_eq!(diagnostic.span, Some(Span::new(offset, offset + 5)));
    let first = header
        .queries()
        .member_at(text.find("Ready").unwrap())
        .unwrap();
    let second = header.queries().member_at(offset).unwrap();
    assert_ne!(first.id, second.id);
    for (declaration, occurrence) in [(first, 0), (second, 1)] {
        let DeclarationId::Definition(id) = &declaration.id else {
            panic!("nominal variant")
        };
        assert_eq!(
            header
                .declarations()
                .definitions()
                .resolve(*id)
                .unwrap()
                .segments()
                .nth(1)
                .unwrap()
                .occurrence,
            occurrence
        );
    }
    let snapshot = analyze(&mut db, &sources);
    let analysis = snapshot.file(file).unwrap();
    assert!(
        analysis
            .queries()
            .definition_at(text.rfind("value }").unwrap())
            .is_some()
    );
    assert_eq!(analysis.queries().definition_at(offset), Some(second));
    assert!(analysis.result().clone().into_codegen().is_err());
}

#[test]
fn typed_field_navigation_retains_owners_through_errors_and_source_edits() {
    let text = "struct Left { val value: i32 } struct Right { var value: bool } fn read(a: Left, b: Right) { a.value; b.value = true; } fn bad(a: Left) { a.value = false; }";
    let mut sources = SourceDatabase::default();
    let id = sources
        .set("typed-members.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let mut db = AnalysisDatabase::default();

    let first = db
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    let file = first.file(id).unwrap();
    let uses: Vec<_> = text
        .match_indices(".value")
        .map(|(offset, _)| offset + 1)
        .collect();
    let left = file.queries().definition_at(uses[0]).expect("read field");
    let right = file.queries().definition_at(uses[1]).expect("write field");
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
        file.queries().definition_at(uses[2]),
        Some(left),
        "a readonly write retains the field target"
    );
    assert_eq!(
        file.queries().type_at(uses[0]),
        Some(TypeId::Builtin(kagari_types::scalar::BuiltinType::I32))
    );
    let diagnostics = file.result().diagnostics();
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
    let updated = second.file(id).unwrap();
    for (offset, old) in uses.iter().zip([left, right, left]) {
        let current = updated
            .queries()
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
        file.queries().definition_at(uses[0]),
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
    let updated = third.file(id).unwrap();
    for (offset, old) in uses[..2].iter().zip([left, right]) {
        let current = updated
            .queries()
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
        let snapshot = AnalysisDatabase::default()
            .snapshot(sources.snapshot(), &Default::default())
            .unwrap();
        let file = snapshot.file(id).unwrap();
        assert_eq!(
            file.result()
                .diagnostics()
                .iter()
                .filter(|diagnostic| matches!(
                    &diagnostic.kind, DiagnosticKind::UnknownName { name } if name == "absent"
                ))
                .count(),
            missing_fields,
            "{receiver}: {:?}",
            file.result().diagnostics()
        );
        if missing_fields != 0 {
            let known = text.rfind("value.known").unwrap() + "value.".len();
            let unknown = text.rfind("value.unknown").unwrap() + "value.".len();
            assert_eq!(
                file.queries().type_at(known),
                Some(TypeId::Builtin(kagari_types::scalar::BuiltinType::I32))
            );
            assert_eq!(file.queries().type_at(unknown), Some(TypeId::Error));
            assert!(file.queries().definition_at(known).is_some());
            assert!(file.queries().definition_at(unknown).is_some());
        }
        assert_eq!(
            file.queries().type_at(text.rfind("42").unwrap()),
            Some(TypeId::Builtin(kagari_types::scalar::BuiltinType::I32))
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
        let snapshot = analyze(&mut AnalysisDatabase::default(), &sources);
        let file = snapshot.file(id).unwrap();
        assert!(file.result().clone().into_codegen().is_err());
        assert_eq!(
            file.result()
                .diagnostics()
                .iter()
                .filter(|d| matches!(d.kind, DiagnosticKind::CallArityMismatch { .. }))
                .count(),
            usize::from(target.contains("true"))
        );
        for (offset, _) in text.match_indices(".value") {
            let member = offset + 1;
            assert_eq!(
                file.queries().type_at(member),
                Some(TypeId::Builtin(kagari_types::scalar::BuiltinType::I32)),
                "{target}"
            );
            assert_eq!(file.queries().definition_at(member).unwrap().name, "value");
        }
        assert_eq!(
            file.queries().type_at(text.rfind("42").unwrap()),
            Some(TypeId::Builtin(kagari_types::scalar::BuiltinType::I32))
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
        let snapshot = analyze(&mut AnalysisDatabase::default(), &sources);
        let file = snapshot.file(id).unwrap();
        assert!(file.result().clone().into_codegen().is_err());
        assert_eq!(
            file.result()
                .diagnostics()
                .iter()
                .filter(|d| matches!(d.kind, DiagnosticKind::InvalidAssignmentTarget { .. }))
                .count(),
            1,
            "{target}: {:?}",
            file.result().diagnostics()
        );
        let offset = text.find("= Cell { value: 2 }").unwrap();
        assert_eq!(
            file.result().diagnostics().len(),
            1,
            "{target}: {:?}",
            file.result().diagnostics()
        );
        assert!(
            matches!(file.queries().type_at(offset - 2), Some(TypeId::Struct(nominal)) if nominal.arguments == vec![TypeId::Builtin(kagari_types::scalar::BuiltinType::I32)]),
            "target query: {target}"
        );
        assert!(
            matches!(file.queries().type_at(offset + 2), Some(TypeId::Struct(nominal)) if nominal.arguments == vec![TypeId::Builtin(kagari_types::scalar::BuiltinType::I32)]),
            "{target}: {:?}",
            file.result().diagnostics()
        );
        assert_eq!(
            file.queries().type_at(text.rfind("42").unwrap()),
            Some(TypeId::Builtin(kagari_types::scalar::BuiltinType::I32))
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
        let snapshot = analyze(&mut AnalysisDatabase::default(), &sources);
        let file = snapshot.file(id).unwrap();
        assert!(!file.result().diagnostics().is_empty(), "{index}");
        assert!(snapshot.check_program(id, &Default::default()).is_err());
        let member = text.find(".value").unwrap() + 1;
        assert_eq!(
            file.queries().type_at(member),
            Some(TypeId::Builtin(kagari_types::scalar::BuiltinType::I32)),
            "{index}"
        );
        let field = file
            .queries()
            .definition_at(member)
            .expect("known element field");
        assert_eq!(
            field.source_location().unwrap().range.start,
            text.find("value").unwrap()
        );
        assert!(
            matches!(file.queries().member_receiver_type(member), Some(TypeId::Struct(ty)) if file.definitions().resolve(ty.declaration).unwrap().last().unwrap().name == "Item")
        );
        assert_eq!(
            file.queries().type_at(text.rfind("42").unwrap()),
            Some(TypeId::Builtin(kagari_types::scalar::BuiltinType::I32))
        );
        if index == "true" {
            assert_eq!(file.result().diagnostics().len(), 1);
            assert!(matches!(
                file.result().diagnostics()[0].kind,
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
            let snapshot = analyze(&mut AnalysisDatabase::default(), &sources);
            let file = snapshot.file(id).unwrap();
            assert!(!file.result().diagnostics().is_empty());
            assert!(snapshot.check_program(id, &Default::default()).is_err());
            let initializer = text.find("Cell { value").unwrap();
            assert!(
                matches!(file.queries().type_at(initializer), Some(TypeId::Struct(ty)) if ty.arguments == vec![TypeId::Builtin(kagari_types::scalar::BuiltinType::I32)]),
                "{target}: {:?}",
                file.result().diagnostics()
            );
            if !suffix.is_empty() {
                let member = text.find(".nested").unwrap() + 1;
                assert_eq!(
                    file.queries()
                        .definition_at(member)
                        .expect("projected field")
                        .name,
                    "nested"
                );
                assert!(file.queries().member_receiver_type(member).is_some());
            }
            assert_eq!(
                file.queries().type_at(text.rfind("42").unwrap()),
                Some(TypeId::Builtin(kagari_types::scalar::BuiltinType::I32))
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
    let snapshot = analyze(&mut AnalysisDatabase::default(), &sources);
    let file = snapshot.file(id).unwrap();
    assert!(
        file.result().diagnostics().is_empty(),
        "{:?}",
        file.result().diagnostics()
    );
    for occurrence in [text.find("p.x }").unwrap(), text.find("p.x =").unwrap()] {
        assert_eq!(file.queries().definition_at(occurrence).unwrap().name, "p");
        assert_eq!(file.queries().definition_at(occurrence + 1), None, "dot");
        assert_eq!(
            file.queries().definition_at(occurrence + 2).unwrap().name,
            "x"
        );
    }
    let call = text.find("p.show()").unwrap();
    assert_eq!(file.queries().definition_at(call).unwrap().name, "p");
    assert_eq!(file.queries().definition_at(call + 1), None);
    assert_eq!(file.queries().definition_at(call + 2).unwrap().name, "show");
}
