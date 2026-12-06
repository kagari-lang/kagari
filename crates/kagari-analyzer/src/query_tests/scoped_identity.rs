use crate::AnalyzerQueries;
use kagari_base::identity::ModuleIdentity;
use kagari_hir::hir::ids::BodyOwner;
use kagari_sema::{
    analysis::{AnalysisDatabase, AnalysisSnapshot},
    compile_input::{body::BodyKey, program::CheckedSourceModule},
    declarations::DeclarationId,
};
use kagari_source::source_database::{SourceDatabase, SourceLayer};
use std::ptr;

fn snapshot(db: &mut AnalysisDatabase, sources: &SourceDatabase) -> AnalysisSnapshot {
    db.snapshot(sources.snapshot(), &Default::default())
        .unwrap()
}

#[test]
fn definitions_are_module_owned_but_bindings_are_analysis_and_body_owned() {
    let text = "fn same(value: i32) -> i32 { val n = value; n } fn use_it() -> i32 { same(1) }";
    let module = |name: &str| ModuleIdentity::new("game", [name]).unwrap();
    let mut sources = SourceDatabase::default();
    let a = sources.bind_module("a.kgr", module("a")).unwrap();
    let b = sources.bind_module("b.kgr", module("b")).unwrap();
    sources
        .set("a.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    sources
        .set("b.kgr", text.into(), SourceLayer::Base)
        .unwrap();
    let mut db = AnalysisDatabase::default();
    let first = snapshot(&mut db, &sources);
    let function_a = first
        .file(a)
        .unwrap()
        .queries()
        .definition_at(text.rfind("same(1)").unwrap())
        .unwrap()
        .clone();
    let function_b = first
        .file(b)
        .unwrap()
        .queries()
        .definition_at(text.rfind("same(1)").unwrap())
        .unwrap();
    assert_ne!(function_a.id, function_b.id);
    let binding_a = first
        .file(a)
        .unwrap()
        .queries()
        .definition_at(text.find("n }").unwrap())
        .unwrap()
        .clone();
    let DeclarationId::Binding(binding) = &binding_a.id else {
        panic!("local binding")
    };
    let DeclarationId::Definition(owner) = &function_a.id else {
        panic!("function definition")
    };
    assert_eq!(&binding.body, owner);
    let independent = snapshot(&mut AnalysisDatabase::default(), &sources);
    assert_eq!(independent.declaration(&function_a.id), Some(&function_a));
    assert!(independent.declaration(&binding_a.id).is_none());

    let cancel = Default::default();
    let first_program = first.check_program(a, &cancel).unwrap();
    let independent_program = independent.check_program(a, &cancel).unwrap();
    let first_input = CheckedSourceModule::for_program(&first_program, &cancel).unwrap();
    let independent_input =
        CheckedSourceModule::for_program(&independent_program, &cancel).unwrap();
    let first_module = first_input
        .iter()
        .find(|module| module.source().module_identity() == owner.module())
        .unwrap();
    let independent_module = independent_input
        .iter()
        .find(|module| module.source().module_identity() == owner.module())
        .unwrap();
    let first_owner = first_module.checked_analysis();
    let first_unit = *first_owner.names.items.source_unit().unwrap();
    assert!(ptr::eq(
        first_program.source_module(first_unit).unwrap(),
        first_owner,
    ));
    assert!(independent_program.source_module(first_unit).is_none());
    assert!(first_program.definition_scope_from(first_owner)(owner));
    assert!(!first_program
        .definition_scope_from(independent_module.checked_analysis())(
        owner
    ));
    let cloned_owner = (*first_owner).clone();
    assert!(!first_program.definition_scope_from(&cloned_owner)(owner));
    let body_key = |module: &CheckedSourceModule<'_>| {
        let function = module
            .headers()
            .functions
            .iter()
            .find(|f| f.name == "same")
            .unwrap();
        module
            .body_for(BodyOwner::Function(function.id))
            .unwrap()
            .key()
    };
    let first_key = body_key(first_module);
    let independent_key = body_key(independent_module);
    assert_eq!(independent_key.file, first_key.file);
    assert_eq!(independent_key.revision, first_key.revision);
    assert_ne!(independent_key.analysis, first_key.analysis);
    assert!(first_module.body(first_key).is_some());
    assert!(independent_module.body(independent_key).is_some());
    assert!(independent_module.body(first_key).is_none());
    let foreign_analysis = BodyKey {
        analysis: first_key.analysis,
        ..independent_key
    };
    assert!(independent_module.body(foreign_analysis).is_none());
    assert_eq!(
        first
            .declaration(&function_b.id)
            .unwrap()
            .source_location()
            .unwrap()
            .file,
        b
    );
    let unchanged = snapshot(&mut db, &sources);
    let same_source_binding = unchanged
        .file(a)
        .unwrap()
        .queries()
        .definition_at(text.find("n }").unwrap())
        .unwrap();
    let DeclarationId::Binding(fresh_binding) = &same_source_binding.id else {
        panic!("local binding in fresh analysis");
    };
    assert_eq!(fresh_binding.body, binding.body);
    assert_ne!(fresh_binding.analysis, binding.analysis);
    assert_eq!(
        same_source_binding.source_location(),
        binding_a.source_location()
    );
    assert!(unchanged.declaration(&binding_a.id).is_none());
    assert_eq!(
        unchanged.declaration(&same_source_binding.id),
        Some(same_source_binding)
    );

    let edited = text.replace("val n = value", "val n = value + 1");
    sources
        .set("a.kgr", edited.clone(), SourceLayer::Overlay)
        .unwrap();
    let second = snapshot(&mut db, &sources);
    let new_function = second.declaration(&function_a.id).unwrap();
    assert_ne!(
        new_function.source_location().unwrap().revision,
        function_a.source_location().unwrap().revision
    );
    assert_eq!(
        new_function.source_location().unwrap().file,
        function_a.source_location().unwrap().file
    );
    assert!(second.declaration(&binding_a.id).is_none());
    assert_eq!(first.declaration(&binding_a.id), Some(&binding_a));
    let new_binding = second
        .file(a)
        .unwrap()
        .queries()
        .definition_at(edited.find("n }").unwrap())
        .unwrap();
    assert_ne!(new_binding.id, binding_a.id);

    sources.bind_module("a.kgr", module("renamed")).unwrap();
    let rebound = snapshot(&mut db, &sources);
    assert!(rebound.declaration(&function_a.id).is_none());
    assert!(rebound.declaration(&function_b.id).is_some());
}
