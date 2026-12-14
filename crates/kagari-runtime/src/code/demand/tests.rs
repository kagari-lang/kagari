use std::sync::Arc;

use kagari_base::cancellation::CancellationToken;
use kagari_bytecode::{program::CompactProgram, verify::VerifiedCompactProgram, wire};
use kagari_compiler::{
    bytecode::compact_emit,
    source::{
        admission::CheckedCompilation, lower::instances::MirLoweringOptions,
        program::lower_program_with_demands,
    },
};
use kagari_core_source::include_foundation;
use kagari_exec::{
    exec_types::GeneratedEntry,
    native_import::foundation::FoundationNative,
    updates::{CallRequirement, limits::UpdateError},
};
use kagari_sema::db::SemanticDb;
use kagari_source::{source::SourceFile, source_database::SourceSnapshot};
use kagari_types::range::RangeKind;

use crate::{
    code::{LinkError, StagedProgram},
    vm::{Argument, RuntimeLimits, Value, Vm, publication::SharedProgram},
};

const SOURCE: &str = include_str!("../../../tests/fixtures/compact-kernel-retained-range.kgr");

#[test]
fn successor_cannot_drop_a_foundation_application_reached_by_a_retained_closure() {
    let cancel = CancellationToken::default();
    let first = compile(SOURCE, &cancel);
    let verified = verify(&first, &cancel);
    let required = first
        .update_evidence
        .bodies
        .iter()
        .filter(|body| {
            matches!(body.requirement.origin.generated.as_deref(),
                Some(GeneratedEntry::Closure { owner, .. }) if owner.declaration.name() == Some("make"))
        })
        .flat_map(|body| &body.requirement.calls)
        .find_map(|call| {
            let CallRequirement::Native(witness) = call else {
                return None;
            };
            (FoundationNative::for_id(&witness.import.instance.declaration)
                == Some(FoundationNative::RangeBound(RangeKind::Exclusive)))
            .then_some(witness.as_ref())
        })
        .expect("the closure must carry the private range_bound application");
    let a = StagedProgram::link(verified, &cancel).unwrap();
    let [make, invoke] = ["make", "invoke"].map(|name| {
        let body = first
            .functions
            .iter()
            .find(|body| {
                body.identity.generated.is_none() && body.identity.declaration.name() == Some(name)
            })
            .unwrap();
        a.bind_named(&body.identity).unwrap()
    });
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
    let mut next = compile(&source, &cancel);

    assert!(!next.update_evidence.bodies.iter().any(|body| {
        body.requirement.calls.iter().any(
            |call| matches!(call, CallRequirement::Native(witness) if witness.as_ref() == required),
        )
    }));
    // B still uses Bound<i32>, but needs A's import only for the retained closure.
    let current = &mut next.modules[next.root.index()];
    assert_eq!(current.identity, required.importer);
    assert!(!current.native_imports.contains(&required.import));
    current.native_imports.push(required.import.clone());
    let b = shared
        .prepare(&cancel, |_| Ok(roundtrip(&next, &cancel)))
        .unwrap();
    shared.publish(b).unwrap();
    let published = shared.snapshot();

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

    // C's own code and evidence are valid. Only the cumulative A -> B history
    // can reveal the missing import; B's current bodies do not require it.
    assert_eq!(
        next.modules[next.root.index()]
            .native_imports
            .pop()
            .as_ref(),
        Some(&required.import)
    );
    StagedProgram::link(verify(&next, &cancel), &cancel).unwrap();
    assert_eq!(
        shared
            .prepare(&cancel, |_| Ok(roundtrip(&next, &cancel)))
            .unwrap_err(),
        LinkError::RetainedDemand(UpdateError::MissingNative(required.import.instance.clone())),
    );
    assert!(Arc::ptr_eq(&shared.snapshot(), &published));
}

fn compile(source: &str, cancel: &CancellationToken) -> CompactProgram {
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
                (module.package().as_str() == "kagari-core"
                    && matches!(
                        module.segment(0),
                        Some("convert" | "result" | "iter" | "cmp" | "option" | "default")
                    ))
                .then(|| module.clone())
            },
            sources.packages().clone(),
            cancel,
        )
        .unwrap()
        .include_files([main], cancel)
        .unwrap();
    let snapshot = SemanticDb::default().snapshot(sources, cancel).unwrap();
    let checked = snapshot.check_program(root, cancel).unwrap();
    let input = CheckedCompilation::from_program(&checked, cancel).unwrap();
    let mir = lower_program_with_demands(&input, &MirLoweringOptions::default(), None).unwrap();
    compact_emit::emit(&mir, cancel).unwrap()
}

fn roundtrip(program: &CompactProgram, cancel: &CancellationToken) -> CompactProgram {
    wire::decode(&wire::encode(program, cancel).unwrap(), cancel).unwrap()
}

fn verify(program: &CompactProgram, cancel: &CancellationToken) -> VerifiedCompactProgram {
    VerifiedCompactProgram::new(roundtrip(program, cancel), cancel).unwrap()
}
