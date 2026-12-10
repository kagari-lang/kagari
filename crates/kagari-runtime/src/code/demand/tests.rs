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
    native_import::foundation::FoundationNative,
    updates::{CallRequirement, limits::UpdateError},
};
use kagari_sema::db::SemanticDb;
use kagari_source::{source::SourceFile, source_database::SourceSnapshot};

use crate::{
    code::{LinkError, StagedProgram},
    vm::{Argument, Limits, Value, Vm, publication::SharedProgram},
};

const SOURCE: &str = include_str!("../../../tests/fixtures/compact-kernel-retained-result.kgr");

#[test]
fn successor_cannot_drop_a_foundation_application_reached_by_a_retained_closure() {
    let cancel = CancellationToken::default();
    let first = compile(SOURCE, &cancel);
    let verified = verify(&first, &cancel);
    let retained = first
        .update_evidence
        .bodies
        .iter()
        .find(|body| {
            body.requirement.origin.generated.is_some()
                && body
                    .requirement
                    .calls
                    .iter()
                    .any(|call| matches!(call, CallRequirement::Native(_)))
        })
        .expect("the closure must carry independently reconciled Native effects");

    let required = retained
        .requirement
        .calls
        .iter()
        .find_map(|call| {
            let CallRequirement::Native(witness) = call else {
                return None;
            };
            (FoundationNative::for_id(&witness.import.instance.declaration)
                == Some(FoundationNative::ForwardErrOrigin))
            .then_some(witness.as_ref().clone())
        })
        .unwrap();
    let a = StagedProgram::link(verified, &cancel).unwrap();
    let [make, invoke] = ["make", "invoke"].map(|name| {
        let body = first
            .functions
            .iter()
            .find(|body| body.identity.declaration.name() == Some(name))
            .unwrap();
        a.bind_named(&body.identity).unwrap()
    });
    let shared = Arc::new(SharedProgram::new(a));
    let mut vm = Vm::actor(shared.clone(), Limits::default());
    let Value::Ref(closure) = vm.run_named(&make, &[], &cancel).unwrap() else {
        panic!("expected the exact closure")
    };
    assert!(matches!(
        vm.run_named(
            &invoke,
            &[Argument::Ref(&closure), Argument::Scalar(1)],
            &cancel
        ),
        Ok(Value::Scalar(42))
    ));

    let (prefix, factory) = SOURCE.split_once("    |fail: bool| {").unwrap();
    let (_, suffix) = factory.split_once("pub fn invoke").unwrap();
    let source = format!(
        "{}    |fail: bool| {{ origin(fail) }}\n}}\n\npub fn invoke{suffix}",
        prefix.replace("Err(42)", "Err(50)")
    );
    let mut next = compile(&source, &cancel);

    assert!(!next.update_evidence.bodies.iter().any(|body| {
        body.requirement.calls.iter().any(|call| matches!(call, CallRequirement::Native(witness) if witness.as_ref() == &required))
    }));
    // Backfill A's independently checked closed products, without copying its
    // body or evidence. Append unused records so no B operand is relocated.
    let original = &first.modules[first.root.index()];
    let current = &mut next.modules[next.root.index()];
    assert_eq!(current.identity, required.importer);
    for layout in &original.enumerations {
        if !current.enumerations.contains(layout) {
            current.enumerations.push(layout.clone());
        }
    }
    assert!(current.native_imports.is_empty());
    current.native_imports.clone_from(&original.native_imports);
    let b = shared
        .prepare(&cancel, |_| Ok(roundtrip(&next, &cancel)))
        .unwrap();
    shared.publish(b).unwrap();
    let published = shared.snapshot();

    // The exact old closure now reaches the reserved result transfer with the
    // error produced by the current, ordinary call to `origin`.
    for (fail, expected) in [(0, 2), (1, 50)] {
        assert!(
            matches!(vm.run_named(&invoke, &[Argument::Ref(&closure), Argument::Scalar(fail)], &cancel), Ok(Value::Scalar(value)) if value == expected)
        );
    }

    // C's own code and evidence are valid. Only the cumulative A -> B history
    // can reveal the missing import; B's current bodies do not require it.
    let imports = &mut next.modules[next.root.index()].native_imports;
    let count = imports.len();
    imports.retain(|import| import != &required.import);
    assert_eq!(imports.len() + 1, count);
    StagedProgram::link(verify(&next, &cancel), &cancel).unwrap();
    assert_eq!(
        shared
            .prepare(&cancel, |_| Ok(roundtrip(&next, &cancel)))
            .unwrap_err(),
        LinkError::RetainedDemand(UpdateError::MissingNative(required.import.instance)),
    );
    assert!(Arc::ptr_eq(&shared.snapshot(), &published));
}

fn compile(source: &str, cancel: &CancellationToken) -> CompactProgram {
    let sources = include_foundation(SourceSnapshot::default(), cancel).unwrap();
    let original = sources
        .files()
        .find(|file| {
            let module = file.module_identity();
            module.package().as_str() == "kagari-core" && module.segment(0) == Some("result")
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
                        Some("convert" | "ops" | "iter" | "cmp" | "option" | "default")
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
