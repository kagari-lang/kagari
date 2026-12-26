use crate::{
    AnalyzerQueries,
    file::FileQueries,
    ide::{
        completion::{CallParameters, CompletionCandidate, Insertion},
        signature::signature_help_at,
    },
    query_tests::{
        fixture_module, project_packages, set_fixture, with_foundation, with_standard_sources,
    },
};
use kagari_base::identity::DefinitionKind;
use kagari_core_source::add_foundation;
use kagari_sema::{db::SemanticDb, declarations::DeclarationId};
use kagari_source::{
    source::SourceFile,
    source_database::{SourceDatabase, SourceLayer, SourceSnapshot},
};
use kagari_std_source::LIBRARY;
use std::sync::Arc;

fn method_imports<'a>(methods: &'a [CompletionCandidate], name: &str) -> Vec<Option<&'a str>> {
    let mut paths = methods
        .iter()
        .filter(|item| item.label == name)
        .map(|item| {
            item.trait_import
                .as_ref()
                .map(|(import, _)| import.path.as_str())
        })
        .collect::<Vec<_>>();
    paths.sort_unstable();
    paths
}

#[test]
fn extension_completion_requires_a_trait_import() {
    let body = include_str!("../../tests/fixtures/float-math-completion.kgr");
    let cancel = Default::default();
    let mut database = SemanticDb::default();
    for (import, has_extension) in [("", false), ("use std::math::FloatMath as _;\n", true)] {
        let text = format!("{import}{body}");
        let offset = text.find("value.").unwrap() + "value.".len();
        let app = Arc::new(SourceFile::new("float-math-completion.kgr", text));
        let mut assembly = SourceSnapshot::single_file(app.clone()).assembly();
        add_foundation(&mut assembly);
        assembly
            .add_files(LIBRARY.documents().unwrap())
            .add_aliases([app.module_identity().package()], LIBRARY.aliases());
        let snapshot = database
            .snapshot(assembly.finish(&cancel).unwrap(), &cancel)
            .unwrap();
        let methods = FileQueries::new(snapshot.module(app.id()).unwrap(), &cancel)
            .unwrap()
            .method_completions(offset, &cancel)
            .unwrap();
        assert!(
            methods.iter().any(|method| method.label == "abs"),
            "{methods:?}"
        );
        assert_eq!(
            methods.iter().any(|method| method.label == "sin"),
            has_extension,
            "{methods:?}"
        );
        let list = snapshot
            .queries()
            .completion(app.id(), offset, None, Default::default(), &cancel)
            .unwrap()
            .unwrap();
        let imports = |name: &str| method_imports(&list.candidates, name);
        assert_eq!(imports("abs"), [None]);
        // Current::blocked participates in lookup even though f64 is not Ord.
        assert!(imports("blocked").is_empty());
        if has_extension {
            assert_eq!(imports("sin"), [None]);
            assert_eq!(imports("cos"), [None]);
        } else {
            assert_eq!(
                imports("sin"),
                [
                    Some("crate::extra::Trig"),
                    Some("std::math::FloatMath"),
                    Some("std::prelude::FloatMath")
                ]
            );
            assert_eq!(
                imports("cos"),
                [
                    Some("std::math::FloatMath"),
                    Some("std::prelude::FloatMath")
                ]
            );
        }
    }
}

#[test]
fn an_import_route_must_preserve_the_checked_set_of_implementations() {
    let mut sources = SourceDatabase::default();
    for (package, text) in [
        (
            "hidden",
            include_str!("../../tests/fixtures/lsp/completion-dependency.kgr"),
        ),
        ("base", "pub use hidden::Items;"),
        (
            "lib",
            "pub use hidden::Measure as Lens; pub struct Marker {}",
        ),
    ] {
        set_fixture(&mut sources, package, fixture_module(package, &[]), text);
    }
    let cancel = Default::default();
    let mut database = SemanticDb::default();
    let dependencies = [
        ("app", "base", "base"),
        ("app", "lib", "lib"),
        ("base", "hidden", "hidden"),
        ("lib", "hidden", "hidden"),
    ];
    // The receiver and implementation always participate via base. Only
    // the second case can justify importing Lens through the extra package.
    for (extra, active) in [("", false), ("use lib::Marker; ", true)] {
        let text = format!("{extra}fn f(x: base::Items) -> i32 {{ x.mea() }}");
        let file = set_fixture(&mut sources, "app", fixture_module("app", &[]), &text);
        let snapshot = database
            .snapshot(project_packages(sources.snapshot(), &dependencies), &cancel)
            .unwrap();
        let list = snapshot
            .queries()
            .completion(
                file,
                text.find("mea").unwrap() + 3,
                None,
                Default::default(),
                &cancel,
            )
            .unwrap()
            .unwrap();
        assert!(list.candidates.iter().any(|item| item.label == "length"));
        let imports = method_imports(&list.candidates, "measure");
        if active {
            assert_eq!(imports, [Some("lib::Lens")]);
        } else {
            assert!(imports.is_empty());
        }
    }
}

#[test]
fn source_methods_defaults_and_overrides_keep_their_own_declarations() {
    let text = r#"
trait Read {
    /// Inherited body.
    fn inherited(self) -> i32 { 7 }
    fn read(self) -> i32;
}
struct Packet {}
impl Read for Packet {
    /// Concrete body.
    fn read(self) -> i32 { 42 }
}
impl Packet {
    /// User spelling, not the String implementation.
    fn len_bytes(self) -> i32 { 1 }
}
fn inspect(value: Packet) { value. }
fn generic<T: Read>(value: T) { value. }
"#;
    let mut sources = SourceDatabase::default();
    let id = sources
        .set("methods.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let snapshot = SemanticDb::default()
        .snapshot(sources.snapshot(), &Default::default())
        .unwrap();
    let file = snapshot.module(id).unwrap();
    let candidates = FileQueries::new(file, &Default::default())
        .unwrap()
        .method_completions(text.find("value. }").unwrap() + 6, &Default::default())
        .unwrap();
    for (name, owner, expected_docs) in [
        ("inherited", DefinitionKind::Trait, "Inherited body."),
        ("read", DefinitionKind::Impl, "Concrete body."),
        (
            "len_bytes",
            DefinitionKind::Impl,
            "User spelling, not the String implementation.",
        ),
    ] {
        let matching = candidates
            .iter()
            .filter(|candidate| candidate.label == name)
            .collect::<Vec<_>>();
        assert_eq!(matching.len(), 1, "{name}: {candidates:?}");
        let candidate = matching[0];
        assert_eq!(
            candidate.choice,
            Insertion::Invoke(CallParameters::Named(Vec::new()))
        );
        assert_eq!(candidate.detail.as_deref(), Some("fn() -> i32"));
        let DeclarationId::Definition(identity) = candidate.declaration.as_ref().unwrap() else {
            panic!("source identity")
        };
        assert_eq!(identity.segments().first().unwrap().kind, owner);
        let declaration = snapshot
            .declaration(candidate.declaration.as_ref().unwrap())
            .unwrap();
        assert_eq!(declaration.source_location().unwrap().file, id);
        assert_eq!(
            &text[declaration.source_location().unwrap().range.start
                ..declaration.source_location().unwrap().range.end],
            name
        );
        assert_eq!(
            snapshot
                .queries()
                .documentation(candidate.declaration.as_ref().unwrap())
                .unwrap()
                .documentation,
            expected_docs
        );
    }
    let generic = FileQueries::new(file, &Default::default())
        .unwrap()
        .method_completions(text.rfind("value. }").unwrap() + 6, &Default::default())
        .unwrap();
    for name in ["inherited", "read"] {
        let method = generic
            .iter()
            .find(|candidate| candidate.label == name)
            .unwrap();
        let DeclarationId::Definition(identity) = method.declaration.as_ref().unwrap() else {
            panic!("trait identity")
        };
        assert_eq!(
            identity.segments().first().unwrap().kind,
            DefinitionKind::Trait
        );
    }
    assert!(
        !generic
            .iter()
            .any(|candidate| candidate.label == "len_bytes")
    );
}

#[test]
fn inherent_completion_filters_known_bounds_but_retains_method_generics() {
    let text = include_str!("../../tests/fixtures/method-bounds-completion.kgr");
    let mut sources = SourceDatabase::default();
    let id = sources
        .set("bounds.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let cancel = Default::default();
    let snapshot = SemanticDb::default()
        .snapshot(with_standard_sources(sources.snapshot()), &cancel)
        .unwrap();
    let queries = snapshot.queries();
    let after = |anchor: &str| text.find(anchor).unwrap() + anchor.len();
    let completions = |anchor: &str| {
        queries
            .completion(id, after(anchor), None, Default::default(), &cancel)
            .unwrap()
            .unwrap()
            .candidates
    };

    let ints = completions("ints.");
    let real = completions("real.");
    // The missing map callback leaves the element type unresolved even
    // when a later call names the specialized implementation.
    let pending = completions("pending.");
    for methods in [&ints, &real, &pending] {
        let choose = methods
            .iter()
            .find(|method| method.label == "choose")
            .expect("generic method remains available");
        assert_eq!(choose.choice, Insertion::Plain);
        assert_eq!(choose.detail.as_deref(), Some("fn(value: U) -> U"));
    }
    for name in ["ordered", "only_i32"] {
        assert_eq!(method_imports(&ints, name), [None], "{name}");
        assert!(method_imports(&real, name).is_empty(), "real.{name}");
        assert!(method_imports(&pending, name).is_empty(), "pending.{name}");
    }
    // Existing<U> on Box<i32> only becomes a competing interface once
    // the call supplies U. An import would introduce an ambiguity.
    assert!(method_imports(&ints, "adjust").is_empty());
    assert_eq!(
        method_imports(&real, "adjust"),
        [Some("crate::extra::Adjust")]
    );
    // Both Read<i32> and Read<f64> apply to Box<f64>. Method bounds
    // cannot disambiguate the receiver even though only i32 is Ord.
    assert_eq!(method_imports(&ints, "read"), [Some("crate::extra::Read")]);
    assert!(method_imports(&real, "read").is_empty());
    assert!(method_imports(&pending, "read").is_empty());
    assert!(method_imports(&pending, "adjust").is_empty());

    let empty = completions("Vec::new().");
    let integers = completions("Vec::[1].");
    for name in ["sort", "dedup"] {
        assert_eq!(method_imports(&integers, name), [None], "{name}");
        assert!(method_imports(&empty, name).is_empty(), "{name}");
    }
    assert_eq!(method_imports(&empty, "push"), [None]);
    assert!(completions("missing.").is_empty());

    for (call, expected) in [
        ("ints.ordered(", Some("fn ordered() -> i32")),
        ("ints.only_i32(", Some("fn only_i32() -> i32")),
        ("real.only_i32(", None),
        ("real.overlap(", Some("fn overlap() -> bool")),
        ("ints.overlap(", None),
        ("pending.overlap(", None),
        ("pending.choose(", Some("fn choose(value: i32) -> i32")),
        (
            "pending.choose::<bool>(",
            Some("fn choose(value: bool) -> bool"),
        ),
        (".map().count(", Some("fn count() -> u64")),
        ("pending.ordered(", None),
        ("pending.only_i32(", None),
        ("Vec::[1].sort(", Some("fn sort() -> ()")),
        ("Vec::[1].dedup(", Some("fn dedup() -> ()")),
        ("Vec::new().sort(", None),
        ("Vec::new().dedup(", None),
        ("missing.push(", None),
    ] {
        let signature = signature_help_at(&snapshot, id, after(call), &cancel).unwrap();
        assert_eq!(
            signature.as_ref().map(|info| info.label.as_str()),
            expected,
            "{call}"
        );
    }

    // Only Box<f64> rules out the competing Box<i32> implementation.
    assert_eq!(method_imports(&real, "overlap"), [None]);
    assert!(method_imports(&ints, "overlap").is_empty());
    assert!(method_imports(&pending, "overlap").is_empty());

    let nested = completions("Vec::[HashMap::new()].");
    assert_eq!(
        method_imports(&nested, "push"),
        [None],
        "Vec::[HashMap::new()].push"
    );
}

fn pair_calls() -> impl Fn(&str) -> (Vec<CompletionCandidate>, Option<String>) {
    let text = include_str!("../../tests/fixtures/method-partial-pair.kgr");
    let mut sources = SourceDatabase::default();
    let id = sources
        .set("pair.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let cancel = Default::default();
    let snapshot = SemanticDb::default()
        .snapshot(with_foundation(sources.snapshot()), &cancel)
        .unwrap();
    move |call| {
        let offset = text.find(call).unwrap() + call.len();
        let dot = offset - "pick(".len();
        let members = snapshot
            .queries()
            .completion(id, dot, None, Default::default(), &cancel)
            .unwrap()
            .unwrap()
            .candidates;
        let signature = signature_help_at(&snapshot, id, offset, &cancel)
            .unwrap()
            .map(|info| info.label);
        (members, signature)
    }
}

fn pair_details(members: &[CompletionCandidate]) -> [Option<&str>; 2] {
    ["a", "pick"].map(|name| {
        members
            .iter()
            .find(|item| item.label == name)
            .unwrap_or_else(|| panic!("missing Pair member {name}"))
            .detail
            .as_deref()
    })
}

#[test]
fn partial_method_does_not_equate_the_owner_hole_with_a_caller_binder() {
    let (members, signature) = pair_calls()("b.pick(");
    let [field, pick] = pair_details(&members);
    assert_eq!(field, Some("B"));
    let pick = pick.unwrap();
    assert!(matches!(pick, "fn(y: Y) -> B" | "fn(y: _) -> B"), "{pick}");
    let label = signature.expect("general method template");
    assert_eq!(label, pick.replacen("fn(", "fn pick(", 1));
}

#[test]
fn method_and_field_labels_hide_private_receiver_arguments() {
    let at = pair_calls();
    let (resolved, signature) = at("resolved.pick(");
    assert_eq!(signature.as_deref(), Some("fn pick(y: i32) -> _"));
    let (partial, signature) = at("hidden.pick(");
    assert_eq!(signature.as_deref(), Some("fn pick(y: Y) -> _"));
    for (receiver, members) in [("hidden", partial), ("resolved", resolved)] {
        let details = pair_details(&members);
        assert!(
            details
                .iter()
                .flatten()
                .all(|label| !label.contains("Secret")),
            "{receiver} [a, pick]: {details:?}"
        );
    }
}
