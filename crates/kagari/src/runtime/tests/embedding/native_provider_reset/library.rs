use crate::declaration_export::ModuleDecl;
use crate::engine::KagariEngine;
use kagari_stdlib::{namespaces, source};

/* Temporarily paused: stdlib restoration (NC01-NC06).
#[test]
fn foundation_algorithms_are_available_from_explicit_composition() {
    let engine =
        KagariEngine::with_native_modules(Default::default(), standard_library().modules().unwrap())
            .unwrap();

    let program = engine
        .compile_to_artifact(
            SourceFile::new(
                "memory://sort.kgr",
                r#"
        fn main() -> i32 { val values = Vec::from([3,1,2]); values.sort(); values[0] }
    "#,
            ),
            Default::default(),
        )
        .unwrap();
    let program =
        Program::from_artifact(program, &Default::default(), &Default::default()).unwrap();
    let context = ExecutionContext::default();
    let mut runtime = engine.runtime(context.clone());
    let loaded = runtime.load_program(&program, Default::default()).unwrap();
    assert_eq!(
        runtime
            .execute(&loaded, ProgramEntry::Main, &[], &context)
            .unwrap()
            .return_value
            .as_i32()
            .unwrap(),
        1
    );
}
*/

/* Temporarily paused: stdlib restoration (NC01-NC06).
#[test]
fn explicit_library_composition_keeps_collection_algorithms() {
    let engine =
        KagariEngine::with_native_modules(Default::default(), standard_library().modules().unwrap())
            .unwrap();

    assert!(
        engine
            .compile_to_artifact(
                SourceFile::new(
                    "memory://foundation-sort.kgr",
                    "fn main() { Vec::from([2,1]).sort(); }"
                ),
                Default::default()
            )
            .is_ok()
    );
    let program = engine.compile_to_artifact(SourceFile::new("memory://foundation.kgr", r#"use std::collections::{HashMap, HashSet};

        fn main() -> i32 {
            val values = Vec::from([20,22]); val map: HashMap<i32,i32> = HashMap::new(); map.insert(1, values[0]);
            val set: HashSet<i32> = HashSet::new(); set.insert(values[1]);
            if set.contains(22) && map.contains_key(1) { values[0] + values[1] } else { 0 }
        }
    "#),  Default::default()).unwrap();
    let program =
        Program::from_artifact(program, &Default::default(), &Default::default()).unwrap();
    let context = ExecutionContext::default();
    let mut runtime = engine.runtime(context.clone());
    let loaded = runtime.load_program(&program, Default::default()).unwrap();
    assert_eq!(
        runtime
            .execute(&loaded, ProgramEntry::Main, &[], &context)
            .unwrap()
            .return_value
            .as_i32()
            .unwrap(),
        42
    );
}
*/

#[test]
fn application_installation_rejects_duplicate_explicit_providers() {
    let owner = namespaces::module("std", "collections").unwrap();
    let module = source::modules()
        .into_iter()
        .find(|module| module.identity == owner)
        .unwrap();
    let duplicate = ModuleDecl::from_source(module.identity, module.text).unwrap();
    let mut builder = KagariEngine::builder().unwrap();
    let error = builder
        .install_standard_and_providers(
            None,
            &[duplicate],
            Default::default(),
            vec![],
            Default::default(),
            &Default::default(),
        )
        .unwrap_err();
    assert!(
        error
            .to_string()
            .contains("provider shares a standard library owner"),
        "{error}"
    );
}
