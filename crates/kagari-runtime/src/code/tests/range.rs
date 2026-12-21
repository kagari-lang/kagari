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
use kagari_exec::{ids::FunctionRef, native_import::foundation::FoundationNative};
use kagari_sema::db::SemanticDb;
use kagari_source::{identity::FileId, source::SourceFile, source_database::SourceSnapshot};
use kagari_types::range::RangeKind;

use crate::{
    code::{StagedProgram, patch::Binary, tests::verify},
    vm::{Argument, RuntimeLimits, Value, Vm, publication::SharedProgram},
};

const SOURCE: &str = include_str!("../../../tests/fixtures/compact-kernel-retained-range.kgr");

#[test]
fn retained_closure_keeps_range_bound_when_new_code_omits_the_import() {
    let cancel = CancellationToken::default();
    let mut db = SemanticDb::default();
    let options = MirLoweringOptions::default();
    let (root, sources) = source_program(SOURCE, &cancel);
    let before = db
        .snapshot(sources, &cancel)
        .unwrap()
        .check_program(root, &cancel)
        .unwrap();
    // Keep the real imports available for checking without linking
    // unrelated foundation services into this RangeBound fixture.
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
            let Operands::RangeBound { import, .. } = op.operands else {
                return None;
            };
            let import = &owner.native_imports[import as usize];
            (FoundationNative::for_id(&import.instance.declaration)
                == Some(FoundationNative::RangeBound(RangeKind::Exclusive)))
            .then_some(import)
        })
        .expect("closure calls range_bound");
    let required = required.instance.clone();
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
    let a = StagedProgram::link(verified, &cancel).unwrap();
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

    let source = SOURCE.replace("42", "50").replace(
        "range_bound(2..endpoint(), upper)",
        "Bound::Included(endpoint())",
    );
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
            &[Argument::Ref(&current), Argument::Scalar(0)],
            &cancel
        ),
        Ok(Value::Scalar(50))
    ));

    // A's exact closure still selects the lower or upper bound, but its
    // ordinary call to endpoint now supplies B's upper endpoint.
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
    let sources = include_foundation(SourceSnapshot::default(), cancel).unwrap();
    let original = sources
        .files()
        .find(|file| {
            let module = file.module_identity();
            module.package().as_str() == "kagari-core" && module.segment(0) == Some("ops")
        })
        .unwrap();
    let main = Arc::new(
        SourceFile::new_in_module(
            original.name(),
            format!("{}\n{source}", original.text()),
            original.module_identity().clone(),
        )
        .unwrap(),
    );
    let root = main.id();
    let sources = sources
        .project_modules(
            |file| {
                let module = file.module_identity();
                (module != original.module_identity()).then(|| module.clone())
            },
            sources.packages().clone(),
            cancel,
        )
        .unwrap()
        .include_files([main], cancel)
        .unwrap();
    (root, sources)
}
