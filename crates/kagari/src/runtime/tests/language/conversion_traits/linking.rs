use crate::{
    runtime::tests::language::library_namespaces::standard_session, test_support::execution,
};
use kagari_base::identity::ModuleIdentity;
use kagari_source::source_database::SourceLayer;

#[test]
fn imported_generic_conversions_and_iterators_link_to_their_defining_module() {
    let engine = standard_session(Default::default());
    let mut root = None;
    for (name, source) in [
        (
            "model",
            include_str!(
                "../../../../../tests/fixtures/language/conversion_traits/linking/model.kgr"
            ),
        ),
        (
            "root",
            include_str!(
                "../../../../../tests/fixtures/language/conversion_traits/linking/main.kgr"
            ),
        ),
    ] {
        let path = format!("mem://{name}");
        engine
            .bind_module(&path, ModuleIdentity::new("pkg", [name]).unwrap())
            .unwrap();
        let id = engine
            .set_source(&path, source.into(), SourceLayer::Base)
            .unwrap();
        if name == "root" {
            root = Some(id);
        }
    }
    let checked = engine
        .compile_snapshot(
            engine
                .prepare_session_snapshot(&Default::default())
                .unwrap(),
            root.unwrap(),
            &Default::default(),
        )
        .unwrap();
    let artifact = engine.emit_artifact(&checked, Default::default()).unwrap();
    assert!(artifact.source.is_none());
    execution::assert_artifact_returns_i32(&engine, artifact, 42);
}
