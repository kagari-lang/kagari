use crate::AnalyzerQueries;
use crate::file::FileQueries;
use crate::ide::completion::CallParameters;
use crate::query_tests::with_standard_sources;
use kagari_base::identity::DefinitionKind;
use kagari_core_source::add_foundation;
use kagari_sema::db::SemanticDb;
use kagari_sema::declarations::DeclarationId;
use kagari_source::{
    source::SourceFile,
    source_database::{SourceDatabase, SourceLayer, SourceSnapshot},
};
use kagari_std_source::LIBRARY;
use std::sync::Arc;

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
        let methods = FileQueries::new(snapshot.module(app.id()).unwrap(), &Default::default())
            .unwrap()
            .method_completions(offset, &Default::default())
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
            candidate.parameters,
            Some(CallParameters::Named(Vec::new()))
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
    let text = r#"
struct Box<T> { val value: T }
impl<T> Box<T> {
    fn ordered(self) -> i32 where T: Ord { 42 }
    fn choose<U>(self, value: U) -> U { value }
}
fn integers(value: Box<i32>) { value. }
fn floats(value: Box<f64>) { value. }
"#;
    let mut sources = SourceDatabase::default();
    let id = sources
        .set("bounds.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let snapshot = SemanticDb::default()
        .snapshot(
            with_standard_sources(sources.snapshot()),
            &Default::default(),
        )
        .unwrap();
    let file = snapshot.module(id).unwrap();
    for (offset, ordered) in [
        (text.find("value. }").unwrap() + 6, true),
        (text.rfind("value. }").unwrap() + 6, false),
    ] {
        let methods = FileQueries::new(file, &Default::default())
            .unwrap()
            .method_completions(offset, &Default::default())
            .unwrap();
        assert_eq!(
            methods.iter().any(|method| method.label == "ordered"),
            ordered,
            "{methods:?}"
        );
        let choose = methods
            .iter()
            .find(|method| method.label == "choose")
            .expect("generic method remains available");
        assert_eq!(
            choose.parameters,
            Some(CallParameters::Named(vec!["value".into()]))
        );
        assert_eq!(choose.detail.as_deref(), Some("fn(value: U) -> U"));
    }
}
