use super::*;

// DR07 removes one source gate per valid list. Keep every other diagnostic.
fn after_gates(diagnostics: &[Diagnostic], count: usize) -> &[Diagnostic] {
    let (gates, rest) = diagnostics.split_at(count);
    for gate in gates {
        assert!(
            matches!(&gate.kind, DiagnosticKind::UnknownAttribute { name } if name == "derive"),
            "{diagnostics:?}"
        );
    }
    rest
}

#[test]
fn derived_hash_conflicts_with_renamed_blankets_only_on_the_same_owner() {
    let local = include_str!("../../../../tests/fixtures/analysis/derive_overlap/local.kgr");
    let model = include_str!("../../../../tests/fixtures/analysis/derive_overlap/model.kgr");
    let sibling = include_str!("../../../../tests/fixtures/analysis/derive_overlap/sibling.kgr");
    let sources = authored_sources(
        &mut SourceDatabase::default(),
        [
            ("single", "local", local),
            ("shared", "model", model),
            ("shared", "sibling", sibling),
        ],
        &[],
    );
    let cancel = CancellationToken::default();
    let project = SemanticDb::default()
        .snapshot(with_foundation_sources(sources), &cancel)
        .unwrap();
    let diagnostics = |package, module| {
        let identity = ModuleIdentity::new(package, [module]).unwrap();
        let file = project.module_by_identity(&identity).unwrap();
        after_gates(file.signature_diagnostics(&cancel).unwrap(), 1)
    };
    let request = |text: &str| {
        let start = text.find("Hash)]").unwrap();
        Span::new(start, start + "Hash".len())
    };
    let written = |text: &str| Span::new(text.find("impl<").unwrap(), text.trim_end().len());
    let location = |module, Span { start, end }| format!("{module} (bytes {start}..{end})");
    let conflict = |type_name: &str, first, second| {
        Diagnostic::error(DiagnosticKind::InvalidTraitImpl {
            trait_name: "Hash".into(),
            type_name: type_name.into(),
            reason: format!("overlapping implementations in {first} and {second}"),
        })
    };

    // A local trait named Hash cannot redirect the request away from CoreHash.
    let local_conflict = conflict(
        "Key<U>",
        location("single::local", written(local)),
        location("single::local", request(local)),
    );
    assert_eq!(
        diagnostics("single", "local"),
        &[local_conflict
            .with_span(request(local))
            .with_related(written(local))]
    );

    // The sibling's own Key<T> satisfies Hashed independently of model::Key<T>.
    let shared_conflict = conflict(
        "Key<T>",
        location("shared::model", request(model)),
        location("shared::sibling", written(sibling)),
    );
    assert_eq!(
        diagnostics("shared", "model"),
        &[shared_conflict.clone().with_span(request(model))]
    );
    assert_eq!(
        diagnostics("shared", "sibling"),
        &[shared_conflict.with_span(written(sibling))]
    );
}

#[test]
fn derived_eq_marker_requires_an_applicable_parent_at_the_request() {
    let text = include_str!("../../../../tests/fixtures/analysis/derive_overlap/parent.kgr");
    let mut sources = SourceDatabase::default();
    let id = sources
        .set("parent.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let project = query(&mut SemanticDb::default(), &sources);
    let file = project.module(id).unwrap();
    let cancel = CancellationToken::default();
    // Manual must satisfy RequiresEq using its handwritten PartialEq.
    let errors = after_gates(file.signature_diagnostics(&cancel).unwrap(), 2);
    let [error] = errors else {
        panic!("expected only the missing parent: {errors:?}");
    };
    let start = text.rfind("Eq)]").unwrap();
    assert_eq!(error.span, Some(Span::new(start, start + "Eq".len())));
    assert!(
        matches!(&error.kind, DiagnosticKind::InvalidTraitImpl { trait_name, type_name, reason }
            if trait_name == "Eq" && type_name == "Missing"
                && reason.contains("required supertrait `PartialEq`")
                && reason.contains("Add `PartialEq` to the derive list")),
        "{error:?}"
    );
}
