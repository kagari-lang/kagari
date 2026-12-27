use std::{collections::HashSet, sync::Arc};

use kagari_base::{cancellation::CancellationToken, identity::PackageId};
use kagari_bytecode::{program::contract::BodyRole, word::Operands};
use kagari_compiler::{
    bytecode::compact_emit,
    source::{
        admission::CheckedCompilation,
        lower::instances::MirLoweringOptions,
        program::{lower_changes, lower_program},
    },
};
use kagari_core_source::{ALLOC_PACKAGE_ID, CORE_PACKAGE_ID, include_foundation};
use kagari_exec::ids::FunctionRef;
use kagari_sema::db::SemanticDb;
use kagari_source::{identity::FileId, source::SourceFile, source_database::SourceSnapshot};

use crate::{
    code::{Bindings, StagedProgram, fixed::FixedSelection, patch::Binary, tests::verify},
    native::bundled::CompactProviders,
    vm::{Argument, RuntimeLimits, Value, Vm, publication::SharedProgram},
};

const SOURCE: &str = include_str!("../../../tests/fixtures/compact-kernel-retained-range.kgr");

#[test]
fn installed_core_admits_both_opens_and_one_pull_per_integer_width_and_sign() {
    let cancel = CancellationToken::default();
    let bindings = CompactProviders::core(&cancel).unwrap().into_native();
    let core = bindings.official_core.unwrap();
    // The generator checks the inventory; admission also checks the call
    // staging, layouts and transitive instructions of every witness.
    let selected = FixedSelection::admit(Some(&bindings), core, true, &cancel).unwrap();
    assert_eq!(selected.iterations.len(), 16);
    assert_eq!(
        selected.iterations.values().collect::<HashSet<_>>().len(),
        8
    );
}

#[test]
fn retained_closure_keeps_native_call_when_new_code_omits_the_import() {
    let cancel = CancellationToken::default();
    let mut db = SemanticDb::default();
    let options = MirLoweringOptions::default();
    let (root, sources) = source_program(SOURCE, &cancel);
    let before = db
        .snapshot(sources, &cancel)
        .unwrap()
        .check_program(root, &cancel)
        .unwrap();

    let platform = [CORE_PACKAGE_ID, ALLOC_PACKAGE_ID]
        .map(PackageId::new)
        .into();
    let input = CheckedCompilation::from_program(&before, &cancel)
        .unwrap()
        .with_bundled_platform(&platform);
    let baseline = input.baseline(&cancel).unwrap();
    let mir = lower_program(&input, &options).unwrap();
    let verified = verify(compact_emit::emit(&mir, &cancel).unwrap());
    let first = verified.program();
    let owner = &first.modules[first.root.index()];
    let required = first
        .functions
        .iter()
        .enumerate()
        .filter(|(_, body)| {
            body.role == BodyRole::Captured && body.identity.module() == &owner.identity
        })
        .flat_map(|(index, _)| verified.instructions(FunctionRef::new(index)).unwrap())
        .find_map(|op| {
            let Operands::CallNative { import, .. } = op.operands else {
                return None;
            };
            let id = &owner.native_imports[import as usize].instance;
            (id.declaration.name() == Some("saturating_add")).then(|| id.clone())
        })
        .expect("closure directly calls the installed i32 method");
    let owner = owner.identity.clone();
    let [make, invoke] = ["make", "invoke"].map(|name| {
        let body = first
            .functions
            .iter()
            .find(|body| {
                body.role == BodyRole::Ordinary && body.identity.declaration.name() == Some(name)
            })
            .unwrap();
        body.identity.clone()
    });
    let bindings = Bindings {
        native: Some(Arc::new(
            CompactProviders::core(&cancel).unwrap().into_native(),
        )),
        ..Default::default()
    };
    let a = StagedProgram::link_with_bindings(verified, bindings, &cancel).unwrap();
    let [make, invoke] = [make, invoke].map(|id| a.bind_named(&id).unwrap());
    let shared = Arc::new(SharedProgram::new(a));
    let mut vm = Vm::actor(shared.clone(), RuntimeLimits::default());
    let Value::Ref(closure) = vm.run_named(&make, &[], &cancel).unwrap() else {
        panic!("expected the exact closure")
    };
    assert!(matches!(
        vm.run_named(
            &invoke,
            &[Argument::Ref(&closure), Argument::Scalar(1)],
            &cancel
        ),
        Ok(Value::Scalar(43))
    ));

    let source = SOURCE.replace("42", "50").replace(".saturating_add(1)", "");
    let (root, sources) = source_program(&source, &cancel);
    let (after, changes) = db
        .snapshot(sources, &cancel)
        .unwrap()
        .check_update(root, &before, &cancel)
        .unwrap();
    let input = CheckedCompilation::for_changes(&after, &baseline, &changes, &cancel).unwrap();
    let base = shared.committed();
    let directory = base.directory().unwrap();
    let sparse = lower_changes(&input, &options, directory, &changes).unwrap();
    let patch = compact_emit::emit_patch(&sparse, directory, options.optimization.level, &cancel)
        .unwrap()
        .patch;
    let part = patch
        .modules
        .iter()
        .find(|part| part.module.identity == owner)
        .unwrap();
    assert!(!part.import_refs.contains(&required));
    assert!(
        part.module
            .native_imports
            .iter()
            .all(|item| item.instance != required)
    );
    let bytes = patch.encode(directory.predecessor(), &cancel).unwrap();
    let b = Binary {
        base: &base,
        owners: &HashSet::from([owner.clone()]),
    }
    .prepare(&bytes, &cancel)
    .unwrap();
    assert!(b.directory().unwrap().has_import(&owner, &required));
    shared.publish_checked(b, &cancel).unwrap();
    drop(base);
    let Value::Ref(current) = vm.run_named(&make, &[], &cancel).unwrap() else {
        panic!("expected the replacement closure")
    };
    assert!(matches!(
        vm.run_named(
            &invoke,
            &[Argument::Ref(&current), Argument::Scalar(1)],
            &cancel
        ),
        Ok(Value::Scalar(50))
    ));

    // A's exact closure still adds one via its installed provider, but
    // its ordinary call to endpoint now supplies B's upper endpoint.
    for (upper, expected) in [(0, 2), (1, 51)] {
        assert!(matches!(
            vm.run_named(
                &invoke,
                &[Argument::Ref(&closure), Argument::Scalar(upper)],
                &cancel
            ),
            Ok(Value::Scalar(value)) if value == expected
        ));
    }
}

fn source_program(source: &str, cancel: &CancellationToken) -> (FileId, SourceSnapshot) {
    let main = Arc::new(SourceFile::new("compact-kernel-retained-range.kgr", source));
    let root = main.id();
    let sources = include_foundation(SourceSnapshot::single_file(main), cancel).unwrap();
    (root, sources)
}
